; Inno Setup script for building a standalone Windows GUI installer (`g-code-setup.exe`).
; Build on Windows with Inno Setup (`iscc installer\g-code.iss`) after `cargo build --release`.

#define MyAppName "g-code"
#define MyAppVersion "0.1.0"
#define MyAppPublisher "Gurkirat2915X"
#define MyAppExeName "g-code.exe"

[Setup]
AppId={{8D6B5F20-9C4E-4B18-8E51-7F24B4A2E010}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher={#MyAppPublisher}
DefaultDirName={localappdata}\Programs\g-code
DefaultGroupName={#MyAppName}
PrivilegesRequired=lowest
OutputDir=..\target\installer
OutputBaseFilename=g-code-{#MyAppVersion}-setup-x64
Compression=lzma2
SolidCompression=yes
ChangesEnvironment=yes
WizardStyle=modern

[Files]
Source: "..\target\release\{#MyAppExeName}"; DestDir: "{app}\bin"; Flags: ignoreversion

[Icons]
Name: "{group}\g-code Chat"; Filename: "{app}\bin\{#MyAppExeName}"
Name: "{group}\g-code Setup Wizard"; Filename: "{app}\bin\{#MyAppExeName}"; Parameters: "setup"

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}\bin"; Check: NeedsAddPath('{app}\bin')

[Run]
Filename: "{app}\bin\{#MyAppExeName}"; Parameters: "setup"; Description: "Launch first-boot API key setup wizard"; Flags: postinstall nowait

[Code]
function NeedsAddPath(Param: string): boolean;
var
  OrigPath: string;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    exit;
  end;
  Result := Pos(';' + Lowercase(Param) + ';', ';' + Lowercase(OrigPath) + ';') = 0;
end;
