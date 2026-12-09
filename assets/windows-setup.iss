; The Windows installer (Inno Setup 6). Build it from the repo root:
;   ISCC /DVersion=1.2.3 /DExe=target\release\ripple.exe /Oout /FRipple-Setup assets\windows-setup.iss
; Relative paths, Exe's included, start at the repo root.

[Setup]
; Identifies Ripple to later installers and the uninstaller: never change it.
AppId={{8F8AFB25-C6A9-40E8-B984-24B8440AE37A}
AppName=Ripple
AppVersion={#Version}
AppPublisher=theoneand33
AppPublisherURL=https://github.com/theoneand33/Ripple
SourceDir=..
; For this user only, so no administrator prompt: %LOCALAPPDATA%\Programs\Ripple.
PrivilegesRequired=lowest
DefaultDirName={autopf}\Ripple
DisableProgramGroupPage=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile=assets\icons\icon.ico
UninstallDisplayIcon={app}\ripple.ico
WizardStyle=modern
; An update closes the running Ripple, which holds ripple.exe open.
CloseApplications=force
RestartApplications=no

[Files]
Source: "{#Exe}"; DestDir: "{app}"; DestName: "ripple.exe"; Flags: ignoreversion
; ripple.exe has no icon of its own.
Source: "assets\icons\icon.ico"; DestDir: "{app}"; DestName: "ripple.ico"; Flags: ignoreversion

[Icons]
; Not {app}: whatever Ripple starts runs in its folder, and Windows can't remove a folder in use.
Name: "{autoprograms}\Ripple"; Filename: "{app}\ripple.exe"; WorkingDir: "{%USERPROFILE}"; IconFilename: "{app}\ripple.ico"

[Registry]
; Launch at login, which Ripple itself turns on (system::set_auto_launch): only removed here.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "ripple"; Flags: uninsdeletevalue

[Run]
Filename: "{app}\ripple.exe"; WorkingDir: "{%USERPROFILE}"; Description: "{cm:LaunchProgram,Ripple}"; Flags: nowait postinstall skipifsilent

[Code]
// A running ripple.exe can't be deleted, and a stopped one stays locked until Windows has ended it.
procedure CurUninstallStepChanged(Step: TUninstallStep);
var
  Exe: String;
  Tries, Code: Integer;
begin
  if Step <> usUninstall then exit;
  Exe := ExpandConstant('{app}\ripple.exe');
  Tries := 0;
  while FileExists(Exe) and not DeleteFile(Exe) and (Tries < 20) do begin
    Exec(ExpandConstant('{sys}\taskkill.exe'), '/f /im ripple.exe', '', SW_HIDE, ewWaitUntilTerminated, Code);
    Sleep(250);
    Tries := Tries + 1;
  end;
end;
