# Builds the server and packs it with all it needs: dist\rusthena-windows-x64.zip
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\..\.."

cargo build --profile dist --locked -p rusthena-server
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }

# A new folder each time, so nothing old gets into the archive.
$name = "rusthena-windows-x64-$(Get-Date -Format yyyyMMdd-HHmmss)"
$stage = "$(Get-Location)\dist\$name"
New-Item -ItemType Directory "$stage\plugins" | Out-Null
Copy-Item -Recurse conf, db, npc, rules, doc $stage
Remove-Item "$stage\conf\rusthena.toml" -ErrorAction Ignore # It holds a password.
foreach ($plugin in Get-ChildItem plugins) {
    if ($plugin.PSIsContainer) {
        New-Item -ItemType Directory "$stage\plugins\$($plugin.Name)" | Out-Null
        Get-ChildItem $plugin.FullName -Exclude target | Copy-Item -Recurse -Destination "$stage\plugins\$($plugin.Name)"
    } else {
        Copy-Item $plugin.FullName "$stage\plugins"
    }
}
Copy-Item "$target\dist\rusthena.exe", README.md, LICENSE, tools\deploy\backup.ps1, tools\deploy\upgrade.ps1 $stage

# Compress-Archive is slow with this many files.
Add-Type -AssemblyName System.IO.Compression.FileSystem
[IO.Compression.ZipFile]::CreateFromDirectory($stage, "$stage.zip", 'Optimal', $true)
"dist\$name and dist\$name.zip"
