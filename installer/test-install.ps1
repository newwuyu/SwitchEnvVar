#requires -Version 7.0
# Run only on disposable GitHub-hosted Windows runners. Never test against a
# developer's actual installation, account task or application data.
param([string]$Dist=(Join-Path $PSScriptRoot '..\dist'))
$ErrorActionPreference='Stop'
if($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted' -or !$env:RUNNER_TEMP){
    throw 'Installer test requires a disposable GitHub-hosted Windows runner.'
}
$identity=[Security.Principal.WindowsIdentity]::GetCurrent()
if(!([Security.Principal.WindowsPrincipal]::new($identity)).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)){
    throw 'This test requires the administrator token of the hosted runner.'
}
$registration='HKLM:\SOFTWARE\SwitchEnvVar'
$uninstall='HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\SwitchEnvVar_is1'
$sid=$identity.User.Value
$taskName='SwitchEnv.Startup.'+$sid
if((Test-Path -LiteralPath $registration) -or (Test-Path -LiteralPath $uninstall) -or
   (Get-ScheduledTask -TaskName $taskName -TaskPath '\' -ErrorAction SilentlyContinue)){
    throw 'Refusing to change an existing installation.'
}

$root=Join-Path $env:RUNNER_TEMP ('SwitchEnvVar-QA-'+[guid]::NewGuid().ToString('N'))
$install=Join-Path $root '自定义位置\SwitchEnvVar'
$exe=Join-Path $install '开发环境 (1).exe'
$data=Join-Path $install 'data'
$backup=Join-Path $data 'backups'
$portable=Join-Path $root 'portable'
$setup=(Resolve-Path -LiteralPath (Join-Path $Dist 'SwitchEnvVar-Setup-x64.exe')).Path
$null=New-Item -ItemType Directory -Path $root
Expand-Archive -LiteralPath (Join-Path $Dist 'SwitchEnvVar-Portable-x64.zip') -DestinationPath $portable
$loose=Join-Path $portable 'SwitchEnv.exe'
$digest=(Get-FileHash -LiteralPath $loose).Hash
$old=(Get-Item -LiteralPath $loose).VersionInfo.ProductVersion
$registered=$false

function Require-Result($condition,[string]$message) {
    if(!$condition){throw $message}
}
function Run-Check([string]$file, [string[]]$arguments,[string]$step,[bool]$success=$true) {
    $log=Join-Path $root ($step+'.log')
    if ($file -ne $loose -and $file -ne $exe){$arguments+=('/LOG="'+$log+'"')}
    $p=Start-Process -FilePath $file -ArgumentList $arguments -WorkingDirectory $root -PassThru -WindowStyle Hidden
    if(!$p.WaitForExit(75000)){throw "Timeout $step"}
    if(($p.ExitCode -eq 0) -ne $success){
        if(Test-Path -LiteralPath $log){Get-Content -LiteralPath $log -Tail 30}
        throw "$step unexpected exit code $($p.ExitCode)"
    }
    Write-Output "PASS $step"
}
function Install-Test([string]$folder,[string]$step,[bool]$success=$true) {
    Run-Check $setup @('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART',('/DIR="'+$folder+'"')) $step $success
}
function Uninstall-Test([string]$folder,[string]$step,[bool]$purge) {
    $uninstaller=Get-ChildItem -LiteralPath $folder -File -Filter 'unins*.exe' | Select-Object -First 1
    Require-Result ($uninstaller -and $uninstaller.DirectoryName -eq $folder) 'Missing uninstaller'
    $params=@('/VERYSILENT','/SUPPRESSMSGBOXES','/NORESTART')
    if($purge){$params+='/PURGEDATA=1'}
    Run-Check $uninstaller.FullName $params $step
    for($i=0;$i -lt 80 -and (Test-Path -LiteralPath $uninstaller.FullName);$i++){Start-Sleep -Milliseconds 200}
    Require-Result (!(Test-Path -LiteralPath $registration) -and !(Test-Path -LiteralPath $uninstall)) 'Stale installation registration.'
}
function Verify-Preserved {
    foreach($file in $saved.Keys){
        Require-Result ((Get-FileHash -LiteralPath $file).Hash -ceq $saved[$file]) 'State, history, backup or settings changed.'
    }
    Require-Result ((Get-Acl -LiteralPath $parent).Sddl -ceq $rights) 'Parent DACL changed.'
}
try {
    Run-Check $loose @('--verify-installation') 'portable-not-registered' $false
    $other=Join-Path $root 'other'
    $null=New-Item -ItemType Directory -Path $other
    $doc=Join-Path $other 'unrelated.txt'
    Set-Content -LiteralPath $doc -Value 'retain'
    $acl=(Get-Acl -LiteralPath $other).Sddl
    Install-Test $other 'reject-unrelated-directory' $false
    Require-Result ((Get-Acl -LiteralPath $other).Sddl -ceq $acl -and (Test-Path -LiteralPath $doc)) 'Unexpected unrelated changes.'
    $null=New-Item -ItemType Directory -Path $backup -Force
    $parent=Split-Path -Parent $install
    $rights=(Get-Acl -LiteralPath $parent).Sddl
    Copy-Item -LiteralPath $loose -Destination $exe
    $folderAcl=Get-Acl -LiteralPath $install
    $folderAcl.SetSecurityDescriptorSddlForm('O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1301bf;;;BU)')
    Set-Acl -LiteralPath $install -AclObject $folderAcl
    $files=@((Join-Path $data 'state.json'),(Join-Path $data 'settings.json'),(Join-Path $backup '20261214-100000-00112233445566778899aabbccddeeff.json'))
    $state=[ordered]@{Version=2;UserSid=$sid;Profiles=@();Active=$null;ActiveGroups=@();History=@()}|ConvertTo-Json -Compress
    $saved=@{}
    foreach($file in $files){
        $content=if($file -like '*settings.json'){'{"always_admin":false}'}else{$state}
        [IO.File]::WriteAllText($file,$content)
        $saved[$file]=(Get-FileHash -LiteralPath $file).Hash
    }
    $document=Join-Path $data 'my-export.json'
    [IO.File]::WriteAllText($document,'{}')
    $unrelated=Join-Path $backup '20261214-100000-my-export.json'
    [IO.File]::WriteAllText($unrelated,'{}')
    $scratch=Join-Path $install '.switchenv-update'
    $null=New-Item -ItemType Directory -Path $scratch
    $report=Join-Path $scratch 'result.txt'
    [IO.File]::WriteAllText($report,'old update')
    $foreign=Join-Path $root 'other-file.txt'
    [IO.File]::WriteAllText($foreign,'not managed by the installer')
    $foreignRights=(Get-Acl -LiteralPath $foreign).Sddl
    $link=Join-Path $scratch 'previous.exe'
    $null=New-Item -ItemType HardLink -Path $link -Target $foreign
    Install-Test $install 'reject-hardlinked-cache' $false
    Require-Result ((Get-Acl -LiteralPath $foreign).Sddl -ceq $foreignRights) 'Linked file ACL changed.'
    Remove-Item -LiteralPath $link
    $action=New-ScheduledTaskAction -Execute $exe -WorkingDirectory $install -Argument ('--startup --expected-user-sid "'+$sid+'"')
    $trigger=New-ScheduledTaskTrigger -AtLogOn -User $identity.Name
    $principal=New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType Interactive -RunLevel Limited
    $null=Register-ScheduledTask -TaskName $taskName -Action $action -Trigger $trigger -Principal $principal
    $registered=$true
    $xml=Export-ScheduledTask -TaskName $taskName -TaskPath '\'
    Install-Test $install 'portable-to-installed'
    Require-Result ((Get-ItemPropertyValue -LiteralPath $registration -Name Executable) -ceq $exe) 'Changed executable name.'
    Require-Result ((Get-ItemPropertyValue -LiteralPath $uninstall -Name DisplayVersion) -eq $old) 'Windows Apps version mismatch.'
    Require-Result ((Get-FileHash -LiteralPath $exe).Hash -ceq $digest) 'Installed binary hash mismatch.'
    Run-Check $exe @('--verify-installation') 'registered-protected-executable'
    Require-Result ((Get-Acl -LiteralPath $report).AreAccessRulesProtected -and [IO.File]::ReadAllText($report) -ceq 'old update') 'Old cache not protected or changed.'
    Run-Check $loose @('--verify-installation') 'copied-program-remains-portable' $false
    Verify-Preserved
    Install-Test $install 'in-place-reinstall'
    Run-Check $exe @('--verify-installation') 'still-installed'
    Verify-Preserved
    Require-Result ((Export-ScheduledTask -TaskName $taskName -TaskPath '\') -ceq $xml) 'Existing logon task changed.'

    # All changes below are to the disposable per-SID fixture created above.
    $brand='SwitchEnvVar 登录后驻留托盘，启动权限由应用设置决定。'
    $legacyArgs='--startup --expected-user-sid "'+$sid+'"'
    $previous=New-ScheduledTaskAction -Execute $loose -WorkingDirectory $portable -Argument $legacyArgs
    function Replace-FixtureTask($entry,[string]$description){
        $null=Register-ScheduledTask -TaskName $taskName -Action $entry -Trigger $trigger -Principal $principal -Description $description -Force
    }
    function Check-UnchangedTask([string]$step){
        $before=Export-ScheduledTask -TaskName $taskName -TaskPath '\'
        Install-Test $install $step
        Require-Result ((Export-ScheduledTask -TaskName $taskName -TaskPath '\') -ceq $before) "Task modified in $step"
        Verify-Preserved
    }
    Replace-FixtureTask $previous $brand
    Check-UnchangedTask 'silent-keeps-live-previous-copy'
    $env:SWITCHENV_TASK_TEST_ROOT=$root
    & cargo test --locked --features windows-integration --target x86_64-pc-windows-msvc --lib hosted_startup_transfer_cancel_then_confirm -- --ignored
    if ($LASTEXITCODE) { throw 'UI transfer acceptance failed.' }
    Require-Result ((Get-ScheduledTask -TaskName $taskName).Actions[0].Execute -eq $exe) 'Confirmation did not redirect login.'
    'PASS settings-cancel-confirm-and-stale-confirmation'
    $gone=Join-Path $portable '旧程序 (2).exe'
    $missing=New-ScheduledTaskAction -Execute $gone -WorkingDirectory $portable -Argument $legacyArgs
    Replace-FixtureTask $missing 'Other product'
    Check-UnchangedTask 'foreign-task-untouched'
    Replace-FixtureTask $missing $brand
    $null=Disable-ScheduledTask -TaskName $taskName
    Check-UnchangedTask 'disabled-task-not-revived'
    $null=Enable-ScheduledTask -TaskName $taskName
    Install-Test $install 'repair-stale-task'
    $repaired=Get-ScheduledTask -TaskName $taskName -TaskPath '\'
    Require-Result ($repaired.Actions.Count -eq 1 -and $repaired.Actions[0].Execute -eq $exe -and
        $repaired.Actions[0].WorkingDirectory -eq $install -and $repaired.Actions[0].Arguments -ceq $legacyArgs -and
        $repaired.State -ne 'Disabled' -and $repaired.Principal.RunLevel -eq 'Limited') 'Wrong repaired task.'
    Verify-Preserved
    Uninstall-Test $install 'uninstall-keep' $false
    Require-Result (!(Test-Path -LiteralPath $exe) -and !(Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue)) 'Stale EXE or login task.'
    $registered=$false
    Verify-Preserved
    Install-Test $install 'reinstall-with-data'
    Verify-Preserved
    Uninstall-Test $install 'uninstall-purge' $true
    foreach($file in $files){Require-Result (!(Test-Path -LiteralPath $file)) 'Managed data still present.'}
    Require-Result ((Test-Path -LiteralPath $document) -and (Test-Path -LiteralPath $unrelated) -and (Get-Acl -LiteralPath $parent).Sddl -ceq $rights) 'Export or parent changed.'
    $fresh=Join-Path $root 'new install'
    Install-Test $fresh 'clean-install'
    $exe=Join-Path $fresh 'SwitchEnv.exe'
    Run-Check $exe @('--verify-installation') 'clean-install-mode'
    Require-Result ((Test-Path -LiteralPath (Join-Path $fresh 'data\.switchenv.lock')) -and
        !(Test-Path -LiteralPath (Join-Path $fresh 'data\state.json'))) 'Setup must prepare writable storage without creating synthetic profiles.'
    Uninstall-Test $fresh 'clean-uninstall' $false
    'PASS Windows installation, in-place conversion, registration, permissions, logon and both uninstall choices.'
} finally {
    if($registered -and (Get-ScheduledTask -TaskName $taskName -ErrorAction SilentlyContinue)){
        Unregister-ScheduledTask -TaskName $taskName -Confirm:$false
    }
}
