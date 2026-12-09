// Embed the app icon as a Windows resource so Explorer, the Start Menu and the
// taskbar show it. `assets/localdictate.res` is compiled from
// `assets/localdictate.rc` with rc.exe (see docs/DEVELOPER.md) and committed,
// so builds need no Windows SDK tools.
fn main() {
    let res = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/localdictate.res");
    println!("cargo:rerun-if-changed=assets/localdictate.res");
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
