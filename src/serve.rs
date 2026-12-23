//! Answers the web view's requests: every page and local image it shows comes
//! from `reply`. Files are only ever read.

use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use crate::address::{Address, is_markdown};
use crate::render;

const HTML: &str = "text/html";

pub struct Reply {
    pub status: isize,
    pub mime: &'static str,
    pub body: Vec<u8>,
}

impl Reply {
    fn page(status: isize, html: String) -> Reply {
        Reply {
            status,
            mime: HTML,
            body: html.into_bytes(),
        }
    }

    /// The page for a document that could not be turned into one.
    pub fn broken() -> Reply {
        let text = "Something in this file could not be displayed.";
        Reply::page(
            500,
            render::message("Sorry", text, "Details are in the terminal."),
        )
    }
}

/// The page or image at one of the app's own URLs.
pub fn reply(url: &str) -> Reply {
    match Address::parse(url) {
        Some(Address::Blank) => Reply::page(200, render::blank()),
        Some(Address::File(path)) => match image_type(&path) {
            Some(mime) => image(&path, mime),
            None => markdown(&path),
        },
        None => Reply::page(
            404,
            render::message("Nothing here", "This address leads nowhere.", url),
        ),
    }
}

fn image(path: &Path, mime: &'static str) -> Reply {
    match fs::read(path) {
        Ok(body) => Reply {
            status: 200,
            mime,
            body,
        },
        Err(_) => Reply {
            status: 404,
            mime,
            body: Vec::new(),
        },
    }
}

fn markdown(path: &Path) -> Reply {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy();
    let place = path.display().to_string();
    let problem = |text: &str| Reply::page(404, render::message(&name, text, &place));
    if path.exists() && !is_markdown(path) {
        return problem("This is not a Markdown file.");
    }
    match fs::read(path).map(|bytes| decode(&bytes)) {
        Ok(text) if text.trim().is_empty() => {
            Reply::page(200, render::message(&name, "This file is empty.", &place))
        }
        Ok(text) => Reply::page(200, render::document(&name, &text)),
        Err(err) => match err.kind() {
            ErrorKind::NotFound => {
                problem("There is no such file. It may have been moved, renamed or deleted.")
            }
            ErrorKind::IsADirectory => problem("This is a folder."),
            ErrorKind::PermissionDenied => problem("The app is not allowed to read this file."),
            _ => problem(&format!("This file could not be read: {err}.")),
        },
    }
}

/// Text from a file: UTF-8, or UTF-16 if it starts with that mark. Bytes that
/// are neither show as �.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |rest: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = rest.as_chunks().0.iter().map(|&pair| unit(pair)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xEF, 0xBB, 0xBF, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        [0xFF, 0xFE, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

fn image_type(path: &Path) -> Option<&'static str> {
    let extension = path.extension().and_then(OsStr::to_str)?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "png" | "apng" => "image/png",
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "tif" | "tiff" => "image/tiff",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// A folder for one test, removed afterwards.
    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Folder {
            let path = std::env::temp_dir().join(format!("mdreader-{}-{name}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Folder(path)
        }

        fn get(&self, name: &str) -> (isize, &'static str, String) {
            let reply = reply(&Address::File(self.0.join(name)).url());
            (
                reply.status,
                reply.mime,
                String::from_utf8_lossy(&reply.body).into_owned(),
            )
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn serves_documents_and_images_next_to_them() {
        let folder = Folder::new("serve");
        fs::write(folder.0.join("a b#1.md"), "# Größe 🚀").unwrap();
        fs::write(folder.0.join("pic.PNG"), b"\x89PNG").unwrap();
        let (status, mime, page) = folder.get("a b#1.md");
        assert_eq!((status, mime), (200, "text/html"));
        assert!(
            page.contains("Größe 🚀</a>") || page.contains(">Größe 🚀<"),
            "{page}"
        );
        assert!(page.contains("<title>a b#1.md</title>"));
        assert_eq!(
            (folder.get("pic.PNG").0, folder.get("pic.PNG").1),
            (200, "image/png")
        );
        assert_eq!(folder.get("gone.png").0, 404);
    }

    #[test]
    fn problems_become_a_page() {
        let folder = Folder::new("problems");
        fs::create_dir(folder.0.join("folder.md")).unwrap();
        fs::write(folder.0.join("empty.md"), " \n").unwrap();
        fs::write(folder.0.join("notes.txt"), "secret").unwrap();
        assert!(folder.get("gone.md").2.contains("There is no such file"));
        assert!(folder.get("gone.txt").2.contains("There is no such file"));
        assert!(folder.get("folder.md").2.contains("This is a folder"));
        assert!(folder.get("empty.md").2.contains("This file is empty"));
        let (status, _, page) = folder.get("notes.txt");
        assert!(status == 404 && page.contains("not a Markdown file") && !page.contains("secret"));
        assert!(
            String::from_utf8(reply("mdreader://blank/").body)
                .unwrap()
                .contains("⌘O")
        );
    }

    #[test]
    fn text_encodings() {
        assert_eq!(decode("é".as_bytes()), "é");
        assert_eq!(decode(b"\xEF\xBB\xBF# a"), "# a");
        assert_eq!(decode(b"\xFF\xFE#\0 \0a\0"), "# a");
        assert_eq!(decode(b"\xFE\xFF\0#\0 \0a"), "# a");
        assert_eq!(decode(b"caf\xe9"), "caf\u{FFFD}");
    }
}
