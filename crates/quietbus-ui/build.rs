//! Compiles the window's Slint files, and puts the icon and version details into
//! `quietbus-ui.exe`, which the Windows installer installs as `Quietbus.exe`.

const ICON: &str = "../../packaging/windows/Quietbus.ico";

fn main() -> Result<(), slint_build::CompileError> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON}");
    #[cfg(windows)]
    embed_icon();
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-light".into());
    slint_build::compile_with_config("ui/app.slint", config)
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
        println!("cargo:warning=quietbus-ui.exe gets no icon: {why}. Install the Windows SDK, then run `cargo clean -p quietbus-ui`.");
    }
}
