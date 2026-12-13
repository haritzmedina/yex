; Genera hexplorer-setup.exe con Inno Setup 6 o superior.
; Compilar desde el IDE de Inno Setup o con:
;   iscc.exe installer\hexplorer.iss

#define MyAppName "hexplorer"
#define MyAppVersion "0.2.0"
#define MyAppPublisher "hexplorer"
#define MyAppExeName "hexplorer.exe"
#define MyAppId "{{6E2E0F5A-7B2C-4A91-9D3B-2F6A1C8E4B77}"

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\hexplorer
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
OutputDir=..\dist
OutputBaseFilename=hexplorer-setup
SetupIconFile=..\assets\icon.ico
UninstallDisplayIcon={app}\{#MyAppExeName}
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
CloseApplications=yes
RestartApplications=no
VersionInfoVersion=0.2.0.0
VersionInfoProductVersion=0.2.0.0
VersionInfoDescription=Instalador de hexplorer
VersionInfoCompany=hexplorer

[Languages]
Name: "spanish"; MessagesFile: "compiler:Languages\Spanish.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#MyAppExeName}"; Comment: "Explorador de archivos hexplorer"
Name: "{userdesktop}\{#MyAppName}"; Filename: "{app}\{#MyAppExeName}"; WorkingDir: "{app}"; IconFilename: "{app}\{#MyAppExeName}"; Tasks: desktopicon; Comment: "Explorador de archivos hexplorer"

[Run]
Filename: "{app}\{#MyAppExeName}"; Description: "{cm:LaunchProgram,hexplorer}"; Flags: nowait postinstall skipifsilent

[UninstallDelete]
Type: filesandordirs; Name: "{app}"

[Code]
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

procedure CurStepChanged(CurStep: TSetupStep);
var
  ShortcutPath: String;
begin
  if CurStep = ssPostInstall then
  begin
    ShortcutPath := ExpandConstant('{userprograms}\hexplorer.lnk');
    if FileExists(ShortcutPath) then
      SetShortcutHotkey(ShortcutPath);
  end;
end;
