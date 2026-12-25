# Finds cargo, then runs MapIO's Rust tests in a separate build folder under the operating system's temporary directory.
# Usage:  powershell -ExecutionPolicy Bypass -File ".\scripts\rust-test.ps1"
# Options: -Filter timing_basis      run only tests whose name contains this text (fast; the first build still compiles everything)
#          -Cargo "C:\path\to\cargo.exe"   use this cargo
#          -Target "D:\somewhere"          use this build folder
# The first run compiles every dependency into the new folder: expect it to take several minutes. Later runs are fast.
# Runs only the library tests. The #[ignore]d hardware tests are skipped, and nothing here starts a benchmark.

param(
    [string]$Filter = "",
    [string]$Cargo = "",
    [string]$Target = "",
    # Use the incremental library test build with the same serial checks and scratch cleanup.
    [switch]$DebugBuild
)

$root = Split-Path -Parent $PSScriptRoot
$tauri = Join-Path $root "src-tauri"
if (-not $Target) { $Target = Join-Path ([System.IO.Path]::GetTempPath()) "mapio-rust-test-target" }

function Find-Cargo {
    if ($Cargo -and (Test-Path $Cargo)) { return $Cargo }
    $onPath = Get-Command cargo -ErrorAction SilentlyContinue
    if ($onPath) { return $onPath.Source }
    $spots = @()
    if ($env:CARGO_HOME) { $spots += (Join-Path $env:CARGO_HOME "bin\cargo.exe") }
    if ($env:USERPROFILE) { $spots += (Join-Path $env:USERPROFILE ".cargo\bin\cargo.exe") }
    $spots += "C:\Program Files\Rust\bin\cargo.exe"
    foreach ($s in $spots) { if ($s -and (Test-Path $s)) { return $s } }
    return $null
}

$cargoExe = Find-Cargo
if (-not $cargoExe) {
    Write-Host "Could not find cargo.exe." -ForegroundColor Red
    Write-Host "Rust may not be installed for this user, or it lives somewhere unusual. Try running this from the terminal where Rust is installed:"
    Write-Host '    (Get-Command cargo).Source'
    Write-Host "then run this script again with:  -Cargo ""<that path>"""
    Write-Host "If there is no such terminal, install Rust from https://rustup.rs (the MSVC build tools are also needed)."
    exit 2
}
Write-Host "Using cargo: $cargoExe" -ForegroundColor Cyan
& $cargoExe --version

# Make sure the tools next to cargo (rustc, linker helpers) are found by the build.
$env:PATH = (Split-Path -Parent $cargoExe) + ";" + $env:PATH
$env:CARGO_TARGET_DIR = $Target
# File-I/O tests use only the folder given in MAPIO_TEST_DIR, on a test drive that is allowed by serial. The allowed
# serials come from MAPIO_TEST_SERIALS (comma-separated). Supply
# MAPIO_TEST_SERIALS explicitly for tests that need a device serial.
# With MAPIO_TEST_SERIALS set and MAPIO_TEST_DIR unset, the script finds the disk with an allowed serial (never by letter or
# disk number), checks that exactly one disk has it, and uses <letter>:\mapio-tests on it. If that drive is not attached the
# script refuses (exit 3): file-I/O tests would skip silently otherwise. No RAM disk (R:, M:) is ever used.
# If MAPIO_TEST_DIR is set, the disk behind its drive letter must have an allowed serial or the script refuses (exit 3).
# If MAPIO_TEST_SERIALS is unset, no disk is searched: with MAPIO_TEST_DIR set the script refuses (exit 3); with it unset,
# file-I/O tests skip (scratch_dir prints a SKIPPED line). Skipped tests are not counted: the final "passed" line does not count skips.
$TestSerials = @(($env:MAPIO_TEST_SERIALS -split ',') | ForEach-Object { $_.Trim() } | Where-Object { $_ })
function Get-TestDriveLetter {
    $disks = @(Get-Disk | Where-Object { $_.SerialNumber -and ($_.SerialNumber.Trim().TrimEnd('.') -in $TestSerials) })
    if ($disks.Count -ne 1) { return @{ Letter = $null; Count = $disks.Count } }
    $parts = @(Get-Partition -DiskNumber $disks[0].Number -ErrorAction SilentlyContinue | Where-Object { $_.DriveLetter })
    if ($parts.Count -lt 1) { return @{ Letter = $null; Count = 1 } }
    return @{ Letter = [string]$parts[0].DriveLetter; Count = 1 }
}
if (-not $TestSerials) {
    if ($env:MAPIO_TEST_DIR) {
        Write-Host "MAPIO_TEST_DIR is set but MAPIO_TEST_SERIALS is not, so the disk behind it cannot be checked. Refusing to run." -ForegroundColor Red
        exit 3
    }
    Write-Host "MAPIO_TEST_SERIALS is not set: no disk is searched, and file-I/O tests will skip." -ForegroundColor Yellow
} elseif ($env:MAPIO_TEST_DIR) {
    $letter = ($env:MAPIO_TEST_DIR.Substring(0, 1)).ToUpper()
    $part = Get-Partition -DriveLetter $letter -ErrorAction SilentlyContinue
    $disk = if ($part) { Get-Disk -Number $part.DiskNumber } else { $null }
    if (-not $disk -or $disk.SerialNumber.Trim().TrimEnd('.') -notin $TestSerials) {
        Write-Host "MAPIO_TEST_DIR ($env:MAPIO_TEST_DIR) is not on a disk with an allowed serial (MAPIO_TEST_SERIALS). Refusing to run." -ForegroundColor Red
        exit 3
    }
} else {
    $found = Get-TestDriveLetter
    if (-not $found.Letter) {
        Write-Host "No test drive was found with exactly one disk and a drive letter among the MAPIO_TEST_SERIALS allowlist (found $($found.Count) disk(s)). Attach it and retry. Refusing to run." -ForegroundColor Red
        exit 3
    }
    $env:MAPIO_TEST_DIR = "$($found.Letter):\mapio-tests"
}
# Each run works in its own subfolder, removed after cargo, so test files never pile up on the test drive.
# The base folder is put back in MAPIO_TEST_DIR before exit, so a second call from the same PowerShell session does not nest run folders.
$RunDir = $null
if ($env:MAPIO_TEST_DIR) {
    $TestBase = $env:MAPIO_TEST_DIR
    $RunDir = Join-Path $TestBase ("run-{0}-{1}" -f (Get-Date -Format "yyyyMMdd-HHmmss"), $PID)
    New-Item -ItemType Directory -Force -Path $RunDir | Out-Null
    $env:MAPIO_TEST_DIR = $RunDir
    Write-Host "MAPIO_TEST_DIR: $env:MAPIO_TEST_DIR" -ForegroundColor Cyan
}
New-Item -ItemType Directory -Force -Path $Target | Out-Null
Write-Host "Build folder: $Target" -ForegroundColor Cyan
Write-Host "(The normal project build output is not used or changed.)"

Set-Location $tauri
$args2 = @("test", "--lib")
if (-not $DebugBuild) { $args2 += "--release" }
if ($Filter) { $args2 += $Filter }
Write-Host ""
Write-Host "cargo $($args2 -join ' ')" -ForegroundColor Cyan
& $cargoExe @args2
$code = $LASTEXITCODE

if ($RunDir) {
    $left = @(Get-ChildItem -LiteralPath $RunDir -Recurse -Force -File -ErrorAction SilentlyContinue)
    if ($left.Count -gt 0) {
        $mb = [math]::Round((($left | Measure-Object Length -Sum).Sum) / 1MB, 1)
        Write-Host "Tests left $($left.Count) file(s), $mb MB, in $RunDir; removing them. By top folder:" -ForegroundColor Yellow
        $left | Group-Object { ($_.FullName.Substring($RunDir.Length).TrimStart('\', '/') -split '[\\/]')[0] -replace '\d+', 'N' } |
            Sort-Object Count -Descending | Select-Object -First 15 | ForEach-Object { Write-Host ("  {0,5}  {1}" -f $_.Count, $_.Name) }
    }
    Remove-Item -LiteralPath $RunDir -Recurse -Force -ErrorAction SilentlyContinue
    if (Test-Path -LiteralPath $RunDir) { Write-Host "Could not remove $RunDir (a file is still open)." -ForegroundColor Yellow }
    $env:MAPIO_TEST_DIR = $TestBase
}

Write-Host ""
if ($code -eq 0) {
    Write-Host "Rust tests passed." -ForegroundColor Green
} else {
    Write-Host "Rust tests FAILED or did not build (exit $code). Scroll up for the first error and paste it." -ForegroundColor Red
}
exit $code
