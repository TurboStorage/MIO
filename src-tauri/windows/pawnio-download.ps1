# Run by MapIO's installer only when the optional PawnIO box is ticked. Downloads the pinned PawnIO 2.2.0 setup
# from its official GitHub release, checks the SHA-256 and the Authenticode signer, and only then moves it to
# -Dest. The installer runs it afterwards, and never runs anything when a check fails.
#
# Source: https://github.com/namazso/PawnIO.Setup/releases/tag/2.2.0 (asset PawnIO_setup.exe).
# The SHA-256 is the GitHub asset digest and the winget manifest namazso.PawnIO 2.2.0.
# Upgrading: change $PawnIOVersion, $PawnIOUrl and $PawnIOSha256 together, and PAWNIO_SETUP_SHA256 in
# src-tauri/src/pawnio_ram.rs. scripts/checks/pawnio-installer.test.mjs fails if they differ.
#
# Exit codes: 0 verified and moved to -Dest; 10 download failed (no network, or no response within the time limit);
# 11 SHA-256 mismatch; 12 signature not Valid or not signed by namazso. Every outcome is appended to -LogPath.
param(
    [Parameter(Mandatory = $true)][string]$LogPath,
    [Parameter(Mandatory = $true)][string]$Dest
)

$ErrorActionPreference = "Stop"
$PawnIOVersion = "2.2.0"
$PawnIOUrl = "https://github.com/namazso/PawnIO.Setup/releases/download/2.2.0/PawnIO_setup.exe"
$PawnIOSha256 = "1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032"
$TimeLimitSec = 120

function Write-PawnioLog([string]$Message) {
    Add-Content -LiteralPath $LogPath -Value ("PawnIO driver " + $PawnIOVersion + ": " + $Message) -Encoding ASCII
}

$part = "$Dest.part"
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Invoke-WebRequest -Uri $PawnIOUrl -OutFile $part -UseBasicParsing -TimeoutSec $TimeLimitSec
} catch {
    Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
    Write-PawnioLog "not installed: download failed (no network, or no response within $TimeLimitSec s): $($_.Exception.Message)"
    exit 10
}

$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $part).Hash.ToLowerInvariant()
if ($hash -ne $PawnIOSha256) {
    Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
    Write-PawnioLog "not installed: SHA-256 mismatch (expected $PawnIOSha256, got $hash). Nothing was run."
    exit 11
}

$sig = Get-AuthenticodeSignature -LiteralPath $part
if ($sig.Status -ne "Valid" -or $sig.SignerCertificate.Subject -notmatch "(^|,\s*)O=namazso(,|$)") {
    Remove-Item -LiteralPath $part -Force -ErrorAction SilentlyContinue
    Write-PawnioLog "not installed: signature check failed (status $($sig.Status), signer $($sig.SignerCertificate.Subject)). Nothing was run."
    exit 12
}

Move-Item -LiteralPath $part -Destination $Dest -Force
Write-PawnioLog "downloaded from the official release; SHA-256 and namazso signature verified."
exit 0
