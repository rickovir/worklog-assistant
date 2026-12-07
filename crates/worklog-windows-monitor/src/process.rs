//! Platform-independent helpers for process identity.

use std::path::Path;

/// File name of an executable path (`C:\Apps\Code.exe` → `Code.exe`).
#[must_use]
pub fn process_name_from_path(path: &Path) -> Option<String> {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn name_is_the_file_name_of_the_path() {
        let path = PathBuf::from(r"C:\Program Files\Microsoft VS Code\Code.exe");
        assert_eq!(process_name_from_path(&path).as_deref(), Some("Code.exe"));
    }

    #[test]
    fn empty_path_has_no_name() {
        assert_eq!(process_name_from_path(Path::new("")), None);
    }
}
