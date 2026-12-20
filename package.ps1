# Makes dist\Diablo3MP-<version>.zip, the mod as a launcher installs it, after "cargo build --release" in rust.
#   pwsh package.ps1 -Ca <the server's ca.pem>
param([Parameter(Mandatory)][string]$Ca)
$ErrorActionPreference = 'Stop'
$version = (Get-Content "$PSScriptRoot\VERSION" -Raw).Trim()
if ((Get-Content $Ca -Raw) -notmatch '^-----BEGIN CERTIFICATE-----' -or (Get-Content $Ca -Raw) -match 'PRIVATE KEY') { throw "$Ca is not a certificate alone" }
$mod = "$PSScriptRoot\dist\diablo3mp"
$zip = "$PSScriptRoot\dist\Diablo3MP-$version.zip"
if (Test-Path $mod) { Remove-Item $mod -Recurse }
New-Item -ItemType Directory $mod | Out-Null
$built = "$PSScriptRoot\rust\target\release"
Copy-Item "$built\diablo3mp.exe", "$built\diablo3mp_mod.dll", "$PSScriptRoot\NOTICE.md" $mod
Copy-Item "$PSScriptRoot\rust\mod\LICENSE" "$mod\LICENSE.txt"
Copy-Item $Ca "$mod\ca.pem"
[ordered]@{ id = 'diablo3mp'; name = 'Diablo3MP'; version = $version } | ConvertTo-Json -Compress | Set-Content "$mod\mod.json" -NoNewline
Compress-Archive $mod $zip -Force
"$zip $((Get-Item $zip).Length) bytes, SHA-256 $((Get-FileHash $zip).Hash.ToLower())"
