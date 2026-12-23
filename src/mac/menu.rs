//! The menu bar. Items have no target: AppKit offers each action to the page
//! in front, then its window, the application and last the app's own object
//! (`App`), and greys out items that nothing answers.

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuDelegate, NSMenuItem};
use objc2_foundation::{NSInteger, NSString};

use super::recent;
use crate::address::{self, Address};

const COMMAND: NSEventModifierFlags = NSEventModifierFlags::Command;
const OPTION: NSEventModifierFlags = NSEventModifierFlags::Option;
const CONTROL: NSEventModifierFlags = NSEventModifierFlags::Control;
const SHIFT: NSEventModifierFlags = NSEventModifierFlags::Shift;

const EDIT: &str = "Edit";
const RECENT: &str = "Open Recent";

/// The tag of the Edit menu's own items; those that macOS adds have none.
const OURS: NSInteger = 1;

/// Shift and Tab together make a character of their own.
const SHIFT_TAB: &str = "\u{19}";

/// Gives the app its menu bar. The delegate gets to call `update`.
pub fn install(
    app: &NSApplication,
    delegate: &ProtocolObject<dyn NSMenuDelegate>,
    mtm: MainThreadMarker,
) {
    let name = env!("CARGO_PKG_NAME");
    let line = || NSMenuItem::separatorItem(mtm);
    // Items chosen with ⌘ and a key, or without a key.
    let item = |title: &str, action, key| new_item(title, action, key, COMMAND, mtm);
    let keys = |title: &str, action, key, held| new_item(title, action, key, held, mtm);

    let about = format!("About {name}");
    let application = [
        item(&about, sel!(orderFrontStandardAboutPanel:), ""),
        line(),
        item(&format!("Hide {name}"), sel!(hide:), "h"),
        keys(
            "Hide Others",
            sel!(hideOtherApplications:),
            "h",
            COMMAND | OPTION,
        ),
        item("Show All", sel!(unhideAllApplications:), ""),
        line(),
        item(&format!("Quit {name}"), sel!(terminate:), "q"),
    ];
    let recent = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(RECENT));
    recent.setDelegate(Some(delegate));
    recent.setAutoenablesItems(false);
    let open_recent = NSMenuItem::new(mtm);
    open_recent.setTitle(&NSString::from_str(RECENT));
    open_recent.setSubmenu(Some(&recent));
    let file = [
        item("New Tab", sel!(newWindowForTab:), "t"),
        item("Open…", sel!(openDocument:), "o"),
        open_recent,
        line(),
        item("Reload", sel!(reload:), "r"),
        item("Close Tab", sel!(performClose:), "w"),
    ];
    // Cut and Paste are for the find bar.
    let edit = [
        item("Cut", sel!(cut:), "x"),
        item("Copy", sel!(copy:), "c"),
        item("Paste", sel!(paste:), "v"),
        item("Select All", sel!(selectAll:), "a"),
        line(),
        item("Find…", sel!(showFindBar:), "f"),
        item("Find Next", sel!(findNext:), "g"),
        keys("Find Previous", sel!(findPrevious:), "G", COMMAND | SHIFT),
    ];
    for item in &edit {
        item.setTag(OURS);
    }
    // ⌘+ also works without Shift.
    let zoom_in = item("Zoom In", sel!(zoomIn:), "=");
    zoom_in.setHidden(true);
    zoom_in.setAllowsKeyEquivalentWhenHidden(true);
    let view = [
        item("Actual Size", sel!(zoomToActualSize:), "0"),
        item("Zoom In", sel!(zoomIn:), "+"),
        zoom_in,
        item("Zoom Out", sel!(zoomOut:), "-"),
        line(),
        keys(
            "Enter Full Screen",
            sel!(toggleFullScreen:),
            "f",
            COMMAND | CONTROL,
        ),
    ];
    let go = [
        item("Back", sel!(goBack:), "["),
        item("Forward", sel!(goForward:), "]"),
    ];
    let window = [
        item("Minimize", sel!(performMiniaturize:), "m"),
        item("Zoom", sel!(performZoom:), ""),
        line(),
        keys(
            "Show Previous Tab",
            sel!(showPreviousTab:),
            SHIFT_TAB,
            CONTROL | SHIFT,
        ),
        keys("Show Next Tab", sel!(showNextTab:), "\t", CONTROL),
    ];

    let bar = NSMenu::new(mtm);
    let add = |title: &str, items: &[Retained<NSMenuItem>]| {
        let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        for item in items {
            menu.addItem(item);
        }
        let item = NSMenuItem::new(mtm);
        item.setSubmenu(Some(&menu));
        bar.addItem(&item);
        menu
    };
    add(name, &application);
    add("File", &file);
    add(EDIT, &edit).setDelegate(Some(delegate));
    add("View", &view);
    add("Go", &go);
    let window_menu = add("Window", &window);

    app.setMainMenu(Some(&bar));
    window_menu.setDelegate(Some(delegate));
    // AppKit lists the open tabs here.
    app.setWindowsMenu(Some(&window_menu));
}

/// Brings a menu of ours that is about to open up to date.
pub fn update(menu: &NSMenu, mtm: MainThreadMarker) {
    match menu.title().to_string().as_str() {
        RECENT => list_recent(menu, mtm),
        // Not dictation, emoji and writing tools: documents are only read here.
        EDIT => remove(menu, |item| item.tag() != OURS),
        // The items for this that are always there are our own.
        _ => remove(menu, |item| {
            [sel!(selectNextTab:), sel!(selectPreviousTab:)]
                .iter()
                .any(|action| item.action() == Some(*action))
        }),
    }
}

/// Takes out what macOS adds to a menu, but has no place in this app.
fn remove(menu: &NSMenu, unwanted: impl Fn(&NSMenuItem) -> bool) {
    for item in menu.itemArray() {
        if unwanted(&item) {
            menu.removeItem(&item);
        }
    }
}

fn list_recent(menu: &NSMenu, mtm: MainThreadMarker) {
    menu.removeAllItems();
    let files: Vec<Address> = recent::files().into_iter().map(Address::File).collect();
    for (file, title) in files.iter().zip(address::titles(&files)) {
        let Address::File(path) = file else { continue };
        let path = NSString::from_str(&path.to_string_lossy());
        let item = new_item(&title, sel!(openRecentFile:), "", COMMAND, mtm);
        // SAFETY: the item may hold any object.
        unsafe { item.setRepresentedObject(Some(&path)) };
        item.setToolTip(Some(&path));
        menu.addItem(&item);
    }
    if !files.is_empty() {
        menu.addItem(&NSMenuItem::separatorItem(mtm));
    }
    let clear = new_item("Clear Menu", sel!(clearRecentFiles:), "", COMMAND, mtm);
    clear.setEnabled(!files.is_empty());
    menu.addItem(&clear);
}

fn new_item(
    title: &str,
    action: Sel,
    key: &str,
    held: NSEventModifierFlags,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    // SAFETY: every action takes the sender as its one argument.
    let item = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(title),
            Some(action),
            &NSString::from_str(key),
        )
    };
    item.setKeyEquivalentModifierMask(held);
    item
}
