# Installs, updates and uninstalls Quietbus silently, and checks each result.
# For CI or a spare Windows account: it refuses to run where Quietbus or its
# settings already exist. If a check fails, it removes what it installed. It never
# starts Quietbus.
param([Parameter(Mandatory = $true)][string]$Installer)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Installer = (Resolve-Path -LiteralPath $Installer).Path
$folder = Join-Path $env:LOCALAPPDATA 'Programs\Quietbus'
$program = Join-Path $folder 'Quietbus.exe'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Quietbus.lnk'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Quietbus'
$settings = Join-Path $env:APPDATA 'Quietbus'
$settingsFile = Join-Path $settings 'settings.json'

function Assert-That([bool]$Condition, [string]$What) {
    if (-not $Condition) { throw "Failed: $What" }
    Write-Host "ok: $What"
}

function Invoke-Setup {
    return (Start-Process -FilePath $Installer -ArgumentList '/S' -Wait -PassThru).ExitCode
}

# The uninstaller continues from a temporary copy, so wait for the result.
function Invoke-Uninstall {
    Start-Process -FilePath (Join-Path $folder 'uninstall.exe') -ArgumentList '/S' -Wait
    $deadline = (Get-Date).AddSeconds(60)
    while ((Test-Path -LiteralPath $key) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
}

function Get-IconCount([string]$Path) {
    $shell = Add-Type -PassThru -Namespace QuietbusTest -Name Shell -MemberDefinition @'
[DllImport("shell32.dll", CharSet = CharSet.Unicode)]
public static extern uint ExtractIconExW(string file, int index, IntPtr large, IntPtr small, uint count);
'@
    return $shell::ExtractIconExW($Path, -1, [IntPtr]::Zero, [IntPtr]::Zero, 0)
}

# Removes what this script made, and nothing else: the checks below have shown
# that none of it was there before.
function Remove-TestInstall {
    if (Test-Path -LiteralPath (Join-Path $folder 'uninstall.exe')) {
        try { Invoke-Uninstall } catch { Write-Warning "$_" }
    }
    if (Test-Path -LiteralPath $settingsFile) { Remove-Item -LiteralPath $settingsFile }
    # Without -Recurse, and only when empty.
    if ((Test-Path -LiteralPath $settings) -and -not (Get-ChildItem -LiteralPath $settings -Force)) {
        Remove-Item -LiteralPath $settings
    }
    foreach ($path in $folder, $key, $settings, $shortcut) {
        if (Test-Path -LiteralPath $path) { Write-Warning "$path is still there. Remove it by hand." }
    }
}

foreach ($path in $folder, $key, $settings, $shortcut) {
    if (Test-Path -LiteralPath $path) { throw "$path already exists. Use a clean account." }
}

try {
    Assert-That ((Invoke-Setup) -eq 0) 'installs without administrator rights being requested'
    Assert-That (Test-Path -LiteralPath $program) 'the program is in place'
    Assert-That ((Get-IconCount $program) -gt 0) 'the program has its icon'
    foreach ($name in 'LICENSE.txt', 'THIRD-PARTY-NOTICES.txt', 'RUST-NOTICES.html') {
        Assert-That (Test-Path -LiteralPath (Join-Path $folder $name)) "$name is in place"
    }
    Assert-That (Test-Path -LiteralPath $shortcut) 'the Start menu shortcut is in place'
    Assert-That ((Get-ItemProperty $key).InstallLocation -eq $folder) 'Windows lists the app'

    New-Item -ItemType Directory $settings | Out-Null
    Set-Content -LiteralPath $settingsFile '{}'

    # An open file that others may only read behaves like a running program.
    $before = (Get-Item -LiteralPath $program).LastWriteTimeUtc
    $lock = [IO.File]::Open($program, 'Open', 'Read', 'Read')
    try { Assert-That ((Invoke-Setup) -eq 2) 'an update stops while the program is in use' }
    finally { $lock.Dispose() }
    Assert-That ((Get-Item -LiteralPath $program).LastWriteTimeUtc -eq $before) 'and changes nothing'
    Assert-That ((Invoke-Setup) -eq 0) 'an update works once the program is closed'

    Invoke-Uninstall
    Assert-That (-not (Test-Path -LiteralPath $key)) 'Windows no longer lists the app'
    Assert-That (-not (Test-Path -LiteralPath $folder)) 'the program folder is gone'
    Assert-That (-not (Test-Path -LiteralPath $shortcut)) 'the shortcut is gone'
    Assert-That (Test-Path -LiteralPath $settingsFile) 'the settings are still there'
}
finally { Remove-TestInstall }
Write-Host 'All installer checks passed.'
