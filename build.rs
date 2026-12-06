//! On a Windows target: the executable's icon, version information and
//! application manifest (Windows 10 behavior, per-monitor DPI v2, long
//! paths, UTF-8, common controls 6), as `packaging/windows` holds them.
//! Nothing elsewhere.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=packaging/windows/bencode.ico");
    println!("cargo:rerun-if-changed=packaging/windows/bencode.exe.manifest");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("packaging/windows/bencode.ico")
        .set_manifest_file("packaging/windows/bencode.exe.manifest")
        .set("ProductName", "BenCode")
        .set("FileDescription", "BenCode")
        .set("CompanyName", "Kozocom")
        .set("LegalCopyright", "Kozocom");
    if let Err(err) = resource.compile() {
        // A missing resource compiler costs the icon, not the build.
        println!("cargo:warning=no Windows resources: {err}");
    }
}
