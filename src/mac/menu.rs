//! The menu bar. Items have no target: AppKit offers each action to the page
//! in front, then its window, the application and last the app's own object
//! (`App`), and greys out items that nothing answers.

use objc2::rc::Retained;
use objc2::runtime::{ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSMenu, NSMenuDelegate, NSMenuItem};
use objc2_foundation::NSString;

const COMMAND: NSEventModifierFlags = NSEventModifierFlags::Command;
const OPTION: NSEventModifierFlags = NSEventModifierFlags::Option;
const CONTROL: NSEventModifierFlags = NSEventModifierFlags::Control;
const SHIFT: NSEventModifierFlags = NSEventModifierFlags::Shift;

const EDIT: &str = "Edit";

/// Shift and Tab together make a character of their own.
const SHIFT_TAB: &str = "\u{19}";

/// Gives the app its menu bar. The delegate gets to call `tidy`.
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
    let file = [
        item("New Tab", sel!(newWindowForTab:), "t"),
        item("Open…", sel!(openDocument:), "o"),
        line(),
        item("Close Tab", sel!(performClose:), "w"),
    ];
    let edit = [
        item("Copy", sel!(copy:), "c"),
        item("Select All", sel!(selectAll:), "a"),
    ];
    // ⌘+ also works without Shift.
    let zoom_in = item("Zoom In", sel!(zoomIn:), "=");
    zoom_in.setHidden(true);
    zoom_in.setAllowsKeyEquivalentWhenHidden(true);
    let view = [
        item("Reload", sel!(reload:), "r"),
        line(),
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

/// Takes out what macOS adds to a menu of ours that is about to open, but has no
/// place in this app.
pub fn tidy(menu: &NSMenu) {
    for item in menu.itemArray() {
        let action = item.action();
        let is = |known: &[Sel]| action.is_some_and(|action| known.contains(&action));
        let unwanted = if menu.title().to_string() == EDIT {
            // Dictation, emoji, writing tools: documents are only read here.
            !is(&[sel!(copy:), sel!(selectAll:)])
        } else {
            // The items for this that are always there are our own.
            is(&[sel!(selectNextTab:), sel!(selectPreviousTab:)])
        };
        if unwanted {
            menu.removeItem(&item);
        }
    }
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
