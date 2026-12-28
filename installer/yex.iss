; Genera yex-setup.exe con Inno Setup 6 o superior.
; Compilar desde el IDE de Inno Setup o con:
;   iscc.exe installer\yex.iss

#define MyAppName "yex"
#define MyAppVersion "1.4.3"
#define MyAppPublisher "yex"
#define MyAppExeName "yex.exe"
#define MyAppId "{{6E2E0F5A-7B2C-4A91-9D3B-2F6A1C8E4B77}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\yex
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=yex-setup
SetupIconFile=..\assets\yex.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
CloseApplications=yes
RestartApplications=yes
VersionInfoVersion=1.4.3.0
VersionInfoProductVersion=1.4.3.0
VersionInfoDescription=yex Setup
VersionInfoCompany=yex

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"
Name: "french"; MessagesFile: "compiler:Languages\French.isl"
Name: "german"; MessagesFile: "compiler:Languages\German.isl"
Name: "portuguese"; MessagesFile: "compiler:Languages\Portuguese.isl"
Name: "brazilianportuguese"; MessagesFile: "compiler:Languages\BrazilianPortuguese.isl"
Name: "italian"; MessagesFile: "compiler:Languages\Italian.isl"

[CustomMessages]
english.OpenWithYex=Open with yex
spanish.OpenWithYex=Abrir con yex
french.OpenWithYex=Ouvrir avec yex
german.OpenWithYex=Mit yex öffnen
portuguese.OpenWithYex=Abrir com yex
brazilianportuguese.OpenWithYex=Abrir com yex
italian.OpenWithYex=Apri con yex

english.AppComment=yex File Explorer
spanish.AppComment=Explorador de archivos yex
french.AppComment=Explorateur de fichiers yex
german.AppComment=yex Datei-Explorer
portuguese.AppComment=Explorador de ficheiros yex
brazilianportuguese.AppComment=Explorador de arquivos yex
italian.AppComment=Esplora file yex

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\target\release\yex_shell_ext.dll"; DestDir: "{app}"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\packaging\msix\SparseAppxManifest.xml"; DestDir: "{app}"; DestName: "AppxManifest.xml"; Flags: ignoreversion skipifsourcedoesntexist
Source: "..\packaging\msix\Assets\*"; DestDir: "{app}\Assets"; Flags: ignoreversion recursesubdirs createallsubdirs skipifsourcedoesntexist

[Icons]
Name: "{userprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#MyAppExeName}"; Comment: "{cm:AppComment}"
Name: "{userdesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "{cm:AppComment}"

[Registry]
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OpenInYex"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenWithYex}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OpenInYex"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\{#MyAppExeName},0"
Root: HKCU; Subkey: "Software\Classes\Directory\shell\OpenInYex\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\OpenInYex"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenWithYex}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\OpenInYex"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\{#MyAppExeName},0"
Root: HKCU; Subkey: "Software\Classes\Directory\Background\shell\OpenInYex\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%V"""
Root: HKCU; Subkey: "Software\Classes\Drive\shell\OpenInYex"; ValueType: string; ValueName: ""; ValueData: "{cm:OpenWithYex}"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\Drive\shell\OpenInYex"; ValueType: string; ValueName: "Icon"; ValueData: "{app}\{#MyAppExeName},0"
Root: HKCU; Subkey: "Software\Classes\Drive\shell\OpenInYex\command"; ValueType: string; ValueName: ""; ValueData: """{app}\{#MyAppExeName}"" ""%1"""

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,yex}"; Flags: nowait postinstall skipifsilent
Filename: "{app}\{#MyAppExeName}"; Flags: nowait postinstall; Check: ShouldRelaunchAfterInstall

[Code]
const
  EnvironmentKey = 'Environment';

function TrimPathDir(const Value: String): String;
begin
  Result := Trim(Value);
  while (Length(Result) > 0) and
    ((Result[Length(Result)] = '\') or (Result[Length(Result)] = '/')) do
    Delete(Result, Length(Result), 1);
end;

function PathContains(const PathValue, Directory: String): Boolean;
var
  Rest, Part, Normalized: String;
  Separator: Integer;
begin
  Result := False;
  Normalized := TrimPathDir(Directory);
  Rest := PathValue;
  while Rest <> '' do
  begin
    Separator := Pos(';', Rest);
    if Separator = 0 then
    begin
      Part := Rest;
      Rest := '';
    end
    else
    begin
      Part := Copy(Rest, 1, Separator - 1);
      Delete(Rest, 1, Separator);
    end;
    if CompareText(TrimPathDir(Part), Normalized) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

procedure AddToUserPath;
var
  PathValue: String;
begin
  if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', PathValue) then
    PathValue := '';
  if PathContains(PathValue, ExpandConstant('{app}')) then
    Exit;
  if PathValue <> '' then
    PathValue := PathValue + ';';
  PathValue := PathValue + ExpandConstant('{app}');
  RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', PathValue);
end;

procedure RemoveFromUserPath;
var
  PathValue, NewValue, Rest, Part, Normalized: String;
  Separator: Integer;
begin
  if not RegQueryStringValue(HKCU, EnvironmentKey, 'Path', PathValue) then
    Exit;
  Normalized := TrimPathDir(ExpandConstant('{app}'));
  NewValue := '';
  Rest := PathValue;
  while Rest <> '' do
  begin
    Separator := Pos(';', Rest);
    if Separator = 0 then
    begin
      Part := Rest;
      Rest := '';
    end
    else
    begin
      Part := Copy(Rest, 1, Separator - 1);
      Delete(Rest, 1, Separator);
    end;
    if (Part <> '') and (CompareText(TrimPathDir(Part), Normalized) <> 0) then
    begin
      if NewValue <> '' then
        NewValue := NewValue + ';';
      NewValue := NewValue + Part;
    end;
  end;
  if NewValue <> PathValue then
    RegWriteExpandStringValue(HKCU, EnvironmentKey, 'Path', NewValue);
end;

procedure RemoveDefaultExplorerEntries;
var
  CurrentDefault: String;
begin
  if RegKeyExists(HKCU, 'Software\Classes\Directory\shell\yex_default') then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\shell\yex_default');
  if RegQueryStringValue(HKCU, 'Software\Classes\Directory\shell', '', CurrentDefault) and
     (CompareText(CurrentDefault, 'yex_default') = 0) then
    RegDeleteValue(HKCU, 'Software\Classes\Directory\shell', '');

  if RegKeyExists(HKCU, 'Software\Classes\Drive\shell\yex_default') then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Drive\shell\yex_default');
  if RegQueryStringValue(HKCU, 'Software\Classes\Drive\shell', '', CurrentDefault) and
     (CompareText(CurrentDefault, 'yex_default') = 0) then
    RegDeleteValue(HKCU, 'Software\Classes\Drive\shell', '');
end;

function HasCommandLineSwitch(const SwitchName: String): Boolean;
var
  I: Integer;
begin
  Result := False;
  for I := 1 to ParamCount do
  begin
    if CompareText(ParamStr(I), SwitchName) = 0 then
    begin
      Result := True;
      Exit;
    end;
  end;
end;

function ShouldRelaunchAfterInstall: Boolean;
begin
  Result := WizardSilent and HasCommandLineSwitch('/RELAUNCH');
end;

procedure RemoveLegacyEntries;
begin
  if RegKeyExists(HKCU, 'Software\Classes\Directory\shell\OpenInHexplorer') then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\shell\OpenInHexplorer');
  if RegKeyExists(HKCU, 'Software\Classes\Directory\Background\shell\OpenInHexplorer') then
    RegDeleteKeyIncludingSubkeys(HKCU, 'Software\Classes\Directory\Background\shell\OpenInHexplorer');
end;

procedure SetShortcutHotkey(const ShortcutPath: String);
var
  Shell: Variant;
  Shortcut: Variant;
begin
  try
    Shell := CreateOleObject('WScript.Shell');
    Shortcut := Shell.CreateShortcut(ShortcutPath);
    Shortcut.Hotkey := 'CTRL+ALT+H';
    Shortcut.Save;
  except
    Log('No se pudo asignar el atajo Ctrl+Alt+H a ' + ShortcutPath);
  end;
end;

procedure TryRegisterWin11SparseShellExt;
var
  DevModeValue: Cardinal;
  ResultCode: Integer;
  AppDir, ManifestPath, Script: String;
begin
  AppDir := ExpandConstant('{app}');
  ManifestPath := AppDir + '\AppxManifest.xml';
  if (not FileExists(AppDir + '\yex_shell_ext.dll')) or (not FileExists(ManifestPath)) then
    Exit;
  if not RegQueryDWordValue(HKLM, 'SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock', 'AllowDevelopmentWithoutDevLicense', DevModeValue) then
    Exit;
  if DevModeValue <> 1 then
    Exit;
  Script :=
    '-NoProfile -ExecutionPolicy Bypass -Command "' +
    'if (-not (Get-AppxPackage -Name ''hmsoft.yex'' -ErrorAction SilentlyContinue)) { ' +
    'Get-AppxPackage -Name ''hmsoft.yex.LocalShell'' -ErrorAction SilentlyContinue | Remove-AppxPackage -ErrorAction SilentlyContinue; ' +
    'Add-AppxPackage -Register ''' + ManifestPath + ''' -ExternalLocation ''' + AppDir + ''' -ErrorAction SilentlyContinue ' +
    '}"';
  Exec('powershell.exe', Script, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure UnregisterWin11SparseShellExt;
var
  ResultCode: Integer;
  Script: String;
begin
  Script :=
    '-NoProfile -ExecutionPolicy Bypass -Command "' +
    'Get-AppxPackage -Name ''hmsoft.yex.LocalShell'' -ErrorAction SilentlyContinue | ' +
    'Remove-AppxPackage -ErrorAction SilentlyContinue"';
  Exec('powershell.exe', Script, '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ShortcutPath: String;
begin
  if CurStep = ssPostInstall then
  begin
    AddToUserPath;
    RemoveLegacyEntries;
    TryRegisterWin11SparseShellExt;
    ShortcutPath := ExpandConstant('{userprograms}\yex.lnk');
    if FileExists(ShortcutPath) then
      SetShortcutHotkey(ShortcutPath);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
  begin
    UnregisterWin11SparseShellExt;
    RemoveFromUserPath;
    RemoveLegacyEntries;
    RemoveDefaultExplorerEntries;
  end;
end;
