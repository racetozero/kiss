//! Per-path async mutex so concurrent edit/write calls against the same
//! file serialize instead of interleaving.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tokio::sync::Mutex as AsyncMutex;

type Registry = Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>;

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Default::default)
}

/// The file a path names, so one file gets one lock: its real path through
/// symlinks, and on Windows in one casing, because `a.txt` and `A.txt` are
/// the same file. A file that does not exist yet has no real path, so its
/// key is its folder's real path and its name, the same key it has once it
/// exists.
fn lock_key(path: &Path) -> PathBuf {
    let key = std::fs::canonicalize(path)
        .or_else(|error| match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => {
                std::fs::canonicalize(parent).map(|parent| parent.join(name))
            }
            _ => Err(error),
        })
        .unwrap_or_else(|_| path.to_path_buf());
    if cfg!(windows) {
        // canonicalize returns a verbatim path (`\\?\C:\...`), which a file
        // that does not exist yet lacks.
        let key = key.to_string_lossy().to_lowercase();
        let key = match key.strip_prefix(r"\\?\unc\") {
            Some(share) => format!(r"\\{share}"),
            None => key.strip_prefix(r"\\?\").unwrap_or(&key).to_string(),
        };
        PathBuf::from(key)
    } else {
        key
    }
}

/// Acquire the mutation lock for `path`. The guard releases on drop.
pub async fn lock_path(path: &Path) -> tokio::sync::OwnedMutexGuard<()> {
    let key = lock_key(path);
    let lock = {
        let mut map = registry().lock().expect("mutation registry poisoned");
        map.retain(|_, lock| Arc::strong_count(lock) > 1);
        map.entry(key).or_default().clone()
    };
    lock.lock_owned().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_symlink_and_its_target_share_one_lock() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let missing = dir.path().join("new.txt");
        // macOS puts the temporary folder behind a symlink (/var to
        // /private/var), and Windows CI behind a short name (RUNNER~1).
        let before = lock_key(&missing);
        std::fs::write(&missing, "x").unwrap();
        assert_eq!(lock_key(&missing), before);
        #[cfg(unix)]
        {
            let link = dir.path().join("link.txt");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            assert_eq!(lock_key(&link), lock_key(&file));
        }
        #[cfg(windows)]
        assert_eq!(lock_key(&dir.path().join("NEW.TXT")), lock_key(&missing));
    }
}
