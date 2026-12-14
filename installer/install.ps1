# Installs a local or downloaded g-code.exe into User PATH and launches first-boot setup.
param(
    [string]$BinaryPath = (Join-Path $PSScriptRoot "..\target\release\g-code.exe")
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $BinaryPath)) {
    throw "g-code.exe not found at '$BinaryPath'. Build with 'cargo build --release' first or pass -BinaryPath."
}

$resolved = (Resolve-Path $BinaryPath).Path
& $resolved install
