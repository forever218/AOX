#ifndef MyAppVersion
  #define MyAppVersion "0.1.1"
#endif
#ifndef MyAppArch
  #define MyAppArch "x86_64-pc-windows-msvc"
#endif
#ifndef StageDir
  #define StageDir "..\target\package\aox-" + MyAppVersion + "-" + MyAppArch + "-desktop"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#ifndef IconFile
  #define IconFile "..\crates\aox-gui-tauri\src-tauri\icons\icon.ico"
#endif

[Setup]
AppId={{8E9B7B76-6E49-47F7-8C83-64E67A198D40}
AppName=AOX
AppVersion={#MyAppVersion}
AppVerName=AOX {#MyAppVersion}
AppPublisher=AOX Contributors
DefaultDirName={autopf}\AOX
DefaultGroupName=AOX
AllowNoIcons=yes
LicenseFile={#StageDir}\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=aox-{#MyAppVersion}-{#MyAppArch}-setup
SetupIconFile={#IconFile}
UninstallDisplayIcon={app}\aox-gui-tauri.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog commandline
ChangesEnvironment=yes
CloseApplications=yes
RestartApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "chinesesimplified"; MessagesFile: "compiler:Languages\ChineseSimplified.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"
Name: "addtopath"; Description: "Add AOX install directory to PATH (enables aox / aox-acp / aox-sdk in terminal)"; GroupDescription: "System integration:"

[Files]
Source: "{#StageDir}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\AOX Desktop"; Filename: "{app}\aox-gui-tauri.exe"; WorkingDir: "{app}"; Comment: "Launch AOX Tauri Desktop GUI"
Name: "{group}\AOX Terminal"; Filename: "{app}\aox.exe"; WorkingDir: "{app}"; Comment: "Launch AOX Terminal UI"
Name: "{group}\{cm:UninstallProgram,AOX}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\AOX Desktop"; Filename: "{app}\aox-gui-tauri.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\aox-gui-tauri.exe"; Description: "{cm:LaunchProgram,AOX Desktop}"; Flags: nowait postinstall skipifsilent unchecked

[Code]
procedure GetEnvLocation(var RootKey: Integer; var SubKey: string);
begin
  if IsAdminInstallMode then
  begin
    RootKey := HKEY_LOCAL_MACHINE;
    SubKey := 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  end
  else
  begin
    RootKey := HKEY_CURRENT_USER;
    SubKey := 'Environment';
  end;
end;

procedure AddDirToPath(Dir: string);
var
  RootKey: Integer;
  SubKey: string;
  Paths: string;
begin
  GetEnvLocation(RootKey, SubKey);
  if not RegQueryStringValue(RootKey, SubKey, 'Path', Paths) then
    Paths := '';
  if Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Paths) + ';') > 0 then
    exit;
  if (Length(Paths) > 0) and (Paths[Length(Paths)] <> ';') then
    Paths := Paths + ';';
  Paths := Paths + Dir;
  RegWriteExpandStringValue(RootKey, SubKey, 'Path', Paths);
end;

procedure RemoveDirFromPath(Dir: string);
var
  RootKey: Integer;
  SubKey: string;
  Paths: string;
  Needle: string;
  P: Integer;
begin
  GetEnvLocation(RootKey, SubKey);
  if not RegQueryStringValue(RootKey, SubKey, 'Path', Paths) then
    exit;
  Paths := ';' + Paths + ';';
  Needle := ';' + Dir + ';';
  P := Pos(Uppercase(Needle), Uppercase(Paths));
  while P > 0 do
  begin
    Delete(Paths, P, Length(Needle) - 1);
    P := Pos(Uppercase(Needle), Uppercase(Paths));
  end;
  if (Length(Paths) > 0) and (Paths[1] = ';') then
    Delete(Paths, 1, 1);
  if (Length(Paths) > 0) and (Paths[Length(Paths)] = ';') then
    Delete(Paths, Length(Paths), 1);
  RegWriteExpandStringValue(RootKey, SubKey, 'Path', Paths);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssPostInstall) and WizardIsTaskSelected('addtopath') then
    AddDirToPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveDirFromPath(ExpandConstant('{app}'));
end;
