//! Signs a real window in, like the one in `src/desktop.rs`. The web view has to send the cookie that
//! it got from the app, and the page has to reach the app when nobody is signed in.
//! Windows need the main thread, so this test runs without the standard harness.
#[cfg(feature = "desktop")]
#[path = "../src/desktop_cookie.rs"]
mod desktop_cookie;

#[cfg(not(feature = "desktop"))]
fn main() {}

#[cfg(feature = "desktop")]
fn main() {
    use std::io::{Read, Write};
    use std::time::{Duration, Instant};
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::platform::run_return::EventLoopExtRunReturn;
    use tao::window::WindowBuilder;
    use wry::{WebContext, WebViewBuilder};

    #[cfg(target_os = "linux")]
    let display = std::env::var_os("DISPLAY").is_some();
    #[cfg(target_os = "macos")]
    let display =
        objc2_app_kit::NSScreen::mainScreen(objc2::MainThreadMarker::new().unwrap()).is_some();
    #[cfg(windows)]
    let display = true;
    if !display {
        eprintln!("Skipped: this session has no display");
        return;
    }

    let mut event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let proxy = event_loop.create_proxy();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = vec![0; 16 * 1024];
            let length = stream.read(&mut request).unwrap_or_default();
            let request = String::from_utf8_lossy(&request[..length]).into_owned();
            let page = "<script>location.href = 'billcraft-app:sign-in'</script>";
            let length = page.len();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{page}");
            if request.starts_with("GET / ") {
                let _ = proxy.send_event(request);
            }
        }
    });
    let window = WindowBuilder::new().build(&event_loop).unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut context = WebContext::new(Some(data.path().to_owned()));
    let proxy = event_loop.create_proxy();
    let builder = WebViewBuilder::new_with_web_context(&mut context)
        .with_html("<p>Connecting</p>")
        .with_navigation_handler(move |address| {
            let own = address == "billcraft-app:sign-in";
            if own {
                let _ = proxy.send_event("sign in".into());
            }
            !own
        });
    #[cfg(not(target_os = "linux"))]
    let webview = builder.build_as_child(&window).unwrap();
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().unwrap()).unwrap()
    };

    let deadline = Instant::now() + Duration::from_secs(60);
    let (mut sent, mut request, mut asked) = (false, None, false);
    event_loop.run_return(|event, _, flow| {
        if let Event::UserEvent(message) = event {
            match message == "sign in" {
                true => asked = true,
                false => request = Some(message),
            }
        }
        // As in the app, this happens while the window handles an event.
        if !sent {
            sent = true;
            let cookie = "ir_session=token; HttpOnly; SameSite=Lax; Path=/; Max-Age=31536000";
            desktop_cookie::keep(&webview, &url, cookie).unwrap();
            webview.load_url(&format!("{url}/")).unwrap();
        }
        *flow = if (request.is_some() && asked) || Instant::now() > deadline {
            ControlFlow::Exit
        } else {
            ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(50))
        };
    });
    let request = request.expect("the web view did not open the page");
    assert!(request.contains("ir_session=token"), "{request}");
    assert!(asked, "the page did not reach the app");
    println!("The web view is signed in, and its page reaches the app");
}
