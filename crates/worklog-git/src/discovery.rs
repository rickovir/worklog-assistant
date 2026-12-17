//! Finding repository folders under the scan roots (ADR-0013). File system only; Git is
//! not run here.
//!
//! - The walk is bounded by depth and by the number of folders visited.
//! - Folders named in [`ScanOptions::excluded_names`] are skipped.
//! - Symbolic links and junctions are never followed (a configured root itself is
//!   scanned even if it is one, because you chose it).
//! - A folder with a `.git` directory or `.git` file is a candidate; the walk continues
//!   inside it to find nested repositories and submodules, but never enters `.git`.

use std::fs;
use std::path::{Path, PathBuf};

/// Folder names never entered: dependency, build and environment folders.
pub const DEFAULT_EXCLUDED_NAMES: &[&str] = &[
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "venv",
    "__pycache__",
    ".gradle",
    ".next",
    ".cache",
    "AppData",
    "$Recycle.Bin",
];

/// Bounds of a scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanOptions {
    /// Levels below a root that are entered (the root is level 0).
    pub max_depth: usize,
    /// Folders visited across all roots before the scan stops.
    pub max_folders: usize,
    /// Folder names skipped, compared case-insensitively.
    pub excluded_names: Vec<String>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            max_depth: 4,
            max_folders: 50_000,
            excluded_names: DEFAULT_EXCLUDED_NAMES
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
        }
    }
}

/// What a scan found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// Folders containing a `.git` directory or file, in walk order, without duplicates.
    pub candidates: Vec<PathBuf>,
    /// Symbolic links and junctions that were not followed.
    pub links_skipped: usize,
    /// Roots that do not exist or are not folders.
    pub missing_roots: Vec<PathBuf>,
    /// The folder limit was reached; some folders were not scanned.
    pub truncated: bool,
}

/// Scans `roots` for repository folders.
#[must_use]
pub fn scan(roots: &[PathBuf], options: &ScanOptions) -> ScanReport {
    let mut report = ScanReport::default();
    let mut visited = 0_usize;
    for root in roots {
        if !root.is_dir() {
            report.missing_roots.push(root.clone());
            continue;
        }
        let mut stack = vec![(root.clone(), 0_usize)];
        while let Some((dir, depth)) = stack.pop() {
            if visited >= options.max_folders {
                report.truncated = true;
                return report;
            }
            visited += 1;
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            let mut children = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name();
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if name == ".git" {
                    // A `.git` link is not followed either.
                    if (kind.is_dir() || kind.is_file())
                        && !kind.is_symlink()
                        && !report.candidates.contains(&dir)
                    {
                        report.candidates.push(dir.clone());
                    }
                    continue;
                }
                if kind.is_symlink() {
                    // On Windows this covers symbolic links and junctions (mount points).
                    report.links_skipped += 1;
                    continue;
                }
                if !kind.is_dir() || depth >= options.max_depth {
                    continue;
                }
                let excluded = options
                    .excluded_names
                    .iter()
                    .any(|excluded| name.eq_ignore_ascii_case(excluded.as_str()));
                if !excluded {
                    children.push(entry.path());
                }
            }
            children.sort();
            // Reverse so the stack visits children in name order.
            stack.extend(children.into_iter().rev().map(|child| (child, depth + 1)));
        }
    }
    report
}

/// Whether `path` itself holds a `.git` directory or file (not a link).
#[must_use]
pub fn has_git_entry(path: &Path) -> bool {
    fs::symlink_metadata(path.join(".git"))
        .is_ok_and(|meta| !meta.file_type().is_symlink() && (meta.is_dir() || meta.is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mkdirs(base: &Path, paths: &[&str]) {
        for path in paths {
            fs::create_dir_all(base.join(path)).unwrap();
        }
    }

    #[test]
    fn finds_git_dirs_and_files_and_skips_excluded_folders() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        mkdirs(
            base,
            &[
                "a/.git",
                "a/sub/module",
                "b/deeper",
                "node_modules/pkg/.git",
                "Target/x/.git",
                "c/.venv/lib/.git",
            ],
        );
        fs::write(
            base.join("a/sub/module/.git"),
            "gitdir: ../../.git/modules/m",
        )
        .unwrap();
        fs::write(base.join("b/deeper/.git"), "gitdir: elsewhere").unwrap();
        let report = scan(&[base.to_path_buf()], &ScanOptions::default());
        let found: Vec<_> = report
            .candidates
            .iter()
            .map(|p| {
                p.strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        assert_eq!(found, ["a", "a/sub/module", "b/deeper"]);
        assert!(!report.truncated);
    }

    #[test]
    fn depth_and_folder_limits_bound_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        mkdirs(dir.path(), &["1/2/3/4/5/.git", "1/2/.git"]);
        let options = ScanOptions {
            max_depth: 3,
            ..ScanOptions::default()
        };
        let report = scan(&[dir.path().to_path_buf()], &options);
        assert_eq!(report.candidates, [dir.path().join("1/2")]);

        let tiny = ScanOptions {
            max_folders: 2,
            ..ScanOptions::default()
        };
        assert!(scan(&[dir.path().to_path_buf()], &tiny).truncated);
    }

    #[test]
    fn missing_roots_are_reported() {
        let dir = tempfile::tempdir().unwrap();
        let gone = dir.path().join("gone");
        let report = scan(std::slice::from_ref(&gone), &ScanOptions::default());
        assert_eq!(report.missing_roots, [gone]);
    }

    #[cfg(windows)]
    #[test]
    fn junctions_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        mkdirs(outside.path(), &["repo/.git"]);
        mkdirs(dir.path(), &["inside"]);
        let link = dir.path().join("inside/link");
        // `mklink /J` needs no privileges, unlike symbolic links.
        use std::os::windows::process::CommandExt as _;
        let status = std::process::Command::new("cmd")
            .raw_arg(format!(
                "/C mklink /J \"{}\" \"{}\"",
                link.display(),
                outside.path().display()
            ))
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "junction created");
        assert!(link.join("repo/.git").is_dir(), "junction works");
        let report = scan(&[dir.path().to_path_buf()], &ScanOptions::default());
        assert!(report.candidates.is_empty(), "{:?}", report.candidates);
        assert_eq!(report.links_skipped, 1);
    }
}
