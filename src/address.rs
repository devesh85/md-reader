//! Addresses of pages: how a file becomes a URL in the app's private scheme
//! and back, what following a link does, and how tabs are named.

use std::ffi::OsString;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, percent_encode};

/// Pages and the images in them are loaded through this scheme, which the app
/// answers itself (see `serve`).
pub const SCHEME: &str = "mdreader";

/// The file name extensions treated as Markdown.
pub const MARKDOWN_EXTENSIONS: [&str; 7] =
    ["md", "markdown", "mdown", "mkd", "mkdn", "mdwn", "mkdown"];

/// Escapes everything in a path except `/` and the characters RFC 3986 calls
/// unreserved, so that names with spaces, `#`, `?` or `%` survive.
const ESCAPED: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

/// What a tab shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Address {
    /// The page of a new tab, before a file is opened in it.
    Blank,
    /// A file, by absolute path.
    File(PathBuf),
}

impl Address {
    pub fn url(&self) -> String {
        match self {
            Address::Blank => format!("{SCHEME}://blank/"),
            Address::File(path) => {
                let path = percent_encode(path.as_os_str().as_bytes(), ESCAPED);
                format!("{SCHEME}://file{path}")
            }
        }
    }

    /// Reads one of the app's own URLs, or a `file:` URL. The `?query` and
    /// `#section` parts are left out.
    pub fn parse(url: &str) -> Option<Address> {
        let end = url.find(['?', '#']).unwrap_or(url.len());
        let (scheme, rest) = url[..end].split_once("://")?;
        let (host, path) = rest.split_at(rest.find('/')?);
        match (scheme, host) {
            (SCHEME, "blank") => Some(Address::Blank),
            (SCHEME, "file") | ("file", "" | "localhost") => {
                let bytes = percent_decode_str(path).collect();
                Some(Address::File(PathBuf::from(OsString::from_vec(bytes))))
            }
            _ => None,
        }
    }
}

pub fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            MARKDOWN_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

/// The absolute path of a file, without `.`, `..` or links in its folder. The
/// file itself keeps its name even if it is a link, so `CLAUDE.md` pointing to
/// `AGENTS.md` still opens as `CLAUDE.md`.
pub fn locate(path: &Path) -> io::Result<PathBuf> {
    let Some(name) = path.file_name() else {
        return path.canonicalize();
    };
    let folder = match path.parent() {
        Some(parent) if parent != Path::new("") => parent,
        _ => Path::new("."),
    };
    let path = folder.canonicalize()?.join(name);
    path.metadata()?;
    Ok(path)
}

/// The folder a file is in, with `~` for the home folder.
pub fn folder_name(file: &Path) -> String {
    let folder = file.parent().unwrap_or(Path::new("/"));
    let in_home = std::env::home_dir().and_then(|home| {
        folder
            .strip_prefix(home)
            .ok()
            .map(|rest| Path::new("~").join(rest))
    });
    in_home.as_deref().unwrap_or(folder).display().to_string()
}

/// What following a link, or any other request to leave a page, does.
#[derive(Debug, PartialEq, Eq)]
pub enum Follow {
    /// Shows it in the same tab.
    Here,
    /// Shows this URL in a new tab.
    NewTab(String),
    /// Hands it to the default browser or mail app.
    Browser,
    /// Shows a file that is not Markdown in Finder. It is never opened: that
    /// could run it.
    Finder(PathBuf),
    /// Does nothing.
    Ignore,
}

/// Decides what a request to go to `url` does. `clicked` tells a click on a
/// link from a page trying to leave by itself; `new_tab` is what the click
/// asked for (⌘-click, for one).
pub fn follow(url: &str, clicked: bool, new_tab: bool) -> Follow {
    match Address::parse(url) {
        Some(Address::File(path)) if is_markdown(&path) => {
            if let Some(rest) = url.strip_prefix("file:") {
                // A file: link, or a file dropped on the page.
                let section = rest.split_once('#').map(|(_, section)| section);
                let own = Address::File(path).url();
                Follow::NewTab(match section {
                    Some(section) => format!("{own}#{section}"),
                    None => own,
                })
            } else if new_tab {
                Follow::NewTab(url.to_owned())
            } else {
                Follow::Here
            }
        }
        Some(Address::File(path)) if clicked => Follow::Finder(path),
        Some(Address::File(_)) => Follow::Ignore,
        Some(Address::Blank) => Follow::Here,
        None if clicked && is_for_browser(url) => Follow::Browser,
        None => Follow::Ignore,
    }
}

fn is_for_browser(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or_default();
    ["http", "https", "mailto"]
        .iter()
        .any(|known| scheme.eq_ignore_ascii_case(known))
}

/// The names of tabs: the file name, plus as much of the folder as it takes to
/// tell apart files of the same name ("README.md — docs").
pub fn titles(open: &[Address]) -> Vec<String> {
    open.iter().map(|address| title(address, open)).collect()
}

fn title(address: &Address, open: &[Address]) -> String {
    let Address::File(path) = address else {
        return "New Tab".to_owned();
    };
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy();
    let folder = path.parent().unwrap_or(Path::new("/"));
    let twins: Vec<&Path> = open
        .iter()
        .filter_map(|other| match other {
            Address::File(other) if other != path && other.file_name() == path.file_name() => {
                other.parent()
            }
            _ => None,
        })
        .collect();
    if twins.is_empty() {
        return name.into_owned();
    }
    let parts: Vec<_> = folder.components().collect();
    let shortest = (0..parts.len())
        .rev()
        .map(|start| parts[start..].iter().collect::<PathBuf>())
        .find(|end| !twins.iter().any(|twin| twin.ends_with(end)));
    let folder = shortest.as_deref().unwrap_or(folder);
    format!("{name} — {}", folder.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> Address {
        Address::File(path.into())
    }

    #[test]
    fn paths_survive_the_trip_through_a_url() {
        for path in [
            "/a/README.md",
            "/a b/c d.md",
            "/100% #1?/what?.md",
            "/नमस्ते/é ü 日本語 🚀.md",
            "/a/[x](y)&'\"<>\\.md",
            "/a/+plus;semi:colon@at=eq,comma.md",
        ] {
            let url = file(path).url();
            assert!(
                url.is_ascii() && !url.contains([' ', '#', '?', '"', '<']),
                "{url}"
            );
            assert_eq!(Address::parse(&url), Some(file(path)), "{url}");
        }
        assert_eq!(Address::parse(&Address::Blank.url()), Some(Address::Blank));
    }

    #[test]
    fn names_that_are_not_utf8_survive_too() {
        let path = PathBuf::from(OsString::from_vec(b"/a/\xff\xfe.md".to_vec()));
        let url = Address::File(path.clone()).url();
        assert_eq!(Address::parse(&url), Some(Address::File(path)));
    }

    #[test]
    fn sections_and_queries_are_not_part_of_the_path() {
        assert_eq!(
            Address::parse("mdreader://file/a/b.md#part-2"),
            Some(file("/a/b.md"))
        );
        assert_eq!(
            Address::parse("mdreader://file/a/b.md?plain=1#L3"),
            Some(file("/a/b.md"))
        );
        assert_eq!(
            Address::parse("file:///a/b%20c.md"),
            Some(file("/a/b c.md"))
        );
        assert_eq!(Address::parse("https://example.com/a.md"), None);
        assert_eq!(Address::parse("about:blank"), None);
        assert_eq!(Address::parse("file://server/share/a.md"), None);
    }

    #[test]
    fn markdown_is_known_by_its_extension() {
        for yes in ["/a.md", "/A.MD", "/a.markdown", "/a.b.mkd"] {
            assert!(is_markdown(Path::new(yes)), "{yes}");
        }
        for no in ["/a.txt", "/md", "/.md", "/a.md.html", "/a"] {
            assert!(!is_markdown(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn links_go_where_a_browser_would_send_them() {
        let page = "mdreader://file/a/b.md#x";
        assert_eq!(follow(page, true, false), Follow::Here);
        assert_eq!(follow(page, true, true), Follow::NewTab(page.into()));
        assert_eq!(follow("https://example.com", true, false), Follow::Browser);
        assert_eq!(follow("mailto:a@example.com", true, true), Follow::Browser);
        assert_eq!(
            follow("file:///a/b%20c.md#x", true, false),
            Follow::NewTab("mdreader://file/a/b%20c.md#x".into())
        );
    }

    #[test]
    fn a_page_cannot_leave_by_itself() {
        assert_eq!(follow("https://example.com", false, false), Follow::Ignore);
        assert_eq!(
            follow("mdreader://file/a/run.command", false, false),
            Follow::Ignore
        );
    }

    #[test]
    fn other_files_are_shown_in_finder_and_other_schemes_ignored() {
        assert_eq!(
            follow("mdreader://file/a/run.command", true, false),
            Follow::Finder("/a/run.command".into())
        );
        for url in [
            "javascript:alert(1)",
            "data:text/html,x",
            "ssh://host",
            "x-apple.systempreferences:",
        ] {
            assert_eq!(follow(url, true, false), Follow::Ignore, "{url}");
        }
    }

    #[test]
    fn tabs_are_named_after_files_and_twins_after_folders_too() {
        let open = [
            Address::Blank,
            file("/x/one/README.md"),
            file("/x/two/README.md"),
            file("/x/one/notes.md"),
        ];
        assert_eq!(
            titles(&open),
            ["New Tab", "README.md — one", "README.md — two", "notes.md"]
        );
        // The folder's own name is not enough here.
        let open = [file("/x/a/docs/README.md"), file("/x/b/docs/README.md")];
        assert_eq!(titles(&open), ["README.md — a/docs", "README.md — b/docs"]);
        // The same file in two tabs has nothing to tell apart.
        let open = [file("/x/README.md"), file("/x/README.md")];
        assert_eq!(titles(&open), ["README.md", "README.md"]);
        // One folder inside the other.
        let open = [file("/x/README.md"), file("/x/x/README.md")];
        let names = titles(&open);
        assert_ne!(names[0], names[1]);
    }
}
