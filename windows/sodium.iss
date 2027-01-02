#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef StageDir
  #define StageDir "..\dist\.build\installer"
#endif
#ifndef OutputDir
  #define OutputDir "..\dist"
#endif
#ifndef OutputBaseFilename
  #define OutputBaseFilename "sodium-setup"
#endif
#ifndef LicenseFile
  #define LicenseFile "..\LICENSE"
#endif

[Setup]
AppId={{E217648D-4152-4094-8FA2-CE57EBFC4C48}
AppName=sodium
AppVersion={#AppVersion}
AppPublisher=sodium
AppCopyright=Copyright (c) 2027 Rizki Nasution
AppPublisherURL=https://github.com/riskirills66/sodium
AppSupportURL=https://github.com/riskirills66/sodium/issues
AppUpdatesURL=https://github.com/riskirills66/sodium/releases
AppComments=Open-source terminal multiplexer
LicenseFile={#LicenseFile}
VersionInfoVersion={#AppVersion}
VersionInfoCompany=sodium
VersionInfoCopyright=Copyright (c) 2027 Rizki Nasution
VersionInfoDescription=sodium installer
VersionInfoOriginalFileName={#OutputBaseFilename}.exe
VersionInfoProductName=sodium
VersionInfoProductTextVersion={#AppVersion}
VersionInfoProductVersion={#AppVersion}
VersionInfoTextVersion={#AppVersion}
DefaultDirName={localappdata}\Programs\sodium
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
OutputDir={#OutputDir}
OutputBaseFilename={#OutputBaseFilename}
SetupIconFile={#StageDir}\sodium.ico
UninstallDisplayIcon={app}\sodium.ico
Compression=lzma2/max
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ChangesEnvironment=yes
CloseApplications=yes
RestartApplications=no

[Files]
Source: "{#StageDir}\*"; Excludes: "sodiumd.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#StageDir}\sodiumd.exe"; DestDir: "{app}"; DestName: "sodiumd-{#AppVersion}.exe"; Flags: ignoreversion

[Icons]
Name: "{userprograms}\sodium"; Filename: "{app}\sodium-gui.exe"; WorkingDir: "{%USERPROFILE}"; IconFilename: "{app}\sodium.ico"; Comment: "sodium terminal multiplexer"

[Registry]
Root: HKCU; Subkey: "Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Check: NeedsAddPath(ExpandConstant('{app}'))

[Code]
function NormalizedPathEntry(const Entry: string): string;
var
  Value: string;
begin
  Value := Trim(Entry);
  if (Length(Value) >= 2) and (Value[1] = '"') and (Value[Length(Value)] = '"') then
    Value := Copy(Value, 2, Length(Value) - 2);
  while (Length(Value) > 3) and ((Value[Length(Value)] = '\') or (Value[Length(Value)] = '/')) do
    Delete(Value, Length(Value), 1);
  Result := Uppercase(Value);
end;

function NeedsAddPath(Param: string): Boolean;
var
  OrigPath: string;
  Entry: string;
  Wanted: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
  begin
    Result := True;
    Exit;
  end;
  Wanted := NormalizedPathEntry(Param);
  Result := True;
  while OrigPath <> '' do
  begin
    P := Pos(';', OrigPath);
    if P = 0 then
    begin
      Entry := OrigPath;
      OrigPath := '';
    end
    else
    begin
      Entry := Copy(OrigPath, 1, P - 1);
      OrigPath := Copy(OrigPath, P + 1, MaxInt);
    end;
    if NormalizedPathEntry(Entry) = Wanted then
    begin
      Result := False;
      Exit;
    end;
  end;
end;

procedure RemoveFromUserPath(const Dir: string);
var
  OrigPath: string;
  Remain: string;
  Entry: string;
  NewPath: string;
  Wanted: string;
  P: Integer;
begin
  if not RegQueryStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', OrigPath) then
    Exit;
  Wanted := NormalizedPathEntry(Dir);
  Remain := OrigPath;
  NewPath := '';
  while Remain <> '' do
  begin
    P := Pos(';', Remain);
    if P = 0 then
    begin
      Entry := Remain;
      Remain := '';
    end
    else
    begin
      Entry := Copy(Remain, 1, P - 1);
      Remain := Copy(Remain, P + 1, MaxInt);
    end;
    if (Trim(Entry) <> '') and (NormalizedPathEntry(Entry) <> Wanted) then
    begin
      if NewPath <> '' then
        NewPath := NewPath + ';';
      NewPath := NewPath + Entry;
    end;
  end;
  if NewPath <> OrigPath then
    RegWriteExpandStringValue(HKEY_CURRENT_USER, 'Environment', 'Path', NewPath);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usPostUninstall then
    RemoveFromUserPath(ExpandConstant('{app}'));
end;
