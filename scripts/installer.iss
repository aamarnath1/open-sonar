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
DisableWelcomePage=no
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Windows 10 2004: the first that can capture the sound of one app.
MinVersion=10.0.19041
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dark
WizardImageFile=assets\installer\side.bmp,assets\installer\side-2x.bmp
WizardSmallImageFile=assets\installer\small.bmp,assets\installer\small-2x.bmp
; open-sonar is stopped below, in its own way: apps have to leave the silent EQ device first.
CloseApplications=no

[Messages]
WelcomeLabel1=Welcome to open-sonar
WelcomeLabel2=The open source alternative to SteelSeries GG and Sonar: a mixer for your apps, EQ, and colors, actuation and screen of Apex keyboards.%n%nVersion {#Version}, public beta. Free, no account, no driver.
FinishedHeadingLabel=open-sonar is ready
FinishedLabelNoIcons=It runs next to the clock and opens in your browser. It starts paused and changes nothing until you turn it on at the top right.%n%nSomething does not work? Start menu, "open-sonar - report a problem".
FinishedLabel=It runs next to the clock and opens in your browser. It starts paused and changes nothing until you turn it on at the top right.%n%nSomething does not work? Start menu, "open-sonar - report a problem".

[Tasks]
Name: autostart; Description: "Start with Windows"

[Files]
Source: "{#Bin}\open-sonar.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Bin}\open-sonar-cli.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "assets\open-sonar.ico"; DestDir: "{app}"; Flags: ignoreversion
Source: "assets\installer\welcome*.bmp"; Flags: dontcopy
Source: "assets\installer\scroller*.bmp"; Flags: dontcopy
Source: "scripts\report.ps1"; DestDir: "{app}"; Flags: ignoreversion
Source: "LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "THIRD-PARTY.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\open-sonar"; Filename: "{app}\open-sonar.exe"; IconFilename: "{app}\open-sonar.ico"; Comment: "Open the open-sonar mixer"
Name: "{userprograms}\open-sonar - report a problem"; Filename: "{sys}\WindowsPowerShell\v1.0\powershell.exe"; Parameters: "-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File ""{app}\report.ps1"""; IconFilename: "{app}\open-sonar.ico"; Comment: "Collects what helps to fix a problem and shows it to you"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "open-sonar"; ValueData: """{app}\open-sonar.exe"""; Flags: uninsdeletevalue; Tasks: autostart
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "open-sonar"; Flags: deletevalue uninsdeletevalue; Tasks: not autostart

[UninstallRun]
; Every app goes back to the device it had before open-sonar.
Filename: "{app}\open-sonar.exe"; Parameters: "quit reset"; Flags: waituntilterminated; RunOnceId: "quit"

[Code]
{ The welcome picture, and the text that runs along its bottom like in the installers of the 2000s. }
function GetDC(Wnd: HWND): Longword; external 'GetDC@user32.dll stdcall';
function ReleaseDC(Wnd: HWND; DC: Longword): Integer; external 'ReleaseDC@user32.dll stdcall';
function LoadImage(Inst: Longword; Name: String; Kind: Longword; X, Y: Integer; Load: Longword): Longword; external 'LoadImageW@user32.dll stdcall';
function SetTimer(Wnd, Id, Elapse, Func: Longword): Longword; external 'SetTimer@user32.dll stdcall';
function KillTimer(Wnd, Id: Longword): Boolean; external 'KillTimer@user32.dll stdcall';
function MotionWanted(Action, Param: Longword; var Value: Longword; Flags: Longword): Boolean; external 'SystemParametersInfoW@user32.dll stdcall';
function CreateCompatibleDC(DC: Longword): Longword; external 'CreateCompatibleDC@gdi32.dll stdcall';
function SelectObject(DC, Obj: Longword): Longword; external 'SelectObject@gdi32.dll stdcall';
function BitBlt(DC: Longword; X, Y, W, H: Integer; From: Longword; FromX, FromY: Integer; Rop: Longword): Boolean; external 'BitBlt@gdi32.dll stdcall';

const
  Letters = 172;  { in scroller.bmp, 9 x 42 each }

var
  Strip: TPanel;
  StripDC, Timer: Longword;
  Big, Steps: Integer;
  Moves: Boolean;

procedure DrawStrip(Wnd, Msg, Id, Time: Longword);
var
  DC: Longword;
  I, X, Offset, W: Integer;
begin
  if WizardForm.CurPageID <> wpWelcome then
    exit;
  if Moves then
    Steps := Steps + 1;
  W := 9 * Big;
  Offset := (Steps * 2 * Big) mod (Letters * W);
  DC := GetDC(Strip.Handle);
  { One column per letter, each a little higher or lower than the one before. }
  for I := 0 to Strip.Width div W + 1 do begin
    X := I * W - Offset mod W;
    BitBlt(DC, X, 0, W, Strip.Height, StripDC, ((Offset div W + I) mod Letters) * W, Round((6 + 4 * Sin(X / (38 * Big) + Steps / 8)) * Big), $CC0020);
  end;
  ReleaseDC(Strip.Handle, DC);
end;

procedure ShowWelcomeArt;
var
  Art: TBitmapImage;
  Size: String;
  Wanted: Longword;
begin
  Big := 1;
  Size := '';
  if ScaleX(100) >= 150 then begin
    Big := 2;
    Size := '-2x';
  end;
  ExtractTemporaryFile('welcome' + Size + '.bmp');
  ExtractTemporaryFile('scroller' + Size + '.bmp');
  Art := TBitmapImage.Create(WizardForm);
  Art.Parent := WizardForm.WelcomePage;
  Art.Align := alClient;
  Art.Stretch := True;
  Art.Bitmap.LoadFromFile(ExpandConstant('{tmp}\welcome' + Size + '.bmp'));
  { Its words are in the picture. }
  WizardForm.WelcomeLabel1.Visible := False;
  WizardForm.WelcomeLabel2.Visible := False;
  Strip := TPanel.Create(WizardForm);
  Strip.Parent := WizardForm.WelcomePage;
  Strip.BevelOuter := bvNone;
  Strip.ParentBackground := False;
  Strip.Color := $240D05;
  Strip.SetBounds(0, WizardForm.WelcomePage.Height - 30 * Big - ScaleY(12), WizardForm.WelcomePage.Width, 30 * Big);
  Strip.Anchors := [akLeft, akRight, akBottom];
  Log(Format('Welcome page: %d x %d', [WizardForm.WelcomePage.Width, WizardForm.WelcomePage.Height]));
  StripDC := CreateCompatibleDC(0);
  SelectObject(StripDC, LoadImage(0, ExpandConstant('{tmp}\scroller' + Size + '.bmp'), 0, 0, 0, $10));
  Wanted := 1;
  MotionWanted($1042, 0, Wanted, 0);  { Windows' "Animation effects" }
  Moves := Wanted <> 0;
  Timer := SetTimer(0, 0, 33, CreateCallback(@DrawStrip));
end;

procedure DeinitializeSetup;
begin
  if Timer <> 0 then
    KillTimer(0, Timer);
end;

procedure InitializeWizard;
begin
  if not WizardSilent then
    ShowWelcomeArt;
  CreateOutputMsgPage(wpWelcome, 'This is a beta', 'Thank you for trying it. Please read this first.',
    'So far open-sonar was tried on one PC, with an Apex Pro TKL Wireless Gen 3 and an Arctis Nova 7 Gen 2. On yours, something may not work yet.' + #13#10#13#10 +
    'We would love your help: which SteelSeries devices you have, what works, and what does not. The Start menu gets "open-sonar - report a problem". It collects your system specs, what Windows and open-sonar see of your devices, and errors. You read all of it before you send it; nothing is sent by itself.' + #13#10#13#10 +
    'Good to know:' + #13#10 +
    '  -  Quit SteelSeries GG while you use open-sonar for a keyboard or headset. Both would drive the same device.' + #13#10 +
    '  -  Presets and sound effects need Steam installed. Mic processing needs VB-Cable.' + #13#10 +
    '  -  open-sonar never changes the firmware of your devices.' + #13#10 +
    '  -  To go back: uninstall it in Windows Settings. Every app returns to the device it had before.');
end;

{ Start it, and see that it really runs: some antivirus programs remove it, or another program has its port. }
procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if CurStep <> ssPostInstall then
    exit;
  WizardForm.StatusLabel.Caption := 'Starting open-sonar and checking that it runs...';
  Exec(ExpandConstant('{app}\open-sonar.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
  if Exec(ExpandConstant('{app}\open-sonar-cli.exe'), 'check', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0) then
    exit;
  Log('open-sonar does not answer after the installation');
  if not WizardSilent then
    if MsgBox('open-sonar was installed, but it did not start on this PC. Sorry about that!' + #13#10#13#10 +
      'Shall I collect what helps to fix it? You see the whole report before you send it.', mbConfirmation, MB_YESNO) = IDYES then
      Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
        '-NoProfile -ExecutionPolicy Bypass -WindowStyle Hidden -File "' + ExpandConstant('{app}\report.ps1') + '"', '', SW_SHOWNORMAL, ewNoWait, Code);
end;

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
