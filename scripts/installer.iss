; Build only from the already checked portable release, using Inno Setup 6.7.4.
#ifndef ReleaseDir
  #error ReleaseDir must point to the verified release folder
#endif
#ifndef AppVersion
  #error AppVersion must be supplied by package.ps1
#endif

[Setup]
AppId={{8F098BC4-FA55-4BA1-8740-76C0CBDBD708}
AppName=Sona
AppVersion={#AppVersion}
AppPublisher=Sona
DefaultDirName={localappdata}\Programs\Sona
DefaultGroupName=Sona
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.17134
UninstallDisplayIcon={app}\sona.exe
SetupIconFile=..\assets\sona.ico
OutputBaseFilename=Sona-{#AppVersion}-win64-setup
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
Name: "{group}\Sona"; Filename: "{app}\sona.exe"; WorkingDir: "{app}"
Name: "{autodesktop}\Sona"; Filename: "{app}\sona.exe"; WorkingDir: "{app}"; Tasks: desktopicon

[Run]
Filename: "{app}\sona.exe"; Description: "Launch Sona"; Flags: nowait postinstall skipifsilent

; No UninstallDelete entries: user libraries, downloads and caches live outside
; {app} and must survive uninstall/reinstall. Stable AppId enables upgrades.

[Code]
const
  MediaFeaturePackHelp = 'https://support.microsoft.com/windows/experience/platform-variants/media-feature-pack-for-windows-n';

function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
  ReportPath: String;
begin
  Result := '';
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
  ReportPath := ExpandConstant('{localappdata}\Sona\install-check.json');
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
