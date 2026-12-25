# Checks build-installer.ps1 with stand-ins for the program and signtool. Runs
# on any system that has PowerShell, cargo and NSIS, and never starts what it
# builds. Everything it writes goes to a temporary folder.
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$build = Join-Path $PSScriptRoot 'build-installer.ps1'
$work = Join-Path ([IO.Path]::GetTempPath()) "quietbus-test-$([Guid]::NewGuid())"
New-Item -ItemType Directory $work | Out-Null
foreach ($item in @(Get-ChildItem Env: | Where-Object { $_.Name -like 'QUIETBUS_SIGN*' })) {
    [Environment]::SetEnvironmentVariable($item.Name, $null)
}

# The smallest header that says "x64 Windows program", then some text.
function New-Program([string]$Name, [int]$Machine, [string]$Text) {
    $header = New-Object byte[] 256
    [BitConverter]::GetBytes(128).CopyTo($header, 60)
    [BitConverter]::GetBytes(0x4550).CopyTo($header, 128)
    [BitConverter]::GetBytes([uint16]$Machine).CopyTo($header, 132)
    [Text.Encoding]::ASCII.GetBytes($Text).CopyTo($header, 140)
    $path = Join-Path $work $Name
    [IO.File]::WriteAllBytes($path, $header)
    return $path
}

function Invoke-Build([string]$Program) {
    & $build -Executable $Program -OutputFolder (Join-Path $work 'out')
}

function Assert-Fails([string]$Expected, [scriptblock]$Action) {
    try { & $Action | Out-Null }
    catch {
        if ("$_" -notlike "*$Expected*") { throw "Expected '$Expected' but got: $_" }
        Write-Host "ok: stops with '$Expected'"
        return
    }
    throw "Expected a failure with '$Expected', but it succeeded."
}

$good = New-Program 'good.exe' 0x8664 ''
$log = Join-Path $work 'signed.txt'
$fakeSignTool = Join-Path $work 'signtool.ps1'
Set-Content -LiteralPath $fakeSignTool "Add-Content -LiteralPath '$log' (`$args -join ' '); exit 0"
$thumbprint = 'ab' * 20

Assert-Fails 'not an x64 Windows program' { Invoke-Build (New-Program 'arm.exe' 0xAA64 '') }
Assert-Fails 'Visual C++ runtime' {
    Invoke-Build (New-Program 'crt.exe' 0x8664 'VCRUNTIME140.dll')
}

Invoke-Build $good
if (Test-Path $log) { throw 'An unsigned build called signtool.' }
if (-not (Test-Path (Join-Path $work 'out/*-setup.exe'))) { throw 'There is no installer in the chosen folder.' }
Write-Host 'ok: builds without signing, in the chosen folder'

$env:QUIETBUS_SIGNTOOL = $fakeSignTool
$env:QUIETBUS_SIGN_THUMPRINT = $thumbprint
Assert-Fails 'Set QUIETBUS_SIGN_THUMBPRINT' { Invoke-Build $good }
$env:QUIETBUS_SIGN_THUMPRINT = $null
$env:QUIETBUS_SIGN_THUMBPRINT = 'abc'
Assert-Fails '40 hex digits' { Invoke-Build $good }
$env:QUIETBUS_SIGN_THUMBPRINT = $null
$env:QUIETBUS_SIGN_DLIB = $good
Assert-Fails 'QUIETBUS_SIGN_METADATA is not set' { Invoke-Build $good }
$env:QUIETBUS_SIGN_DLIB = $null

$env:QUIETBUS_SIGN_THUMBPRINT = $thumbprint
Invoke-Build $good
$calls = @(Get-Content -LiteralPath $log)
if ($calls.Count -ne 3) { throw "Expected 3 signatures, got $($calls.Count): $calls" }
if ($calls[0] -notlike '*Quietbus.exe' -or $calls[2] -notlike '*-setup.exe') {
    throw "Signed in the wrong order: $calls"
}
Write-Host 'ok: signs the program, then the uninstaller, then the installer'

Set-Content -LiteralPath $fakeSignTool 'exit 1'
Assert-Fails 'signtool failed' { Invoke-Build $good }
$env:QUIETBUS_SIGN_THUMBPRINT = $null
$env:QUIETBUS_SIGNTOOL = $null
Write-Host 'All build checks passed.'
# The fake signtool above failed on purpose, and CI passes its exit code on.
exit 0
