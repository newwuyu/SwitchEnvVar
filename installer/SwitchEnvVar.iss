#define AppName "SwitchEnvVar"
#define Repo "https://github.com/newwuyu/SwitchEnvVar"
[Setup]
AppId=SwitchEnvVar
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=SwitchEnvVar
AppPublisherURL={#Repo}
AppUpdatesURL={#Repo}/releases
AppSupportURL={#Repo}/issues
DefaultDirName={autopf}\SwitchEnvVar
AppendDefaultDirName=no
DisableDirPage=no
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
UninstallDisplayName=SwitchEnvVar
UninstallDisplayIcon={app}\{code:ProgramName}
SetupIconFile=..\app.ico
VersionInfoVersion={#NumericVersion}
VersionInfoProductTextVersion={#AppVersion}
VersionInfoProductName=SwitchEnvVar
VersionInfoDescription=SwitchEnvVar Setup
OutputBaseFilename=SwitchEnvVar-Setup-x64
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
CloseApplications=no
RestartApplications=no
DirExistsWarning=no
AllowNoIcons=yes
ShowLanguageDialog=no
ChangesEnvironment=no

[Languages]
Name: "zhcn"; MessagesFile: "{#ChineseMessages}"
Name: "en"; MessagesFile: "compiler:Default.isl"

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; DestName: "{code:ProgramName}"; Flags: ignoreversion; AfterInstall: VerifyProgram
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "SwitchEnvVar-LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\SwitchEnvVar"; Filename: "{app}\{code:ProgramName}"; WorkingDir: "{app}"

[Registry]
Root: HKLM64; Subkey: "Software\SwitchEnvVar"; ValueType: string; ValueName: "Executable"; ValueData: "{app}\{code:ProgramName}"; Flags: uninsdeletevalue uninsdeletekeyifempty

[Run]
Filename: "{app}\{code:ProgramName}"; Description: "{cm:LaunchProgram,SwitchEnvVar}"; WorkingDir: "{app}"; Flags: postinstall nowait skipifsilent runasoriginaluser

[Code]
#include "paths.iss"
#include "uninstall.iss"

function ProgramName(Param: String): String;
begin
  Result := AppFile;
  if Result = '' then Result := 'SwitchEnv.exe';
end;

procedure InitializeWizard;
begin
  WizardForm.SelectDirLabel.Caption :=
    '请选择独立的安装目录。升级或从便携版转换时，请先在托盘退出程序，再选择原程序所在目录。配置、文件名和登录自启将保留。';
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  ReleasePins;
  try
    PrepareDirectory(RemoveBackslashUnlessRoot(ExpandFileName(WizardDirValue)));
  except
    Result := GetExceptionMessage;
    ReleasePins;
  end;
end;

procedure VerifyProgram;
var
  Path: String;
begin
  Path := AddBackslash(WizardDirValue) + AppFile;
  if CompareText(GetSHA256OfFile(Path), '{#PayloadHash}') <> 0 then
    RaiseException('安装文件校验失败。');
  Protect(Path, False);
end;

procedure CurStepChanged(Step: TSetupStep);
var
  ProgramFile, Params: String;
  Code: Integer;
begin
  if Step = ssPostInstall then begin
    ProgramFile := AddBackslash(WizardDirValue) + AppFile;
    if (CompareText(RegisteredProgram, ProgramFile) <> 0) or
       (CompareText(GetSHA256OfFile(ProgramFile), '{#PayloadHash}') <> 0) then
      RaiseException('安装登记或程序摘要校验失败。');
    Params := '--provision-installation';
    if not WizardSilent then Params := Params + ' --interactive';
    if not Exec(ProgramFile, Params, WizardDirValue,
        SW_HIDE, ewWaitUntilTerminated, Code) or (Code <> 0) then
      RaiseException('无法准备当前账号的配置目录。请核对账号、数据和应用目录权限。');
  end;
end;

procedure DeinitializeSetup;
begin
  ReleasePins;
end;
