//! Drives the real app from the inside: starts it with a few documents, uses
//! its menu items, follows links and checks what the pages show.
//!
//!     cargo test --test window
//!
//! It needs a Mac with someone signed in, so a plain `cargo test` leaves it out.
//! The app only seems to be the active one (see `is_active`) and its windows are
//! see-through, so this runs behind whatever you are doing, and also while the
//! screen is locked. Not covered: that the app comes to the front when it starts,
//! the Open button of the panel, and Copy in a page, which would replace what is
//! on the clipboard.
#![allow(unsafe_code)]

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, NSObjectProtocol, Sel};
use objc2::{
    ClassType, DowncastTarget, MainThreadMarker, MainThreadOnly, Message, class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSButton, NSEvent, NSEventMask,
    NSEventModifierFlags, NSEventType, NSMenu, NSMenuDelegate, NSModalResponse, NSModalResponseOK,
    NSOpenPanel, NSPasteboard, NSPasteboardTypeString, NSSearchField, NSTextField, NSTextView,
    NSView, NSWindow, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSDefaultRunLoopMode, NSError, NSPoint, NSRect, NSRunLoop, NSRunLoopCommonModes,
    NSString, NSTimer, NSURL,
};
use objc2_web_kit::WKWebView;

const COMMAND: NSEventModifierFlags = NSEventModifierFlags::Command;
const CONTROL: NSEventModifierFlags = NSEventModifierFlags::Control;
const SHIFT: NSEventModifierFlags = NSEventModifierFlags::Shift;
const NOTHING: NSEventModifierFlags = NSEventModifierFlags::empty();

/// The environment variable that tells the app's process where the documents are.
const FOLDER: &str = "WINDOW_TEST_FOLDER";

/// Something to do and what must be true soon afterwards.
type Step = (&'static str, fn(&Stage), fn(&Stage) -> bool);

const STEPS: &[Step] = &[
    (
        "each file opens in a tab of one window, and the first is shown",
        |_| {},
        |s| {
            s.titles() == ["start.md", "README.md — one", "README.md — two"]
                && s.front_title() == "start.md"
                && s.front()
                    .tabGroup()
                    .is_some_and(|group| group.isTabBarVisible())
        },
    ),
    (
        "the page is drawn, with images from the disk and the web",
        |_| {},
        |s| {
            s.page("document.querySelector('h1').innerText") == "Start"
                && s.page("getComputedStyle(document.querySelector('strong')).fontWeight") == "600"
                && s.page("[...document.images].map(i => i.naturalWidth).join()") == "30,20,0,10"
        },
    ),
    (
        "scripts in a document do not run",
        |_| {},
        |s| s.page("document.title + document.querySelectorAll('script').length") == "start.md0",
    ),
    (
        "Space scrolls the page",
        |s| {
            // The window that opened first counts as the one that gets the keys
            // only once it has taken over from another.
            s.windows()[1].makeKeyAndOrderFront(None);
            s.windows()[0].makeKeyAndOrderFront(None);
            s.keys(NOTHING, " ", 49);
        },
        |s| s.page("scrollY > 100") == "true",
    ),
    (
        "a link to a section scrolls to it",
        |s| s.click("a[href='#far-down']"),
        |s| s.page("scrollY > 500") == "true" && s.front_title() == "start.md",
    ),
    (
        "⌘R shows the file as it is now, at the same place",
        |s| {
            s.edit("start.md", "# Start", "# Edited");
            s.keys(COMMAND, "r", 15);
        },
        |s| s.page("document.querySelector('h1').innerText + (scrollY > 500)") == "Editedtrue",
    ),
    (
        "and so does File > Reload",
        |s| {
            s.edit("start.md", "# Edited", "# Changed");
            s.choose("File", "Reload");
        },
        |s| s.page("document.querySelector('h1').innerText + (scrollY > 500)") == "Changedtrue",
    ),
    (
        "a link to another Markdown file opens in the same tab",
        |s| s.click("a[href^='sub']"),
        |s| {
            s.titles()[0] == "other #1.md"
                && s.page("document.querySelector('h1').innerText") == "Other"
        },
    ),
    (
        "⌘[ goes back",
        |s| s.keys(COMMAND, "[", 33),
        |s| {
            s.titles()[0] == "start.md"
                && s.page("document.querySelector('h1').innerText") == "Changed"
        },
    ),
    (
        "⌘] goes forward again",
        |s| s.keys(COMMAND, "]", 30),
        |s| s.titles()[0] == "other #1.md",
    ),
    (
        "a missing file gets a page that says so",
        |s| s.click("a[href='gone.md']"),
        |s| {
            s.front_title() == "gone.md"
                && s.page("document.body.innerText")
                    .contains("There is no such file")
        },
    ),
    (
        "Go > Back leaves that page",
        |s| s.choose("Go", "Back"),
        |s| s.page("document.querySelector('h1').innerText") == "Other",
    ),
    (
        "⌘-click opens a tab in the background",
        |s| s.press("a[href='../start.md']", COMMAND),
        |s| {
            s.titles()
                == [
                    "other #1.md",
                    "start.md",
                    "README.md — one",
                    "README.md — two",
                ]
                && s.front_title() == "other #1.md"
        },
    ),
    (
        "⌘T opens a blank tab next to the current one",
        |s| s.keys(COMMAND, "t", 17),
        |s| {
            s.titles()[1] == "New Tab"
                && s.titles().len() == 5
                && s.front_title() == "New Tab"
                && s.page("document.body.innerText")
                    .contains("Open a Markdown file")
        },
    ),
    (
        "⌘+ enlarges every tab, with and without Shift",
        |s| {
            s.keys(COMMAND, "=", 24);
            s.keys(COMMAND | SHIFT, "+", 24);
        },
        |s| s.zooms().iter().all(|zoom| (zoom - 1.21).abs() < 0.001),
    ),
    (
        "⌘- goes back a step",
        |s| s.keys(COMMAND, "-", 27),
        |s| s.zooms().iter().all(|zoom| (zoom - 1.1).abs() < 0.001),
    ),
    (
        "⌘0 returns to the normal size",
        |s| s.keys(COMMAND, "0", 29),
        |s| s.zooms().iter().all(|zoom| *zoom == 1.0),
    ),
    (
        "every menu item is answered by something, and the Edit menu has only ours",
        |_| {},
        |s| s.dead_menu_items().is_empty() && s.menu("Edit").numberOfItems() == 8,
    ),
    (
        "⌃⇥ shows the next tab, and after the last one the first",
        |s| {
            for _ in 0..6 {
                s.keys(CONTROL, "\t", 48);
            }
        },
        |s| s.front_title() == "start.md",
    ),
    (
        "⌃⇧⇥ shows the previous one",
        |s| s.keys(CONTROL | SHIFT, "\u{19}", 48),
        |s| s.front_title() == "New Tab",
    ),
    (
        "⌘O shows the panel, for several files, in the folder of the app's start",
        |s| s.keys(COMMAND, "o", 31),
        |s| {
            s.waited(Duration::from_secs(1))
                && s.panel().is_some_and(|panel| {
                    panel.isVisible()
                        && panel.allowsMultipleSelection()
                        && panel
                            .directoryURL()
                            .and_then(|url| url.path())
                            .map(|path| path.to_string())
                            == Some(s.folder.display().to_string())
                })
        },
    ),
    (
        "cancelling it changes nothing",
        |s| unsafe { s.panel().unwrap().cancel(None) },
        |s| s.panel().is_none() && s.titles().len() == 5 && s.front_title() == "New Tab",
    ),
    (
        "a file picked with File > Open opens in the blank tab",
        |s| s.pick(&["one/third.md"]),
        |s| {
            s.titles()[..3] == ["other #1.md", "third.md", "start.md"]
                && s.titles().len() == 5
                && s.front_title() == "third.md"
                && s.page("document.querySelector('h1').innerText") == "Third"
        },
    ),
    (
        "Select All selects the page",
        |s| s.choose("Edit", "Select All"),
        |s| s.page("getSelection().toString().trim()") == "Third",
    ),
    (
        "of several files, one already open keeps its tab, the others go next to it",
        |s| s.pick(&["one/README.md", "two/fourth.md"]),
        |s| {
            s.titles()[3..] == ["README.md — one", "fourth.md", "README.md — two"]
                && s.front_title() == "README.md — one"
        },
    ),
    (
        "a tab opened behind the current one has its page ready",
        |s| s.choose("Window", "Show Next Tab"),
        |s| s.page("document.querySelector('h1').innerText") == "Fourth",
    ),
    (
        "a web link goes to the browser",
        |s| s.click("a[href^='https']"),
        |_| HANDED_OVER.take() == ["https://example.com/a?b=c#d"],
    ),
    (
        "a link to any other file shows it in Finder",
        |s| s.click("a[href='notes.txt']"),
        |s| HANDED_OVER.take() == [format!("file://{}/two/notes.txt", s.folder.display())],
    ),
    (
        "a link that asks for a window of its own gets a tab in front",
        |s| s.click("a[target]"),
        |s| {
            s.titles()[4..] == ["fourth.md", "third.md", "README.md — two"]
                && s.front_title() == "third.md"
        },
    ),
    (
        "⌘W closes only the tab in front",
        |s| s.keys(COMMAND, "w", 13),
        |s| s.titles()[3..] == ["README.md — one", "fourth.md", "README.md — two"],
    ),
    (
        "a name needs no folder once its twin is closed",
        |s| s.windows().last().unwrap().performClose(None),
        |s| s.titles()[3..] == ["README.md", "fourth.md"],
    ),
    (
        "the tab bar stays for the last tab",
        |s| {
            for window in &s.windows()[1..] {
                window.performClose(None);
            }
        },
        |s| {
            s.waited(Duration::from_millis(500))
                && s.titles() == ["other #1.md"]
                && s.front()
                    .tabGroup()
                    .is_some_and(|group| group.isTabBarVisible())
        },
    ),
    (
        "its + button opens a blank tab",
        |s| s.press_plus(),
        |s| s.titles() == ["other #1.md", "New Tab"] && s.front_title() == "New Tab",
    ),
    (
        "⌘F opens the find bar, with the cursor in it",
        |s| {
            s.pick(&["find.md"]);
            s.keys(COMMAND, "f", 3);
        },
        |s| {
            s.titles() == ["other #1.md", "find.md"]
                && s.page("document.querySelector('h1').innerText") == "Look for it"
                && s.bar() == ("".into(), "".into())
                && s.types_in_bar()
        },
    ),
    (
        "typing marks every match and counts them, whatever their case or style",
        |s| s.type_text("banana"),
        |s| s.bar() == ("banana".into(), "1 of 3".into()) && s.marks() == "3 banana true",
    ),
    (
        "macOS does not correct what is typed",
        |_| {},
        |s| {
            let editor = s.field().and_then(|field| field.currentEditor());
            let editor = editor.unwrap().downcast::<NSTextView>().unwrap();
            !editor.isAutomaticSpellingCorrectionEnabled()
                && !editor.isAutomaticTextReplacementEnabled()
        },
    ),
    (
        "Return goes to the next match",
        |s| s.keys(NOTHING, "\r", 36),
        |s| s.bar().1 == "2 of 3" && s.marks() == "3 Banana true",
    ),
    (
        "a match in a closed section opens it and scrolls there",
        |s| s.keys(NOTHING, "\r", 36),
        |s| {
            s.bar().1 == "3 of 3"
                && s.marks() == "3 banana true"
                && s.page("document.querySelector('details').open && scrollY > 500") == "true"
        },
    ),
    (
        "after the last match comes the first",
        |s| s.keys(NOTHING, "\r", 36),
        |s| {
            s.bar().1 == "1 of 3"
                && s.marks() == "3 banana true"
                && s.page("scrollY < 500") == "true"
        },
    ),
    (
        "⇧Return goes back",
        |s| s.keys(SHIFT, "\r", 36),
        |s| s.bar().1 == "3 of 3",
    ),
    (
        "⌘G goes to the next match also from the page, and leaves the cursor there",
        |s| {
            s.focus_page();
            s.keys(COMMAND, "g", 5);
            s.keys(COMMAND, "g", 5);
        },
        |s| s.bar().1 == "2 of 3" && s.page_has_keys(),
    ),
    (
        "⇧⌘G goes back",
        |s| s.keys(COMMAND | SHIFT, "G", 5),
        |s| s.bar().1 == "1 of 3" && s.page_has_keys(),
    ),
    (
        "with the cursor in the bar, ⌘R still reloads the page, and marks it anew",
        |s| {
            s.edit("find.md", "# Look", "# Banana, look");
            s.keys(COMMAND, "f", 3);
            s.keys(COMMAND, "r", 15);
        },
        |s| s.types_in_bar() && s.bar().1 == "4 found" && s.marks().starts_with("4 "),
    ),
    (
        "then Return goes to the first match from here on",
        |s| s.keys(NOTHING, "\r", 36),
        |s| s.bar().1 == "1 of 4" && s.marks() == "4 Banana true",
    ),
    (
        "the arrows in the bar go forward",
        |s| {
            s.click_button("Next match");
            s.click_button("Next match");
        },
        |s| s.bar().1 == "3 of 4" && s.types_in_bar(),
    ),
    (
        "and back",
        |s| s.click_button("Previous match"),
        |s| s.bar().1 == "2 of 4" && s.types_in_bar(),
    ),
    (
        "the ⊗ in the field clears the search",
        |s| {
            let field = s.field().unwrap();
            s.click_in(&field, field.cancelButtonBounds());
        },
        |s| s.bar() == ("".into(), "".into()) && s.marks().starts_with("0 "),
    ),
    (
        "every menu item is also answered while the cursor is in the bar",
        |_| {},
        |s| s.types_in_bar() && s.dead_menu_items().is_empty(),
    ),
    (
        "typing something else starts anew",
        |s| {
            s.keys(COMMAND, "f", 3);
            s.type_text("xyz");
        },
        |s| s.bar() == ("xyz".into(), "Not found".into()) && s.marks().starts_with("0 "),
    ),
    (
        "⌘A and ⌘V replace what is in the bar",
        |s| {
            let clipboard = NSPasteboard::generalPasteboard();
            clipboard.clearContents();
            let creme = NSString::from_str("creme");
            assert!(clipboard.setString_forType(&creme, unsafe { NSPasteboardTypeString }));
            s.keys(COMMAND, "a", 0);
            s.keys(COMMAND, "v", 9);
        },
        |s| s.bar() == ("creme".into(), "1 of 1".into()) && s.marks() == "1 Crème true",
    ),
    (
        "Esc closes the bar, selects the match and gives the keys back to the page",
        |s| s.keys(NOTHING, "\u{1b}", 53),
        |s| {
            !s.has_bar()
                && s.page("getSelection().toString() + CSS.highlights.size") == "Crème0"
                && s.page_has_keys()
        },
    ),
    (
        "every tab has a bar of its own, which starts with the last search",
        |s| {
            s.keys(COMMAND, "f", 3);
            s.keys(CONTROL, "\t", 48);
        },
        |s| s.front_title() == "other #1.md" && !s.has_bar(),
    ),
    (
        "⌘G opens it, too",
        |s| s.keys(COMMAND, "g", 5),
        |s| s.bar() == ("creme".into(), "Not found".into()) && s.types_in_bar(),
    ),
    (
        "Esc closes it also while the page has the cursor",
        |s| {
            s.focus_page();
            s.keys(NOTHING, "\u{1b}", 53);
        },
        |s| !s.has_bar(),
    ),
    (
        "the bar of the first tab is still open",
        |s| s.keys(CONTROL, "\t", 48),
        |s| s.front_title() == "find.md" && s.bar() == ("creme".into(), "1 found".into()),
    ),
    (
        "Done closes it",
        |s| s.click_button("Done"),
        |s| !s.has_bar() && s.page_has_keys() && s.page("CSS.highlights.size") == "0",
    ),
    (
        "Open Recent lists the files shown so far, the last one first",
        |_| {},
        |s| {
            let mut files = s.recent_files();
            if let Some((_, others)) = files.split_first_mut() {
                others.sort();
            }
            files
                == [
                    "find.md",
                    "README.md — one",
                    "README.md — two",
                    "fourth.md",
                    "other #1.md",
                    "start.md",
                    "third.md",
                ]
        },
    ),
    (
        "choosing one opens it in a tab",
        |s| s.choose_recent("README.md — two"),
        |s| {
            s.front_title() == "README.md"
                && s.page("document.querySelector('h1').innerText") == "Two"
                && s.recent_files()[..2] == ["README.md — two", "find.md"]
        },
    ),
    (
        "a file that is gone is left out",
        |s| fs::remove_file(s.folder.join("one/README.md")).unwrap(),
        |s| s.recent_files().len() == 6 && s.recent_files()[0] == "README.md",
    ),
    (
        "Clear Menu empties the list",
        |s| s.choose_recent("Clear Menu"),
        |s| s.recent_files().is_empty(),
    ),
    (
        "and the next file starts a new one",
        |s| s.pick(&["one/third.md"]),
        |s| s.recent_files() == ["third.md"],
    ),
];

thread_local! {
    /// The files to pick in the Open panel.
    static PICKED: RefCell<Vec<PathBuf>> = RefCell::default();
    static ACTIVE: Cell<bool> = const { Cell::new(true) };
    /// What the browser and Finder were asked to show.
    static HANDED_OVER: RefCell<Vec<String>> = RefCell::default();
    /// What shows a window.
    static SHOW: OnceCell<Imp> = const { OnceCell::new() };
    static CLIPBOARD: OnceCell<Retained<NSPasteboard>> = const { OnceCell::new() };
}

/// These two stand in for a person who picks files in the Open panel. macOS lets
/// no program press the panel's Open button.
extern "C-unwind" fn press_open(_: &NSOpenPanel, _: Sel) -> NSModalResponse {
    NSModalResponseOK
}

extern "C-unwind" fn picked_files(_: &NSOpenPanel, _: Sel) -> *mut NSArray<NSURL> {
    let url = |file: PathBuf| NSURL::fileURLWithPath(&NSString::from_str(&file.to_string_lossy()));
    let urls: Vec<Retained<NSURL>> = PICKED.take().into_iter().map(url).collect();
    Retained::autorelease_return(NSArray::from_retained_slice(&urls))
}

/// Stands in for the browser.
extern "C-unwind" fn open_url(_: &NSWorkspace, _: Sel, url: &NSURL) -> Bool {
    HANDED_OVER.with_borrow_mut(|urls| urls.push(url.absoluteString().unwrap().to_string()));
    Bool::YES
}

/// Stands in for Finder.
extern "C-unwind" fn show_files(space: &NSWorkspace, sel: Sel, files: &NSArray<NSURL>) {
    for file in files {
        open_url(space, sel, &file);
    }
}

/// The window that gets what is typed: the panel, or else the tab in front.
fn key_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
    app.modalWindow().or_else(|| main_window(app))
}

fn main_window(app: &NSApplication) -> Option<Retained<NSWindow>> {
    if !ACTIVE.get() {
        return None;
    }
    let windows = app.windows();
    let tab = windows.iter().find(|window| web(window).is_some())?;
    tab.tabGroup()?.selectedWindow()
}

/// These five stand in for being the active app, the one that gets what is typed.
/// macOS makes no app active while the screen is locked, and another one when you
/// click there.
extern "C-unwind" fn is_active(_: &NSApplication, _: Sel) -> Bool {
    Bool::new(ACTIVE.get())
}

extern "C-unwind" fn give_key_window(app: &NSApplication, _: Sel) -> *mut NSWindow {
    key_window(app).map_or(std::ptr::null_mut(), Retained::autorelease_return)
}

extern "C-unwind" fn give_main_window(app: &NSApplication, _: Sel) -> *mut NSWindow {
    main_window(app).map_or(std::ptr::null_mut(), Retained::autorelease_return)
}

extern "C-unwind" fn is_key_window(window: &NSWindow, _: Sel) -> Bool {
    let app = NSApplication::sharedApplication(window.mtm());
    Bool::new(key_window(&app).is_some_and(|key| &*key == window))
}

extern "C-unwind" fn is_main_window(window: &NSWindow, _: Sel) -> Bool {
    let app = NSApplication::sharedApplication(window.mtm());
    Bool::new(main_window(&app).is_some_and(|main| &*main == window))
}

/// These three keep the app from getting in the way of whoever uses the Mac.
extern "C-unwind" fn stay_behind(_: &NSApplication, _: Sel, _: Bool) {}

extern "C-unwind" fn keep_policy(_: &NSApplication, _: Sel, _: isize) -> Bool {
    Bool::YES
}

extern "C-unwind" fn show_unseen(window: &NSWindow, sel: Sel, sender: *mut AnyObject) {
    window.setAlphaValue(0.0);
    window.setIgnoresMouseEvents(true);
    type Show = extern "C-unwind" fn(&NSWindow, Sel, *mut AnyObject);
    let show = SHOW.with(|show| *show.get().unwrap());
    // SAFETY: the method that this function replaces.
    unsafe { std::mem::transmute::<Imp, Show>(show)(window, sel, sender) };
}

/// Stands in for the clipboard, so that the real one keeps what is on it.
extern "C-unwind" fn clipboard(_: &AnyClass, _: Sel) -> *mut NSPasteboard {
    CLIPBOARD.with(|clipboard| {
        let clipboard = clipboard.get_or_init(NSPasteboard::pasteboardWithUniqueName);
        Retained::autorelease_return(clipboard.clone())
    })
}

/// Puts one of the functions above in the place of a method, and gives the method.
fn stand_in(class: &AnyClass, method: Sel, function: *const ()) -> Imp {
    let method = class.instance_method(method).unwrap();
    // SAFETY: the function takes and returns what the method does.
    unsafe { method.set_implementation(std::mem::transmute::<*const (), Imp>(function)) }
}

/// Grows as long as the app is not stuck.
static TICKS: AtomicUsize = AtomicUsize::new(0);

struct Stage {
    folder: PathBuf,
    mtm: MainThreadMarker,
    step: Cell<usize>,
    /// Set while a step waits to be checked.
    since: Cell<Option<Instant>>,
    answers: Rc<RefCell<HashMap<(usize, String), String>>>,
}

impl Stage {
    fn app(&self) -> Retained<NSApplication> {
        NSApplication::sharedApplication(self.mtm)
    }

    /// Changes a file on the disk, as an editor does.
    fn edit(&self, file: &str, old: &str, new: &str) {
        let path = self.folder.join(file);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(old), "no {old} in {file}");
        fs::write(path, text.replace(old, new)).unwrap();
    }

    /// The windows behind the tabs, in the tab bar's order.
    fn windows(&self) -> Vec<Retained<NSWindow>> {
        let windows = self.app().windows();
        let group = windows
            .iter()
            .filter(|window| web(window).is_some())
            .find_map(|window| window.tabGroup());
        group.map_or(Vec::new(), |group| group.windows().to_vec())
    }

    fn titles(&self) -> Vec<String> {
        self.windows()
            .iter()
            .map(|window| window.title().to_string())
            .collect()
    }

    fn front(&self) -> Retained<NSWindow> {
        let group = self.windows()[0].tabGroup().unwrap();
        group.selectedWindow().unwrap()
    }

    fn front_title(&self) -> String {
        self.front().title().to_string()
    }

    fn zooms(&self) -> Vec<f64> {
        self.windows()
            .iter()
            .map(|window| unsafe { web(window).unwrap().pageZoom() })
            .collect()
    }

    fn panel(&self) -> Option<Retained<NSOpenPanel>> {
        self.app().modalWindow()?.downcast().ok()
    }

    fn waited(&self, time: Duration) -> bool {
        self.since.get().is_some_and(|since| since.elapsed() > time)
    }

    /// Chooses File > Open and picks these files.
    fn pick(&self, files: &[&str]) {
        PICKED.set(files.iter().map(|file| self.folder.join(file)).collect());
        let panel = NSOpenPanel::class();
        stand_in(panel, sel!(runModal), press_open as *const ());
        stand_in(panel, sel!(URLs), picked_files as *const ());
        self.choose("File", "Open…");
    }

    /// The menu items that would always be grey, because nothing answers them.
    fn dead_menu_items(&self) -> Vec<String> {
        let app = self.app();
        let answers = |action: Sel| unsafe { app.targetForAction(action) }.is_some();
        let menus = app.mainMenu().unwrap().itemArray();
        let items = menus
            .iter()
            .flat_map(|menu| menu.submenu().unwrap().itemArray());
        items
            .filter(|item| {
                !item.hasSubmenu() && item.action().is_some_and(|action| !answers(action))
            })
            .map(|item| item.title().to_string())
            .collect()
    }

    /// The search field in the tab in front, if its find bar is open.
    fn field(&self) -> Option<Retained<NSSearchField>> {
        let content = self.front().contentView()?;
        let field: Retained<NSSearchField> = find(&content)?;
        (!field.isHiddenOrHasHiddenAncestor()).then_some(field)
    }

    fn has_bar(&self) -> bool {
        self.field().is_some()
    }

    /// What the find bar has in its field, and what it says about it.
    fn bar(&self) -> (String, String) {
        let Some(field) = self.field() else {
            return ("no bar".into(), "no bar".into());
        };
        let bar = unsafe { field.superview() }.unwrap();
        let count = bar
            .subviews()
            .iter()
            .filter(|view| view.downcast_ref::<NSSearchField>().is_none())
            .find_map(|view| view.downcast::<NSTextField>().ok())
            .unwrap();
        (
            field.stringValue().to_string(),
            count.stringValue().to_string(),
        )
    }

    /// Puts the cursor into the page, as a click there does.
    fn focus_page(&self) {
        let page = web(&self.front()).unwrap();
        assert!(self.front().makeFirstResponder(Some(&page)));
    }

    fn page_has_keys(&self) -> bool {
        let responder = self.front().firstResponder();
        responder.is_some_and(|responder| responder.downcast_ref::<WKWebView>().is_some())
    }

    fn types_in_bar(&self) -> bool {
        self.field()
            .is_some_and(|field| field.currentEditor().is_some())
    }

    /// How many matches are marked, the current one, and whether it is in view.
    fn marks(&self) -> String {
        self.page(
            "(() => {
                const [found, current] = ['found', 'current'].map(name => CSS.highlights.get(name));
                const match = [...current][0], text = match?.toString();
                const { top, bottom } = match?.getBoundingClientRect() ?? {};
                return found.size + ' ' + text + ' ' + (top >= 0 && bottom <= innerHeight);
            })()",
        )
    }

    fn type_text(&self, text: &str) {
        for letter in text.chars() {
            let keys = [
                ('a', 0),
                ('b', 11),
                ('n', 45),
                ('x', 7),
                ('y', 16),
                ('z', 6),
            ];
            let (_, key) = keys.iter().find(|(known, _)| *known == letter).unwrap();
            self.keys(NOTHING, &letter.to_string(), *key);
        }
    }

    fn recent_menu(&self) -> Retained<NSMenu> {
        let title = NSString::from_str("Open Recent");
        let menu = self.menu("File").itemWithTitle(&title).unwrap();
        let menu = menu.submenu().unwrap();
        menu.delegate().unwrap().menuNeedsUpdate(&menu);
        menu
    }

    fn recent_files(&self) -> Vec<String> {
        let items = self.recent_menu().itemArray().to_vec();
        let (clear, files) = items.split_last().unwrap();
        assert_eq!(clear.title().to_string(), "Clear Menu");
        assert_eq!(clear.isEnabled(), !files.is_empty());
        let lines = files.iter().filter(|item| item.isSeparatorItem()).count();
        assert_eq!(lines, usize::from(!files.is_empty()));
        files[..files.len() - lines]
            .iter()
            .map(|item| item.title().to_string())
            .collect()
    }

    fn choose_recent(&self, title: &str) {
        let menu = self.recent_menu();
        let index = menu.indexOfItemWithTitle(&NSString::from_str(title));
        assert!(index >= 0, "no recent file {title}");
        menu.performActionForItemAtIndex(index);
    }

    /// The answer of the page in front to a script, empty until it arrives.
    /// (The app may run scripts in a page; the document itself may not.)
    fn page(&self, script: &str) -> String {
        let key = (self.step.get(), script.to_owned());
        let answers = self.answers.clone();
        let asked = key.clone();
        let done = RcBlock::new(move |answer: *mut AnyObject, _: *mut NSError| {
            if let Some(text) =
                unsafe { answer.as_ref() }.and_then(|a| a.downcast_ref::<NSString>())
            {
                answers.borrow_mut().insert(asked.clone(), text.to_string());
            }
        });
        let script = NSString::from_str(&format!("String({script})"));
        let web = web(&self.front()).unwrap();
        unsafe { web.evaluateJavaScript_completionHandler(&script, Some(&done)) };
        self.answers.borrow().get(&key).cloned().unwrap_or_default()
    }

    fn click(&self, link: &str) {
        self.page(&format!("document.querySelector(\"{link}\").click()"));
    }

    /// Clicks a link with the mouse and these keys held down.
    fn press(&self, link: &str, keys: NSEventModifierFlags) {
        let window = self.front();
        let web = web(&window).unwrap();
        let script = format!(
            "(r => (r.x + r.width / 2) + ' ' + (r.y + r.height / 2))\
             (document.querySelector(\"{link}\").getBoundingClientRect())"
        );
        let view = web.clone();
        let done = RcBlock::new(move |answer: *mut AnyObject, _: *mut NSError| {
            let answer = unsafe { answer.as_ref() }.unwrap();
            let middle = answer.downcast_ref::<NSString>().unwrap().to_string();
            let (x, y) = middle.split_once(' ').unwrap();
            let middle = NSPoint::new(x.parse().unwrap(), y.parse().unwrap());
            let event = |kind| mouse_event(kind, &view, middle, keys, &window);
            view.mouseDown(&event(NSEventType::LeftMouseDown));
            view.mouseUp(&event(NSEventType::LeftMouseUp));
        });
        let script = NSString::from_str(&script);
        unsafe { web.evaluateJavaScript_completionHandler(&script, Some(&done)) };
    }

    /// Clicks a button of the find bar, by its title or tooltip.
    fn click_button(&self, name: &str) {
        let bar = unsafe { self.field().unwrap().superview() }.unwrap();
        let named = |button: &Retained<NSButton>| {
            button.title().to_string() == name
                || button.toolTip().is_some_and(|tip| tip.to_string() == name)
        };
        let buttons = bar.subviews();
        let button = buttons
            .iter()
            .filter_map(|view| view.downcast::<NSButton>().ok())
            .find(named)
            .unwrap_or_else(|| panic!("no button {name}"));
        self.click_in(&button, button.bounds());
    }

    /// Clicks in the middle of a part of a view. The clicks go to the window, which
    /// finds the view under the mouse.
    fn click_in(&self, view: &NSView, part: NSRect) {
        let middle = NSPoint::new(
            part.origin.x + part.size.width / 2.0,
            part.origin.y + part.size.height / 2.0,
        );
        for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
            let event = mouse_event(kind, view, middle, NOTHING, &self.front());
            self.app().postEvent_atStart(&event, false);
        }
    }

    /// Presses the + button, which macOS puts in the tab bar.
    fn press_plus(&self) {
        fn plus(view: &NSView) -> Option<Retained<NSView>> {
            if view.isKindOfClass(class!(NSTabBarNewTabButton)) {
                return Some(view.retain());
            }
            view.subviews().iter().find_map(|view| plus(&view))
        }
        let page = self.front().contentView().unwrap();
        let plus = plus(&unsafe { page.superview() }.unwrap()).expect("a + button");
        let nobody = None::<&AnyObject>;
        let _: () = unsafe { msg_send![&plus, performClick: nobody] };
    }

    /// A menu, brought up to date as macOS does before it opens one.
    fn menu(&self, title: &str) -> Retained<NSMenu> {
        let bar = self.app().mainMenu().unwrap();
        let menu = bar
            .itemArray()
            .iter()
            .find_map(|item| {
                item.submenu()
                    .filter(|menu| menu.title().to_string() == title)
            })
            .unwrap();
        if let Some(delegate) = menu.delegate() {
            delegate.menuNeedsUpdate(&menu);
        }
        menu
    }

    /// Chooses a menu item, as a click on it does.
    fn choose(&self, menu: &str, title: &str) {
        let menu = self.menu(menu);
        let index = menu.indexOfItemWithTitle(&NSString::from_str(title));
        assert!(index >= 0, "no menu item {title}");
        menu.performActionForItemAtIndex(index);
    }

    /// Types a shortcut. Like a real one it goes to the window in front, and from
    /// there to the page, which hands it on to the menu bar.
    fn keys(&self, held: NSEventModifierFlags, characters: &str, key: u16) {
        // As macOS has it: ⇧⌘G comes with a small g, and the G beside it.
        let typed = if held.contains(COMMAND) {
            NSString::from_str(&characters.to_lowercase())
        } else {
            NSString::from_str(characters)
        };
        let characters = NSString::from_str(characters);
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind,
                NSPoint::ZERO,
                held,
                0.0,
                self.front().windowNumber(),
                None,
                &typed,
                &characters,
                false,
                key,
            )
            .unwrap();
            self.app().postEvent_atStart(&event, false);
        }
    }

    /// Whether keys or clicks still wait to be handled. What a step brings about in
    /// between does not count.
    fn is_busy(&self) -> bool {
        let events = NSEventMask::KeyDown | NSEventMask::LeftMouseDown | NSEventMask::LeftMouseUp;
        let mode = unsafe { NSDefaultRunLoopMode };
        self.app()
            .nextEventMatchingMask_untilDate_inMode_dequeue(events, None, mode, false)
            .is_some()
    }

    fn tick(&self) {
        TICKS.fetch_add(1, Ordering::Relaxed);
        if let Some(panel) = self.app().modalWindow() {
            panel.setAlphaValue(0.0);
        }
        let Some((name, act, check)) = STEPS.get(self.step.get()) else {
            // Closing the last tab must end the app, with success.
            if self.since.get().is_none() {
                self.since.set(Some(Instant::now()));
                println!("closing the last tab");
                CLIPBOARD.with(|clipboard| {
                    if let Some(clipboard) = clipboard.get() {
                        let _: () = unsafe { msg_send![clipboard, releaseGlobally] };
                    }
                });
                // AppKit waits until a window that closes is no longer the key one.
                ACTIVE.set(false);
                for window in self.windows() {
                    window.performClose(None);
                }
            } else if self.since.get().unwrap().elapsed() > Duration::from_secs(5) {
                println!("FAILED: the app still runs without tabs");
                exit(1);
            }
            return;
        };
        let Some(since) = self.since.get() else {
            self.since.set(Some(Instant::now()));
            act(self);
            return;
        };
        if !self.is_busy() && check(self) {
            println!("ok: {name}");
            self.step.set(self.step.get() + 1);
            self.since.set(None);
            return;
        }
        if since.elapsed() > Duration::from_secs(5) {
            println!(
                "FAILED: {name}\n  tabs: {:?}\n  in front: {}\n  find bar: {:?}\n  \
                 keys go to: {:?}\n  recent files: {:?}",
                self.titles(),
                self.front_title(),
                self.bar(),
                self.front().firstResponder(),
                self.recent_files()
            );
            for ((_, script), answer) in self
                .answers
                .borrow()
                .iter()
                .filter(|((step, _), _)| *step == self.step.get())
            {
                println!("  {script} gave {answer:?}");
            }
            exit(1);
        }
    }
}

fn mouse_event(
    kind: NSEventType,
    view: &NSView,
    place: NSPoint,
    held: NSEventModifierFlags,
    window: &NSWindow,
) -> Retained<NSEvent> {
    NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        view.convertPoint_toView(place, None),
        held,
        0.0,
        window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .unwrap()
}

/// Each tick is a timer of its own. A repeating one would stand still while the
/// step that opened the Open panel waits for it.
fn tick_soon(stage: &Rc<Stage>) {
    let stage = stage.clone();
    let tick = RcBlock::new(move |_| {
        tick_soon(&stage);
        stage.tick();
    });
    // SAFETY: the timer runs on this thread, also while a panel is up.
    unsafe {
        let timer = NSTimer::timerWithTimeInterval_repeats_block(0.02, false, &tick);
        NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes);
    }
}

fn web(window: &NSWindow) -> Option<Retained<WKWebView>> {
    let content = window.contentView()?;
    find(&content)
}

/// The first view of this kind in a view.
fn find<T: DowncastTarget + 'static>(view: &NSView) -> Option<Retained<T>> {
    view.subviews()
        .iter()
        .find_map(|view| find(&view).or_else(|| view.downcast().ok()))
}

fn picture(size: u32) -> String {
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size}\" height=\"{size}\"/>")
}

/// Serves a picture as a web site would, and gives its address.
fn picture_server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            let mut connection = connection.unwrap();
            let _ = connection.read(&mut [0; 4096]);
            let _ = write!(
                connection,
                "HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml\r\nConnection: close\r\n\r\n{}",
                picture(10)
            );
        }
    });
    address
}

fn write_documents(folder: &Path) {
    let web = format!("![]({})\n\n", picture_server());
    let start = "# Start\n\n**bold** ![](img/a%20b.svg) <img src=\"img/c.svg\"> ![](img/none.png)\n\n\
        <svg onload=\"document.title='RAN'\"></svg><p></p>\n\n\
        <script>document.title = 'RAN'</script>\n\n\
        [down](#far-down) [other](sub%20folder/other%20%231.md)\n\n";
    let filler = "Text to scroll past.\n\n".repeat(80);
    fs::create_dir_all(folder.join("img")).unwrap();
    fs::create_dir_all(folder.join("sub folder")).unwrap();
    fs::create_dir_all(folder.join("one")).unwrap();
    fs::create_dir_all(folder.join("two")).unwrap();
    fs::write(
        folder.join("start.md"),
        format!("{start}{web}{filler}## Far down\n\n{filler}"),
    )
    .unwrap();
    fs::write(
        folder.join("sub folder/other #1.md"),
        "# Other\n\n[back](../start.md) [gone](gone.md)\n",
    )
    .unwrap();
    fs::write(
        folder.join("find.md"),
        format!(
            "# Look for it\n\nA **ban**ana, two Bananas and Crème.\n\n{filler}\
             <details><summary>More</summary>\n\nA hidden banana.\n\n</details>\n"
        ),
    )
    .unwrap();
    fs::write(folder.join("one/README.md"), "# One\n").unwrap();
    fs::write(folder.join("two/README.md"), "# Two\n").unwrap();
    fs::write(folder.join("one/third.md"), "# Third\n").unwrap();
    fs::write(
        folder.join("two/fourth.md"),
        "# Fourth\n\n[web](https://example.com/a?b=c#d) [notes](notes.txt) \
         <a href=\"../one/third.md\" target=\"_blank\">third</a>\n",
    )
    .unwrap();
    fs::write(folder.join("two/notes.txt"), "Notes\n").unwrap();
    for (name, size) in [("a b.svg", 30), ("c.svg", 20)] {
        fs::write(folder.join("img").join(name), picture(size)).unwrap();
    }
}

fn main() {
    // The app runs in a process of its own. This one sees whether it quits
    // properly, and cleans up.
    if let Some(folder) = std::env::var_os(FOLDER) {
        return run_app(folder.into());
    }
    let folder = std::env::temp_dir().join(format!("mdreader-window-{}", std::process::id()));
    write_documents(&folder);
    let program = std::env::current_exe().unwrap();
    let name = program.file_name().unwrap();
    let settings = |action: &str| Command::new("defaults").arg(action).arg(name).output();
    // Left by a run that did not get to its end.
    let _ = settings("delete");
    let status = Command::new(&program)
        .env(FOLDER, &folder)
        .status()
        .unwrap();
    let kept = settings("read").unwrap().stdout;
    fs::remove_dir_all(&folder).unwrap();
    // macOS remembers for every program whether to show the tab bar, and for
    // this one the recent files.
    let _ = settings("delete");
    std::thread::sleep(Duration::from_secs(1));
    let file = Path::new("Library/Preferences")
        .join(name)
        .with_extension("plist");
    let _ = fs::remove_file(std::env::home_dir().unwrap().join(file));
    if !status.success() {
        println!("FAILED: the app ended with {status}");
        exit(1);
    }
    println!("ok: the app quits with its last tab");
    if !String::from_utf8_lossy(&kept).contains("one/third.md") {
        println!("FAILED: the recent files are not kept for the next start");
        exit(1);
    }
    println!("ok: the recent files are kept for the next start");
}

fn run_app(folder: PathBuf) {
    let mtm = MainThreadMarker::new().unwrap();
    let folder = folder.canonicalize().unwrap();
    let files = ["start.md", "one/README.md", "two/README.md"].map(|name| folder.join(name));
    let space = NSWorkspace::class();
    stand_in(space, sel!(openURL:), open_url as *const ());
    stand_in(
        space,
        sel!(activateFileViewerSelectingURLs:),
        show_files as *const (),
    );
    NSApplication::sharedApplication(mtm)
        .setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let app = NSApplication::class();
    stand_in(app, sel!(setActivationPolicy:), keep_policy as *const ());
    stand_in(
        app,
        sel!(activateIgnoringOtherApps:),
        stay_behind as *const (),
    );
    stand_in(app, sel!(isActive), is_active as *const ());
    stand_in(app, sel!(keyWindow), give_key_window as *const ());
    stand_in(app, sel!(mainWindow), give_main_window as *const ());
    let window = NSWindow::class();
    stand_in(window, sel!(isKeyWindow), is_key_window as *const ());
    stand_in(window, sel!(isMainWindow), is_main_window as *const ());
    let show = stand_in(
        window,
        sel!(makeKeyAndOrderFront:),
        show_unseen as *const (),
    );
    SHOW.with(|old| old.set(show).unwrap());
    let pasteboard = NSPasteboard::class().metaclass();
    stand_in(pasteboard, sel!(generalPasteboard), clipboard as *const ());
    tick_soon(&Rc::new(Stage {
        folder: folder.clone(),
        mtm,
        step: Cell::new(0),
        since: Cell::new(None),
        answers: Rc::default(),
    }));
    std::thread::spawn(|| {
        loop {
            let before = TICKS.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_secs(5));
            if TICKS.load(Ordering::Relaxed) == before {
                println!("FAILED: the app is stuck");
                exit(1);
            }
        }
    });
    devesh_md_reader::mac::run(files.to_vec(), folder);
}
