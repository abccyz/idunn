; SPDX-License-Identifier: GPL-3.0-or-later
;
; Inno Setup definition for the Windows installer. The version is supplied by
; scripts/package-windows-installer.ps1 with /DMyAppVersion=<version>.
#ifndef MyAppVersion
#define MyAppVersion "0.0.0"
#endif

[Setup]
AppId=run.idunn.app
AppName=Idunn
AppVersion={#MyAppVersion}
AppPublisher=Idunn
DefaultDirName={autopf}\Idunn
DefaultGroupName=Idunn
DisableProgramGroupPage=yes
OutputDir=..\dist
OutputBaseFilename=idunn-{#MyAppVersion}-windows-x86_64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64
ArchitecturesInstallIn64BitMode=x64
UninstallDisplayIcon={app}\idunn.exe

[Files]
Source: "..\dist\idunn.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\dist\idunn-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Idunn"; Filename: "{app}\idunn.exe"
Name: "{autodesktop}\Idunn"; Filename: "{app}\idunn.exe"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked

[Run]
Filename: "{app}\idunn.exe"; Description: "Launch Idunn"; Flags: nowait postinstall skipifsilent
