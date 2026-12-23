//! devesh-md-reader: a tabbed, read-only Markdown viewer for macOS.
//!
//! `cli` reads the command line, `address` names pages and decides where links
//! go, `serve` answers the web view's requests, `render` turns Markdown into a
//! page, and `mac` holds the window with its tabs, menus and find bar.

pub mod address;
pub mod cli;
pub mod mac;
pub mod render;
pub mod serve;
