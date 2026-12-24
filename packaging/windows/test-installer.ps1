# Installs, updates and uninstalls Quietbus silently, and checks each result.
# For CI or a spare Windows account: it refuses to run where Quietbus or its
# settings already exist. It never starts Quietbus.
param([Parameter(Mandatory = $true)][string]$Installer)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$Installer = (Resolve-Path -LiteralPath $Installer).Path
$folder = Join-Path $env:LOCALAPPDATA 'Programs\Quietbus'
$program = Join-Path $folder 'Quietbus.exe'
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Quietbus.lnk'
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Quietbus'
$settings = Join-Path $env:APPDATA 'Quietbus'

function Assert-That([bool]$Condition, [string]$What) {
    if (-not $Condition) { throw "Failed: $What" }
    Write-Host "ok: $What"
}

function Invoke-Setup {
    return (Start-Process -FilePath $Installer -ArgumentList '/S' -Wait -PassThru).ExitCode
}

foreach ($path in $folder, $key, $settings, $shortcut) {
    if (Test-Path -LiteralPath $path) { throw "$path already exists. Use a clean account." }
}

Assert-That ((Invoke-Setup) -eq 0) 'installs without administrator rights being requested'
Assert-That (Test-Path -LiteralPath $program) 'the program is in place'
Assert-That (Test-Path -LiteralPath $shortcut) 'the Start menu shortcut is in place'
Assert-That ((Get-ItemProperty $key).InstallLocation -eq $folder) 'Windows lists the app'

New-Item -ItemType Directory $settings | Out-Null
$settingsFile = Join-Path $settings 'settings.json'
Set-Content -LiteralPath $settingsFile '{}'

# An open file that others may only read behaves like a running program.
$before = (Get-Item -LiteralPath $program).LastWriteTimeUtc
$lock = [IO.File]::Open($program, 'Open', 'Read', 'Read')
try { Assert-That ((Invoke-Setup) -eq 2) 'an update stops while the program is in use' }
finally { $lock.Dispose() }
Assert-That ((Get-Item -LiteralPath $program).LastWriteTimeUtc -eq $before) 'and changes nothing'
Assert-That ((Invoke-Setup) -eq 0) 'an update works once the program is closed'

# The uninstaller continues from a temporary copy, so wait for the result.
Start-Process -FilePath (Join-Path $folder 'uninstall.exe') -ArgumentList '/S' -Wait
$deadline = (Get-Date).AddSeconds(60)
while ((Test-Path -LiteralPath $key) -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 500 }
Assert-That (-not (Test-Path -LiteralPath $key)) 'Windows no longer lists the app'
Assert-That (-not (Test-Path -LiteralPath $folder)) 'the program folder is gone'
Assert-That (-not (Test-Path -LiteralPath $shortcut)) 'the shortcut is gone'
Assert-That (Test-Path -LiteralPath $settingsFile) 'the settings are still there'

Remove-Item -LiteralPath $settingsFile
Remove-Item -LiteralPath $settings
Write-Host 'All installer checks passed.'
