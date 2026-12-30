# upgrade.ps1 -From C:\path\to\old\rusthena
# Run in the newly unpacked folder: takes over plugins, config and all files you
# changed in the old one, and checks them. The old folder stays as it is.
param([Parameter(Mandatory)][string]$From)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

.\rusthena.exe keep $From
if ($LASTEXITCODE) { exit $LASTEXITCODE }
if (Test-Path "$From\plugins") { Copy-Item -Recurse -Force "$From\plugins\*" plugins }
.\rusthena.exe check
if ($LASTEXITCODE) { exit $LASTEXITCODE }
'Ready. Stop the old server with Ctrl+C, run .\backup.ps1, then start .\rusthena.exe here.'
