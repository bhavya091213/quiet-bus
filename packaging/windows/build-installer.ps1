<#
.SYNOPSIS
Builds target\windows\Quietbus-<version>-x64-setup.exe. Installs nothing.
.PARAMETER Executable
Packages this finished x64 program instead of building one with cargo.
.PARAMETER OutputFolder
Puts the program and the installer here instead of in target\windows.
#>
param([string]$Executable, [string]$OutputFolder)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'signing.ps1')

$rustTarget = 'x86_64-pc-windows-msvc'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path

# The crate and program to install. The mixer window takes over from the
# command-line program as soon as it has a program of its own.
function Get-BinaryName {
    if ($env:QUIETBUS_BINARY) { return $env:QUIETBUS_BINARY }
    if (Test-Path (Join-Path $repo 'crates/quietbus-ui/src/main.rs')) { return 'quietbus-ui' }
    return 'quietbus'
}

function Get-Workspace {
    $json = & cargo metadata --no-deps --locked --format-version 1 `
        --manifest-path (Join-Path $repo 'Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    return ($json -join "`n") | ConvertFrom-Json
}

# Builds with the C runtime inside the program, because a new Windows PC does not
# have the Visual C++ runtime.
function Invoke-CargoBuild([string]$Binary, [string]$TargetDirectory) {
    $flagsName = 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS'
    $before = [Environment]::GetEnvironmentVariable($flagsName)
    try {
        [Environment]::SetEnvironmentVariable($flagsName, "$before -C target-feature=+crt-static".Trim())
        & cargo build --release --locked --target $rustTarget --package $Binary --bin $Binary `
            --manifest-path (Join-Path $repo 'Cargo.toml') | Out-Host
        if ($LASTEXITCODE -ne 0) { throw "cargo could not build $Binary." }
    }
    finally {
        [Environment]::SetEnvironmentVariable($flagsName, $before)
    }
    return Join-Path $TargetDirectory "$rustTarget/release/$Binary.exe"
}

# Stops if the file would not start on a clean Windows 11 x64 PC.
function Assert-Executable([string]$Path) {
    $bytes = [IO.File]::ReadAllBytes($Path)
    $header = if ($bytes.Length -gt 64) { [BitConverter]::ToInt32($bytes, 60) } else { -1 }
    $isX64 = $header -gt 0 -and $header + 6 -le $bytes.Length -and
        [BitConverter]::ToUInt32($bytes, $header) -eq 0x4550 -and
        [BitConverter]::ToUInt16($bytes, $header + 4) -eq 0x8664
    if (-not $isX64) { throw "$Path is not an x64 Windows program." }

    $text = [Text.Encoding]::ASCII.GetString($bytes)
    if ($text.IndexOf('VCRUNTIME140', [StringComparison]::OrdinalIgnoreCase) -ge 0) {
        throw "$Path needs the Visual C++ runtime. Build it with -C target-feature=+crt-static. A RUSTFLAGS variable overrides the flag this script sets."
    }
}

# The licences of Rust's own standard library, which is part of the program too.
function Find-RustNotices {
    $sysroot = & rustc --print sysroot
    if ($LASTEXITCODE -ne 0) { throw 'rustc failed.' }
    $path = Join-Path $sysroot 'share/doc/rust/COPYRIGHT-library.html'
    if (-not (Test-Path -LiteralPath $path)) { throw "Rust's licences are missing: $path. Update Rust with rustup." }
    return $path
}

function Find-MakeNsis {
    if ($env:QUIETBUS_MAKENSIS) { return $env:QUIETBUS_MAKENSIS }
    $onPath = Get-Command makensis -CommandType Application -ErrorAction SilentlyContinue |
        Select-Object -First 1
    if ($onPath) { return $onPath.Source }
    $usual = "${env:ProgramFiles(x86)}\NSIS\makensis.exe"
    if (Test-Path -LiteralPath $usual) { return $usual }
    throw 'NSIS was not found. Install it from https://nsis.sourceforge.io or set QUIETBUS_MAKENSIS.'
}

# Check everything that can fail quickly before the slow build.
$makeNsis = Find-MakeNsis
$rustNotices = Find-RustNotices
$signing = Test-SigningRequested
if ($signing) {
    Find-SignTool | Out-Null
    Get-SigningOptions | Out-Null
}

$binary = Get-BinaryName
$workspace = Get-Workspace
$package = $workspace.packages | Where-Object { $_.name -eq $binary }
if (-not $package) { throw "There is no crate named '$binary'. Check QUIETBUS_BINARY." }
$version = $package.version
if (-not $OutputFolder) { $OutputFolder = Join-Path $workspace.target_directory 'windows' }
$out = (New-Item -ItemType Directory -Force $OutputFolder).FullName

$source = if ($Executable) { (Resolve-Path -LiteralPath $Executable).Path }
else { Invoke-CargoBuild $binary $workspace.target_directory }
Assert-Executable $source

# Sign a copy, so cargo's own output stays as it was.
$program = Join-Path $out 'Quietbus.exe'
Copy-Item -LiteralPath $source -Destination $program -Force
if ($signing) { & (Join-Path $PSScriptRoot 'sign.ps1') $program }

$installer = Join-Path $out "Quietbus-$version-x64-setup.exe"
$nsisOptions = @(
    '-V2', '-WX', '-NOCONFIG', '-INPUTCHARSET', 'UTF8',
    "-DAPP_EXE=$program",
    "-DAPP_ICON=$(Join-Path $PSScriptRoot 'Quietbus.ico')",
    "-DLICENSE_FILE=$(Join-Path $repo 'LICENSE')",
    "-DNOTICES_FILE=$(Join-Path $PSScriptRoot 'THIRD-PARTY-NOTICES.txt')",
    "-DRUST_NOTICES_FILE=$rustNotices",
    "-DVERSION=$version",
    "-DVERSION_QUAD=$(($version -split '[-+]')[0]).0",
    "-DOUT_FILE=$installer"
)
if ($signing) {
    $shell = if ($PSVersionTable.PSEdition -eq 'Core') { 'pwsh' } else { 'powershell' }
    $nsisOptions += "-DSIGN_SHELL=$shell"
}
& $makeNsis @nsisOptions (Join-Path $PSScriptRoot 'quietbus.nsi') | Out-Host
if ($LASTEXITCODE -ne 0) { throw "makensis failed with exit code $LASTEXITCODE." }
if ($signing) { & (Join-Path $PSScriptRoot 'sign.ps1') $installer }

$state = if ($signing) { 'signed' } else { 'not signed' }
Write-Host "Built $installer ($state)"
