fn main() {
    println!("cargo:rerun-if-env-changed=BILLCRAFT_RELEASE_TAG");
    let version = std::env::var("BILLCRAFT_RELEASE_TAG")
        .ok()
        .filter(|tag| !tag.is_empty())
        .map(|tag| {
            semver::Version::parse(tag.strip_prefix('v').unwrap_or(&tag))
                .unwrap_or_else(|e| panic!("Invalid BillCraft release tag {tag:?}: {e}"))
                .to_string()
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned());
    println!("cargo:rustc-env=BILLCRAFT_VERSION={version}");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        windows();
    }
}

fn windows() {
    // The main thread gets only 1 MiB on Windows. macOS and Linux give it 8 MiB.
    let stack = 8 << 20;
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/STACK:{stack}");
    } else {
        println!("cargo:rustc-link-arg-bins=-Wl,--stack,{stack}");
    }
    println!("cargo:rerun-if-changed=assets/icons/BillCraft.ico");
    winresource::WindowsResource::new()
        .set_icon("assets/icons/BillCraft.ico")
        .set("ProductName", "BillCraft")
        .set("FileDescription", "BillCraft")
        .compile()
        .expect("Could not add the icon to the Windows app");
}
