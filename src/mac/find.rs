//! Searching in a page: the bar above it, and the script that finds the matches
//! and marks them.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{MainThreadMarker, MainThreadOnly, sel};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBox, NSBoxType, NSButton, NSColor, NSImage, NSSearchField,
    NSSearchFieldDelegate, NSStackView, NSStackViewGravity, NSTextField, NSTextView, NSView,
};
use objc2_foundation::{
    NSDictionary, NSEdgeInsets, NSError, NSPoint, NSRect, NSSize, NSString, ns_string,
};
use objc2_web_kit::{WKContentWorld, WKWebView};

const SCRIPT: &str = include_str!("../find.js");

/// What a search does next; `find.js` explains it.
#[derive(Debug, Clone, Copy)]
pub enum Step {
    Next,
    Previous,
    Nearest,
    Stay,
    End,
}

/// The bar for searching in a page. It is hidden until it is needed.
pub struct FindBar {
    /// Holds the bar and, below it, the page.
    pub view: Retained<NSView>,
    bar: Retained<NSStackView>,
    field: Retained<NSSearchField>,
    count: Retained<NSTextField>,
    web: Retained<WKWebView>,
}

impl FindBar {
    /// The delegate hears what is typed. The buttons do what the menu items do.
    pub fn new(
        web: &Retained<WKWebView>,
        delegate: &ProtocolObject<dyn NSSearchFieldDelegate>,
        mtm: MainThreadMarker,
    ) -> FindBar {
        let field = NSSearchField::new(mtm);
        field.setPlaceholderString(Some(ns_string!("Find in this page")));
        // SAFETY: the field keeps a weak reference to its delegate.
        unsafe { field.setDelegate(Some(delegate)) };
        // Narrower in a narrow window, which it must not widen.
        let width = field.widthAnchor().constraintEqualToConstant(260.0);
        width.setPriority(490.0);
        width.setActive(true);

        let count = NSTextField::labelWithString(ns_string!(""), mtm);
        count.setTextColor(Some(&NSColor::secondaryLabelColor()));
        let previous = arrow("chevron.left", "Previous match", sel!(findPrevious:), mtm);
        let next = arrow("chevron.right", "Next match", sel!(findNext:), mtm);
        // SAFETY: the action takes the sender as its one argument.
        let done = unsafe {
            let action = Some(sel!(hideFindBar:));
            NSButton::buttonWithTitle_target_action(ns_string!("Done"), None, action, mtm)
        };
        // Esc, also while the page has the focus.
        done.setKeyEquivalent(ns_string!("\u{1b}"));

        let bar = NSStackView::new(mtm);
        for view in [&**field, &**previous, &**next, &**count] {
            bar.addView_inGravity(view, NSStackViewGravity::Leading);
        }
        bar.addView_inGravity(&done, NSStackViewGravity::Trailing);
        bar.setEdgeInsets(NSEdgeInsets {
            top: 6.0,
            left: 12.0,
            bottom: 7.0,
            right: 12.0,
        });
        let line = NSBox::new(mtm);
        line.setBoxType(NSBoxType::Separator);
        line.setAutoresizingMask(NSAutoresizingMaskOptions::ViewWidthSizable);
        bar.addSubview(&line);
        bar.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        web.setAutoresizingMask(
            NSAutoresizingMaskOptions::ViewWidthSizable
                | NSAutoresizingMaskOptions::ViewHeightSizable,
        );

        let view = NSView::initWithFrame(NSView::alloc(mtm), web.frame());
        view.addSubview(&bar);
        view.addSubview(web);
        let this = FindBar {
            view,
            bar,
            field,
            count,
            web: web.clone(),
        };
        this.show(false);
        line.setFrameSize(NSSize::new(this.bar.frame().size.width, 1.0));
        this
    }

    pub fn is_open(&self) -> bool {
        !self.bar.isHidden()
    }

    pub fn text(&self) -> String {
        self.field.stringValue().to_string()
    }

    /// Opens the bar with this text in it, ready for typing something else.
    pub fn open(&self, text: &str) {
        self.field.setStringValue(&NSString::from_str(text));
        self.show(true);
        self.focus();
    }

    /// Puts the cursor in the bar and selects its text.
    pub fn focus(&self) {
        if let Some(window) = self.view.window() {
            window.makeFirstResponder(Some(&self.field));
        }
    }

    /// Keeps macOS from correcting what is being typed, or replacing it: "omw"
    /// would become "On my way!".
    pub fn take_literally(&self) {
        let editor = self.field.currentEditor();
        if let Some(editor) = editor.and_then(|editor| editor.downcast::<NSTextView>().ok()) {
            editor.setAutomaticSpellingCorrectionEnabled(false);
            editor.setAutomaticTextReplacementEnabled(false);
        }
    }

    /// Hides the bar and gives the keys back to the page.
    pub fn close(&self) {
        self.search(Step::End);
        self.show(false);
        if let Some(window) = self.view.window() {
            window.makeFirstResponder(Some(&self.web));
        }
    }

    pub fn search(&self, step: Step) {
        let step = match step {
            Step::Next => ns_string!("next"),
            Step::Previous => ns_string!("previous"),
            Step::Nearest => ns_string!("nearest"),
            Step::Stay => ns_string!("stay"),
            Step::End => ns_string!("end"),
        };
        let text = self.field.stringValue();
        let arguments = NSDictionary::<NSString, AnyObject>::from_slices(
            &[ns_string!("text"), ns_string!("step")],
            &[&***text, &***step],
        );
        let count = self.count.clone();
        let done = RcBlock::new(move |answer: *mut AnyObject, _: *mut NSError| {
            // SAFETY: null, or an object that lives until the block returns.
            let answer = unsafe { answer.as_ref() };
            if let Some(answer) = answer.and_then(|answer| answer.downcast_ref::<NSString>()) {
                count.setStringValue(answer);
            }
        });
        // SAFETY: the script takes these arguments and returns a string.
        unsafe {
            self.web
                .callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
                    &NSString::from_str(SCRIPT),
                    Some(&arguments),
                    None,
                    &WKContentWorld::defaultClientWorld(self.web.mtm()),
                    Some(&done),
                );
        }
    }

    /// Shares the room between the bar and the page.
    fn show(&self, bar: bool) {
        let room = self.view.bounds().size;
        let height = self.bar.fittingSize().height;
        let page = if bar {
            room.height - height
        } else {
            room.height
        };
        self.bar.setHidden(!bar);
        self.bar.setFrame(NSRect::new(
            NSPoint::new(0.0, room.height - height),
            NSSize::new(room.width, height),
        ));
        self.web
            .setFrame(NSRect::new(NSPoint::ZERO, NSSize::new(room.width, page)));
    }
}

fn arrow(symbol: &str, title: &str, action: Sel, mtm: MainThreadMarker) -> Retained<NSButton> {
    let title = NSString::from_str(title);
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(
        &NSString::from_str(symbol),
        Some(&title),
    )
    .expect("a symbol of macOS");
    // SAFETY: the action takes the sender as its one argument.
    let button =
        unsafe { NSButton::buttonWithImage_target_action(&image, None, Some(action), mtm) };
    button.setToolTip(Some(&title));
    button
}
