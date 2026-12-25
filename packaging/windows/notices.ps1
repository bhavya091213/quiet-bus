<#
.SYNOPSIS
Writes THIRD-PARTY-NOTICES.txt: the licences of the Rust libraries in Quietbus,
and of code from others inside Quietbus' own crates.
Run it after every change to the dependencies.
.PARAMETER Check
Changes nothing, and fails if the file is out of date.
#>
param([switch]$Check)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$notices = Join-Path $PSScriptRoot 'THIRD-PARTY-NOTICES.txt'
$licenceNames = '^(licen[cs]e|copying|copyright|notice|unlicen[cs]e)'

function Get-Metadata {
    $json = & cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc `
        --manifest-path (Join-Path $PSScriptRoot '../../Cargo.toml')
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    return ($json -join "`n") | ConvertFrom-Json
}

# Our own crates have such files only for code that came from someone else.
function Get-LicenceFiles($Package) {
    $folder = Split-Path $Package.manifest_path
    return , @(Get-ChildItem -LiteralPath $folder -File | Where-Object { $_.Name -match $licenceNames })
}

# Every library that the workspace needs at run time on Windows. That includes
# macros, because they write code into the program, but not build or test tools.
function Get-Libraries($Metadata) {
    $nodes = @{}
    foreach ($node in $Metadata.resolve.nodes) { $nodes[$node.id] = $node }
    $seen = @{}
    $queue = New-Object Collections.Queue
    foreach ($id in $Metadata.workspace_members) { $queue.Enqueue($id) }
    while ($queue.Count -gt 0) {
        $id = $queue.Dequeue()
        if ($seen.ContainsKey($id)) { continue }
        $seen[$id] = $true
        foreach ($dependency in $nodes[$id].deps) {
            if (@($dependency.dep_kinds | Where-Object { $null -eq $_.kind }).Count -gt 0) {
                $queue.Enqueue($dependency.pkg)
            }
        }
    }
    return $Metadata.packages | Where-Object {
        $seen.ContainsKey($_.id) -and
        ($Metadata.workspace_members -notcontains $_.id -or (Get-LicenceFiles $_).Count -gt 0)
    }
}

# The licence texts of one library. If its author left them out, they come from
# licences\<name>-<version>.txt next to this script.
function Get-LicenceTexts($Package) {
    $files = Get-LicenceFiles $Package
    if ($files.Count -eq 0) {
        $own = Join-Path $PSScriptRoot "licences/$($Package.name)-$($Package.version).txt"
        if (-not (Test-Path -LiteralPath $own)) {
            throw "$($Package.name) $($Package.version) ($($Package.license)) has no licence file. Save its licence as $own"
        }
        $files = @(Get-Item -LiteralPath $own)
    }
    foreach ($file in $files) {
        ([IO.File]::ReadAllText($file.FullName) -replace "`r`n?", "`n" -replace '[ \t]+(?=\n|$)', '').Trim("`n")
    }
}

function Get-Notices {
    $users = @{}
    foreach ($package in Get-Libraries (Get-Metadata)) {
        $user = "$($package.name) $($package.version) ($($package.license))"
        foreach ($text in @(Get-LicenceTexts $package | Select-Object -Unique)) {
            $users[$text] = @($users[$text]) + $user | Where-Object { $_ }
        }
    }
    # Ordinal order, so that every system and PowerShell version writes the same.
    $sections = [string[]]@(foreach ($text in $users.Keys) {
            $names = [string[]]@($users[$text])
            [Array]::Sort($names, [StringComparer]::Ordinal)
            ($names -join "`n") + "`n`n$text`n"
        })
    [Array]::Sort($sections, [StringComparer]::Ordinal)
    $line = "`n" + ('=' * 80) + "`n`n"
    return "Quietbus contains these Rust libraries. Written by notices.ps1; do not edit.`n" +
        $line + ($sections -join $line)
}

$wanted = Get-Notices
if ($Check) {
    $current = if (Test-Path -LiteralPath $notices) {
        [IO.File]::ReadAllText($notices) -replace "`r`n", "`n"
    }
    if ($current -cne $wanted) {
        throw 'THIRD-PARTY-NOTICES.txt is out of date. Run packaging\windows\notices.ps1 and commit the result.'
    }
    Write-Host 'THIRD-PARTY-NOTICES.txt is up to date.'
}
else {
    [IO.File]::WriteAllText($notices, $wanted)
    Write-Host "Wrote $notices"
}
