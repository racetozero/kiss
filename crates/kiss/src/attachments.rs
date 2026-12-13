//! Files and images that the user attaches to a prompt by dropping files
//! onto the terminal or by pasting from the clipboard.

use base64::Engine as _;
use kiss_tui::EditorImage;
use std::path::{Path, PathBuf};

/// Read the paths a terminal pastes when files are dragged onto it:
/// `file://` URLs, quoted paths, and backslash-escaped spaces, one per line
/// or separated by spaces. A paste that is one unescaped path also counts.
/// Returns `None` unless every path is absolute and exists, so ordinary
/// pasted text stays text.
pub(crate) fn dropped_paths(pasted: &str, home: Option<&Path>) -> Option<Vec<PathBuf>> {
    let pasted = pasted.trim();
    let whole = Path::new(pasted);
    if whole.is_absolute() && whole.exists() {
        return Some(vec![whole.to_path_buf()]);
    }
    let mut tokens = Vec::new();
    let mut token: Option<String> = None;
    let mut quote = None;
    let mut chars = pasted.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(open), c) if c == open => quote = None,
            (None, '\'' | '"') => {
                quote = Some(c);
                token.get_or_insert_default();
            }
            // On Windows a backslash separates path parts; elsewhere the
            // terminal uses it to escape spaces and other shell characters.
            (None, '\\') if !cfg!(windows) => {
                token.get_or_insert_default().extend(chars.next());
            }
            // Terminals escape only ASCII spaces. Other spaces, such as the
            // U+202F before "PM" in macOS screenshot names, are in the name.
            (None, c) if c.is_ascii_whitespace() => tokens.extend(token.take()),
            (_, c) => token.get_or_insert_default().push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    tokens.extend(token);
    if tokens.is_empty() {
        return None;
    }
    tokens
        .into_iter()
        .map(|token| {
            let path = if let Some(rest) = token.strip_prefix("~/") {
                home?.join(rest)
            } else if token.starts_with("file://") {
                url::Url::parse(&token).ok()?.to_file_path().ok()?
            } else {
                PathBuf::from(token)
            };
            (path.is_absolute() && path.exists()).then_some(path)
        })
        .collect()
}

/// The largest image kiss attaches. Its base64 form is 5 MB, the smallest
/// per-image limit of the supported providers: Amazon Bedrock counts 5 MB
/// of base64 per image, and the Claude API counts 10 MB.
pub(crate) const MAX_IMAGE_BYTES: u64 = 5_000_000 / 4 * 3;

/// Read a file as an image when its first bytes are PNG, JPEG, GIF
/// or WebP. The bytes are read now, because a dragged screenshot thumbnail
/// points at a temporary file that is soon deleted.
pub(crate) fn read_image_file(path: &Path) -> std::io::Result<Option<EditorImage>> {
    use std::io::Read as _;
    if !path.is_file() {
        return Ok(None);
    }
    let mut file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    (&mut file).take(16).read_to_end(&mut bytes)?;
    let Some(mime_type) = kiss_agent::tools::read::detect_image_mime(&bytes) else {
        return Ok(None);
    };
    let size = file.metadata()?.len();
    // A large PNG, such as a full-screen screenshot, is scaled down to fit.
    // Other formats are sent as they are, so they must already fit.
    if size > MAX_IMAGE_BYTES && mime_type != "image/png" {
        return Err(std::io::Error::other(format!(
            "the image is {:.1} MB, and images larger than {:.2} MB are refused by some providers. Make it smaller, for example by cropping it or saving it as a PNG, then attach it again",
            size as f64 / 1_000_000.0,
            MAX_IMAGE_BYTES as f64 / 1_000_000.0
        )));
    }
    file.read_to_end(&mut bytes)?;
    if size > MAX_IMAGE_BYTES {
        let pixels = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
            .map_err(|error| {
                std::io::Error::other(format!(
                    "the file starts like a PNG but is not a valid PNG ({error})"
                ))
            })?
            .to_rgba8();
        return fit_png(pixels).map(Some).map_err(std::io::Error::other);
    }
    Ok(Some(EditorImage {
        data: base64::engine::general_purpose::STANDARD
            .encode(&bytes)
            .into(),
        mime_type: mime_type.to_string(),
    }))
}

/// The `@` mention the file menu would insert for a path: relative
/// to the session directory when inside it, quoted when it has spaces.
pub(crate) fn file_mention(cwd: &Path, path: &Path) -> String {
    let shown = path
        .strip_prefix(cwd)
        .ok()
        .filter(|relative| !relative.as_os_str().is_empty())
        .unwrap_or(path);
    let mut shown = shown.to_string_lossy().into_owned();
    // The `@` menu writes `/` on Windows too.
    if cfg!(windows) {
        shown = shown.replace('\\', "/");
    }
    if path.is_dir() && !shown.ends_with('/') {
        shown.push('/');
    }
    if shown.contains(' ') {
        format!("@\"{shown}\"")
    } else {
        format!("@{shown}")
    }
}

/// The longest side of a clipboard image or a scaled-down PNG. Larger
/// images are scaled down, as Claude Code does, because full-screen
/// screenshots are often too large to send.
const MAX_CLIPBOARD_IMAGE_SIDE: u32 = 2000;

/// What a clipboard paste attaches.
#[derive(Debug)]
pub(crate) enum ClipboardContent {
    /// Files copied in a file manager.
    Files(Vec<PathBuf>),
    Image(EditorImage),
    /// The clipboard has no files and no image.
    Nothing,
}

/// Read copied files or an image from the system clipboard. Terminals send
/// only text when they paste, so an image paste reaches kiss as an empty
/// paste or as Ctrl+V, and kiss reads the clipboard itself.
pub(crate) fn read_clipboard() -> Result<ClipboardContent, String> {
    let read = read_clipboard_with_arboard();
    // Without the Wayland data-control protocol, arboard falls back to the
    // X11 clipboard, which may not hold what a Wayland app copied.
    // `wl-paste` from wl-clipboard reads the Wayland clipboard directly.
    #[cfg(target_os = "linux")]
    if matches!(read, Ok(ClipboardContent::Nothing) | Err(_))
        && std::env::var_os("WAYLAND_DISPLAY").is_some()
        && let Ok(output) = std::process::Command::new("wl-paste")
            .args(["--no-newline", "--type", "image/png"])
            .output()
    {
        if !output.status.success() || output.stdout.is_empty() {
            return Ok(ClipboardContent::Nothing);
        }
        let pixels = image::load_from_memory_with_format(&output.stdout, image::ImageFormat::Png)
            .map_err(|error| {
                format!("wl-paste returned an image that is not a valid PNG: {error}")
            })?
            .to_rgba8();
        return fit_png(pixels).map(ClipboardContent::Image);
    }
    read.map_err(|error| format!(
        "could not read the clipboard: {error}. Clipboard images work only when kiss runs on the computer that holds the clipboard, not over SSH. On Linux, run kiss in a graphical session, or install wl-clipboard on Wayland. You can also save the image to a file and drop the file onto the terminal"
    ))
}

fn read_clipboard_with_arboard() -> Result<ClipboardContent, String> {
    let mut clipboard = arboard::Clipboard::new().map_err(|error| error.to_string())?;
    if let Ok(files) = clipboard.get().file_list()
        && !files.is_empty()
    {
        return Ok(ClipboardContent::Files(files));
    }
    match clipboard.get_image() {
        Ok(image) => {
            let pixels = image::RgbaImage::from_raw(
                image.width as u32,
                image.height as u32,
                image.bytes.into_owned(),
            )
            .ok_or("the clipboard image has fewer pixels than its size says")?;
            fit_png(pixels).map(ClipboardContent::Image)
        }
        Err(arboard::Error::ContentNotAvailable) => Ok(ClipboardContent::Nothing),
        Err(error) => Err(error.to_string()),
    }
}

/// Encode pixels as a PNG no longer than `MAX_CLIPBOARD_IMAGE_SIDE` on a
/// side that fits the size limit, scaling the image down as needed.
fn fit_png(pixels: image::RgbaImage) -> Result<EditorImage, String> {
    use image::imageops::FilterType;
    // Screenshots are opaque; three channels make a smaller PNG than four.
    let mut image = if pixels.pixels().all(|pixel| pixel[3] == u8::MAX) {
        image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(pixels).to_rgb8())
    } else {
        image::DynamicImage::ImageRgba8(pixels)
    };
    if image.width().max(image.height()) > MAX_CLIPBOARD_IMAGE_SIDE {
        image = image.resize(
            MAX_CLIPBOARD_IMAGE_SIDE,
            MAX_CLIPBOARD_IMAGE_SIDE,
            FilterType::Triangle,
        );
    }
    loop {
        let mut png = Vec::new();
        image
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|error| format!("could not encode the clipboard image as PNG: {error}"))?;
        if png.len() as u64 <= MAX_IMAGE_BYTES {
            return Ok(EditorImage {
                data: base64::engine::general_purpose::STANDARD
                    .encode(&png)
                    .into(),
                mime_type: "image/png".into(),
            });
        }
        // Each step keeps three quarters of each side, about half the pixels.
        let (width, height) = (image.width() * 3 / 4, image.height() * 3 / 4);
        image = image.resize(width.max(1), height.max(1), FilterType::Triangle);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_paths_read_terminal_drops_and_leave_other_text() {
        let dir = tempfile::tempdir().unwrap();
        let spaced = dir.path().join("Shot at 3.56.17\u{202f}PM (1).png");
        let plain = dir.path().join("notes.txt");
        std::fs::write(&spaced, b"x").unwrap();
        std::fs::write(&plain, b"x").unwrap();
        let spaced_text = spaced.to_str().unwrap();
        let plain_text = plain.to_str().unwrap();
        let both = vec![spaced.clone(), plain.clone()];
        #[cfg(not(windows))]
        {
            let escaped = spaced_text
                .replace(' ', "\\ ")
                .replace('(', "\\(")
                .replace(')', "\\)");
            assert_eq!(
                dropped_paths(&format!("{escaped} {plain_text} "), None),
                Some(both.clone())
            );
        }
        assert_eq!(
            dropped_paths(&format!("'{spaced_text}'\n\"{plain_text}\""), None),
            Some(both)
        );
        assert_eq!(dropped_paths(spaced_text, None), Some(vec![spaced.clone()]));
        let url = url::Url::from_file_path(&spaced).unwrap();
        assert_eq!(dropped_paths(url.as_str(), None), Some(vec![spaced]));
        assert_eq!(
            dropped_paths("~/notes.txt", Some(dir.path())),
            Some(vec![plain.clone()])
        );
        let missing = dir.path().join("missing.txt");
        for text in [
            format!("look at {plain_text}"),
            format!("{plain_text} {}", missing.display()),
            format!("'{plain_text}"),
            "notes.txt".to_string(),
            "  ".to_string(),
        ] {
            assert_eq!(dropped_paths(&text, None), None, "{text}");
        }
    }

    #[test]
    fn dropped_file_mentions_match_the_file_menu() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path();
        std::fs::create_dir(cwd.join("src")).unwrap();
        assert_eq!(file_mention(cwd, &cwd.join("src")), "@src/");
        assert_eq!(file_mention(cwd, &cwd.join("a b.rs")), "@\"a b.rs\"");
        assert_eq!(
            file_mention(&cwd.join("src"), &cwd.join("x.rs")),
            // On Windows the mention uses `/`, as the `@` menu does.
            format!("@{}", cwd.join("x.rs").to_string_lossy().replace('\\', "/"))
        );
    }

    #[test]
    fn only_image_bytes_become_image_attachments() {
        let dir = tempfile::tempdir().unwrap();
        let png = dir.path().join("shot.dat");
        std::fs::write(&png, [0x89, b'P', b'N', b'G', 1, 2, 3]).unwrap();
        let text = dir.path().join("fake.png");
        std::fs::write(&text, "not an image").unwrap();
        assert_eq!(
            read_image_file(&png).unwrap(),
            Some(EditorImage {
                data: "iVBORwECAw==".into(),
                mime_type: "image/png".into(),
            })
        );
        assert_eq!(read_image_file(&text).unwrap(), None);
        assert_eq!(read_image_file(dir.path()).unwrap(), None);

        let big = dir.path().join("big.gif");
        std::fs::write(&big, b"GIF8").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        let error = read_image_file(&big).unwrap_err().to_string();
        assert!(error.contains("Make it smaller"), "{error}");
    }

    #[test]
    fn clipboard_images_shrink_to_the_side_limit_and_drop_an_opaque_alpha() {
        let pixels = image::RgbaImage::from_pixel(4000, 1000, image::Rgba([200, 30, 30, 255]));
        let encoded = fit_png(pixels).unwrap();
        assert_eq!(encoded.mime_type, "image/png");
        let png = base64::engine::general_purpose::STANDARD
            .decode(&*encoded.data)
            .unwrap();
        let decoded = image::load_from_memory(&png).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (2000, 500));
        assert_eq!(decoded.color(), image::ColorType::Rgb8);
    }

    #[test]
    fn large_png_files_and_clipboard_images_shrink_until_they_fit() {
        // Noise does not compress, so 2000 x 2000 is far over the limit.
        let mut seed = 1u32;
        let pixels = image::RgbaImage::from_fn(2000, 2000, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [r, g, b, _] = seed.to_le_bytes();
            image::Rgba([r, g, b, 255])
        });
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("screenshot.png");
        pixels.save(&file).unwrap();
        assert!(std::fs::metadata(&file).unwrap().len() > MAX_IMAGE_BYTES);
        for encoded in [
            fit_png(pixels).unwrap(),
            read_image_file(&file).unwrap().unwrap(),
        ] {
            let png = base64::engine::general_purpose::STANDARD
                .decode(&*encoded.data)
                .unwrap();
            assert!(png.len() as u64 <= MAX_IMAGE_BYTES);
            assert!(image::load_from_memory(&png).unwrap().width() < 2000);
        }
    }
}
