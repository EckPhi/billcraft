//! Keeps keys that a page leaves unhandled away from the macOS window view.
//!
//! WebKit passes such keys up the responder chain, for example an arrow key at the end of a
//! text field. The view of the tao window then interprets the key again while the web view still
//! has the keyboard focus, so macOS inserts a control character into the field.
use objc2::rc::Retained;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSResponder};
use wry::{WebView, WebViewExtMacOS};

define_class!(
    // SAFETY: NSResponder has no subclassing requirements, and this class does not implement Drop.
    #[unsafe(super(NSResponder))]
    #[thread_kind = MainThreadOnly]
    struct KeyEnd;

    impl KeyEnd {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _event: &NSEvent) {}
    }
);

/// Ends the way of unhandled keys right above a web view until it is dropped. Everything else,
/// such as menu commands, still reaches the window.
pub struct KeyStop<'a> {
    webview: &'a WebView,
    previous: Option<Retained<NSResponder>>,
    // AppKit does not retain a next responder, so this must outlive the link to it.
    _end: Retained<KeyEnd>,
}

impl<'a> KeyStop<'a> {
    pub fn new(webview: &'a WebView) -> Self {
        let main = MainThreadMarker::new().expect("web views live on the main thread");
        let view = webview.webview();
        // SAFETY: Both responders are valid. This value keeps them alive and removes the link to
        // the new one when it is dropped, before it releases them.
        unsafe {
            let previous = view.nextResponder();
            let end: Retained<KeyEnd> = msg_send![KeyEnd::alloc(main), init];
            end.setNextResponder(previous.as_deref());
            view.setNextResponder(Some(&end));
            Self {
                webview,
                previous,
                _end: end,
            }
        }
    }
}

impl Drop for KeyStop<'_> {
    fn drop(&mut self) {
        // SAFETY: The previous responder is still retained here.
        unsafe {
            self.webview
                .webview()
                .setNextResponder(self.previous.as_deref());
        }
    }
}
