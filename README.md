# devesh-md-reader

A read-only Markdown viewer for macOS. It works like a browser that shows only
Markdown files: open several, each in its own tab. Written in Rust.

## Run it

You need a Mac (made and tested on macOS 27) and Rust with
[rustup](https://rustup.rs), which picks the right version by itself.

```sh
cargo run --release -- README.md path/to/notes.md
```

Without files it starts with a blank tab. The program itself is the single file
`target/release/devesh-md-reader`, which also runs without cargo:

```sh
target/release/devesh-md-reader README.md &
```

The `&` keeps the terminal free. The app quits when its last tab is closed.

Every start opens a window of its own: a file does not join the tabs of an app
that is already running. Use File > Open there.

To remove the app, delete this folder and
`~/Library/Preferences/devesh-md-reader.plist`, where macOS keeps its list of
recent files and remembers its tab bar.

## Use it

| To | Do this |
|:---|:--------|
| Open files | File > Open… or ⌘O; you can pick several |
| Open a file again | File > Open Recent |
| See a file's latest version | File > Reload or ⌘R |
| Find text in a page | ⌘F, or Edit > Find… |
| Go to the next or previous match | Return or ⇧Return in the find bar, or ⌘G or ⇧⌘G anywhere |
| End the search | Esc |
| Add a tab | ⌘T, or the + in the tab bar |
| Close a tab | ⌘W |
| Go to the next or previous tab | ⌃⇥ or ⌃⇧⇥ |
| Go back or forward | ⌘[ or ⌘] |
| Make the text larger, smaller or normal | ⌘+, ⌘- or ⌘0 |

A search ignores case, accents and formatting, and also looks into collapsed
sections.

Links work too:

- A link to another Markdown file opens in the same tab, or with ⌘-click in a
  new one.
- A web link opens in your browser.
- A link to any other file shows that file in Finder.

## What it shows

GitHub's flavour of Markdown: tables, task lists, footnotes, alerts, emoji codes,
coloured code, images and embedded HTML. Pages follow the light or dark mode of
macOS. Scripts in a document never run, and files are never changed.

Not included: drawing maths or Mermaid diagrams, which appear as their source
text.

## How it is made

The window, tabs and menus are macOS's own, called from Rust. The Markdown becomes
a page in Rust, and WebKit, which is part of macOS, draws that page.

| File | Job |
|:-----|:----|
| `src/main.rs`, `src/cli.rs` | The command line |
| `src/mac.rs`, `src/mac/menu.rs` | Window, tabs and menus |
| `src/mac/find.rs`, `src/find.js` | The find bar, and the search in the page |
| `src/mac/recent.rs` | The list of recent files |
| `src/address.rs` | Where links lead, and how tabs are named |
| `src/serve.rs` | Reads files for WebKit |
| `src/render.rs`, `src/style.css` | Turns Markdown into a page, and its look |

`cargo test` checks everything that needs no window. `cargo test --test window`
drives the real app for a few seconds. It stays out of the way: its windows are
see-through, and it leaves the clipboard alone.
