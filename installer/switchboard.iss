; Switchboard installer (Inno Setup 6). Per-user, no admin rights.
#define AppName "Switchboard"
#define AppVersion "0.1.5"

[Setup]
AppId={{B6E1D2A4-5C1F-4E6B-9C55-3A7D0F5A1E21}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=Switchboard contributors
DefaultDirName={localappdata}\Programs\{#AppName}
DefaultGroupName={#AppName}
PrivilegesRequired=lowest
OutputDir=..\dist
OutputBaseFilename=Switchboard-Setup-{#AppVersion}
Compression=lzma2
SolidCompression=yes
DisableProgramGroupPage=yes
UninstallDisplayIcon={app}\switchboard.exe
CloseApplications=force
WizardStyle=modern

[Tasks]
Name: "autostart"; Description: "Start Switchboard with Windows"; GroupDescription: "Options:"

[Files]
Source: "..\target\release\switchboard.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\Switchboard"; Filename: "{app}\switchboard.exe"

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Switchboard"; ValueData: """{app}\switchboard.exe"""; Flags: uninsdeletevalue; Tasks: autostart

[Run]
Filename: "{app}\switchboard.exe"; Description: "Start Switchboard"; Flags: nowait postinstall skipifsilent

[UninstallRun]
Filename: "{app}\switchboard.exe"; Parameters: "--restore"; Flags: runhidden; RunOnceId: "Restore"
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM switchboard.exe"; Flags: runhidden; RunOnceId: "Stop"

[UninstallDelete]
Type: dirifempty; Name: "{app}"
Type: filesandordirs; Name: "{localappdata}\Switchboard"
