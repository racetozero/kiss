//! The walk behind the file menu of the editor: what `ignore::WalkBuilder` finds with hidden files
//! shown and git's ignore rules on, but without `.git` entries.
//!
//! It differs from [`Walk`](crate::Walk): the rules of git hold only in a repository and end at the
//! innermost one, and one thread gives the entries as the file system lists them.

use crate::rules::{GlobalRules, Rules, Verdict};
use crate::walk::{read_exclude, slashed};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Ignore,
    Gitignore,
    Exclude,
}

/// The rules of one file.
struct Layer {
    rules: Rules,
    source: Source,
    /// How many bytes of a path lie before the part relative to the directory of the file.
    cut: usize,
    /// How many directories are above that of the file.
    level: usize,
}

#[derive(Default)]
struct Scope {
    layers: Vec<Layer>,
    /// The level of the innermost directory with a repository.
    repository: Option<usize>,
}

impl Scope {
    /// Adds the rules that hold in `directory`. `has` says which of `.ignore`, `.gitignore`, `.git`
    /// and `.jj` to look for.
    fn enter(&mut self, directory: &Path, cut: usize, level: usize, has: [bool; 4]) {
        let mut add = |rules: Rules, source| {
            if !rules.is_empty() {
                self.layers.push(Layer {
                    rules,
                    source,
                    cut,
                    level,
                });
            }
        };
        if has[0] {
            add(Rules::read(&directory.join(".ignore")), Source::Ignore);
        }
        if has[1] {
            add(
                Rules::read(&directory.join(".gitignore")),
                Source::Gitignore,
            );
        }
        if has[2] && directory.join(".git").exists() {
            add(read_exclude(directory), Source::Exclude);
            self.repository = Some(level);
        } else if has[3] && directory.join(".jj").exists() {
            self.repository = Some(level);
        }
    }

    /// `path` is the entry in the resolved root, and `given` the same as the caller spells the root.
    fn drops(
        &self,
        global: &GlobalRules,
        path: &[u8],
        given: &[u8],
        name_len: usize,
        is_directory: bool,
    ) -> bool {
        for source in [Source::Ignore, Source::Gitignore, Source::Exclude] {
            let first_level = match (source, self.repository) {
                (Source::Ignore, _) => 0,
                (_, Some(level)) => level,
                (_, None) => return false,
            };
            let verdict = self
                .layers
                .iter()
                .rev()
                .take_while(|layer| layer.level >= first_level)
                .filter(|layer| layer.source == source)
                .map(|layer| {
                    let path = &path[layer.cut..];
                    layer
                        .rules
                        .verdict(path, path.len() - name_len, is_directory)
                })
                .find(|verdict| *verdict != Verdict::None);
            if let Some(verdict) = verdict {
                return verdict == Verdict::Ignore;
            }
        }
        self.repository.is_some() && global.verdict(given, is_directory) == Verdict::Ignore
    }
}

/// A directory that is being listed.
struct Frame {
    directory: PathBuf,
    left: std::vec::IntoIter<(OsString, bool)>,
    /// How long the path of the directory is, with a `/`.
    path_len: usize,
    /// What the scope goes back to when the directory ends.
    layers: usize,
    repository: Option<usize>,
}

/// Lists a directory. One that cannot be read has no entries.
fn open(directory: PathBuf, path_len: usize, level: usize, scope: &mut Scope) -> Frame {
    let (layers, repository) = (scope.layers.len(), scope.repository);
    let mut entries = Vec::new();
    let mut has = [false; 4];
    for entry in std::fs::read_dir(&directory)
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        match name.as_encoded_bytes() {
            b".ignore" => has[0] = true,
            b".gitignore" => has[1] = true,
            b".git" => has[2] = true,
            b".jj" => has[3] = true,
            _ => {}
        }
        entries.push((name, entry.file_type().is_ok_and(|kind| kind.is_dir())));
    }
    scope.enter(&directory, path_len, level, has);
    Frame {
        directory,
        left: entries.into_iter(),
        path_len,
        layers,
        repository,
    }
}

/// Calls `visit` with the path below `root` of every entry and whether it is a directory, until
/// `visit` answers false. A directory comes before what it holds. Links are not followed, except for
/// `root` itself.
pub fn list_everything(
    root: &Path,
    global: &GlobalRules,
    mut visit: impl FnMut(&[u8], bool) -> bool,
) {
    let Ok(resolved) = root.canonicalize() else {
        return;
    };
    let mut scope = Scope::default();
    let mut above: Vec<&Path> = resolved.ancestors().skip(1).collect();
    above.reverse();
    for (level, directory) in above.iter().enumerate() {
        scope.enter(directory, slashed(directory).len(), level, [true; 4]);
    }
    let mut path = slashed(&resolved);
    let mut given = slashed(root);
    let (root_len, given_len) = (path.len(), given.len());
    let mut frames = vec![open(root.into(), root_len, above.len(), &mut scope)];
    while let Some(frame) = frames.last_mut() {
        path.truncate(frame.path_len);
        given.truncate(given_len + frame.path_len - root_len);
        let Some((name, is_directory)) = frame.left.next() else {
            scope.layers.truncate(frame.layers);
            scope.repository = frame.repository;
            frames.pop();
            continue;
        };
        let bytes = name.as_encoded_bytes();
        path.extend_from_slice(bytes);
        given.extend_from_slice(bytes);
        if bytes == b".git" || scope.drops(global, &path, &given, bytes.len(), is_directory) {
            continue;
        }
        if !visit(&path[root_len..], is_directory) {
            return;
        }
        if is_directory {
            path.push(b'/');
            given.push(b'/');
            let directory = frame.directory.join(name);
            let level = above.len() + frames.len();
            frames.push(open(directory, path.len(), level, &mut scope));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_of_git_hold_only_in_the_innermost_repository() {
        let top = tempfile::tempdir().unwrap();
        for (name, text) in [
            (".gitignore", "inner.txt\n"),
            (".ignore", "never.txt\n"),
            ("outside/plain.txt", ""),
            ("outside/inner.txt", ""),
            ("repository/.git/info/exclude", "secret.txt\n"),
            ("repository/.gitignore", "*.log\n!keep.log\n"),
            ("repository/inner.txt", ""),
            ("repository/never.txt", ""),
            ("repository/secret.txt", ""),
            ("repository/a.log", ""),
            ("repository/keep.log", ""),
            ("repository/.hidden", ""),
        ] {
            let file = top.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let mut found = Vec::new();
        list_everything(top.path(), &GlobalRules::default(), |path, _| {
            found.push(String::from_utf8(path.to_vec()).unwrap());
            true
        });
        found.sort_unstable();
        assert_eq!(
            found,
            [
                ".gitignore",
                ".ignore",
                "outside",
                "outside/inner.txt",
                "outside/plain.txt",
                "repository",
                "repository/.gitignore",
                "repository/.hidden",
                "repository/inner.txt",
                "repository/keep.log",
            ]
        );
    }
}
