# backup.ps1 [-Folder backups] [-Days 14]
# Saves the database of conf\rusthena.toml next to this script, and deletes backups
# older than that many days.
param([string]$Folder = "$PSScriptRoot\backups", [int]$Days = 14)
$ErrorActionPreference = 'Stop'

$url = $env:RUSTHENA_DATABASE
if (-not $url) {
    $line = Select-String -Path "$PSScriptRoot\conf\rusthena.toml" -Pattern '^database *= *["''](.*?)["'']' | Select-Object -First 1
    if ($line) { $url = $line.Matches[0].Groups[1].Value }
}
if ($url -notmatch '^(mysql|mariadb)://(?<user>[^:@]*)(:(?<password>[^@]*))?@(?<host>[^:/]+)(:(?<port>\d+))?/(?<name>[^?]+)') {
    throw 'conf\rusthena.toml names no database to back up'
}
$server = $Matches.host
$port = if ($Matches.port) { $Matches.port } else { 3306 }
$user, $name, $password = $Matches.user, $Matches.name, "$($Matches.password)" | ForEach-Object { [uri]::UnescapeDataString($_) }

$dump = Get-Command mariadb-dump -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
if (-not $dump) {
    $dump = Get-Item "$env:ProgramFiles\MariaDB*\bin\mariadb-dump.exe" | Select-Object -Last 1 -ExpandProperty FullName
}
if (-not $dump) { throw 'mariadb-dump was not found; add the bin folder of MariaDB to PATH' }

New-Item -ItemType Directory -Force $Folder | Out-Null
$file = Join-Path (Resolve-Path $Folder) "$name-$(Get-Date -Format yyyyMMdd-HHmmss).sql"
$env:MYSQL_PWD = $password
try {
    # Written by the program itself: PowerShell would change the text in a pipe.
    & $dump --no-defaults --skip-ssl-verify-server-cert --single-transaction --protocol=tcp "--host=$server" "--port=$port" "--user=$user" "--result-file=$file.part" $name
} finally {
    $env:MYSQL_PWD = $null
}
if ($LASTEXITCODE) { throw "mariadb-dump failed with code $LASTEXITCODE; $file.part is not complete" }
Move-Item "$file.part" $file
Get-ChildItem $Folder -Filter "$name-*.sql" | Where-Object LastWriteTime -lt (Get-Date).AddDays(-$Days) | Remove-Item
$file
