# Packaging for macOS

Builds `Quietbus.app` and an installer for Apple silicon Macs with macOS 14.4 or
later. These scripts install nothing and never use `sudo`. You need Rust from
rustup and Xcode's command line tools.

```bash
packaging/macos/build-app.sh   # target/macos/Quietbus.app
packaging/macos/build-pkg.sh   # target/macos/Quietbus-<version>.pkg
```

To include the virtual mic, build the driver first and pass it in:

```bash
drivers/macos/scripts/build.sh
packaging/macos/build-pkg.sh --driver drivers/macos/build/QuietbusMic.driver
```

In that installer the user can untick the driver. Installing it restarts Core
Audio, which stops all sound for a moment. The welcome page says so, and how to
remove the driver: the app carries `uninstall.sh` in
`Contents/Resources/uninstall-mic`. Moving the app to the Trash does not remove
the driver.

## Settings

All of these are environment variables, and all are optional.

| Variable | Meaning |
|---|---|
| `QUIETBUS_BINARY` | Crate and program inside the app. The default is `quietbus-ui` once that crate has a `src/main.rs`, and `quietbus` until then. |
| `QUIETBUS_SIGN_IDENTITY` | Your `Developer ID Application: ...` identity. Unset means ad-hoc signing. |
| `QUIETBUS_NOTARY_PROFILE` | A profile saved with `xcrun notarytool store-credentials`. |
| `QUIETBUS_NOTARY_KEY`, `QUIETBUS_NOTARY_KEY_ID`, `QUIETBUS_NOTARY_ISSUER` | Path, ID and issuer of an App Store Connect API key, instead of a profile. |

With notary credentials, `build-app.sh` also notarises the app and staples the
ticket to it. If any `QUIETBUS_NOTARY_` variable has a value but the set is
incomplete, it stops before building. If all are empty, it skips notarisation.
**Unconfirmed:** Developer ID signing and notarisation have not been run yet,
because they need a paid Apple account.

## Before giving it to other people

- An ad-hoc build is for the Mac that built it. macOS blocks downloaded copies,
  and may ask for the microphone again after each rebuild.
- The installer is always unsigned, so macOS blocks a downloaded copy even when
  the app inside is notarised. A public release needs it signed with a
  `Developer ID Installer` certificate and notarised as well.
- The driver needs its own Developer ID signature: see
  `drivers/macos/scripts/sign.sh`.
- The app must carry the licences of everything inside it. `build-app.sh` puts
  these in `Contents/Resources`, and `verify-app.sh` stops when one is missing:

| File | Covers |
|---|---|
| `LICENSE` | Quietbus |
| `THIRD_PARTY.md` | The DeepFilterNet3 and RNNoise models, Slint and the font |
| `OFL.txt` | The Barlow font |
| `RUST-CRATES.txt` | The Rust libraries |
| `RUST-STANDARD-LIBRARY.html` | Rust's own library |

## Plugins and library validation

Normally the hardened runtime loads only code signed by Apple or by us. VST3
plugins come from other developers, so the app switches that check off with
`com.apple.security.cs.disable-library-validation`.

- **Gain:** plugins run inside the app, which adds no delay beyond their own.
- **Cost:** a plugin has every permission of Quietbus, including the microphone.
  macOS also no longer stops other foreign libraries from loading into the app.
- **What limits it:** Quietbus loads only plugins the user added. The window says
  so before the first one, and a separate program checks each file first. That
  check finds crashes, not harmful code.

## Files

| File | Job |
|---|---|
| `Info.plist` | Bundle identifier, minimum macOS and the permission messages |
| `Quietbus.entitlements` | Lets the app use the microphone and load plugins from other developers |
| `PluginScan.entitlements` | Lets the plugin scanner load libraries from other developers. It gets no microphone |
| `crate-licences.py` | Collects the licence texts of the Rust libraries |
| `licences/` | Texts that some libraries leave out of their packages, from their repositories |
| `verify-app.sh` | Checks a finished app without running it |
| `test-verify-app.sh` | Checks that damaged copies of the built app are rejected |
| `test-crate-licences.sh` | Checks that a library without a licence text stops the build |
| `notarise.sh` | Sends the app to Apple; `build-app.sh` calls it |
| `test-notary-settings.sh` | Checks that incomplete notary settings stop the build |
| `icon/make-icon.sh` | Redraws `Quietbus.icns` from `draw.swift` |
| `pkg/` | Installer pages and the script that restarts Core Audio |

Earlier builds are moved to `target/macos/work`. `cargo clean` clears them.
