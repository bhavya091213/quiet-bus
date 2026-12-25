//! Puts the icon and version details into `quietbus.exe`.

const ICON: &str = "../../packaging/windows/Quietbus.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    #[cfg(windows)]
    embed_icon();
}

/// Needs the resource compiler of the Windows SDK. Without it the program still
/// builds, only without an icon; `test-installer.ps1` checks that it has one.
#[cfg(windows)]
fn embed_icon() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let result = winresource::WindowsResource::new().set_icon(ICON).compile();
    if let Err(why) = result {
        println!("cargo:warning=quietbus.exe gets no icon: {why}. Install the Windows SDK, then run `cargo clean -p quietbus`.");
    }
}
