; Compiled by package.ps1 with Inno Setup 6.
#ifndef ReleaseDir
  #error ReleaseDir must point to the staged release folder
#endif
#ifndef AppVersion
  #error AppVersion must be supplied by package.ps1
#endif
#ifndef AppDisplayVersion
  #define AppDisplayVersion AppVersion
#endif
#define AppGuid "{8F098BC4-FA55-4BA1-8740-76C0CBDBD708}"

[Setup]
AppId={{#AppGuid}
AppName=Sona
AppVersion={#AppDisplayVersion}
AppPublisher=Sona
DefaultDirName={localappdata}\Programs\Sona
DefaultGroupName=Sona
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17134
UninstallDisplayIcon={app}\sona.exe
Uninstallable=not IsPortableUpdate
SetupIconFile=..\assets\sona.ico
OutputBaseFilename=Sona-{#AppDisplayVersion}-win64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
DisableProgramGroupPage=yes
DisableWelcomePage=no
CloseApplications=yes
RestartApplications=no
SetupLogging=yes
VersionInfoVersion={#AppVersion}

[Tasks]
Name: desktopicon; Description: "Create a desktop shortcut"; Flags: unchecked

[Files]
Source: "{#ReleaseDir}\sona.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#ReleaseDir}\*"; DestDir: "{app}"; Excludes: "sona.exe"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{group}\Sona"; Filename: "{app}\sona.exe"; WorkingDir: "{app}"; Check: not IsPortableUpdate
Name: "{autodesktop}\Sona"; Filename: "{app}\sona.exe"; WorkingDir: "{app}"; Tasks: desktopicon; Check: not IsPortableUpdate

[Run]
Filename: "{app}\sona.exe"; Description: "Launch Sona"; Flags: nowait postinstall skipifsilent
Filename: "{app}\sona.exe"; WorkingDir: "{app}"; Flags: nowait skipifnotsilent runasoriginaluser; Check: IsSonaUpdate

; No UninstallDelete entries: user libraries, downloads and caches live outside
; {app} and must survive uninstall/reinstall. Stable AppId enables upgrades.

[Code]
const
  MediaFeaturePackHelp = 'https://support.microsoft.com/windows/experience/platform-variants/media-feature-pack-for-windows-n';
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#AppGuid}_is1';
  SynchronizeAccess = $00100000;
  WaitObject0 = 0;

function OpenProcess(Access: Cardinal; Inherit: Boolean; ProcessId: Cardinal): THandle;
  external 'OpenProcess@kernel32.dll stdcall';
function WaitForSingleObject(Handle: THandle; Milliseconds: Cardinal): Cardinal;
  external 'WaitForSingleObject@kernel32.dll stdcall';
function CloseHandle(Handle: THandle): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';

function IsSonaUpdate: Boolean;
begin
  Result := ExpandConstant('{param:SONAUPDATE|}') <> '';
end;

function IsPortableUpdate: Boolean;
var
  InstalledDir: String;
begin
  Result := False;
  if IsSonaUpdate then
    Result := not RegQueryStringValue(HKCU64, UninstallKey, 'Inno Setup: App Path', InstalledDir)
      or (CompareText(
        RemoveBackslashUnlessRoot(InstalledDir),
        RemoveBackslashUnlessRoot(ExpandConstant('{param:DIR|}'))) <> 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  ReportPath: String;
  ProcessId: Integer;
  ParentHandle: THandle;
begin
  Result := '';
  if IsSonaUpdate then begin
    ProcessId := StrToIntDef(ExpandConstant('{param:SONAUPDATE|}'), 0);
    if (ProcessId <= 0) or not FileExists(ExpandConstant('{app}\sona.exe')) then begin
      Result := 'Sona could not find the copy to update.';
      exit;
    end;
    ParentHandle := OpenProcess(SynchronizeAccess, False, ProcessId);
    if ParentHandle <> 0 then begin
      ResultCode := WaitForSingleObject(ParentHandle, 60000);
      CloseHandle(ParentHandle);
      if ResultCode <> WaitObject0 then begin
        Result := 'Sona is still running. Close it and retry the update.';
        exit;
      end;
    end;
  end;

  if not FileExists(ExpandConstant('{sys}\icuuc.dll')) then begin
    Result := 'A required Windows component (ICU) is missing. Install Windows updates or repair Windows, then run Sona Setup again.';
    exit;
  end;
  if not FileExists(ExpandConstant('{sys}\mfplat.dll')) then begin
    Result := 'Windows media components are missing. On Windows N, install the Media Feature Pack from Windows Optional Features, restart Windows, and run Sona Setup again.';
    if not WizardSilent then
      if MsgBox(Result + #13#10#13#10 + 'Open Microsoft installation instructions?', mbConfirmation, MB_YESNO) = IDYES then
        ShellExec('open', MediaFeaturePackHelp, '', '', SW_SHOWNORMAL, ewNoWait, ResultCode);
    exit;
  end;

  ExtractTemporaryFile('sona.exe');
  ReportPath := GetEnv('SONA_DATA_DIR');
  if ReportPath = '' then
    ReportPath := ExpandConstant('{localappdata}\Sona');
  ReportPath := AddBackslash(ReportPath) + 'install-check.json';
  if not Exec(ExpandConstant('{tmp}\sona.exe'), '--install-check "' + ReportPath + '"',
      ExpandConstant('{tmp}'), SW_HIDE, ewWaitUntilTerminated, ResultCode) then begin
    Result := 'Could not check Sona prerequisites. Please run Setup again. Windows reported: ' + SysErrorMessage(ResultCode);
    exit;
  end;
  Log('Sona prerequisite check exit code: ' + IntToStr(ResultCode));
  if ResultCode <> 0 then begin
    Result := 'Sona prerequisites were not met. Install the latest graphics driver from your PC or GPU manufacturer. On Windows N, install the Media Feature Pack and restart Windows.' + #13#10#13#10 +
      'Details: ' + ReportPath;
    exit;
  end;
  Log('Sona prerequisite check passed');
end;
