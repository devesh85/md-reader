//! The macOS side: one native window tab per document, each with a WebKit view
//! that gets its page from `serve`.
//!
//! macOS draws the tab bar itself, and lets tabs be reordered, dragged out into
//! windows of their own and merged again. To AppKit every tab is a window.
#![allow(unsafe_code)]

mod find;
mod menu;
mod recent;

use std::cell::{Cell, OnceCell, RefCell};
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSApplicationDelegate, NSBackingStoreType,
    NSControl, NSControlTextEditingDelegate, NSEvent, NSEventModifierFlags, NSMenu, NSMenuDelegate,
    NSMenuItem, NSModalResponseOK, NSOpenPanel, NSScreen, NSSearchFieldDelegate,
    NSTextFieldDelegate, NSTextView, NSWindow, NSWindowDelegate, NSWindowOrderingMode,
    NSWindowStyleMask, NSWindowTabbingMode, NSWorkspace,
};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSHTTPURLResponse, NSNotification, NSObject, NSObjectProtocol,
    NSPoint, NSRect, NSSize, NSString, NSURL, NSURLRequest, ns_string,
};
use objc2_uniform_type_identifiers::UTType;
use objc2_web_kit::{
    WKNavigation, WKNavigationAction, WKNavigationActionPolicy, WKNavigationDelegate,
    WKNavigationType, WKUIDelegate, WKURLSchemeHandler, WKURLSchemeTask, WKWebView,
    WKWebViewConfiguration, WKWebsiteDataStore, WKWindowFeatures,
};

use self::find::{FindBar, Step};
use crate::address::{self, Address, Follow, MARKDOWN_EXTENSIONS, SCHEME};
use crate::serve::{self, Reply};

/// Shows the files in tabs, or a blank tab if there are none, and runs until
/// the app quits. `folder` is where File > Open starts. Main thread only.
pub fn run(files: Vec<PathBuf>, folder: PathBuf) {
    let mtm = MainThreadMarker::new().expect("the app runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = App::new(files, folder, mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    app.run();
}

struct Tab {
    window: Retained<NSWindow>,
    web: Retained<WKWebView>,
    find: FindBar,
    address: RefCell<Address>,
}

struct State {
    tabs: RefCell<Vec<Rc<Tab>>>,
    configuration: OnceCell<Retained<WKWebViewConfiguration>>,
    /// Text size, the same in every tab; 1 is normal.
    zoom: Cell<f64>,
    /// What was last searched for. The find bar of any tab starts with it.
    sought: RefCell<String>,
    files: Vec<PathBuf>,
    folder: PathBuf,
}

define_class!(
    /// The window of a tab, which knows the page in it.
    // SAFETY: NSWindow may be subclassed, and Window has no Drop.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Retained<WKWebView>]
    struct Window;

    impl Window {
        /// Offers shortcuts to the menu bar before the page sees them, because
        /// WebKit keeps some for itself: ⌃⇥, for one.
        #[unsafe(method(performKeyEquivalent:))]
        fn shortcut(&self, event: &NSEvent) -> bool {
            let menu = NSApplication::sharedApplication(self.mtm()).mainMenu();
            menu.is_some_and(|menu| menu.performKeyEquivalent(event))
                // SAFETY: the method this one replaces.
                || unsafe { msg_send![super(self), performKeyEquivalent: event] }
        }

        /// Lets menu items for the page, such as Reload, reach it while the cursor
        /// is in the find bar.
        #[unsafe(method_id(supplementalTargetForAction:sender:))]
        fn other_target(
            &self,
            action: Sel,
            sender: Option<&AnyObject>,
        ) -> Option<Retained<AnyObject>> {
            let web = self.ivars();
            if web.respondsToSelector(action) {
                Some(web.clone().into())
            } else {
                // SAFETY: the method this one replaces.
                unsafe {
                    msg_send![super(self), supplementalTargetForAction: action, sender: sender]
                }
            }
        }
    }
);

define_class!(
    // SAFETY: NSObject asks nothing of its subclasses, and App has no Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = State]
    struct App;

    // SAFETY: this protocol asks for nothing more.
    unsafe impl NSObjectProtocol for App {}

    // SAFETY: the signatures here and below are those of the protocols.
    unsafe impl NSApplicationDelegate for App {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &NSNotification) {
            self.start();
        }

        // Closing the last tab gives the terminal its prompt back.
        #[unsafe(method(applicationShouldTerminateAfterLastWindowClosed:))]
        fn quits_with_the_last_tab(&self, _: &NSApplication) -> bool {
            true
        }
    }

    unsafe impl NSWindowDelegate for App {
        #[unsafe(method(windowWillClose:))]
        fn closing(&self, notification: &NSNotification) {
            if let Some(window) = notification.object() {
                self.forget(&window);
            }
        }
    }

    unsafe impl NSMenuDelegate for App {
        #[unsafe(method(menuNeedsUpdate:))]
        fn opening(&self, menu: &NSMenu) {
            menu::update(menu, self.mtm());
        }
    }

    unsafe impl NSControlTextEditingDelegate for App {
        #[unsafe(method(controlTextDidBeginEditing:))]
        fn starts_typing(&self, _: &NSNotification) {
            if let Some(tab) = self.current() {
                tab.find.take_literally();
            }
        }

        #[unsafe(method(controlTextDidChange:))]
        fn typed(&self, _: &NSNotification) {
            if let Some(tab) = self.current() {
                self.ivars().sought.replace(tab.find.text());
                tab.find.search(Step::Nearest);
            }
        }

        #[unsafe(method(control:textView:doCommandBySelector:))]
        fn pressed(&self, _: &NSControl, _: &NSTextView, command: Sel) -> bool {
            let (enter, escape) = (sel!(insertNewline:), sel!(cancelOperation:));
            if command == enter {
                let event = NSApplication::sharedApplication(self.mtm()).currentEvent();
                let held =
                    event.map_or(NSEventModifierFlags::empty(), |event| event.modifierFlags());
                self.find(if held.contains(NSEventModifierFlags::Shift) {
                    Step::Previous
                } else {
                    Step::Next
                });
            } else if command == escape {
                self.close_find_bar();
            }
            command == enter || command == escape
        }
    }

    unsafe impl NSTextFieldDelegate for App {}
    unsafe impl NSSearchFieldDelegate for App {}

    unsafe impl WKURLSchemeHandler for App {
        #[unsafe(method(webView:startURLSchemeTask:))]
        fn asked(&self, _: &WKWebView, task: &ProtocolObject<dyn WKURLSchemeTask>) {
            answer(task);
        }

        // `answer` finishes every task before it returns: nothing to stop.
        #[unsafe(method(webView:stopURLSchemeTask:))]
        fn stopped(&self, _: &WKWebView, _: &ProtocolObject<dyn WKURLSchemeTask>) {}
    }

    unsafe impl WKNavigationDelegate for App {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn leaving(
            &self,
            web: &WKWebView,
            action: &WKNavigationAction,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let policy = if self.follow(web, action) {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            };
            decide.call((policy,));
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn arrived(&self, web: &WKWebView, _: Option<&WKNavigation>) {
            // SAFETY: a plain getter.
            let address = unsafe { web.URL() }.and_then(|url| Address::parse(&text(&url)));
            if let (Some(tab), Some(address)) = (self.tab_of(web), address) {
                if let Address::File(path) = &address
                    && path.is_file()
                {
                    recent::add(path);
                }
                tab.address.replace(address);
                self.name_tabs();
            }
        }

        // The find bar stays open, and the page is a new one to it.
        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, web: &WKWebView, _: Option<&WKNavigation>) {
            if let Some(tab) = self.tab_of(web).filter(|tab| tab.find.is_open()) {
                tab.find.search(Step::Stay);
            }
        }

        // WebKit draws pages in processes of its own; if one dies, start over.
        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, web: &WKWebView) {
            // SAFETY: called on the main thread, like everything here.
            unsafe { web.reload() };
        }
    }

    unsafe impl WKUIDelegate for App {
        // "Open Link in New Window" in the menu of a link.
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn new_window(
            &self,
            web: &WKWebView,
            _: &WKWebViewConfiguration,
            action: &WKNavigationAction,
            _: &WKWindowFeatures,
        ) -> Option<Retained<WKWebView>> {
            self.follow(web, action);
            None
        }
    }

    /// What the menu items (see `menu`) and the tab bar's + button do.
    impl App {
        #[unsafe(method(newWindowForTab:))]
        fn new_tab(&self, _: Option<&AnyObject>) {
            self.open_blank();
        }

        #[unsafe(method(openDocument:))]
        fn choose_files(&self, _: Option<&AnyObject>) {
            self.open(&self.ask_for_files());
        }

        #[unsafe(method(openRecentFile:))]
        fn open_recent(&self, item: &NSMenuItem) {
            let path = item.representedObject();
            if let Some(path) = path.and_then(|path| path.downcast::<NSString>().ok()) {
                self.open(&[path.to_string().into()]);
            }
        }

        #[unsafe(method(clearRecentFiles:))]
        fn clear_recent(&self, _: Option<&AnyObject>) {
            recent::clear();
        }

        #[unsafe(method(showFindBar:))]
        fn open_find_bar(&self, _: Option<&AnyObject>) {
            match self.current() {
                Some(tab) if tab.find.is_open() => tab.find.focus(),
                _ => self.find(Step::Stay),
            }
        }

        #[unsafe(method(hideFindBar:))]
        fn done(&self, _: Option<&AnyObject>) {
            self.close_find_bar();
        }

        #[unsafe(method(findNext:))]
        fn find_next(&self, _: Option<&AnyObject>) {
            self.find(Step::Next);
        }

        #[unsafe(method(findPrevious:))]
        fn find_previous(&self, _: Option<&AnyObject>) {
            self.find(Step::Previous);
        }

        #[unsafe(method(showPreviousTab:))]
        fn previous_tab(&self, _: Option<&AnyObject>) {
            self.move_along(-1);
        }

        #[unsafe(method(showNextTab:))]
        fn next_tab(&self, _: Option<&AnyObject>) {
            self.move_along(1);
        }

        #[unsafe(method(zoomIn:))]
        fn zoom_in(&self, _: Option<&AnyObject>) {
            self.zoom((self.ivars().zoom.get() * 1.1).min(3.0));
        }

        #[unsafe(method(zoomOut:))]
        fn zoom_out(&self, _: Option<&AnyObject>) {
            self.zoom((self.ivars().zoom.get() / 1.1).max(0.5));
        }

        #[unsafe(method(zoomToActualSize:))]
        fn zoom_reset(&self, _: Option<&AnyObject>) {
            self.zoom(1.0);
        }
    }
);

impl App {
    fn new(files: Vec<PathBuf>, folder: PathBuf, mtm: MainThreadMarker) -> Retained<App> {
        let this = App::alloc(mtm).set_ivars(State {
            tabs: RefCell::default(),
            configuration: OnceCell::new(),
            zoom: Cell::new(1.0),
            sought: RefCell::default(),
            files,
            folder,
        });
        // SAFETY: NSObject's init.
        unsafe { msg_send![super(this), init] }
    }

    fn start(&self) {
        let app = NSApplication::sharedApplication(self.mtm());
        // A program without an app bundle gets no Dock icon or menu bar otherwise.
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        menu::install(&app, ProtocolObject::from_ref(self), self.mtm());

        let files = &self.ivars().files;
        if files.is_empty() {
            self.open_blank();
        } else {
            self.open(files);
        }
        // Without "ignoring other apps" the terminal would stay in front.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }

    /// A copy of the list, so that nothing stays borrowed while AppKit calls
    /// back into the app.
    fn tabs(&self) -> Vec<Rc<Tab>> {
        self.ivars().tabs.borrow().clone()
    }

    fn tab_of(&self, web: &WKWebView) -> Option<Rc<Tab>> {
        self.tabs().into_iter().find(|tab| &*tab.web == web)
    }

    /// The tab in front. No window is the main one until the app is active: then
    /// it is the tab selected in the tab bar.
    fn current(&self) -> Option<Rc<Tab>> {
        let tabs = self.tabs();
        let main = NSApplication::sharedApplication(self.mtm()).mainWindow();
        let selected = || tabs.first()?.window.tabGroup()?.selectedWindow();
        let window = main.or_else(selected);
        tabs.iter()
            .find(|tab| Some(&tab.window) == window.as_ref())
            .or(tabs.last())
            .cloned()
    }

    fn open_blank(&self) {
        let tab = self.add_tab(self.current().as_deref(), &Address::Blank.url());
        tab.window.makeKeyAndOrderFront(None);
    }

    /// Opens files and shows the first. A file that already has a tab is
    /// reloaded there; the current tab is used if it is blank.
    fn open(&self, files: &[PathBuf]) {
        let mut first = None;
        let mut last = self.current();
        for file in files {
            let address = Address::File(address::locate(file).unwrap_or_else(|_| file.clone()));
            let shows = |tab: &Rc<Tab>, address| *tab.address.borrow() == address;
            let tab = if let Some(tab) = self
                .tabs()
                .into_iter()
                .find(|tab| shows(tab, address.clone()))
            {
                // SAFETY: called on the main thread, like everything here.
                unsafe { tab.web.reload() };
                tab
            } else if let Some(tab) = last.clone().filter(|tab| shows(tab, Address::Blank)) {
                self.load(&tab, &address.url());
                tab
            } else {
                self.add_tab(last.as_deref(), &address.url())
            };
            first.get_or_insert_with(|| tab.clone());
            last = Some(tab);
        }
        if let Some(tab) = first {
            tab.window.makeKeyAndOrderFront(None);
        }
    }

    fn add_tab(&self, beside: Option<&Tab>, url: &str) -> Rc<Tab> {
        let mtm = self.mtm();
        let frame = first_frame(mtm);
        // SAFETY: the web view keeps weak references to its delegates.
        let web = unsafe {
            let web = WKWebView::initWithFrame_configuration(
                WKWebView::alloc(mtm),
                frame,
                self.configuration(),
            );
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(self)));
            web.setUIDelegate(Some(ProtocolObject::from_ref(self)));
            web.setAllowsBackForwardNavigationGestures(true);
            web.setPageZoom(self.ivars().zoom.get());
            web
        };
        let find = FindBar::new(&web, ProtocolObject::from_ref(self), mtm);

        let style = NSWindowStyleMask::Titled
            | NSWindowStyleMask::Closable
            | NSWindowStyleMask::Miniaturizable
            | NSWindowStyleMask::Resizable;
        // SAFETY: NSWindow's init. The window is not released when closed, because
        // `Tab` owns it.
        let window = unsafe {
            let window: Retained<Window> = msg_send![
                super(Window::alloc(mtm).set_ivars(web.clone())),
                initWithContentRect: frame,
                styleMask: style,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ];
            window.setReleasedWhenClosed(false);
            window.into_super()
        };
        window.setContentMinSize(NSSize::new(320.0, 240.0));
        window.setTabbingMode(NSWindowTabbingMode::Preferred);
        window.setRestorable(false);
        window.setDelegate(Some(ProtocolObject::from_ref(self)));
        window.setContentView(Some(&find.view));
        // So that keys scroll the page and menu items reach the web view.
        window.makeFirstResponder(Some(&web));

        let tab = Rc::new(Tab {
            window,
            web,
            find,
            address: RefCell::new(Address::Blank),
        });
        self.ivars().tabs.borrow_mut().push(tab.clone());
        if let Some(beside) = beside {
            beside
                .window
                .addTabbedWindow_ordered(&tab.window, NSWindowOrderingMode::Above);
        } else {
            // macOS shows the tab bar, and the + button in it, for one tab only
            // if asked to. This also holds when all but one are closed.
            tab.window.toggleTabBar(None);
        }
        self.load(&tab, url);
        tab
    }

    /// Shows the tab this many places along the tab bar, going round at its ends.
    fn move_along(&self, places: isize) {
        let Some(group) = self.current().and_then(|tab| tab.window.tabGroup()) else {
            return;
        };
        let windows = group.windows().to_vec();
        let front = group.selectedWindow();
        if let Some(here) = windows
            .iter()
            .position(|window| Some(window) == front.as_ref())
        {
            let there = (here as isize + places).rem_euclid(windows.len() as isize);
            windows[there as usize].makeKeyAndOrderFront(None);
        }
    }

    /// The settings every web view shares.
    fn configuration(&self) -> &WKWebViewConfiguration {
        self.ivars().configuration.get_or_init(|| {
            let mtm = self.mtm();
            // SAFETY: the scheme is a valid one that WebKit does not handle.
            unsafe {
                let configuration = WKWebViewConfiguration::new(mtm);
                configuration.setURLSchemeHandler_forURLScheme(
                    Some(ProtocolObject::from_ref(self)),
                    &NSString::from_str(SCHEME),
                );
                // Documents are for reading: no scripts, and nothing (cookies,
                // caches) is kept on disk.
                configuration
                    .defaultWebpagePreferences()
                    .setAllowsContentJavaScript(false);
                configuration.setWebsiteDataStore(&WKWebsiteDataStore::nonPersistentDataStore(mtm));
                configuration
            }
        })
    }

    fn load(&self, tab: &Tab, url: &str) {
        let Some(address) = Address::parse(url) else {
            return;
        };
        tab.address.replace(address);
        self.name_tabs();
        if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
            // SAFETY: called on the main thread, like everything here.
            unsafe { tab.web.loadRequest(&NSURLRequest::requestWithURL(&url)) };
        }
    }

    /// Names every tab after its file, and says in the title bar and the tab's
    /// tooltip where the file is.
    fn name_tabs(&self) {
        let tabs = self.tabs();
        let addresses: Vec<Address> = tabs
            .iter()
            .map(|tab| tab.address.borrow().clone())
            .collect();
        for ((tab, address), title) in tabs.iter().zip(&addresses).zip(address::titles(&addresses))
        {
            let file = match address {
                Address::Blank => None,
                Address::File(path) => Some(path.as_path()),
            };
            tab.window.setTitle(&NSString::from_str(&title));
            tab.window.setSubtitle(&NSString::from_str(
                &file.map(address::folder_name).unwrap_or_default(),
            ));
            tab.window.setRepresentedURL(file.map(file_url).as_deref());
            tab.window.tab().setToolTip(
                file.map(|file| NSString::from_str(&file.to_string_lossy()))
                    .as_deref(),
            );
        }
    }

    /// Acts on a request to leave a page. True lets the web view go there.
    fn follow(&self, web: &WKWebView, action: &WKNavigationAction) -> bool {
        // SAFETY: plain getters.
        let (url, frame, clicked, asks_for_tab) = unsafe {
            let middle_button = 4;
            (
                action.request().URL(),
                action.targetFrame(),
                action.navigationType() == WKNavigationType::LinkActivated,
                action
                    .modifierFlags()
                    .contains(NSEventModifierFlags::Command)
                    || action.buttonNumber() == middle_button,
            )
        };
        let Some(url) = url else {
            return false;
        };
        // SAFETY: a plain getter.
        if frame
            .as_ref()
            .is_some_and(|frame| !unsafe { frame.isMainFrame() })
        {
            return false;
        }
        match address::follow(&text(&url), clicked, asks_for_tab || frame.is_none()) {
            Follow::Here => true,
            Follow::NewTab(url) => {
                let tab = self.add_tab(self.tab_of(web).as_deref(), &url);
                // As in browsers, ⌘-click opens the tab in the background.
                if !asks_for_tab {
                    tab.window.makeKeyAndOrderFront(None);
                }
                false
            }
            Follow::Browser => {
                NSWorkspace::sharedWorkspace().openURL(&url);
                false
            }
            // A file that is gone gets the page that says so.
            Follow::Finder(path) => {
                let there = path.exists();
                if there {
                    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(
                        &NSArray::from_retained_slice(&[file_url(&path)]),
                    );
                }
                !there
            }
            Follow::Ignore => false,
        }
    }

    /// The File > Open panel: Markdown files only, as many as you like.
    fn ask_for_files(&self) -> Vec<PathBuf> {
        let panel = NSOpenPanel::openPanel(self.mtm());
        panel.setAllowsMultipleSelection(true);
        let types: Vec<Retained<UTType>> = MARKDOWN_EXTENSIONS
            .iter()
            .filter_map(|extension| {
                UTType::typeWithFilenameExtension(&NSString::from_str(extension))
            })
            .collect();
        panel.setAllowedContentTypes(&NSArray::from_retained_slice(&types));
        let folder = self.current().and_then(|tab| match &*tab.address.borrow() {
            Address::File(path) => path.parent().map(Path::to_owned),
            Address::Blank => None,
        });
        panel.setDirectoryURL(Some(&file_url(
            folder.as_ref().unwrap_or(&self.ivars().folder),
        )));
        if panel.runModal() != NSModalResponseOK {
            return Vec::new();
        }
        panel
            .URLs()
            .iter()
            .filter_map(|url| match Address::parse(&text(&url)) {
                Some(Address::File(path)) => Some(path),
                _ => None,
            })
            .collect()
    }

    /// Searches the page in front, in its find bar.
    fn find(&self, step: Step) {
        if let Some(tab) = self.current() {
            if !tab.find.is_open() {
                tab.find.open(&self.ivars().sought.borrow());
            }
            tab.find.search(step);
        }
    }

    fn close_find_bar(&self) {
        if let Some(tab) = self.current() {
            tab.find.close();
        }
    }

    fn zoom(&self, zoom: f64) {
        self.ivars().zoom.set(zoom);
        for tab in self.tabs() {
            // SAFETY: called on the main thread, like everything here.
            unsafe { tab.web.setPageZoom(zoom) };
        }
    }

    /// Lets go of a tab whose window is closing.
    fn forget(&self, window: &AnyObject) {
        let mut tabs = self.ivars().tabs.borrow_mut();
        let closed = tabs
            .iter()
            .position(|tab| std::ptr::eq(Retained::as_ptr(&tab.window).cast(), window));
        let Some(tab) = closed.map(|index| tabs.remove(index)) else {
            return;
        };
        drop(tabs);
        // AppKit is still busy with the window: keep it until this event ends.
        let _ = Retained::autorelease_ptr(tab.window.clone());
        self.name_tabs();
    }
}

/// Sends the page or image a task asks for.
fn answer(task: &ProtocolObject<dyn WKURLSchemeTask>) {
    // SAFETY: the task gets one response, its data and one finish, in this
    // order and before WebKit can stop it.
    unsafe {
        let Some(url) = task.request().URL() else {
            return;
        };
        let address = text(&url);
        // A document that trips up the Markdown code must not take the other
        // tabs down with it.
        let reply = catch_unwind(|| serve::reply(&address)).unwrap_or_else(|_| Reply::broken());
        let headers = NSDictionary::from_slices(
            &[ns_string!("Content-Type"), ns_string!("Cache-Control")],
            // Not cached, so that Reload shows images as they are now, too.
            &[&*NSString::from_str(reply.mime), ns_string!("no-store")],
        );
        let response = NSHTTPURLResponse::initWithURL_statusCode_HTTPVersion_headerFields(
            NSHTTPURLResponse::alloc(),
            &url,
            reply.status,
            Some(ns_string!("HTTP/1.1")),
            Some(&headers),
        );
        if let Some(response) = response {
            task.didReceiveResponse(&response);
            task.didReceiveData(&NSData::with_bytes(&reply.body));
            task.didFinish();
        }
    }
}

fn text(url: &NSURL) -> String {
    url.absoluteString()
        .map(|url| url.to_string())
        .unwrap_or_default()
}

fn file_url(path: impl AsRef<Path>) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.as_ref().to_string_lossy()))
}

/// Where the first window goes: centred, tall, and wide enough for the text.
fn first_frame(mtm: MainThreadMarker) -> NSRect {
    let screen = NSScreen::mainScreen(mtm).map_or(
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(1280.0, 800.0)),
        |screen| screen.visibleFrame(),
    );
    let width = (screen.size.width * 0.9).min(1080.0);
    let height = screen.size.height * 0.85;
    NSRect::new(
        NSPoint::new(
            screen.origin.x + (screen.size.width - width) / 2.0,
            screen.origin.y + (screen.size.height - height) / 2.0,
        ),
        NSSize::new(width, height),
    )
}
