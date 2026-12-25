//! The walk of the search tools: the files that `ignore::WalkBuilder` finds with hidden files skipped
//! and git's ignore rules on, also outside a repository.
//!
//! The walk gives the files in order, some at a time. It reads the next few directories ahead, on
//! several threads, so whoever has enough files stops early, and the tree is never in memory as a
//! whole.

use crate::glob::Glob;
use crate::names::Names;
use crate::rules::{GlobalRules, Rules, Verdict, read_small, without_line_end};
use crate::team::Team;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How many threads read directories. In the kernel of macOS they wait for each other, so a fourth
/// costs processor time and saves nothing.
const WALKERS: usize = if cfg!(target_os = "macos") { 3 } else { 4 };
/// How many directories the first and later steps read. A walk that ends early has read few in vain.
const FIRST_AHEAD: usize = 8;
const LAST_AHEAD: usize = 128;

/// The three ignore files of one directory.
#[derive(Default)]
struct DirectoryRules {
    ignore: Rules,
    gitignore: Rules,
    exclude: Rules,
}

impl DirectoryRules {
    fn is_empty(&self) -> bool {
        self.ignore.is_empty() && self.gitignore.is_empty() && self.exclude.is_empty()
    }
}

/// A directory with rules, which hold for everything below it.
struct Scope {
    rules: DirectoryRules,
    outer: Option<Arc<Scope>>,
    /// How many bytes of a path lie before the part relative to this directory.
    cut: usize,
    /// Whether the directory is above the root of the walk. Its `cut` then counts in the resolved
    /// path of the root.
    is_above: bool,
}

/// A directory to read.
struct Pending {
    path: Arc<Path>,
    scope: Option<Arc<Scope>>,
}

/// Files of one directory that follow each other.
struct Run {
    directory: Arc<Path>,
    names: Names,
}

/// A directory, or the files between two of them.
enum Part {
    Directory(Arc<Path>),
    Files(Names),
}

enum Step {
    Directory(Pending),
    Files(Run),
}

/// What a directory holds after the rules, in the order of the walk.
#[derive(Default)]
struct Listing {
    parts: Vec<Part>,
    rules: Option<DirectoryRules>,
}

/// Which files to keep, by a glob on the path below the root or, for grep, on the full path too.
pub struct FileFilter {
    pub glob: Glob,
    pub or_full_path: bool,
}

impl FileFilter {
    /// The part of `path` below the root starts at `root_len`.
    fn keeps(&self, path: &[u8], root_len: usize) -> bool {
        self.glob.is_match(&path[root_len..]) || (self.or_full_path && self.glob.is_match(path))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// By path, component by component.
    Path,
    /// As the file system lists them.
    FileSystem,
}

/// What every directory needs.
struct Plan {
    global: GlobalRules,
    filter: Option<FileFilter>,
    order: Order,
    root_len: usize,
    /// The resolved path of the root, with a `/`.
    above: Vec<u8>,
}

/// A walk that is under way.
pub struct Walk {
    readers: Team<Pending, Listing>,
    /// What is left, the next one last.
    left: Vec<Step>,
    ahead: usize,
}

/// The bytes of a path with `/` between the components, and with one at the end.
pub(crate) fn slashed(path: &Path) -> Vec<u8> {
    let mut bytes = path.as_os_str().as_encoded_bytes().to_vec();
    if cfg!(windows) {
        for byte in &mut bytes {
            if *byte == b'\\' {
                *byte = b'/';
            }
        }
    }
    if !bytes.is_empty() && !bytes.ends_with(b"/") {
        bytes.push(b'/');
    }
    bytes
}

impl Walk {
    /// Starts a walk of `root`, a directory or a single file.
    pub fn new(root: &Path, filter: Option<FileFilter>, order: Order, global: GlobalRules) -> Self {
        let mut left = Vec::new();
        let mut plan = Plan {
            global,
            filter,
            order,
            root_len: 0,
            above: Vec::new(),
        };
        match root.metadata() {
            Ok(about) if about.is_dir() => {
                let resolved = root.canonicalize().unwrap_or_default();
                plan.root_len = slashed(root).len();
                plan.above = slashed(&resolved);
                left.push(Step::Directory(Pending {
                    path: root.into(),
                    scope: scopes_above(&resolved),
                }));
            }
            Ok(about) if about.is_file() => {
                let bytes = root.as_os_str().as_encoded_bytes();
                let is_wanted = |filter: &FileFilter| filter.keeps(bytes, bytes.len());
                if plan.filter.as_ref().is_none_or(is_wanted) {
                    let mut names = Names::default();
                    names.push(OsStr::new(""));
                    left.push(Step::Files(Run {
                        directory: root.into(),
                        names,
                    }));
                }
            }
            _ => {}
        }
        let plan = Arc::new(plan);
        let start = move || {
            let plan = plan.clone();
            move |pending: &Pending| plan.read(pending)
        };
        Self {
            readers: Team::new(WALKERS, start),
            left,
            ahead: FIRST_AHEAD,
        }
    }

    /// Whether no files are left.
    pub fn is_done(&self) -> bool {
        self.left.is_empty()
    }

    /// The next files: at least `wanted`, or all that are left. `is_cancelled` ends the walk.
    pub fn next_files(&mut self, wanted: usize, is_cancelled: impl Fn() -> bool) -> Files {
        let mut files = Files::default();
        while files.len() < wanted && !is_cancelled() {
            match self.left.pop() {
                None => break,
                Some(Step::Files(run)) => files.add(run),
                Some(directory) => {
                    self.left.push(directory);
                    self.read_ahead();
                }
            }
        }
        files
    }

    /// Reads the directories that come next and puts what they hold in their place.
    fn read_ahead(&mut self) {
        let mut directories = Vec::new();
        // The steps up to the last of these directories, which stand here as `None`.
        let mut passed = Vec::new();
        while directories.len() < self.ahead
            && let Some(step) = self.left.pop()
        {
            passed.push(match step {
                Step::Directory(pending) => {
                    directories.push(pending);
                    None
                }
                files => Some(files),
            });
        }
        self.ahead = (self.ahead * 2).min(LAST_AHEAD);
        let (mut directories, mut listings) = self.readers.run(directories);
        while let Some(step) = passed.pop() {
            match step {
                Some(files) => self.left.push(files),
                None => {
                    let listing = listings.pop().expect("one listing for each directory");
                    let pending = directories.pop().expect("one directory for each listing");
                    self.push_listing(pending, listing);
                }
            }
        }
    }

    fn push_listing(&mut self, pending: Pending, listing: Listing) {
        let Pending { path, mut scope } = pending;
        if let Some(rules) = listing.rules {
            scope = Some(Arc::new(Scope {
                rules,
                outer: scope,
                cut: slashed(&path).len(),
                is_above: false,
            }));
        }
        self.left
            .extend(listing.parts.into_iter().rev().map(|part| match part {
                Part::Directory(path) => Step::Directory(Pending {
                    path,
                    scope: scope.clone(),
                }),
                Part::Files(names) => Step::Files(Run {
                    directory: path.clone(),
                    names,
                }),
            }));
    }
}

impl Plan {
    /// Reads one directory.
    fn read(&self, pending: &Pending) -> Listing {
        let Ok(directory) = std::fs::read_dir(&pending.path) else {
            return Listing::default();
        };
        let mut entries: Vec<(OsString, bool)> = directory
            .flatten()
            .filter_map(|entry| {
                let kind = entry.file_type().ok()?;
                (kind.is_dir() || kind.is_file()).then(|| (entry.file_name(), kind.is_dir()))
            })
            .collect();
        let mut has = [false; 3];
        for (name, _) in &entries {
            match name.as_encoded_bytes() {
                b".ignore" => has[0] = true,
                b".gitignore" => has[1] = true,
                b".git" => has[2] = true,
                _ => {}
            }
        }
        let rules = DirectoryRules {
            ignore: read_if(has[0], &pending.path, ".ignore"),
            gitignore: read_if(has[1], &pending.path, ".gitignore"),
            exclude: if has[2] {
                read_exclude(&pending.path)
            } else {
                Rules::default()
            },
        };
        // One buffer holds the path of each entry in turn, and one its path in the resolved root.
        let mut path = slashed(&pending.path);
        let mut resolved = self.above.clone();
        resolved.extend_from_slice(&path[self.root_len..]);
        let (base, resolved_base) = (path.len(), resolved.len());
        entries.retain(|(name, is_directory)| {
            let name = name.as_encoded_bytes();
            path.truncate(base);
            path.extend_from_slice(name);
            resolved.truncate(resolved_base);
            resolved.extend_from_slice(name);
            let scope = pending.scope.as_deref();
            let verdict = match verdict(&path, base, &resolved, &rules, scope, *is_directory) {
                Verdict::None => self.global.verdict(&path, *is_directory),
                known => known,
            };
            let is_hidden = name.starts_with(b".");
            verdict != Verdict::Ignore
                && (verdict == Verdict::Keep || !is_hidden)
                && (*is_directory
                    || self
                        .filter
                        .as_ref()
                        .is_none_or(|filter| filter.keeps(&path, self.root_len)))
        });
        // Paths compare by component, so sorting the names of each directory is enough.
        if self.order == Order::Path {
            entries.sort_unstable();
        }
        let mut parts = Vec::new();
        for (name, is_directory) in entries {
            if is_directory {
                parts.push(Part::Directory(pending.path.join(name).into()));
            } else if let Some(Part::Files(names)) = parts.last_mut() {
                names.push(&name);
            } else {
                let mut names = Names::default();
                names.push(&name);
                parts.push(Part::Files(names));
            }
        }
        Listing {
            parts,
            rules: (!rules.is_empty()).then_some(rules),
        }
    }
}

/// The verdict of the ignore files from the entry's own directory outward. Any `.ignore` file wins
/// over any `.gitignore`, and that wins over `.git/info/exclude`. Within one kind, the nearest file
/// that has an opinion wins.
fn verdict(
    path: &[u8],
    name_at: usize,
    resolved: &[u8],
    own: &DirectoryRules,
    mut scope: Option<&Scope>,
    is_directory: bool,
) -> Verdict {
    let name = &path[name_at..];
    let first = own.ignore.verdict(name, 0, is_directory);
    if first != Verdict::None {
        return first;
    }
    let mut by_git = own.gitignore.verdict(name, 0, is_directory);
    let mut by_exclude = own.exclude.verdict(name, 0, is_directory);
    while let Some(outer) = scope {
        let path = &if outer.is_above { resolved } else { path }[outer.cut..];
        let name_at = path.len() - name.len();
        let first = outer.rules.ignore.verdict(path, name_at, is_directory);
        if first != Verdict::None {
            return first;
        }
        if by_git == Verdict::None {
            by_git = outer.rules.gitignore.verdict(path, name_at, is_directory);
        }
        if by_exclude == Verdict::None {
            by_exclude = outer.rules.exclude.verdict(path, name_at, is_directory);
        }
        scope = outer.outer.as_deref();
    }
    if by_git == Verdict::None {
        by_exclude
    } else {
        by_git
    }
}

/// The rules of every directory above `root`, a resolved path, as the innermost scope.
fn scopes_above(root: &Path) -> Option<Arc<Scope>> {
    let mut above: Vec<&Path> = root.ancestors().skip(1).collect();
    above.reverse();
    above.into_iter().fold(None, |outer, directory| {
        let rules = DirectoryRules {
            ignore: Rules::read(&directory.join(".ignore")),
            gitignore: Rules::read(&directory.join(".gitignore")),
            exclude: read_exclude(directory),
        };
        if rules.is_empty() {
            return outer;
        }
        Some(Arc::new(Scope {
            rules,
            outer,
            cut: slashed(directory).len(),
            is_above: true,
        }))
    })
}

fn read_if(exists: bool, directory: &Path, name: &str) -> Rules {
    if exists {
        Rules::read(&directory.join(name))
    } else {
        Rules::default()
    }
}

/// `.git/info/exclude`. In a linked worktree, `.git` is a file that names the real directory.
pub(crate) fn read_exclude(directory: &Path) -> Rules {
    let git = directory.join(".git");
    let Some(pointer) = read_small(&git) else {
        return Rules::read(&git.join("info/exclude"));
    };
    let real = || {
        let git = PathBuf::from(first_line(&pointer)?.strip_prefix("gitdir: ")?);
        let common = read_small(&git.join("commondir"))?;
        let common = first_line(&common)?;
        Some(if common.starts_with('.') {
            git.join(common)
        } else {
            common.into()
        })
    };
    real().map_or_else(Rules::default, |real| {
        Rules::read(&real.join("info/exclude"))
    })
}

/// The first line of a file, or `None` when the file is empty or the line is not UTF-8.
fn first_line(text: &[u8]) -> Option<&str> {
    let line = text.split_inclusive(|byte| *byte == b'\n').next()?;
    std::str::from_utf8(without_line_end(line)).ok()
}

/// Files that a walk found, in its order.
#[derive(Default)]
pub struct Files {
    runs: Vec<Run>,
    /// For each file, its run and its place there.
    places: Vec<(u32, u32)>,
}

impl Files {
    pub fn len(&self) -> usize {
        self.places.len()
    }

    pub fn is_empty(&self) -> bool {
        self.places.is_empty()
    }

    fn add(&mut self, run: Run) {
        let at = self.runs.len() as u32;
        self.places
            .extend((0..run.names.len() as u32).map(|name| (at, name)));
        self.runs.push(run);
    }

    /// The full path of file number `at`.
    pub fn path(&self, at: usize) -> PathBuf {
        let (run, name) = self.places[at];
        let run = &self.runs[run as usize];
        let name = run.names.get(name as usize);
        if name.is_empty() {
            run.directory.to_path_buf()
        } else {
            run.directory.join(name)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glob::GlobOptions;

    /// Makes the files in a new directory and gives the paths that a walk finds there.
    fn found(files: &[(&str, &str)], order: Order, glob: Option<&str>) -> Vec<String> {
        let root = tempfile::tempdir().unwrap();
        for (path, text) in files {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let filter = glob.map(|glob| FileFilter {
            glob: Glob::new(glob, GlobOptions::default()).unwrap(),
            or_full_path: false,
        });
        let mut walk = Walk::new(root.path(), filter, order, GlobalRules::default());
        let mut all = Vec::new();
        loop {
            let files = walk.next_files(3, || false);
            if files.is_empty() {
                return all;
            }
            all.extend((0..files.len()).map(|at| {
                let path = files.path(at);
                path.strip_prefix(root.path())
                    .unwrap()
                    .display()
                    .to_string()
            }));
        }
    }

    #[test]
    fn the_nearest_rule_of_the_strongest_kind_of_file_wins() {
        let files = [
            (".gitignore", "*.log\n!keep.log\n/only-top\nbuild/\n"),
            ("a.log", ""),
            ("keep.log", ""),
            ("only-top", ""),
            ("deep/only-top", ""),
            ("deep/build/x", ""),
            ("deep/.gitignore", "keep.log\n!a.log\n"),
            ("deep/a.log", ""),
            ("deep/keep.log", ""),
            ("deep/.ignore", "!b.log\n"),
            ("deep/b.log", ""),
            (".hidden", ""),
            ("deep/.env", ""),
            ("deep/sub/.gitignore", "!.env\n"),
            ("deep/sub/.env", ""),
        ];
        assert_eq!(
            found(&files, Order::Path, None),
            [
                "deep/a.log",
                "deep/b.log",
                "deep/only-top",
                "deep/sub/.env",
                "keep.log"
            ]
        );
    }

    #[test]
    fn the_walk_keeps_path_order_over_more_directories_than_it_reads_at_once() {
        let mut files = Vec::new();
        for at in 1000..1000 + 2 * LAST_AHEAD {
            for name in ["/a.rs", "/b/c.rs", "/d.rs", ".rs"] {
                files.push(format!("d{at}{name}"));
            }
        }
        let made: Vec<(&str, &str)> = files.iter().map(|path| (path.as_str(), "")).collect();
        let walked = found(&made, Order::Path, None);
        let mut in_disk_order = found(&made, Order::FileSystem, Some("**/a.rs"));
        in_disk_order.sort_unstable();
        assert_eq!(in_disk_order.len(), 2 * LAST_AHEAD);
        assert!(in_disk_order.iter().all(|path| path.ends_with("/a.rs")));
        files.sort_unstable_by(|a, b| Path::new(a).cmp(Path::new(b)));
        assert!(walked == files);
    }

    #[test]
    fn a_linked_worktree_uses_the_exclude_file_of_its_repository() {
        let root = tempfile::tempdir().unwrap();
        let at = |path: &str| root.path().join(path);
        for directory in ["repo/.git/info", "repo/.git/worktrees/w", "tree"] {
            std::fs::create_dir_all(at(directory)).unwrap();
        }
        std::fs::write(at("repo/.git/info/exclude"), "secret\n").unwrap();
        std::fs::write(at("repo/.git/worktrees/w/commondir"), "../..\n").unwrap();
        let pointer = format!("gitdir: {}\n", at("repo/.git/worktrees/w").display());
        std::fs::write(at("tree/.git"), pointer).unwrap();
        std::fs::write(at("tree/secret"), "").unwrap();
        std::fs::write(at("tree/open"), "").unwrap();
        let mut walk = Walk::new(&at("tree"), None, Order::Path, GlobalRules::default());
        let files = walk.next_files(10, || false);
        assert_eq!((files.len(), files.path(0)), (1, at("tree/open")));
    }

    #[test]
    fn a_single_file_and_a_cancelled_walk() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("one");
        std::fs::write(&file, "").unwrap();
        let mut walk = Walk::new(&file, None, Order::Path, GlobalRules::default());
        assert_eq!(walk.next_files(1, || false).path(0), file);
        let mut walk = Walk::new(root.path(), None, Order::Path, GlobalRules::default());
        assert!(walk.next_files(1, || true).is_empty());
    }
}
