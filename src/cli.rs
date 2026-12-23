//! The command line: `devesh-md-reader [FILE.md]...`

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::address;

pub const HELP: &str = "\
A tabbed, read-only Markdown viewer.

Usage: devesh-md-reader [FILE.md]...

Each file opens in its own tab. Without files, a blank tab opens:
use File > Open (⌘O) there.

Options:
  -h, --help     Print this help
  -V, --version  Print the version
";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    /// Open these files, or a blank tab if there are none.
    Open(Vec<PathBuf>),
    Help,
    Version,
    /// An option that does not exist.
    Unknown(String),
}

/// Reads the arguments after the program's name.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Command {
    let mut files = Vec::new();
    let mut options = true;
    for arg in args {
        match arg.to_str() {
            Some("--") if options => options = false,
            Some("-h" | "--help") if options => return Command::Help,
            Some("-V" | "--version") if options => return Command::Version,
            Some(option) if options && option.starts_with('-') => {
                return Command::Unknown(option.to_owned());
            }
            _ => files.push(PathBuf::from(arg)),
        }
    }
    Command::Open(files)
}

/// Checks a file named on the command line and gives its absolute path, or
/// what is wrong with it.
pub fn check(path: &Path) -> Result<PathBuf, String> {
    let found = address::locate(path).map_err(|err| match err.kind() {
        std::io::ErrorKind::NotFound => format!("{}: no such file", path.display()),
        _ => format!("{}: {err}", path.display()),
    })?;
    if found.is_dir() {
        Err(format!("{}: is a folder", path.display()))
    } else if !address::is_markdown(&found) {
        Err(format!("{}: not a Markdown file", path.display()))
    } else {
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_all(args: &[&str]) -> Command {
        parse(args.iter().map(OsString::from))
    }

    #[test]
    fn files_and_options() {
        assert_eq!(parse_all(&[]), Command::Open(vec![]));
        assert_eq!(
            parse_all(&["a.md", "b c.md"]),
            Command::Open(vec!["a.md".into(), "b c.md".into()])
        );
        assert_eq!(parse_all(&["a.md", "--help"]), Command::Help);
        assert_eq!(parse_all(&["-V"]), Command::Version);
        assert_eq!(parse_all(&["--edit"]), Command::Unknown("--edit".into()));
        assert_eq!(
            parse_all(&["--", "-x.md"]),
            Command::Open(vec!["-x.md".into()])
        );
    }

    #[test]
    fn only_existing_markdown_files_pass() {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        assert_eq!(
            check(&here.join("src/../README.md")),
            Ok(here.canonicalize().unwrap().join("README.md"))
        );
        let wrong = |name: &str| check(&here.join(name)).unwrap_err();
        assert!(wrong("missing.md").ends_with("missing.md: no such file"));
        assert!(wrong("src").ends_with("src: is a folder"));
        assert!(wrong("Cargo.toml").ends_with("Cargo.toml: not a Markdown file"));
    }
}
