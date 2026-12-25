//! The proxies in the settings of the system.

/// `host:port` of the proxy that the system names, or an empty text. The answer holds for the whole
/// run.
#[cfg(not(target_os = "macos"))]
pub(crate) fn proxy(_secure: bool) -> &'static str {
    ""
}

#[cfg(target_os = "macos")]
pub(crate) fn proxy(secure: bool) -> &'static str {
    static PROXIES: std::sync::OnceLock<[String; 2]> = std::sync::OnceLock::new();
    &PROXIES.get_or_init(|| macos::proxies().unwrap_or_default())[usize::from(secure)]
}

/// The frameworks load here and not with the program, because most runs never ask.
#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::ptr::null;

    type Object = *const c_void;
    const UTF8: u32 = 0x0800_0100;
    const SINT32: isize = 3;

    struct Library(*mut c_void);

    impl Library {
        fn open(path: &CStr) -> Option<Self> {
            // SAFETY: `path` is a C string that names a framework of the system.
            let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY) };
            (!library.is_null()).then_some(Self(library))
        }

        /// # Safety
        /// `F` must be the type of the function `name`.
        unsafe fn function<F: Copy>(&self, name: &CStr) -> Option<F> {
            // SAFETY: the library is open, and it is never closed.
            let found = unsafe { libc::dlsym(self.0, name.as_ptr()) };
            // SAFETY: the caller promises the type; a function pointer has the size of a pointer.
            (!found.is_null()).then(|| unsafe { std::mem::transmute_copy(&found) })
        }
    }

    pub(super) fn proxies() -> Option<[String; 2]> {
        let settings = Library::open(
            c"/System/Library/Frameworks/SystemConfiguration.framework/SystemConfiguration",
        )?;
        let core =
            Library::open(c"/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")?;
        // SAFETY: the types are those of the headers of the frameworks. Every created object is
        // released once, and the values of a dictionary live as long as the dictionary.
        unsafe {
            let copy: unsafe extern "C" fn(Object) -> Object =
                settings.function(c"SCDynamicStoreCopyProxies")?;
            let value_of: unsafe extern "C" fn(Object, Object) -> Object =
                core.function(c"CFDictionaryGetValue")?;
            let string: unsafe extern "C" fn(Object, *const c_char, u32) -> Object =
                core.function(c"CFStringCreateWithCString")?;
            let number: unsafe extern "C" fn(Object, isize, *mut c_int) -> u8 =
                core.function(c"CFNumberGetValue")?;
            let text: unsafe extern "C" fn(Object, *mut c_char, isize, u32) -> u8 =
                core.function(c"CFStringGetCString")?;
            let release: unsafe extern "C" fn(Object) = core.function(c"CFRelease")?;
            let all = copy(null());
            if all.is_null() {
                return None;
            }
            let get = |name: String| {
                let name = CString::new(name).ok()?;
                let key = string(null(), name.as_ptr(), UTF8);
                let value = value_of(all, key);
                release(key);
                (!value.is_null()).then_some(value)
            };
            let read = |kind: &str| -> Option<String> {
                let int = |name: &str| {
                    let mut value = 0;
                    (number(get(format!("{kind}{name}"))?, SINT32, &mut value) != 0)
                        .then_some(value)
                };
                if int("Enable")? != 1 {
                    return None;
                }
                let mut host = [0 as c_char; 256];
                if text(get(format!("{kind}Proxy"))?, host.as_mut_ptr(), 256, UTF8) == 0 {
                    return None;
                }
                let host = CStr::from_ptr(host.as_ptr())
                    .to_str()
                    .ok()
                    .filter(|host| !host.is_empty())?;
                Some(int("Port").map_or_else(|| host.to_owned(), |port| format!("{host}:{port}")))
            };
            let found = [
                read("HTTP").unwrap_or_default(),
                read("HTTPS").unwrap_or_default(),
            ];
            release(all);
            Some(found)
        }
    }
}
