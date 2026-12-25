# Packaging for Windows

Builds one installer for Windows 11 on x64 PCs:
`target\windows\Quietbus-<version>-x64-setup.exe`.

> **Compiles only.** The installer has been built on a Mac, around a stand-in
> program. Nobody has run it yet. See [Not tested yet](#not-tested-yet).

## Build it

You need Rust, the Visual Studio Build Tools and
[NSIS 3](https://nsis.sourceforge.io/Download). In PowerShell, from the
repository:

```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\build-installer.ps1
```

To package a program you already built, add `-Executable path\to\program.exe`. To
write somewhere else than `target\windows`, add `-OutputFolder path\to\folder`.

The script builds with the C runtime inside the program, because a new Windows PC
does not have Microsoft's runtime. It stops if the finished program still needs it.

## What the installer does

- Installs for the current user, in `%LOCALAPPDATA%\Programs\Quietbus`, and never
  asks for administrator rights.
- Adds a Start menu shortcut and an entry in Windows' list of installed apps.
- Looks for a VB-Audio cable. If there is none, it shows a link to
  [VB-Audio's download page](https://vb-audio.com/Cable/). It does not contain,
  download or start VB-CABLE's setup.
- Asks the user to close Quietbus before it updates or removes it.
- Keeps `%APPDATA%\Quietbus`, where the settings live, when it uninstalls. The user
  can tick a box to delete them.

`/S` installs or uninstalls silently. A silent install skips the VB-CABLE page, a
silent uninstall always keeps the settings, and exit code 2 means it stopped
without changing anything.

## Licences of the Rust libraries

`THIRD-PARTY-NOTICES.txt` holds the licences of the libraries in the program. Run
this after every change to the dependencies and commit the result. CI fails if you
forget.

```powershell
powershell -ExecutionPolicy Bypass -File packaging\windows\notices.ps1
```

If a library comes without a licence file, the script stops and says where to save
its licence. The licences of Rust's own standard library come from the Rust
toolchain during the build and are installed as `RUST-NOTICES.html`.

## Settings

All of these are environment variables, and all are optional.

| Variable | Meaning |
|---|---|
| `QUIETBUS_BINARY` | Crate and program to install; both must have this name. The default is `quietbus-ui` once that crate has a `src/main.rs`, and `quietbus` until then. It is always installed as `Quietbus.exe`, so updates replace it. |
| `QUIETBUS_MAKENSIS` | Path of `makensis`, if it is not on `PATH` or in the usual folder. |
| `QUIETBUS_SIGN_THUMBPRINT` | SHA-1 thumbprint of a code signing certificate in the Windows certificate store. This also covers USB tokens. |
| `QUIETBUS_SIGN_DLIB`, `QUIETBUS_SIGN_METADATA` | Paths of `Azure.CodeSigning.Dlib.dll` and `metadata.json`, to sign with [Azure Artifact Signing](https://learn.microsoft.com/azure/artifact-signing/how-to-signing-integrations) instead. |
| `QUIETBUS_SIGN_TIMESTAMP_URL` | Another timestamp server. |
| `QUIETBUS_SIGNTOOL` | Path of `signtool.exe`. The default is the newest one in the Windows SDK. |

With a certificate, the script signs the program, the uninstaller and the
installer. If any `QUIETBUS_SIGN_` variable has a value but the set is incomplete,
it stops before building. There is no password variable: import a `.pfx` file into
the certificate store first.

## CI job

The `windows-installer` job in `.github/workflows/ci.yml` runs the scripts in Windows
PowerShell 5.1. It checks the licence notices, builds the installer, then installs,
updates and uninstalls it silently. The unsigned installer is attached to the run.

The job has no secrets. Keep signing out of pull request builds, because their code
could misuse the certificate.

## Not tested yet

These ran on a Mac with PowerShell 7.7.1 and NSIS 3.13:

- `test-build.ps1`, which uses stand-ins for the program and for `signtool`
- the runtime check, on real Windows programs that do and do not need the runtime
- the cargo step, up to linking, which needs Windows

These need Windows:

- [ ] `build-installer.ps1` and `test-installer.ps1`: the CI job runs both. Tick this
      once it has passed.
- [ ] Every installer page, at 100% and 150% display scaling
- [ ] The VB-CABLE page appears without the cable and is skipped with it. Repeat
      with only Voicemeeter installed: the page should appear.
- [ ] The link opens the browser
- [ ] Install, then update while Quietbus is running: it asks you to close it
- [ ] Uninstall twice: once with the settings box unticked, once ticked
- [ ] Signing with a real certificate. Check all three files with
      `Get-AuthenticodeSignature`, including the installed `uninstall.exe`.

## Before giving it to other people

- An unsigned installer can trigger a SmartScreen warning. A new certificate may
  not remove it at once.
- `quietbus` is a command-line program. Until the mixer window exists, the shortcut
  opens a console that closes again at once.

## Files

| File | Job |
|---|---|
| `build-installer.ps1` | Builds the program and the installer |
| `quietbus.nsi` | The installer itself |
| `notices.ps1` | Writes or checks `THIRD-PARTY-NOTICES.txt` |
| `sign.ps1`, `signing.ps1` | Sign one file; read the signing settings |
| `test-build.ps1` | Checks the build script. Runs on any system. |
| `test-installer.ps1` | Installs, updates and uninstalls. Clean Windows accounts only. |
| `Quietbus.ico` | The macOS icon in Windows sizes. `crates/quietbus/build.rs` also puts it into `quietbus.exe`. |

NSIS is under the zlib licence. The script uses its zlib compression, so the
CPL-licensed LZMA code is not included.
