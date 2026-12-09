; LocalDictate installer (Inno Setup 6+/7).
; Built by scripts/build_installer.ps1, which stages files into installer\stage\.
; Per-user install: no admin prompt. Settings and history live in
; %LOCALAPPDATA%\LocalDictate and survive upgrades and uninstall.

#ifndef AppVersion
  #define AppVersion "2.0.2"
#endif

[Setup]
AppId={{62DA14B5-B112-4484-A499-298EA18A98AC}
AppName=LocalDictate
AppVersion={#AppVersion}
AppVerName=LocalDictate {#AppVersion}
AppPublisher=Rizkin
AppPublisherURL=https://github.com/Rizkin/LocalDictate
AppSupportURL=https://github.com/Rizkin/LocalDictate/issues
DefaultDirName={localappdata}\Programs\LocalDictate
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17763
DisableDirPage=yes
DisableProgramGroupPage=yes
DisableReadyPage=yes
DisableWelcomePage=yes
CloseApplications=force
RestartApplications=no
SetupIconFile=..\rust\assets\localdictate.ico
UninstallDisplayIcon={app}\localdictate-tray.exe
UninstallDisplayName=LocalDictate
WizardStyle=modern
Compression=lzma2/ultra64
SolidCompression=yes
OutputDir=output
OutputBaseFilename=LocalDictate-Setup

[Tasks]
Name: "autostart"; Description: "Start LocalDictate when I sign in to Windows"
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "stage\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{userprograms}\LocalDictate"; Filename: "{app}\localdictate-tray.exe"
Name: "{userdesktop}\LocalDictate"; Filename: "{app}\localdictate-tray.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "LocalDictate"; ValueData: """{app}\localdictate-tray.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\localdictate-tray.exe"; Description: "Launch LocalDictate now"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM localdictate-tray.exe"; Flags: runhidden; RunOnceId: "StopLocalDictate"

[Code]
const
  WebView2Key = 'SOFTWARE\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}';

function HasWebView2(): Boolean;
var
  V: String;
begin
  Result :=
    (RegQueryStringValue(HKLM, 'SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}', 'pv', V) and (V <> '') and (V <> '0.0.0.0')) or
    (RegQueryStringValue(HKLM, WebView2Key, 'pv', V) and (V <> '') and (V <> '0.0.0.0')) or
    (RegQueryStringValue(HKCU, WebView2Key, 'pv', V) and (V <> '') and (V <> '0.0.0.0'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
begin
  if (CurStep = ssPostInstall) and (not HasWebView2()) and (not WizardSilent()) then
  begin
    if MsgBox('LocalDictate needs the Microsoft Edge WebView2 Runtime, which is missing on this PC.' + #13#10#13#10 +
              'Open the Microsoft download page now? Install the "Evergreen Bootstrapper", then start LocalDictate.',
              mbConfirmation, MB_YESNO) = IDYES then
      ShellExec('open', 'https://developer.microsoft.com/microsoft-edge/webview2/', '', '', SW_SHOWNORMAL, ewNoWait, Code);
  end;
end;

// Upgrades: stop the running app first. CloseApplications alone does not
// close a tray-only app, and the old process keeps running the old code.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  RC: Integer;
begin
  Exec(ExpandConstant('{sys}\taskkill.exe'), '/F /IM localdictate-tray.exe', '', SW_HIDE, ewWaitUntilTerminated, RC);
  Result := '';
end;
