# Signs one file with the certificate named in the QUIETBUS_SIGN_ variables.
param([Parameter(Mandatory = $true)][string]$Path)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'signing.ps1')

$signTool = Find-SignTool
$options = Get-SigningOptions
& $signTool sign @options $Path
if ($LASTEXITCODE -ne 0) { throw "signtool failed with exit code $LASTEXITCODE for $Path" }
