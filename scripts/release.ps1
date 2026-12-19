# Release files for MapIO (Windows side). Gathers the NSIS installer and, if present, the Linux .deb into one folder,
# writes SHA256SUMS, and PRINTS the gh release command. It builds nothing, does not run gh, and uploads nothing.
#
# UNSIGNED: the installer and the .deb are not code-signed (no certificate, no signing key). The only integrity record
# is SHA256SUMS. Say "unsigned" in the release notes.
#
#   scripts/release.ps1 [-OutDir <folder>]     default: <repo>\release-out\v<version>
#
# Looks for the installer under $env:CARGO_TARGET_DIR and <repo>\src-tauri\target (bundle\nsis), and for the .deb under
# the same roots (bundle\deb). The newest match across all roots wins. Each file name must carry the version from
# src-tauri\tauri.conf.json, or the script refuses (a stale build must not ship).
# Build the installer with packaging\windows\build-installer.ps1 first.
param(
    [string]$OutDir
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$conf = Get-Content -Raw -Path (Join-Path $root "src-tauri\tauri.conf.json") | ConvertFrom-Json
$version = $conf.version
if (-not $version) { throw "cannot read the version from src-tauri\tauri.conf.json" }
if (-not $OutDir) { $OutDir = Join-Path $root "release-out\v$version" }

$roots = @()
if ($env:CARGO_TARGET_DIR) { $roots += $env:CARGO_TARGET_DIR }
$roots += (Join-Path $root "src-tauri\target")

function Find-Newest([string]$sub, [string]$pattern) {
    # Collect the matches of every root and sort them together, so a stale build in the first root cannot win.
    $hits = foreach ($r in $roots) {
        $dir = Join-Path $r "release\bundle\$sub"
        if (Test-Path $dir) {
            Get-ChildItem -Path $dir -Filter $pattern -File -ErrorAction SilentlyContinue
        }
    }
    $hit = $hits | Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($hit) { return $hit.FullName }
    return $null
}

$exe = Find-Newest "nsis" "*-setup.exe"
$deb = Find-Newest "deb" "*.deb"
if (-not $exe -and -not $deb) {
    throw "no installer or .deb found; build first (packaging\windows\build-installer.ps1)"
}

# A stale build must not ship: each file name has to carry the version from tauri.conf.json.
foreach ($f in @($exe, $deb)) {
    if ($f -and ((Split-Path -Leaf $f) -notlike "*$version*")) {
        throw "refusing $(Split-Path -Leaf $f): its name lacks the version $version from src-tauri\tauri.conf.json"
    }
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$names = @()
foreach ($f in @($exe, $deb)) {
    if (-not $f) { continue }
    Copy-Item -Force -Path $f -Destination $OutDir
    $names += (Split-Path -Leaf $f)
}

# SHA256SUMS in sha256sum's format ("<hash>  <name>", LF endings), for the artifacts copied above only.
$lines = foreach ($n in $names) {
    $h = (Get-FileHash -Algorithm SHA256 -Path (Join-Path $OutDir $n)).Hash.ToLower()
    "$h  $n"
}
$sums = (($lines -join "`n") + "`n")
[System.IO.File]::WriteAllText((Join-Path $OutDir "SHA256SUMS"), $sums, (New-Object System.Text.UTF8Encoding $false))
Write-Host "Wrote $(Join-Path $OutDir 'SHA256SUMS'):"
Get-Content -Path (Join-Path $OutDir "SHA256SUMS")

$list = ($names + "SHA256SUMS") -join '" "'
Write-Host ""
Write-Host "Unsigned build. Nothing was uploaded. To publish (run it yourself after checking the files), from ${OutDir}:"
Write-Host ""
Write-Host "gh release create `"v$version`" --repo TurboStorage/MIO --draft --title `"MapIO $version`" --notes `"Unsigned build. Verify the downloads with SHA256SUMS.`" `"$list`""
Write-Host ""
Write-Host "Remove --draft to publish at once. If the tag v$version does not exist yet, gh creates it at the default branch."
