//! The root certificates that kiss trusts, by the rules of `rustls-native-certs`: those in
//! `SSL_CERT_FILE` and `SSL_CERT_DIR`, or else the ones of the system. Mozilla's roots serve only
//! when there are none at all, as in a small container.

use crate::curl::Roots;
use base64::Engine as _;
use std::ffi::{CString, OsStr, OsString};
use std::path::Path;
use std::sync::OnceLock;

const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
const END: &str = "-----END CERTIFICATE-----";

/// Where Linux distributions and the BSDs keep their certificates.
#[cfg(not(any(target_os = "macos", windows)))]
const SYSTEM_FILES: [&str; 8] = [
    "/etc/ssl/certs/ca-certificates.crt",
    "/etc/pki/ca-trust/extracted/pem/tls-ca-bundle.pem",
    "/etc/pki/tls/certs/ca-bundle.crt",
    "/etc/ssl/ca-bundle.pem",
    "/etc/pki/tls/cacert.pem",
    "/etc/ssl/cert.pem",
    "/opt/etc/ssl/certs/ca-certificates.crt",
    "/etc/ssl/certs/cacert.pem",
];

/// Adds the certificates of a file, and answers whether it has any.
fn add_file(pem: &mut String, path: &Path) -> bool {
    if !path.metadata().is_ok_and(|about| about.is_file()) {
        return false;
    }
    let Ok(text) = std::fs::read(path) else {
        return false;
    };
    let text = String::from_utf8_lossy(&text);
    let mut rest = &*text;
    let mut found = false;
    while let Some(from) = rest.find(BEGIN)
        && let Some(len) = rest[from..].find(END)
    {
        let certificate = &rest[from..from + len + END.len()];
        // A file is often in one of the directories too, and the LibreSSL of macOS refuses a list
        // that has a certificate twice.
        if !pem.contains(certificate) {
            pem.push_str(certificate);
            pem.push('\n');
        }
        found = true;
        rest = &rest[from + len + END.len()..];
    }
    found
}

fn read(file: Option<OsString>, directories: Option<OsString>) -> Option<Roots> {
    #[cfg(any(target_os = "macos", windows))]
    if file.is_none() && directories.is_none() {
        return None; // curl asks the system
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    let (file, directories) = if file.is_none() && directories.is_none() {
        let file = SYSTEM_FILES
            .iter()
            .find(|file| add_file(&mut String::new(), Path::new(file)));
        match file {
            Some(file) => (Some(file.into()), None),
            None => (
                None,
                Some("/etc/ssl/certs:/etc/pki/tls/certs:/etc/security/certificates".into()),
            ),
        }
    } else {
        (file, directories)
    };
    let mut pem = String::new();
    let has_file = file
        .as_ref()
        .is_some_and(|file| add_file(&mut pem, Path::new(file)));
    if has_file
        && directories.is_none()
        && let Some(path) = file.as_deref().and_then(OsStr::to_str)
    {
        return CString::new(path).ok().map(Roots::File);
    }
    for directory in directories.iter().flat_map(std::env::split_paths) {
        for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
            add_file(&mut pem, &entry.path());
        }
    }
    if pem.is_empty() {
        for certificate in webpki_root_certs::TLS_SERVER_ROOT_CERTS {
            pem.push_str(BEGIN);
            pem.push('\n');
            base64::engine::general_purpose::STANDARD.encode_string(certificate, &mut pem);
            pem.push('\n');
            pem.push_str(END);
            pem.push('\n');
        }
    }
    Some(Roots::Pem(pem.into_bytes()))
}

/// The certificates to trust in place of the system's, or `None` when curl asks the system.
pub(crate) fn roots() -> Option<&'static Roots> {
    static ROOTS: OnceLock<Option<Roots>> = OnceLock::new();
    let named = |name| std::env::var_os(name).filter(|value| !value.is_empty());
    ROOTS
        .get_or_init(|| read(named("SSL_CERT_FILE"), named("SSL_CERT_DIR")))
        .as_ref()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pem(roots: Option<Roots>) -> String {
        match roots {
            Some(Roots::Pem(pem)) => String::from_utf8(pem).unwrap(),
            _ => panic!("expected a list of certificates"),
        }
    }

    #[test]
    fn named_places_replace_the_system_and_no_certificate_repeats() {
        let directory = std::env::temp_dir().join(format!("kiss-net-roots-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let one = format!("{BEGIN}\nAAAA\n{END}");
        let two = format!("{BEGIN}\nBBBB\n{END}");
        let file = directory.join("one.pem");
        std::fs::write(&file, format!("notes\n{one}\n{one}")).unwrap();
        std::fs::write(directory.join("both.pem"), format!("{one}\n{two}")).unwrap();
        let named = |path: &Path| Some(path.as_os_str().to_owned());
        assert!(matches!(read(named(&file), None), Some(Roots::File(_))));
        let both = pem(read(named(&file), named(&directory)));
        assert_eq!(
            (both.matches("AAAA").count(), both.matches("BBBB").count()),
            (1, 1)
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn mozilla_serves_only_when_there_is_nothing_else() {
        let empty = Some(OsString::from("/nonexistent/kiss"));
        assert!(pem(read(empty.clone(), empty)).matches(BEGIN).count() > 100);
    }
}
