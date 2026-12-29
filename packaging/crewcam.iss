; Inno Setup script for the crewcam installer. Built by packaging\package.ps1,
; which passes the version and the folder holding the release files:
;
;   ISCC /DAppVersion=0.1.0 /DStage=dist\crewcam-0.1.0-windows-x64 /Odist packaging\crewcam.iss
;
; Installs per user (no admin prompt) into %LOCALAPPDATA%\Programs\crewcam,
; so updates never need elevation. Settings in %APPDATA%\crewcam are kept
; on uninstall.

#ifndef AppVersion
  #error Pass /DAppVersion=<version>
#endif
#ifndef Stage
  #error Pass /DStage=<folder with crewcam.exe>
#endif

[Setup]
; Never change AppId: it is how updates and the uninstaller find the install.
AppId={{68E778A4-A3DD-4CF1-81AE-46EFCDC2373E}
AppName=crewcam
AppVersion={#AppVersion}
AppVerName=crewcam {#AppVersion}
AppPublisher=pallas
AppPublisherURL=https://github.com/pallas-dev/crewcam
AppSupportURL=https://github.com/pallas-dev/crewcam/issues
AppUpdatesURL=https://github.com/pallas-dev/crewcam/releases
AppCopyright=Copyright (c) 2026 pallas
VersionInfoVersion={#AppVersion}
VersionInfoProductName=crewcam
VersionInfoDescription=crewcam setup

PrivilegesRequired=lowest
DefaultDirName={autopf}\crewcam
DisableProgramGroupPage=yes
UsePreviousAppDir=yes

; 64-bit Windows 10 1809 or later (WinML).
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763

WizardStyle=modern
SetupIconFile=..\crates\app\assets\crewcam.ico
; Made by wizard-images.ps1; Setup picks the one for the display scale.
WizardImageFile=wizard\large-100.png,wizard\large-125.png,wizard\large-150.png,wizard\large-200.png,wizard\large-250.png
WizardSmallImageFile=wizard\small-100.png,wizard\small-125.png,wizard\small-150.png,wizard\small-200.png,wizard\small-250.png
UninstallDisplayIcon={app}\crewcam.exe
UninstallDisplayName=crewcam

; A running crewcam is closed before its files are replaced.
CloseApplications=yes
RestartApplications=no

OutputBaseFilename=crewcam-{#AppVersion}-windows-x64-setup
Compression=lzma2/max
SolidCompression=yes

[Languages]
Name: "korean"; MessagesFile: "compiler:Languages\Korean.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

; What an older version installed under its old license.
[InstallDelete]
Type: files; Name: "{app}\LICENSE-MIT"
Type: files; Name: "{app}\LICENSE-APACHE"

[Files]
Source: "{#Stage}\crewcam.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\README.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Stage}\THIRD-PARTY-NOTICES.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\crewcam"; Filename: "{app}\crewcam.exe"
Name: "{autodesktop}\crewcam"; Filename: "{app}\crewcam.exe"; Tasks: desktopicon

[Run]
Filename: "{app}\crewcam.exe"; Description: "{cm:LaunchProgram,crewcam}"; Flags: nowait postinstall skipifsilent
; crewcam's own updater runs Setup with /SILENT /RELAUNCH: start it again after.
Filename: "{app}\crewcam.exe"; Flags: nowait; Check: Relaunch

[Code]
function Relaunch: Boolean;
begin
  Result := WizardSilent and (Pos('/RELAUNCH', Uppercase(GetCmdTail)) > 0);
end;
