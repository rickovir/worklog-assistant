//! The GitHub and GitLab connectors cannot write (ADR-0009, ADR-0022): their sources never
//! mention the writing client, and they have no HTTP library of their own.
#![expect(clippy::unwrap_used, reason = "tests fail loudly")]

use std::fs;
use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn github_and_gitlab_never_use_the_writing_client() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    for name in ["worklog-github", "worklog-gitlab"] {
        let mut files = Vec::new();
        rust_files(&crates.join(name).join("src"), &mut files);
        assert!(files.len() > 3, "{name}: {files:?}");
        for file in files {
            let text = fs::read_to_string(&file).unwrap();
            for forbidden in ["WriteClient", "post_json"] {
                assert!(
                    !text.contains(forbidden),
                    "{} mentions {forbidden}",
                    file.display()
                );
            }
        }
        let manifest = fs::read_to_string(crates.join(name).join("Cargo.toml")).unwrap();
        for library in ["ureq", "reqwest", "hyper", "curl"] {
            assert!(!manifest.contains(library), "{name} depends on {library}");
        }
    }
}
