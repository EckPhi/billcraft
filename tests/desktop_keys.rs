//! Presses keys in a real macOS window, set up like the one in `src/desktop.rs`.
//! AppKit needs the main thread, so this test runs without the standard harness.
#[cfg(all(target_os = "macos", feature = "desktop"))]
#[path = "../src/desktop_keys.rs"]
mod desktop_keys;

#[cfg(not(all(target_os = "macos", feature = "desktop")))]
fn main() {}

#[cfg(all(target_os = "macos", feature = "desktop"))]
fn main() {
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType};
    use objc2_foundation::{NSPoint, NSString};
    use std::time::{Duration, Instant};
    use tao::dpi::{LogicalPosition, LogicalSize};
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::window::WindowBuilder;
    use wry::{Rect, WebView, WebViewBuilder, WebViewExtMacOS};

    fn press(webview: &WebView, characters: &str, code: u16) {
        let arrow = characters.starts_with(['\u{F702}', '\u{F703}']);
        let flags = if arrow {
            NSEventModifierFlags::Function | NSEventModifierFlags::NumericPad
        } else {
            NSEventModifierFlags::empty()
        };
        let window = webview.ns_window();
        let text = NSString::from_str(characters);
        for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
            let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind, NSPoint::new(0.0, 0.0), flags, 0.0, window.windowNumber(), None, &text, &text, false, code,
            )
            .expect("key event");
            window.sendEvent(&event);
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
                    content.focus().unwrap();
                    caret(3);
                }
                1 | 2 => press(&content, "\u{F703}", 124),
                3 => caret(0),
                4 | 5 => press(&content, "\u{F702}", 123),
                // Proves that the keys reach the field and that the caret is still at the start.
                6 => press(&content, "d", 2),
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
