# Writes the licence texts of everything inside the Infinity SDK's library, as the mod ships it (infinity.dll with
# system-tls, libinfinity.so with graviola-tls), into one file:
#   pwsh tools/sdk-licences.ps1 -Out <file>
# Run from the Diablo3MP folder; it reads the infinity-sdk submodule. Each package's licence, as its Cargo.toml says,
# then its licence files. Of "MIT OR Apache-2.0" and the like, the MIT one is taken (the SDK's tests/licences.rs: what a
# game under the GPL-2.0 can take in), so an Apache-2.0 text beside it is left out.
param([Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
$sdk = "$PSScriptRoot/../infinity-sdk"
$builds = @(@('x86_64-pc-windows-msvc', 'system-tls', 'infinity.dll'), @('x86_64-unknown-linux-gnu', 'graviola-tls', 'libinfinity.so'))
Push-Location $sdk
try {
    $meta = cargo metadata --locked --all-features --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'cargo metadata failed' }
    $where = @{}
    foreach ($p in $meta.packages) { $where["$($p.name) v$($p.version)"] = $p }
    $inside = [ordered]@{}
    foreach ($b in $builds) {
        $lines = cargo tree --locked -q -p infinity --no-default-features --features $b[1] --target $b[0] -e 'normal,no-proc-macro' --prefix none -f '{p}'
        if ($LASTEXITCODE) { throw "cargo tree for $($b[0]) failed" }
        foreach ($l in $lines) {
            $key = ($l -replace ' \(\*\)$', '' -split ' ')[0..1] -join ' '
            if (-not $inside.Contains($key)) { $inside[$key] = [Collections.Generic.List[string]]::new() }
            if (-not $inside[$key].Contains($b[2])) { $inside[$key].Add($b[2]) }
        }
    }
    $text = [Text.StringBuilder]::new()
    [void]$text.AppendLine("The Infinity SDK's library (infinity.dll, libinfinity.so) is MIT. It is made of these packages, each under")
    [void]$text.AppendLine("the licence it has, as follows. Built from the Infinity SDK at $(git rev-parse --short HEAD).")
    foreach ($key in $inside.Keys) {
        $p = $where[$key]
        if (-not $p) { throw "$key is not in cargo metadata" }
        $licence = if ($p.license) { $p.license } else { "see $($p.license_file)" }
        [void]$text.AppendLine(); [void]$text.AppendLine('=' * 100)
        [void]$text.AppendLine("$key ($($inside[$key] -join ', ')): $licence")
        [void]$text.AppendLine('=' * 100)
        $dir = Split-Path $p.manifest_path
        $files = Get-ChildItem $dir -File | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|COPYRIGHT|UNLICENSE|NOTICE)' }
        if ($licence -match 'MIT' -and $licence -match ' OR ') { $files = $files | Where-Object { $_.Name -notmatch 'APACHE' } }
        if (-not $files -and $p.license_file) { $files = Get-Item (Join-Path $dir $p.license_file) }
        if (-not $files) {
            # (a workspace's member often keeps its licence one folder up: Beholder's and the SDK's own)
            $files = Get-ChildItem (Split-Path (Split-Path $dir)) -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -match '^LICEN[CS]E' }
        }
        if (-not $files) {
            # (a package that ships none: its text from its own repository, kept in tools/licences)
            $files = Get-ChildItem "$PSScriptRoot/licences" -File | Where-Object { $_.Name -like "$($p.name)-*" }
        }
        if (-not $files) { throw "$key has no licence file: put its text in tools/licences/$($p.name)-LICENSE" }
        foreach ($f in $files) { [void]$text.AppendLine(); [void]$text.AppendLine("--- $($f.Name)"); [void]$text.AppendLine((Get-Content $f.FullName -Raw).TrimEnd()) }
    }
    [IO.File]::WriteAllText($Out, $text.ToString())
    "$Out`: $($inside.Count) packages"
} finally { Pop-Location }
