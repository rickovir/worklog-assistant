//! Command-line flags, what the server exposes, and where the database is (proposal §3,
//! §6 and §13).
//!
//! The flags live in the client configuration you write (decision D). They are parsed
//! with `std` only; there is no configuration file and no app setting.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

use thiserror::Error;

/// The **installed** app's identifier: its data folder under `%APPDATA%`. The development
/// app has a folder of its own (ADR-0024); the server reads that only with `--db`, also when
/// the server itself is a debug build, so that Claude never gets test data by accident.
pub const APP_IDENTIFIER: &str = "com.worklogassistant.desktop";
/// The database file in that folder.
pub const DATABASE_FILE: &str = "worklog.db";

/// What the server lets Claude see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exposure {
    /// Window titles **as the app's title setting allows them** (decision B), the same as
    /// the JSON export. `false` (`--exclude-window-titles`) hides every title for MCP
    /// only. `true` never shows a title the app would not export.
    pub window_titles: bool,
    /// Your notes on approved entries (decision C); `--exclude-notes` turns them off.
    pub notes: bool,
    /// Your development activity, schema 1.2 (Stage 12 decision G). Off unless
    /// `--include-development-activity`; while off no event is read.
    pub development_activity: bool,
}

impl Default for Exposure {
    fn default() -> Self {
        Self {
            window_titles: true,
            notes: true,
            development_activity: false,
        }
    }
}

/// How the server was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The database, fixed at start. Tools take no path.
    pub db_path: PathBuf,
    /// What is exposed.
    pub exposure: Exposure,
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Serve over stdio with this configuration.
    Serve(Config),
    /// Print the version and exit.
    Version,
}

/// A command line that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ConfigError {
    /// A flag this server does not know.
    #[error(
        "unknown argument {0:?}; expected --db <path>, --exclude-window-titles, --exclude-notes, --include-development-activity or --version"
    )]
    UnknownArgument(String),
    /// `--db` without a path.
    #[error("--db needs a path to the Worklog Assistant database")]
    MissingDbPath,
    /// A flag given twice.
    #[error("{0} was given more than once")]
    Repeated(&'static str),
    /// No `--db` and no `APPDATA` to find the app's folder.
    #[error("cannot find the Worklog Assistant database: APPDATA is not set; pass --db <path>")]
    NoDatabasePath,
}

/// The app's database under `appdata` (the `APPDATA` environment variable, the folder
/// Tauri resolves for the app identifier): `%APPDATA%\com.worklogassistant.desktop\worklog.db`.
#[must_use]
pub fn default_db_path(appdata: Option<&OsStr>) -> Option<PathBuf> {
    let appdata = appdata.filter(|dir| !dir.is_empty())?;
    Some(
        PathBuf::from(appdata)
            .join(APP_IDENTIFIER)
            .join(DATABASE_FILE),
    )
}

/// Parses the arguments after the program name. `appdata` is the value of the `APPDATA`
/// environment variable, used only when `--db` is not given. The file is not opened or
/// checked here: a missing database is reported by every tool, not at start.
///
/// # Errors
/// [`ConfigError`] for an unknown or repeated flag, `--db` without a path, or no way to
/// find the database.
pub fn parse_args<I>(args: I, appdata: Option<&OsStr>) -> Result<Command, ConfigError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut db: Option<PathBuf> = None;
    let mut exclude_titles = false;
    let mut exclude_notes = false;
    let mut include_activity = false;
    let mut version = false;

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let flag = arg.to_string_lossy();
        let set = |seen: &mut bool, name: &'static str| {
            if std::mem::replace(seen, true) {
                Err(ConfigError::Repeated(name))
            } else {
                Ok(())
            }
        };
        match flag.as_ref() {
            "--db" => {
                let path = args
                    .next()
                    .filter(|p| !p.is_empty())
                    .ok_or(ConfigError::MissingDbPath)?;
                if db.replace(PathBuf::from(path)).is_some() {
                    return Err(ConfigError::Repeated("--db"));
                }
            }
            "--exclude-window-titles" => set(&mut exclude_titles, "--exclude-window-titles")?,
            "--exclude-notes" => set(&mut exclude_notes, "--exclude-notes")?,
            "--include-development-activity" => {
                set(&mut include_activity, "--include-development-activity")?;
            }
            "--version" | "-V" => version = true,
            other => {
                if let Some(path) = other.strip_prefix("--db=") {
                    if path.is_empty() {
                        return Err(ConfigError::MissingDbPath);
                    }
                    if db.replace(PathBuf::from(path)).is_some() {
                        return Err(ConfigError::Repeated("--db"));
                    }
                } else {
                    return Err(ConfigError::UnknownArgument(other.to_owned()));
                }
            }
        }
    }

    if version {
        return Ok(Command::Version);
    }
    let db_path = match db {
        Some(path) => path,
        None => default_db_path(appdata).ok_or(ConfigError::NoDatabasePath)?,
    };
    Ok(Command::Serve(Config {
        db_path,
        exposure: Exposure {
            window_titles: !exclude_titles,
            notes: !exclude_notes,
            development_activity: include_activity,
        },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, ConfigError> {
        parse_args(
            args.iter().map(OsString::from),
            Some(OsStr::new(r"C:\Users\me\AppData\Roaming")),
        )
    }

    fn serve(args: &[&str]) -> Config {
        match parse(args).unwrap() {
            Command::Serve(config) => config,
            Command::Version => panic!("expected serve"),
        }
    }

    #[test]
    fn defaults_follow_the_app_keep_notes_and_leave_activity_off() {
        let config = serve(&[]);
        assert_eq!(config.exposure, Exposure::default());
        assert!(config.exposure.window_titles);
        assert!(config.exposure.notes);
        assert!(!config.exposure.development_activity);
        assert_eq!(
            config.db_path,
            PathBuf::from(r"C:\Users\me\AppData\Roaming")
                .join("com.worklogassistant.desktop")
                .join("worklog.db")
        );
    }

    #[test]
    fn the_default_is_the_installed_apps_folder() {
        let app: serde_json::Value = serde_json::from_str(include_str!(
            "../../../apps/desktop/src-tauri/tauri.conf.json"
        ))
        .unwrap();
        assert_eq!(app["identifier"], APP_IDENTIFIER);
    }

    #[test]
    fn every_flag_changes_exactly_its_exposure() {
        assert!(!serve(&["--exclude-window-titles"]).exposure.window_titles);
        assert!(!serve(&["--exclude-notes"]).exposure.notes);
        assert!(
            serve(&["--include-development-activity"])
                .exposure
                .development_activity
        );
        let all = serve(&[
            "--exclude-notes",
            "--include-development-activity",
            "--exclude-window-titles",
        ]);
        assert_eq!(
            all.exposure,
            Exposure {
                window_titles: false,
                notes: false,
                development_activity: true,
            }
        );
    }

    #[test]
    fn db_overrides_appdata_in_both_spellings() {
        assert_eq!(
            serve(&["--db", r"D:\data\w.db"]).db_path,
            PathBuf::from(r"D:\data\w.db")
        );
        assert_eq!(
            serve(&[r"--db=D:\data\w.db"]).db_path,
            PathBuf::from(r"D:\data\w.db")
        );
        let without_appdata =
            parse_args([OsString::from("--db"), OsString::from("x.db")], None).unwrap();
        assert!(matches!(without_appdata, Command::Serve(c) if c.db_path.as_os_str() == "x.db"));
    }

    #[test]
    fn bad_command_lines_are_refused() {
        assert_eq!(parse(&["--db"]), Err(ConfigError::MissingDbPath));
        assert_eq!(parse(&["--db="]), Err(ConfigError::MissingDbPath));
        assert_eq!(
            parse(&["--db", "a", "--db", "b"]),
            Err(ConfigError::Repeated("--db"))
        );
        assert_eq!(
            parse(&["--exclude-notes", "--exclude-notes"]),
            Err(ConfigError::Repeated("--exclude-notes"))
        );
        assert_eq!(
            parse(&["--include-window-titles"]),
            Err(ConfigError::UnknownArgument(
                "--include-window-titles".into()
            ))
        );
        assert_eq!(
            parse_args(std::iter::empty(), None),
            Err(ConfigError::NoDatabasePath)
        );
        assert_eq!(
            parse_args(std::iter::empty(), Some(OsStr::new(""))),
            Err(ConfigError::NoDatabasePath)
        );
    }

    #[test]
    fn version_wins_over_everything_else() {
        assert_eq!(parse(&["--version"]).unwrap(), Command::Version);
        assert_eq!(
            parse_args([OsString::from("--version")], None).unwrap(),
            Command::Version
        );
    }
}
