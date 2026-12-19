//! Stands in for `claude.exe`. `tests/claude.rs` compiles it with `rustc` and copies it
//! next to files that say what to do, because the runner clears the environment:
//!
//! - `version.txt`, `auth.txt`, `draft.txt`: what to print;
//! - `auth.code`, `draft.code`: the exit code (0 when missing);
//! - `draft.mode`: `hang`, or `flood` to print without end.
//!
//! It records each call beside itself: arguments, environment, folder and stdin.

use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, exit};
use std::time::Duration;

fn main() {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let call = match args.first().map(String::as_str) {
        Some("--version") => "version",
        Some("auth") => "auth",
        Some("-p") => "draft",
        Some("child") => beat(dir),
        _ => exit(99),
    };

    let record = |name: &str, bytes: &[u8]| {
        std::fs::write(dir.join(format!("{call}.{name}")), bytes).unwrap();
    };
    record("args", args.join("\0").as_bytes());
    let env: Vec<String> = std::env::vars().map(|(k, v)| format!("{k}={v}")).collect();
    record("env", env.join("\0").as_bytes());
    let folder = std::env::current_dir().unwrap();
    record("cwd", folder.to_str().unwrap().as_bytes());
    let mut stdin = Vec::new();
    std::io::stdin().read_to_end(&mut stdin).unwrap();
    record("stdin", &stdin);

    let read = |name: &str| std::fs::read_to_string(dir.join(format!("{call}.{name}")));
    match read("mode").unwrap_or_default().as_str() {
        "hang" => {
            // A program of its own, which must end with it.
            Command::new(&exe).arg("child").spawn().unwrap();
            std::thread::sleep(Duration::from_secs(60));
        }
        "flood" => loop {
            if std::io::stdout().write_all(&[b'x'; 64 * 1024]).is_err() {
                exit(1);
            }
        },
        _ => {}
    }
    print!("{}", read("txt").unwrap_or_default());
    std::io::stdout().flush().unwrap();
    exit(read("code").map_or(0, |code| code.parse().unwrap()));
}

/// Shows it is alive by writing a byte to `beat` every 20 ms, for at most a minute.
fn beat(dir: &Path) -> ! {
    let mut file = std::fs::File::create(dir.join("beat")).unwrap();
    for _ in 0..3000 {
        file.write_all(b".").unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    exit(0);
}
