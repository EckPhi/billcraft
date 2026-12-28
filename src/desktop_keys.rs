//! Keeps keys that a page leaves unhandled away from the macOS window view.
//!
//! WebKit passes such keys up the responder chain, for example an arrow key at the end of a
//! text field. The view of the tao window then interprets the key again while the web view still
//! has the keyboard focus, so macOS inserts the arrow's private character into the field.
use objc2::rc::Retained;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSEvent, NSResponder};
use wry::{WebView, WebViewExtMacOS};

define_class!(
    // SAFETY: NSResponder has no subclassing requirements, and this class does not implement Drop.
    #[unsafe(super(NSResponder))]
    #[thread_kind = MainThreadOnly]
    pub struct KeyStop;

    impl KeyStop {
        #[unsafe(method(keyDown:))]
        fn key_down(&self, _event: &NSEvent) {}
    }
);

/// Ends the way of unhandled keys right above the web view. Everything else, such as menu
/// commands, still reaches the window. Keep the result for as long as the web view: AppKit does
/// not retain it.
pub fn stop_unhandled_keys(webview: &WebView) -> Retained<KeyStop> {
    let main = MainThreadMarker::new().expect("web views live on the main thread");
    let view = webview.webview();
    // SAFETY: Both responders are valid, and the caller keeps the new one alive.
    unsafe {
        let stop: Retained<KeyStop> = msg_send![KeyStop::alloc(main), init];
        stop.setNextResponder(view.nextResponder().as_deref());
        view.setNextResponder(Some(&stop));
        stop
    }
}
