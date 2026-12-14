// Pin directories through the last setup step.
const
  AppKey = 'Software\SwitchEnvVar';
  DirectoryAttr = $10;
  ReparseAttr = $400;
  OpenDirectoryFlags = $02200000;
  AttrRead = $80;
  ChangeSecurity = $C0000;

type
  TFileInfo = record
    Attributes: Cardinal;
    CreatedLow, CreatedHigh, AccessLow, AccessHigh, WrittenLow, WrittenHigh: Cardinal;
    Volume, SizeHigh, SizeLow, Links, IndexHigh, IndexLow: Cardinal;
  end;

var
  AppFile: String;
  Pins: array of Integer;

function OpenObject(Name: String; Access, Share, Security, Disposition, Flags, Template: Cardinal): Integer;
  external 'CreateFileW@kernel32.dll stdcall';
function FileAttributes(Name: String): Cardinal;
  external 'GetFileAttributesW@kernel32.dll stdcall';
function FileInfo(Handle: Integer; var Info: TFileInfo): Boolean;
  external 'GetFileInformationByHandle@kernel32.dll stdcall';
function DriveKind(Name: String): Cardinal;
  external 'GetDriveTypeW@kernel32.dll stdcall';
function CloseObject(Handle: Integer): Boolean;
  external 'CloseHandle@kernel32.dll stdcall';
function FreeLocal(Handle: Cardinal): Cardinal;
  external 'LocalFree@kernel32.dll stdcall';
function SecurityDescriptor(SDDL: String; Revision: Cardinal; var Desc: Cardinal; Size: Cardinal): Boolean;
  external 'ConvertStringSecurityDescriptorToSecurityDescriptorW@advapi32.dll stdcall';
function WriteSecurity(Handle: Integer; Info, Desc: Cardinal): Boolean;
  external 'SetKernelObjectSecurity@advapi32.dll stdcall';
function InfoSize(Path: String; var Unused: Cardinal): Cardinal;
  external 'GetFileVersionInfoSizeW@version.dll stdcall';
function VersionInfo(Path: String; Unused, Size: Cardinal; Data: String): Boolean;
  external 'GetFileVersionInfoW@version.dll stdcall';
function VersionField(Data, Key: String; var Ptr, Len: Cardinal): Boolean;
  external 'VerQueryValueW@version.dll stdcall';
function CopyText(Dest: String; Ptr, Len: Cardinal): Cardinal;
  external 'lstrcpynW@kernel32.dll stdcall';

function IsProduct(Path: String): Boolean;
var
  N, Unused, Ptr, Len: Cardinal;
  Buffer, Product: String;
begin
  Result := False;
  N := InfoSize(Path, Unused);
  if (N = 0) or (N > 1048576) then Exit;
  Buffer := StringOfChar(' ', N);
  if not VersionInfo(Path, 0, N, Buffer) then Exit;
  if not VersionField(Buffer, '\StringFileInfo\000004b0\ProductName', Ptr, Len) then Exit;
  if (Len < 2) or (Len > 100) then Exit;
  Product := StringOfChar(' ', Len);
  if CopyText(Product, Ptr, Len) = 0 then Exit;
  SetLength(Product, Len - 1);
  Result := Product = 'SwitchEnvVar';
end;

procedure ReleaseTo(Count: Integer);
var
  I: Integer;
begin
  for I := GetArrayLength(Pins)-1 downto Count do CloseObject(Pins[I]);
  SetArrayLength(Pins, Count);
end;

procedure ReleasePins;
begin
  ReleaseTo(0);
end;

function PinDirectory(Path: String; MayCreate: Boolean): Integer;
var
  Parent: String;
  N, Handle: Integer;
  Info: TFileInfo;
begin
  Result := 0;
  if Length(Path) = 3 then Exit;
  Parent := ExtractFileDir(Path);
  if (Length(Parent) < 3) or (Length(Parent) >= Length(Path)) then
    RaiseException('无效的安装路径。');
  PinDirectory(Parent, MayCreate);
  if MayCreate and (not DirExists(Path)) and (not CreateDir(Path)) then
    RaiseException('无法创建安装目录 ' + Path);
  Handle := OpenObject(Path, AttrRead, 3, 0, 3, OpenDirectoryFlags, 0);
  if Handle = -1 then RaiseException('无法锁定目录 ' + Path);
  N := GetArrayLength(Pins);
  SetArrayLength(Pins, N+1);
  Pins[N] := Handle;
  if not FileInfo(Handle, Info) or ((Info.Attributes and DirectoryAttr) = 0) or
     ((Info.Attributes and ReparseAttr) <> 0) then
    RaiseException('安装路径不能包含符号链接或目录联接。请检查 ' + Path);
  Result := Handle;
end;

procedure CheckBase(Path: String);
var
  Leaf: String;
begin
  Leaf := Lowercase(ExtractFileName(Path));
  if (Length(Path) < 4) or (Copy(Path, 2, 2) <> ':\') or
     (DriveKind(Copy(Path, 1, 3)) <> 3) or (Pos(':', Copy(Path, 3, MaxInt)) > 0) or
     (Leaf = 'program files') or (Leaf = 'program files (x86)') or (Leaf = 'windows') or
     (Leaf = 'users') or (Leaf = 'programdata') or (Leaf = '.switchenv-update') or
     (Leaf = 'downloads') or (Leaf = 'desktop') or (Leaf = 'documents') or
     (Leaf = 'appdata') or (Leaf = 'system32') or (Leaf = 'syswow64') or
     (CompareText(Path, ExpandConstant('{localappdata}')) = 0) or
     (CompareText(Path, ExpandConstant('{userappdata}')) = 0) or
     (CompareText(Path, ExpandConstant('{userdesktop}')) = 0) or
     (CompareText(Path, ExpandConstant('{userdocs}')) = 0) or
     (CompareText(Path, RemoveBackslashUnlessRoot(ExpandConstant('{%TEMP}'))) = 0) or
     (CompareText(Path, ExpandConstant('{%USERPROFILE}')) = 0) then
    RaiseException('请选择本地磁盘上的应用专用子目录，例如 D:\Program Files\SwitchEnvVar。');
end;

procedure Protect(Path: String; Directory: Boolean);
var
  Desc, Flags: Cardinal;
  Handle: Integer;
  Rules: String;
  Info: TFileInfo;
begin
  Flags := $00200000;
  Rules := 'O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)';
  if Directory then begin
    Flags := OpenDirectoryFlags;
    Rules := 'O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)';
  end;
  if (FileAttributes(Path) and ReparseAttr) <> 0 then RaiseException('不能修改链接的权限。');
  Handle := OpenObject(Path, ChangeSecurity or AttrRead, 3, 0, 3, Flags, 0);
  if Handle = -1 then RaiseException('无法保护安装目录或程序 ' + Path);
  try
    if not FileInfo(Handle, Info) or ((Info.Attributes and ReparseAttr) <> 0) or
       (Directory <> ((Info.Attributes and DirectoryAttr) <> 0)) or
       ((not Directory) and (Info.Links <> 1)) then
      RaiseException('无法保护链接或未知文件 ' + Path);
    if not SecurityDescriptor(Rules, 1, Desc, 0) then RaiseException('无法创建访问规则。');
    try
      if not WriteSecurity(Handle, 5, Desc) then
        RaiseException('无法设置安装文件的管理员写入保护 ' + Path);
    finally
      FreeLocal(Desc);
    end;
  finally
    CloseObject(Handle);
  end;
end;

procedure RequireClosed(Path: String);
var
  Handle: Integer;
  Info: TFileInfo;
begin
  if not FileExists(Path) then Exit;
  Handle := OpenObject(Path, $10002, 0, 0, 3, $00200000, 0);
  if Handle = -1 then RaiseException('请先从托盘退出 SwitchEnvVar，再重试。');
  try
    if not FileInfo(Handle, Info) or (Info.Links <> 1) or ((Info.Attributes and ReparseAttr) <> 0) then
      RaiseException('无法覆盖链接文件 ' + Path);
  finally
    CloseObject(Handle);
  end;
end;

function IsUpdateFile(Name: String): Boolean;
begin
  Result := (Name = 'runner.exe') or (Name = 'previous.exe') or
    (Name = 'restore.exe') or (Name = 'lock') or (Name = 'result.txt') or
    (Name = 'transaction.json.bak') or (Name = 'SwitchEnvVar-update-windows-x64.exe') or
    (Name = 'SwitchEnvVar-update-windows-x64.json') or (Name = 'SwitchEnvVar-update-windows-x64.sig');
end;

procedure PrepareUpdateFolder(Path: String; Apply: Boolean);
var
  Entry: TFindRec;
  Item: String;
begin
  if not DirExists(Path) then Exit;
  if not Apply then PinDirectory(Path, False)
  else Protect(Path, True);
  if FindFirst(Path + '\*', Entry) then begin
    try
      repeat
        if (Entry.Name <> '.') and (Entry.Name <> '..') then begin
          if ((Entry.Attributes and (DirectoryAttr or ReparseAttr)) <> 0) or
             not IsUpdateFile(Entry.Name) then
            RaiseException('更新缓存中有未完成的更新或未知文件，请先检查 ' + Path);
          Item := Path + '\' + Entry.Name;
          if Apply then Protect(Item, False) else RequireClosed(Item);
        end;
      until not FindNext(Entry);
    finally
      FindClose(Entry);
    end;
  end;
end;

function RegisteredProgram: String;
begin
  if not RegQueryStringValue(HKLM64, AppKey, 'Executable', Result) then Result := '';
end;

procedure PrepareDirectory(Path: String);
var
  Previous, Name, Item, Target: String;
  Entry: TFindRec;
begin
  CheckBase(Path);
  Previous := RegisteredProgram;
  if (Previous <> '') and (CompareText(ExtractFileDir(Previous), Path) <> 0) then
    RaiseException('安装版已登记在 ' + ExtractFileDir(Previous) + '。请在原目录覆盖，或先卸载旧安装版。');
  PinDirectory(Path, True);
  AppFile := '';
  if FileExists(Path + '\.switchenv-update\transaction.json') then
    RaiseException('请先启动原程序，完成上次更新的恢复。');
  if FindFirst(Path + '\*', Entry) then begin
    try
      repeat
        Name := Entry.Name;
        Item := Path + '\' + Name;
        if (Name <> '.') and (Name <> '..') then begin
          if (Entry.Attributes and ReparseAttr) <> 0 then
            RaiseException('该目录包含链接。请选择应用专用目录。');
          if (Entry.Attributes and DirectoryAttr) <> 0 then begin
            if (Name <> 'data') and (Name <> 'demo-data') and (Name <> '.switchenv-update') then
              RaiseException('该目录包含其他子目录，请选择独立安装目录。');
          end else if (CompareText(ExtractFileExt(Name), '.exe') = 0) and
              not ((Previous <> '') and (Pos('unins', Lowercase(Name)) = 1) and (CompareText(Previous, Item) <> 0)) then begin
            if (AppFile <> '') or (not IsProduct(Item)) then
              RaiseException('目录中存在其他程序，无法确定覆盖目标。请先整理该目录。');
            AppFile := Name;
          end else if (Previous = '') and (Name <> 'LICENSE') and (Name <> 'SwitchEnvVar-LICENSE.txt') and
              (Name <> 'README.md') and (Name <> '使用说明.md') and (Name <> '演示模式.cmd') and
              (Name <> 'SwitchEnv.exe.config') and
              not ((Pos('SwitchEnv.', Name) = 1) and (CompareText(ExtractFileExt(Name), '.bak') = 0)) then
            RaiseException('该文件夹含有其他文件。请选择空目录或已有的 SwitchEnvVar 专用目录。');
        end;
      until not FindNext(Entry);
    finally
      FindClose(Entry);
    end;
  end;
  if AppFile = '' then begin
    if Previous <> '' then AppFile := ExtractFileName(Previous)
    else AppFile := 'SwitchEnv.exe';
  end;
  Target := Path + '\' + AppFile;
  if (Previous <> '') and (CompareText(Previous, Target) <> 0) then
    RaiseException('现有程序路径和安装登记不一致，请先恢复原文件名。');
  RequireClosed(Target);
  RequireClosed(Path + '\SwitchEnvVar-LICENSE.txt');
  PrepareUpdateFolder(Path + '\.switchenv-update', False);
  { Only this dedicated directory receives a new DACL. Parent handles are read-only. }
  Protect(Path, True);
  PrepareUpdateFolder(Path + '\.switchenv-update', True);
end;
