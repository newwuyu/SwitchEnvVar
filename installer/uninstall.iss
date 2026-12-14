// Delete only managed files. Never recursively delete user-owned data.
var
  InstallDir, ProgramPath: String;
  PurgeData: Boolean;

function IsRegularFolder(Path: String): Boolean;
begin
  Result := DirExists(Path) and ((FileAttributes(Path) and ReparseAttr) = 0);
end;

procedure DeleteOwned(Path: String);
begin
  if FileExists(Path) and ((FileAttributes(Path) and (ReparseAttr or DirectoryAttr)) = 0) then
    if not DeleteFile(Path) then Log('Could not delete ' + Path);
end;

procedure DeleteStateFile(Path: String);
begin
  DeleteOwned(Path);
  DeleteOwned(Path + '.bak');
  DeleteOwned(Path + '.tmp');
end;

function IsBackup(Name: String): Boolean;
var
  I: Integer;
  Suffix: String;
begin
  Result := False;
  Suffix := Copy(Name, 49, MaxInt);
  if (Suffix <> '.json') and (Suffix <> '.json.bak') and (Suffix <> '.json.tmp') then Exit;
  for I := 1 to 48 do begin
    if (I = 9) or (I = 16) then begin
      if Name[I] <> '-' then Exit;
    end else if I < 16 then begin
      if Pos(Name[I], '0123456789') = 0 then Exit;
    end else if Pos(Name[I], '0123456789abcdefABCDEF') = 0 then Exit;
  end;
  Result := True;
end;

procedure CleanFiles(Path: String; Backups: Boolean);
var
  Entry: TFindRec;
  Count: Integer;
begin
  if not IsRegularFolder(Path) then Exit;
  Count := GetArrayLength(Pins);
  try
    PinDirectory(Path, False);
    if FindFirst(Path + '\*', Entry) then begin
      try
        repeat
          if (Backups and IsBackup(Entry.Name)) or
             ((not Backups) and IsUpdateFile(Entry.Name)) then
            DeleteOwned(Path + '\' + Entry.Name);
        until not FindNext(Entry);
      finally
        FindClose(Entry);
      end;
    end;
  finally
    ReleaseTo(Count);
  end;
  RemoveDir(Path);
end;

procedure CleanData(Path: String; Demo: Boolean);
var
  Count: Integer;
begin
  if not IsRegularFolder(Path) then Exit;
  Count := GetArrayLength(Pins);
  try
    PinDirectory(Path, False);
    DeleteStateFile(Path + '\state.json');
    DeleteStateFile(Path + '\pending.json');
    DeleteStateFile(Path + '\settings.json');
    DeleteOwned(Path + '\.switchenv.lock');
    if Demo then DeleteStateFile(Path + '\mock-environment.json');
    CleanFiles(Path + '\backups', True);
  finally
    ReleaseTo(Count);
  end;
  RemoveDir(Path);
end;

procedure RemoveOwnLoginTask;
var
  Service, Root, Tasks, Task, Definition, Action: Variant;
  I: Integer;
  Name, Args, Xml, CommandPath, WorkingDir: String;
begin
  Service := CreateOleObject('Schedule.Service');
  Service.Connect();
  Root := Service.GetFolder('\');
  Tasks := Root.GetTasks(1);
  for I := Tasks.Count downto 1 do begin
    Task := Tasks.Item[I];
    Name := Task.Name;
    if Pos('SwitchEnv.Startup.S-1-', Name) = 1 then begin
      Definition := Task.Definition;
      if Definition.Actions.Count = 1 then begin
        Action := Definition.Actions.Item[1];
        Xml := Definition.XmlText;
        if Pos('<Exec>', Xml) > 0 then begin
          Args := Action.Arguments;
          CommandPath := Action.Path;
          WorkingDir := Action.WorkingDirectory;
          if (CompareText(CommandPath, ProgramPath) = 0) and
             (CompareText(WorkingDir, InstallDir) = 0) and
             (Pos('--startup ', Args) = 1) and
             (Pos('--expected-user-sid "' + Copy(Name, Length('SwitchEnv.Startup.')+1, MaxInt) + '"', Args) > 0) then
            Root.DeleteTask(Name, 0);
        end;
      end;
    end;
  end;
end;

function InitializeUninstall: Boolean;
begin
  Result := False;
  InstallDir := RemoveBackslashUnlessRoot(ExpandConstant('{app}'));
  ProgramPath := RegisteredProgram;
  try
    CheckBase(InstallDir);
    if CompareText(ExtractFileDir(ProgramPath), InstallDir) <> 0 then
      RaiseException('卸载登记与安装位置不一致，请先运行安装包修复。');
    PinDirectory(InstallDir, False);
    RequireClosed(ProgramPath);
    if FileExists(InstallDir + '\.switchenv-update\transaction.json') then
      RaiseException('请先完成上次更新的恢复。');
    Result := True;
  except
    ReleasePins;
    if not UninstallSilent then MsgBox(GetExceptionMessage, mbError, MB_OK);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then begin
    PurgeData := ExpandConstant('{param:PURGEDATA|0}') = '1';
    if not UninstallSilent then
      PurgeData := MsgBox('是否保留当前配置、设置、历史和备份？' + #13#10 +
        '选择“是”可在重新安装后继续使用。选择“否”将删除这些数据。已生效的 Windows 环境变量保持不变。',
        mbConfirmation, MB_YESNO or MB_DEFBUTTON1) = IDNO;
    RemoveOwnLoginTask;
    CleanFiles(InstallDir + '\.switchenv-update', False);
    if PurgeData then begin
      CleanData(InstallDir + '\data', False);
      CleanData(InstallDir + '\demo-data', True);
    end;
    ReleasePins;
  end;
end;

procedure DeinitializeUninstall;
begin
  ReleasePins;
end;
