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
}
