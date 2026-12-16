# SPDX-License-Identifier: GPL-3.0-or-later
#
# Builds the Windows installer with Inno Setup. Requires ISCC.exe (Inno Setup 6)
# on the machine. Run from any directory:
#   pwsh scripts/package-windows-installer.ps1
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

$VersionLine = Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"' | Select-Object -First 1
if ($null -eq $VersionLine) { throw "cannot read version from Cargo.toml" }
$Version = $VersionLine.Matches[0].Groups[1].Value

# Reuse the normal Windows packaging step in this PowerShell process. Using
# the current host keeps the script working with either Windows PowerShell 5.1
# or PowerShell 7 (pwsh).
& (Join-Path $PSScriptRoot "package-windows.ps1")

$Iscc = $env:ISCC
if ([string]::IsNullOrWhiteSpace($Iscc)) {
    $Command = Get-Command ISCC.exe -ErrorAction SilentlyContinue
    if ($null -ne $Command) {
        $Iscc = $Command.Source
    } else {
        $Candidates = @(
            "C:\Program Files (x86)\Inno Setup 6\ISCC.exe",
            "C:\Program Files\Inno Setup 6\ISCC.exe",
            "C:\Program Files (x86)\Inno Setup 5\ISCC.exe",
            "C:\Program Files\Inno Setup 5\ISCC.exe"
        )
        $Iscc = $Candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
    }
}
if ([string]::IsNullOrWhiteSpace($Iscc) -or -not (Test-Path $Iscc)) {
    throw "Inno Setup ISCC.exe not found; install Inno Setup 6 or set ISCC to its path"
}

& $Iscc "/DMyAppVersion=$Version" "packaging/idunn.iss"
if ($LASTEXITCODE -ne 0) { throw "Inno Setup failed" }

$Installer = "dist/idunn-$Version-windows-x86_64-setup.exe"
if (-not (Test-Path $Installer)) { throw "installer was not produced: $Installer" }
Write-Host $Installer
