//! Presses keys in a real macOS window, set up like the one in `src/desktop.rs`.
//! AppKit needs the main thread, so this test runs without the standard harness.
#[cfg(all(target_os = "macos", feature = "desktop"))]
#[path = "../src/desktop_keys.rs"]
mod desktop_keys;

#[cfg(not(all(target_os = "macos", feature = "desktop")))]
fn main() {}

#[cfg(all(target_os = "macos", feature = "desktop"))]
fn main() {
    use objc2::encode::{Encoding, RefEncode};
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{class, msg_send, sel, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSEvent};
    use std::ffi::c_void;
    use std::time::{Duration, Instant};
    use tao::dpi::{LogicalPosition, LogicalSize};
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::window::WindowBuilder;
    use wry::{Rect, WebView, WebViewBuilder, WebViewExtMacOS};

    const LEFT: u16 = 123;
    const RIGHT: u16 = 124;
    const D: u16 = 2;

    #[repr(C)]
    struct CGEvent([u8; 0]);
    // SAFETY: This is the encoding of the CoreGraphics type behind CGEventRef.
    unsafe impl RefEncode for CGEvent {
        const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CGEvent", &[]));
    }
    #[link(name = "CoreGraphics", kind = "framework")]
    extern "C" {
        fn CGEventCreateKeyboardEvent(source: *const c_void, code: u16, down: bool)
            -> *mut CGEvent;
        fn CGEventSetFlags(event: *mut CGEvent, flags: u64);
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        fn CFRelease(object: *const c_void);
    }

    extern "C-unwind" fn yes(_: *mut AnyObject, _: Sel) -> Bool {
        Bool::YES
    }
    /// Makes this process treat its window as the key window of the active app. macOS does not
    /// activate an app while the screen is locked, and WebKit has no input context without it.
    fn pretend_key(webview: &WebView) {
        let window = webview.ns_window();
        let class = (window.class() as *const AnyClass).cast_mut();
        // SAFETY: The replacement has the signature of -[NSWindow isKeyWindow].
        unsafe {
            let yes: Imp = std::mem::transmute(yes as extern "C-unwind" fn(_, _) -> _);
            objc2::ffi::class_replaceMethod(class, sel!(isKeyWindow), yes, c"B@:".as_ptr());
        }
    }

    /// Queues a key press for this app only, built like one from the keyboard. macOS turns an
    /// arrow key into a control character only for such an event, not for a plain NSEvent.
    fn press(webview: &WebView, code: u16) {
        let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
        // SAFETY: The selectors have these signatures, and the CGEvent is valid until released.
        unsafe {
            let context: Option<Retained<AnyObject>> = msg_send![&*webview.webview(), inputContext];
            let _: () = msg_send![&*context.expect("input context"), activate];
            for down in [true, false] {
                let key = CGEventCreateKeyboardEvent(std::ptr::null(), code, down);
                let arrow = matches!(code, LEFT | RIGHT);
                // The function and numeric pad flags that arrow keys have.
                CGEventSetFlags(key, if arrow { 0xA0_0000 } else { 0 });
                let event: Option<Retained<NSEvent>> =
                    msg_send![class!(NSEvent), eventWithCGEvent: key];
                CFRelease(key.cast());
                app.postEvent_atStart(&event.expect("key event"), false);
            }
        }
    }

    let bounds = |y: f64, height: f64| Rect {
        position: LogicalPosition::new(0.0, y).into(),
        size: LogicalSize::new(400.0, height).into(),
    };
    let mut event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_inner_size(LogicalSize::new(400.0, 200.0))
        .build(&event_loop)
        .unwrap();
    let toolbar = WebViewBuilder::new()
        .with_html("<p>Toolbar</p>")
        .with_bounds(bounds(0.0, 48.0))
        .build_as_child(&window)
        .unwrap();
    let content = WebViewBuilder::new()
        .with_html("<input value=abc><script>onload = () => ipc.postMessage('ready')</script>")
        .with_bounds(bounds(48.0, 152.0))
        .with_ipc_handler(move |request| {
            let _ = proxy.send_event(request.body().clone());
        })
        .build_as_child(&window)
        .unwrap();
    // Set this to see the test fail as it did before the fix.
    let _stops = std::env::var_os("BC_TEST_WITHOUT_KEY_STOP")
        .is_none()
        .then(|| [&toolbar, &content].map(desktop_keys::stop_unhandled_keys));

    let caret = |position: u32| {
        content
            .evaluate_script(&format!(
                "document.querySelector('input').focus(); document.querySelector('input').setSelectionRange({position}, {position})"
            ))
            .unwrap();
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut next = None;
    let mut step = 0;
    let mut value = None;
    event_loop.run_return(|event, _, flow| {
        match event {
            Event::UserEvent(message) if message == "ready" => next = Some(Instant::now()),
            Event::UserEvent(message) => value = Some(message),
            _ => {}
        }
        if next.is_some_and(|at| at <= Instant::now()) {
            match step {
                0 => {
                    pretend_key(&content);
                    content.focus().unwrap();
                    caret(3);
                }
                1 | 2 => press(&content, RIGHT),
                3 => caret(0),
                4 | 5 => press(&content, LEFT),
                // Proves that the keys reach the field and that the caret is still at the start.
                6 => press(&content, D),
                7 => content
                    .evaluate_script(
                        "ipc.postMessage('value:' + document.querySelector('input').value)",
                    )
                    .unwrap(),
                _ => {}
            }
            step += 1;
            next = Some(Instant::now() + Duration::from_millis(300));
        }
        *flow = if value.is_some() || Instant::now() > deadline {
            ControlFlow::Exit
        } else {
            ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(50))
        };
    });
    assert_eq!(
        value.as_deref(),
        Some("value:dabc"),
        "stopped at step {step}"
    );
    println!("Arrow keys at the edges of a text field insert nothing");
}
