# Makes dist\Diablo3MP-<version>.zip, the mod for Windows and Linux as a launcher installs it. First, for each system:
#   cargo build --release -p diablo3mp-mod -p diablo3mp-starter (in rust), and linux/build.sh
#   in infinity-sdk: cargo build --release --locked -p infinity --no-default-features --features system-tls --target-dir ../rust/target
#   pwsh package.ps1 -Ca <the server's ca.pem>
param([Parameter(Mandatory)][string]$Ca)
$ErrorActionPreference = 'Stop'
$version = (Get-Content "$PSScriptRoot/VERSION" -Raw).Trim()
if ((Get-Content $Ca -Raw) -notmatch '^-----BEGIN CERTIFICATE-----' -or (Get-Content $Ca -Raw) -match 'PRIVATE KEY') { throw "$Ca is not a certificate alone" }
$target = "$PSScriptRoot/rust/target"
$programs = [ordered]@{
    'diablo3mp.exe' = "$target/release/diablo3mp.exe"
    'diablo3mp_mod.dll' = "$target/release/diablo3mp_mod.dll"
    'diablo3mp' = "$target/x86_64-unknown-linux-gnu/release/diablo3mp"
    'libdiablo3mp_mod.so' = "$target/x86_64-unknown-linux-gnu/release/libdiablo3mp_mod.so"
    # the Infinity SDK (MIT), which the mod loads: the player's account, friends and passes
    'infinity.dll' = "$target/release/infinity.dll"
    'libinfinity.so' = "$target/x86_64-unknown-linux-gnu/release/libinfinity.so"
}
$info = [ordered]@{ id = 'diablo3mp'; name = 'Diablo3MP'; version = $version } | ConvertTo-Json -Compress
$licences = "$target/INFINITY-LICENSES.txt"
& "$PSScriptRoot/tools/sdk-licences.ps1" -Out $licences
$files = [ordered]@{ 'NOTICE.md' = "$PSScriptRoot/NOTICE.md"; 'LICENSE.txt' = "$PSScriptRoot/rust/mod/LICENSE"; 'INFINITY-LICENSES.txt' = $licences; 'ca.pem' = $Ca }
$zip = "$PSScriptRoot/dist/Diablo3MP-$version.zip"
New-Item -ItemType Directory -Force "$PSScriptRoot/dist" | Out-Null
if (Test-Path $zip) { Remove-Item $zip }
Add-Type -AssemblyName System.IO.Compression
$out = [IO.File]::Create($zip)
$archive = [IO.Compression.ZipArchive]::new($out, 'Create')
function Add-Entry([string]$name, [byte[]]$bytes, [int]$mode) {
    $entry = $archive.CreateEntry("diablo3mp/$name", 'Optimal')
    $entry.ExternalAttributes = (0x8000 -bor $mode) -shl 16  # the Unix permissions: an unzip on Linux keeps them
    $stream = $entry.Open(); $stream.Write($bytes); $stream.Dispose()
}
foreach ($name in $programs.Keys) { Add-Entry $name ([IO.File]::ReadAllBytes($programs[$name])) 0x1ED }  # 755
foreach ($name in $files.Keys) { Add-Entry $name ([IO.File]::ReadAllBytes($files[$name])) 0x1A4 }  # 644
Add-Entry 'mod.json' ([Text.Encoding]::UTF8.GetBytes($info)) 0x1A4
$archive.Dispose(); $out.Dispose()
# Unix as the system that made it (byte 5 of each central directory entry), or unzip ignores the permissions
$b = [IO.File]::ReadAllBytes($zip)
$end = $b.Length - 22
$at = [BitConverter]::ToUInt32($b, $end + 16)
for ($i = 0; $i -lt [BitConverter]::ToUInt16($b, $end + 10); $i++) {
    if ([BitConverter]::ToUInt32($b, $at) -ne 0x02014b50) { throw 'unexpected zip layout' }
    $b[$at + 5] = 3
    $at += 46 + [BitConverter]::ToUInt16($b, $at + 28) + [BitConverter]::ToUInt16($b, $at + 30) + [BitConverter]::ToUInt16($b, $at + 32)
}
[IO.File]::WriteAllBytes($zip, $b)
"$zip $($b.Length) bytes, SHA-256 $((Get-FileHash $zip).Hash.ToLower())"
