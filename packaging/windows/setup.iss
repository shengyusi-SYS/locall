[Setup]
AppId=Locall
AppName=Locall
AppVersion={#PackageVersion}
VersionInfoVersion={#NumericVersion}
DefaultDirName={localappdata}\Programs\Locall
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
SetupIconFile={#PayloadDir}\windows\locall.ico
UninstallDisplayIcon={app}\locall.exe
ChangesEnvironment=yes
ChangesAssociations=yes
OutputBaseFilename=Locall-Setup-{#PackageVersion}-windows-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern

[Files]
Source: "{#PayloadDir}\locall.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\windows\locall-launch.exe"; DestDir: "{app}\windows"; Flags: ignoreversion
Source: "{#PayloadDir}\dist\*"; DestDir: "{app}\dist"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#PayloadDir}\third-party\*"; DestDir: "{app}\third-party"; Flags: ignoreversion recursesubdirs
Source: "{#PayloadDir}\LICENSE-*"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#PayloadDir}\THIRD-PARTY-NOTICES.txt"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Locall"; Filename: "{app}\windows\locall-launch.exe"

[Registry]
Root: HKCU; Subkey: "Software\Classes\locall"; ValueType: string; ValueData: "URL:Locall"; Flags: uninsdeletekey
Root: HKCU; Subkey: "Software\Classes\locall"; ValueType: string; ValueName: "URL Protocol"; ValueData: ""
Root: HKCU; Subkey: "Software\Classes\locall\DefaultIcon"; ValueType: string; ValueData: """{app}\locall.exe"",0"
Root: HKCU; Subkey: "Software\Classes\locall\shell\open\command"; ValueType: string; ValueData: """{app}\windows\locall-launch.exe"" open ""%1"""; AfterInstall: RegisterCli

[Run]
Filename: "{app}\windows\locall-launch.exe"; Description: "Open Locall"; Flags: postinstall nowait skipifsilent

[UninstallRun]
Filename: "{app}\windows\locall-launch.exe"; Parameters: "stop"; RunOnceId: "StopLocall"

[Code]
const
  UserEnvironment = 'Environment';
  InstallerKey = 'Software\Locall\Setup';
  PathEntry = 'CliPath';

function PathIndex(const Entries: TArrayOfString; const Directory: String): Integer;
var
  I: Integer;
begin
  for I := 0 to GetArrayLength(Entries) - 1 do
    if CompareText(RemoveBackslash(Trim(Entries[I])), RemoveBackslash(Directory)) = 0 then
    begin
      Result := I;
      Exit;
    end;
  Result := -1;
end;

procedure RemoveOwnedPath(var Entries: TArrayOfString; const Directory: String);
var
  Index, I: Integer;
begin
  Index := PathIndex(Entries, Directory);
  if Index = -1 then Exit;
  for I := Index to GetArrayLength(Entries) - 2 do
    Entries[I] := Entries[I + 1];
  SetArrayLength(Entries, GetArrayLength(Entries) - 1);
end;

procedure UpdateCliPath(const Directory: String);
var
  Current, Previous, Owned, Updated: String;
  Entries: TArrayOfString;
begin
  RegQueryStringValue(HKCU, UserEnvironment, 'Path', Current);
  RegQueryStringValue(HKCU, InstallerKey, PathEntry, Previous);
  Entries := StringSplit(Current, [';'], stAll);
  Owned := Previous;
  if (Previous <> '') and (CompareText(Previous, Directory) <> 0) then
  begin
    RemoveOwnedPath(Entries, Previous);
    Owned := '';
  end;
  if (Directory <> '') and (PathIndex(Entries, Directory) = -1) then
  begin
    if (GetArrayLength(Entries) = 1) and (Entries[0] = '') then
      SetArrayLength(Entries, 0);
    SetArrayLength(Entries, GetArrayLength(Entries) + 1);
    Entries[GetArrayLength(Entries) - 1] := Directory;
    Owned := Directory;
  end;
  Updated := StringJoin(';', Entries);
  if (Updated <> Current) and
     (not RegWriteExpandStringValue(HKCU, UserEnvironment, 'Path', Updated)) then
    RaiseException('Could not update the user PATH.');
  if Owned <> '' then
    RegWriteStringValue(HKCU, InstallerKey, PathEntry, Owned)
  else
  begin
    RegDeleteValue(HKCU, InstallerKey, PathEntry);
    RegDeleteKeyIfEmpty(HKCU, InstallerKey);
  end;
end;

procedure RegisterCli;
begin
  UpdateCliPath(ExpandConstant('{app}'));
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then UpdateCliPath('');
end;
