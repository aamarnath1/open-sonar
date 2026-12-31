; The installer people download (Inno Setup 6). Made by .github/workflows/release.yml:
;   iscc /DVersion=0.9.0 /DBin=target\release scripts\installer.iss
; For the current user only, no admin. Same folder and settings as scripts\install.ps1, so either can
; update the other.

#ifndef Version
  #define Version "0.0.0"
#endif
#ifndef Bin
  #define Bin "target\release"
#endif

[Setup]
AppId=open-sonar
AppName=open-sonar
AppVersion={#Version}
AppPublisher=open-sonar contributors
AppPublisherURL=https://github.com/aamarnath1/open-sonar
AppSupportURL=https://github.com/aamarnath1/open-sonar/issues
SourceDir=..
OutputDir=dist
OutputBaseFilename=open-sonar-setup-{#Version}
SetupIconFile=assets\open-sonar.ico
UninstallDisplayIcon={app}\open-sonar.exe
UninstallDisplayName=open-sonar
DefaultDirName={localappdata}\Programs\open-sonar
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
; open-sonar is stopped below, in its own way: apps have to leave the silent EQ device first.
CloseApplications=no

[Tasks]
Name: autostart; Description: "Start with Windows"

[Files]
Source: "{#Bin}\open-sonar.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bin}\open-sonar-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "assets\open-sonar.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "THIRD-PARTY.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\open-sonar"; Filename: "{app}\open-sonar.exe"; IconFilename: "{app}\open-sonar.ico"; Comment: "Open the open-sonar mixer"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "open-sonar"; ValueData: """{app}\open-sonar.exe"""; Flags: uninsdeletevalue; Tasks: autostart
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "open-sonar"; Flags: deletevalue uninsdeletevalue; Tasks: not autostart

[Run]
Filename: "{app}\open-sonar.exe"; Flags: nowait

[UninstallRun]
; Every app goes back to the device it had before open-sonar.
Filename: "{app}\open-sonar.exe"; Parameters: "quit reset"; Flags: waituntilterminated; RunOnceId: "quit"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
begin
  Result := '';
  // The new exe asks the running one to quit: older versions cannot do it themselves.
  ExtractTemporaryFile('open-sonar.exe');
  if not Exec(ExpandConstant('{tmp}\open-sonar.exe'), 'quit', '', SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
    Result := 'open-sonar is still running. Quit it from its tray icon, then try again.';
end;
