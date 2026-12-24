# Code signing settings. Dot-sourced by the other scripts, not run.

# True if any QUIETBUS_SIGN_ variable has a value, even a misspelled one, so that
# a mistake stops the build instead of leaving the installer unsigned.
function Test-SigningRequested {
    $values = @(Get-ChildItem Env: | Where-Object { $_.Name -like 'QUIETBUS_SIGN_*' -and $_.Value })
    return $values.Count -gt 0
}

# Finds signtool.exe: the one named in QUIETBUS_SIGNTOOL, or the newest in the
# Windows SDK.
function Find-SignTool {
    if ($env:QUIETBUS_SIGNTOOL) {
        if (-not (Test-Path -LiteralPath $env:QUIETBUS_SIGNTOOL -PathType Leaf)) {
            throw "QUIETBUS_SIGNTOOL points to a missing file: $env:QUIETBUS_SIGNTOOL"
        }
        return $env:QUIETBUS_SIGNTOOL
    }
    $newest = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\signtool.exe" `
        -ErrorAction SilentlyContinue |
        Sort-Object { [version]$_.Directory.Parent.Name } |
        Select-Object -Last 1
    if (-not $newest) {
        throw 'signtool.exe was not found. Install the Windows SDK or set QUIETBUS_SIGNTOOL.'
    }
    return $newest.FullName
}

# Turns the environment variables into signtool options, or stops with a reason.
function Get-SigningOptions {
    if ($env:QUIETBUS_SIGN_DLIB -or $env:QUIETBUS_SIGN_METADATA) {
        foreach ($name in 'QUIETBUS_SIGN_DLIB', 'QUIETBUS_SIGN_METADATA') {
            $path = [Environment]::GetEnvironmentVariable($name)
            if (-not $path) { throw "$name is not set. Azure Artifact Signing needs it." }
            if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
                throw "$name points to a missing file: $path"
            }
        }
        $identity = @('/dlib', $env:QUIETBUS_SIGN_DLIB, '/dmdf', $env:QUIETBUS_SIGN_METADATA)
        $timestampUrl = 'http://timestamp.acs.microsoft.com'
    }
    elseif ($env:QUIETBUS_SIGN_THUMBPRINT) {
        $thumbprint = $env:QUIETBUS_SIGN_THUMBPRINT -replace '\s', ''
        if ($thumbprint -notmatch '^[0-9A-Fa-f]{40}$') {
            throw 'QUIETBUS_SIGN_THUMBPRINT must be the 40 hex digits of a certificate SHA-1 thumbprint.'
        }
        $identity = @('/sha1', $thumbprint)
        $timestampUrl = 'http://timestamp.digicert.com'
    }
    else {
        throw 'Set QUIETBUS_SIGN_THUMBPRINT, or both QUIETBUS_SIGN_DLIB and QUIETBUS_SIGN_METADATA.'
    }
    if ($env:QUIETBUS_SIGN_TIMESTAMP_URL) { $timestampUrl = $env:QUIETBUS_SIGN_TIMESTAMP_URL }
    return $identity + @('/fd', 'SHA256', '/tr', $timestampUrl, '/td', 'SHA256', '/d', 'Quietbus')
}
