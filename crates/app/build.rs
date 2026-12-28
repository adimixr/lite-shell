//! Adds the icon, version details and manifest to the program.

fn main() {
    println!("cargo:rerun-if-changed=lite-shell.ico");
    println!("cargo:rerun-if-changed=app.manifest");
    winresource::WindowsResource::new()
        .set_icon("lite-shell.ico")
        .set_manifest_file("app.manifest")
        .set("ProductName", "lite-shell")
        .set("FileDescription", "lite-shell")
        .set("LegalCopyright", "lite-shell contributors, MIT license")
        .compile()
        .expect("the Windows SDK's resource compiler (rc.exe) is needed");
}
