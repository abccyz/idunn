# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds a versioned zip with idunn.exe, idunn-cli.exe, README.md and
# CHANGELOG.md on Windows. Run from any directory:
#   pwsh scripts/package-windows.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$VersionLine = Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1
if ($null -eq $VersionLine) { throw "cannot read version from Cargo.toml" }
$Version = $VersionLine.Matches[0].Groups[1].Value

cargo build --release -p idunn -p idunn-cli
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

New-Item -ItemType Directory -Force -Path dist | Out-Null
Copy-Item target/release/idunn.exe dist/idunn.exe -Force
Copy-Item target/release/idunn-cli.exe dist/idunn-cli.exe -Force
Copy-Item README.md dist/README.md -Force
Copy-Item CHANGELOG.md dist/CHANGELOG.md -Force

$Python = Get-Command python -ErrorAction SilentlyContinue
if ($null -eq $Python) { $Python = Get-Command py -ErrorAction SilentlyContinue }
if ($null -ne $Python) {
    & $Python.Source scripts/check-pe.py dist/idunn.exe --subsystem windows
    if ($LASTEXITCODE -ne 0) { throw "idunn.exe PE validation failed" }
    & $Python.Source scripts/check-pe.py dist/idunn-cli.exe --subsystem console
    if ($LASTEXITCODE -ne 0) { throw "idunn-cli.exe PE validation failed" }
} else {
    Write-Warning "python not found; skipping PE subsystem validation"
}

$Zip = "dist/idunn-$Version-windows-x86_64.zip"
Compress-Archive -Path dist/idunn.exe, dist/idunn-cli.exe, dist/README.md, dist/CHANGELOG.md -DestinationPath $Zip -Force
Write-Host $Zip
