; Inno Setup script for the Fuji installer (Windows, per user).
;
; Built by tools/release-windows.ps1:
;   iscc /DAppVersion=0.2.0 /DSourceExe=..\..\target\release\fuji.exe ^
;        /DSourceTuiExe=..\..\target\release\yama.exe ^
;        /DOutputDir=..\..\dist\0.2.0 /DOutputBase=Fuji-0.2.0-windows-x86_64-setup fuji.iss
;
; Installs into %LOCALAPPDATA%\Programs\Fuji without asking for admin rights,
; so the in-app updater can replace fuji.exe (and yama.exe, Fuji in the
; terminal) later. yama was called fuji-tui up to 1.2; fuji-tui.exe, a copy
; of yama.exe, stays one more release so existing scripts keep working. The Start menu shortcut
; carries Fuji's AppUserModelID, which Windows needs to show Fuji's
; notifications under Fuji's name.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceExe
  #define SourceExe "..\..\target\release\fuji.exe"
#endif
#ifndef SourceTuiExe
  #define SourceTuiExe "..\..\target\release\yama.exe"
#endif
#ifndef OutputDir
  #define OutputDir "..\..\dist"
#endif
#ifndef OutputBase
  #define OutputBase "Fuji-setup"
#endif

[Setup]
AppId={{28A139A3-D1DF-46FD-B6A9-E19C4997BAFB}
AppName=Fuji
AppVersion={#AppVersion}
AppVerName=Fuji {#AppVersion}
AppPublisher=mizzion-work
AppPublisherURL=https://github.com/mizzion-work/fuji
DefaultDirName={autopf}\Fuji
DefaultGroupName=Fuji
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBase}
SetupIconFile=..\..\crates\app\assets\icon\fuji.ico
UninstallDisplayIcon={app}\fuji.exe
UninstallDisplayName=Fuji
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ChangesEnvironment=yes
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; Flags: unchecked
Name: "addtopath"; Description: "Add the &fuji and yama commands to PATH"; Flags: unchecked

[Files]
Source: "{#SourceExe}"; DestDir: "{app}"; DestName: "fuji.exe"; Flags: ignoreversion
Source: "{#SourceTuiExe}"; DestDir: "{app}"; DestName: "yama.exe"; Flags: ignoreversion
Source: "{#SourceTuiExe}"; DestDir: "{app}"; DestName: "fuji-tui.exe"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Fuji"; Filename: "{app}\fuji.exe"; AppUserModelID: "com.mizzion-work.fuji"
Name: "{autodesktop}\Fuji"; Filename: "{app}\fuji.exe"; Tasks: desktopicon

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; \
  ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NeedsAddPath(ExpandConstant('{app}'))

[Run]
Filename: "{app}\fuji.exe"; Description: "Open Fuji"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}\.fuji-update-*"

[Code]
function NeedsAddPath(Dir: string): Boolean;
var
  Paths: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') = 0;
end;

procedure RemoveFromPath(Dir: string);
var
  Paths: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths) then
    exit;
  P := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';');
  if P = 0 then
    exit;
  // P counts from the ';' we added in front, so it is the start of Dir in Paths
  // (or of the ';' before it).
  if P = 1 then
    Delete(Paths, 1, Length(Dir) + 1)
  else
    Delete(Paths, P - 1, Length(Dir) + 1);
  RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', Paths);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromPath(ExpandConstant('{app}'));
end;
