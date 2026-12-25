//! Copied files and images on macOS.
//!
//! AppKit takes 3 ms to load, and most runs never paste an image. So it loads here, with the first
//! paste, and the program does not link it.

use std::ffi::{CStr, OsStr, c_char, c_void};
use std::os::unix::ffi::OsStrExt as _;
use std::path::PathBuf;

pub(crate) const GENERAL: &CStr = c"Apple CFPasteboard general";

pub(crate) enum Content {
    Files(Vec<PathBuf>),
    Png(Vec<u8>),
    Nothing,
}

type Object = *mut c_void;
type Selector = *const c_void;

/// The functions of the Objective-C runtime that a message needs.
struct Runtime {
    kit: Object,
    send: Object,
    class: unsafe extern "C" fn(*const c_char) -> Object,
    selector: unsafe extern "C" fn(*const c_char) -> Selector,
}

/// Sends a message: `send!(runtime, receiver, c"name:", argument: Type => Answer)`.
macro_rules! send {
    ($runtime:expr, $to:expr, $name:literal $(, $argument:expr => $kind:ty)* ; $answer:ty) => {{
        let send: unsafe extern "C" fn(Object, Selector $(, $kind)*) -> $answer =
            std::mem::transmute::<Object, unsafe extern "C" fn(Object, Selector $(, $kind)*) -> $answer>($runtime.send);
        send($to, ($runtime.selector)($name.as_ptr()) $(, $argument)*)
    }};
}

impl Runtime {
    fn load() -> Option<Self> {
        // SAFETY: the names are C strings, and the types are those of the headers of the system.
        unsafe {
            let open = |path: &CStr| {
                let library = libc::dlopen(path.as_ptr(), libc::RTLD_LAZY);
                (!library.is_null()).then_some(library)
            };
            let kit = open(c"/System/Library/Frameworks/AppKit.framework/AppKit")?;
            let objc = open(c"/usr/lib/libobjc.A.dylib")?;
            let find = |name: &CStr| {
                let found = libc::dlsym(objc, name.as_ptr());
                (!found.is_null()).then_some(found)
            };
            Some(Self {
                kit,
                send: find(c"objc_msgSend")?,
                class: std::mem::transmute::<Object, unsafe extern "C" fn(*const c_char) -> Object>(
                    find(c"objc_getClass")?,
                ),
                selector: std::mem::transmute::<
                    Object,
                    unsafe extern "C" fn(*const c_char) -> Selector,
                >(find(c"sel_registerName")?),
            })
        }
    }

    /// A constant text of AppKit.
    fn constant(&self, name: &CStr) -> Option<Object> {
        // SAFETY: the symbol is a pointer to an `NSString` that lives as long as the library.
        unsafe {
            let found = libc::dlsym(self.kit, name.as_ptr()).cast::<Object>();
            (!found.is_null()).then(|| *found)
        }
    }
}

/// Reads the pasteboard with this name. An error is a text for the user.
pub(crate) fn read(board: &CStr) -> Result<Content, String> {
    const NO_KIT: &str = "AppKit did not load";
    let runtime = Runtime::load().ok_or(NO_KIT)?;
    let files_only = runtime
        .constant(c"NSPasteboardURLReadingFileURLsOnlyKey")
        .ok_or(NO_KIT)?;
    let tiff = runtime.constant(c"NSPasteboardTypeTIFF").ok_or(NO_KIT)?;
    // SAFETY: every message has the types of its declaration in AppKit. A message to a null object
    // answers zero. The pool owns the objects until the end, and `read_with` copies what it answers.
    unsafe {
        let class = |name: &CStr| (runtime.class)(name.as_ptr());
        let pool = send!(runtime, class(c"NSAutoreleasePool"), c"new"; Object);
        let content = read_with(&runtime, board, files_only, tiff);
        send!(runtime, pool, c"drain"; ());
        content
    }
}

/// # Safety
/// An autorelease pool must exist, and the constants must be texts of AppKit.
unsafe fn read_with(
    runtime: &Runtime,
    board: &CStr,
    files_only: Object,
    tiff: Object,
) -> Result<Content, String> {
    // SAFETY: as in `read`.
    unsafe {
        let class = |name: &CStr| (runtime.class)(name.as_ptr());
        let name = send!(runtime, class(c"NSString"), c"stringWithUTF8String:", board.as_ptr() => *const c_char; Object);
        let pasteboard =
            send!(runtime, class(c"NSPasteboard"), c"pasteboardWithName:", name => Object; Object);
        let kinds = send!(runtime, class(c"NSArray"), c"arrayWithObject:", class(c"NSURL") => Object; Object);
        let yes = send!(runtime, class(c"NSNumber"), c"numberWithBool:", 1 => i8; Object);
        let options = send!(runtime, class(c"NSDictionary"), c"dictionaryWithObject:forKey:", yes => Object, files_only => Object; Object);
        let urls = send!(runtime, pasteboard, c"readObjectsForClasses:options:", kinds => Object, options => Object; Object);
        let files: Vec<PathBuf> = (0..send!(runtime, urls, c"count"; usize))
            .filter_map(|at| {
                let url = send!(runtime, urls, c"objectAtIndex:", at => usize; Object);
                let path = send!(runtime, url, c"path"; Object);
                let text = send!(runtime, path, c"UTF8String"; *const c_char);
                (!text.is_null()).then(|| OsStr::from_bytes(CStr::from_ptr(text).to_bytes()).into())
            })
            .collect();
        if !files.is_empty() {
            return Ok(Content::Files(files));
        }
        // The pasteboard makes a TIFF from any image, and a bitmap turns that into PNG.
        let data = send!(runtime, pasteboard, c"dataForType:", tiff => Object; Object);
        if data.is_null() {
            return Ok(Content::Nothing);
        }
        const PNG: usize = 4;
        let bitmap = send!(runtime, class(c"NSBitmapImageRep"), c"imageRepWithData:", data => Object; Object);
        let none = send!(runtime, class(c"NSDictionary"), c"dictionary"; Object);
        let png = send!(runtime, bitmap, c"representationUsingType:properties:", PNG => usize, none => Object; Object);
        let bytes = send!(runtime, png, c"bytes"; *const u8);
        if bytes.is_null() {
            return Err("The image or the text that was about the be transferred to/from the clipboard could not be converted to the appropriate format.".into());
        }
        let len = send!(runtime, png, c"length"; usize);
        Ok(Content::Png(
            std::slice::from_raw_parts(bytes, len).to_vec(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;

    /// Fills a pasteboard of its own, never the one of the user.
    fn filled(name: &str, script: &str) -> Content {
        let board = format!("kiss-test-{name}-{}", std::process::id());
        let script = format!(
            "ObjC.import('AppKit'); const board = $.NSPasteboard.pasteboardWithName('{board}'); board.clearContents; {script}"
        );
        let done = std::process::Command::new("/usr/bin/osascript")
            .args(["-l", "JavaScript", "-e", &script])
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        read(&CString::new(board).unwrap()).unwrap()
    }

    #[test]
    fn files_images_and_text_are_told_apart() {
        let files = filled(
            "files",
            "board.writeObjects($([$.NSURL.fileURLWithPath('/tmp/a b.txt'), $.NSURL.fileURLWithPath('/etc/hosts')]))",
        );
        let Content::Files(files) = files else {
            panic!("expected files");
        };
        assert_eq!(
            files,
            [PathBuf::from("/tmp/a b.txt"), PathBuf::from("/etc/hosts")]
        );
        let image = filled(
            "image",
            "const rep = $.NSBitmapImageRep.alloc.initWithBitmapDataPlanesPixelsWidePixelsHighBitsPerSampleSamplesPerPixelHasAlphaIsPlanarColorSpaceNameBytesPerRowBitsPerPixel(null, 3, 2, 8, 4, true, false, $.NSDeviceRGBColorSpace, 0, 0); board.setDataForType(rep.TIFFRepresentation, $.NSPasteboardTypeTIFF)",
        );
        let Content::Png(png) = image else {
            panic!("expected an image");
        };
        let image = image::load_from_memory(&png).unwrap();
        assert_eq!((image.width(), image.height()), (3, 2));
        let text = filled(
            "text",
            "board.setStringForType('hello', $.NSPasteboardTypeString)",
        );
        assert!(matches!(text, Content::Nothing));
    }
}
