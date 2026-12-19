param(
    [switch]$SkipBundle
)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$tauri = Join-Path $root "src-tauri"
$buildOut = Join-Path $root "build-out"

$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
New-Item -ItemType Directory -Force -Path $buildOut | Out-Null
$env:CARGO_TARGET_DIR = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $tauri 'target' }
$env:CARGO_ENCODED_RUSTFLAGS = node "$root/scripts/release-flags.mjs"
if ($LASTEXITCODE -ne 0) { throw "Cannot prepare reproducible paths" }

Write-Host "Building mapio-bench.exe (--no-default-features)..." -ForegroundColor Cyan
Push-Location $tauri
try {
    $desktopFlags = $env:CARGO_ENCODED_RUSTFLAGS
    try {
        # The standalone MSVC CLI must work on Windows without the VC redistributable.
        $env:CARGO_ENCODED_RUSTFLAGS = @($desktopFlags, '-Ctarget-feature=+crt-static') -join [char]31
        cargo build --locked --release --bin mapio-bench --no-default-features
    } finally {
        $env:CARGO_ENCODED_RUSTFLAGS = $desktopFlags
    }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    # cargo reports the real build folder (CARGO_TARGET_DIR or the target-dir in .cargo/config.toml).
    $targetDir = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).target_directory
    $benchExe = Join-Path $targetDir "release\mapio-bench.exe"
    if (-not (Test-Path $benchExe)) { throw "mapio-bench.exe not found at $benchExe" }
    Copy-Item -Force $benchExe (Join-Path $buildOut "mapio-bench.exe")
} finally {
    Pop-Location
}

if (-not $SkipBundle) {
    Write-Host "Building NSIS installer with mapio-bench.exe..." -ForegroundColor Cyan
    Push-Location $root
    try {
        node scripts/package-desktop.mjs nsis
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    } finally {
        Pop-Location
    }
}
