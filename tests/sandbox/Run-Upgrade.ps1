param([switch]$Elevated, [switch]$Resume)

$ErrorActionPreference = 'Stop'
$account = [Security.Principal.WindowsIdentity]::GetCurrent()
if ($account.Name -notlike '*\WDAGUtilityAccount' -or !(Test-Path -LiteralPath 'C:\SwitchEnvInput\run-in-windows-sandbox.marker')) {
    throw 'This test requires the mapped fixture and the Windows Sandbox account.'
}
$control = Join-Path $env:LOCALAPPDATA 'SwitchEnvSandboxAcceptance'
$checkpoint = Join-Path $control 'reboot-checkpoint.json'
if (!$Resume -and (Test-Path -LiteralPath $checkpoint)) {
    Write-Host 'The current acceptance run is already in progress or finished. See the results folder.'
    return
}
$principal = New-Object Security.Principal.WindowsPrincipal($account)
if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    if ($Elevated) { throw 'Administrator rights were not granted inside the guest.' }
    Start-Process powershell.exe -Verb RunAs -ArgumentList "-NoProfile -NoExit -ExecutionPolicy Bypass -File `"$PSCommandPath`" -Elevated"
    return
}

$fixture = 'C:\SwitchEnvInput'
$results = 'C:\SwitchEnvResults'
$resumeTask = 'SwitchEnvSandbox.Acceptance.Resume'
if ($Resume) {
    $saved = Get-Content -LiteralPath $checkpoint -Raw | ConvertFrom-Json
    $install = $saved.InstallDirectory
    $report = $saved.Report
} else {
    $runId = [Guid]::NewGuid().ToString('N')
    $install = Join-Path $env:LOCALAPPDATA ('SwitchEnv Sandbox ' + $runId)
    $report = Join-Path $results ($runId + '.jsonl')
    New-Item -ItemType Directory -Path $control -Force | Out-Null
}
$installed = Join-Path $install 'SwitchEnv.exe'
$data = Join-Path $install 'data\state.json'
$task = 'SwitchEnv.Startup.' + $account.User.Value
$legacy = Join-Path $fixture 'LegacyGuest.exe'

function Record([string]$Check, [string]$Status, [string]$Detail) {
    $line = [ordered]@{Utc=[DateTime]::UtcNow.ToString('o'); Check=$Check; Status=$Status; Detail=$Detail} | ConvertTo-Json -Compress
    Add-Content -LiteralPath $report -Value $line -Encoding UTF8
    Write-Host "$Status $Check $Detail"
}

function Assert-Legacy([string]$State, [int]$History = 0) {
    & $legacy $State $installed $History
    if ($LASTEXITCODE -ne 0) { throw "Legacy fixture failed at $State." }
}

function Wait-For([scriptblock]$Predicate, [string]$Message, [int]$Seconds = 12) {
    $clock = [Diagnostics.Stopwatch]::StartNew()
    do {
        $value = & $Predicate
        if ($value) { return $value }
        Start-Sleep -Milliseconds 100
    } while ($clock.Elapsed.TotalSeconds -lt $Seconds)
    throw $Message
}

function Installed-Process {
    Get-Process -Name SwitchEnv -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installed }
}

function Stop-Installed {
    $registered = Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue
    if ($registered -and $registered.State -eq 'Running' -and @($registered.Actions | Where-Object Execute -eq $installed).Count -eq 1) {
        Stop-ScheduledTask -TaskName $task
    }
    foreach ($process in @(Installed-Process)) {
        if (!$process.HasExited) { $process.Kill(); $process.WaitForExit() }
    }
}

Add-Type -AssemblyName UIAutomationClient,UIAutomationTypes
$auto = [Windows.Automation.AutomationElement]
$properties = [Windows.Automation.AutomationElementIdentifiers]
$descendants = [Windows.Automation.TreeScope]::Descendants
$children = [Windows.Automation.TreeScope]::Children
$appTitle = [regex]::Unescape('SwitchEnvVar \u00b7 Windows \u73af\u5883\u53d8\u91cf\u7ba1\u7406\u4e0e\u5207\u6362')
$titleCondition = New-Object Windows.Automation.PropertyCondition($properties::NameProperty, $appTitle)

function Open-FromExistingTask {
    Start-ScheduledTask -TaskName $task
    $running = Wait-For { Installed-Process | Select-Object -First 1 } 'The existing scheduled task did not start the installed program.'
    Open-Resident $running
}

function Open-Resident($Running) {
    if ($auto::RootElement.FindFirst($children, $titleCondition)) { throw 'Scheduled launch unexpectedly presented the main window.' }
    $manual = Start-Process -FilePath $installed -Wait -PassThru
    if ($manual.ExitCode -ne 0) { throw 'Repeated manual launch failed.' }
    $opened = Wait-For { $auto::RootElement.FindFirst($children, $titleCondition) } 'The resident main window did not appear.'
    if ($opened.Current.ProcessId -ne $running.Id) { throw 'A different process presented the main window.' }
    $opened
}

function Activate-Control($Main, [string]$Name, [switch]$Toggle) {
    $condition = New-Object Windows.Automation.PropertyCondition($properties::NameProperty, $Name)
    $item = Wait-For { $Main.FindFirst($descendants, $condition) } "Cannot find control $Name."
    if ($Toggle) { $item.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle() }
    else { $item.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke() }
}

function Current-Boot { (Get-CimInstance -ClassName Win32_OperatingSystem).LastBootUpTime.ToUniversalTime() }

if ($Resume) {
    try {
        $boot = Current-Boot
        if ($boot -le [DateTime]::Parse($saved.GuestBootUtc).ToUniversalTime()) { throw 'The guest has not restarted.' }
        $running = Wait-For { Installed-Process | Select-Object -First 1 } 'SwitchEnv did not launch at actual guest logon.' 60
        $schedulerInfo = Get-ScheduledTaskInfo -TaskName $task
        if ($schedulerInfo.LastRunTime.ToUniversalTime() -lt $boot -or $running.StartTime.ToUniversalTime() -lt $boot) {
            throw 'The resident process or task timestamp predates guest startup.'
        }
        if ((Get-FileHash -LiteralPath $installed).Hash -ne $saved.CandidateHash) { throw 'The running file is not the Rust candidate.' }
        $null = Open-Resident $running
        Assert-Legacy inactive 2
        Record 'actual-logon' 'PASS' 'Guest rebooted; the candidate was running hidden before any manual launch or on-demand task start.'
        Stop-Installed

        Copy-Item -LiteralPath (Join-Path $fixture 'legacy\SwitchEnv.exe') -Destination $installed -Force
        $null = Open-FromExistingTask
        Assert-Legacy inactive 2
        Record 'in-place-rollback' 'PASS' 'C# reopened the Rust-updated data and retained both registry baselines, history and the same login task.'
        Record 'acceptance' 'PASS' 'Original-path upgrade, real registry write, actual login startup, and rollback passed.'
    } catch {
        Record 'acceptance' 'FAILED' $_.Exception.Message
        throw
    } finally {
        Stop-Installed
        Unregister-ScheduledTask -TaskName $resumeTask -Confirm:$false -ErrorAction SilentlyContinue
    }
    return
}

try {
    New-Item -ItemType Directory -Path $install | Out-Null
    Copy-Item -LiteralPath (Join-Path $fixture 'legacy\SwitchEnv.exe') -Destination $installed
    Copy-Item -LiteralPath (Join-Path $fixture 'legacy\SwitchEnv.exe.config') -Destination $install
    Assert-Legacy seed
    $before = (Get-FileHash -LiteralPath $data).Hash
    $null = Open-FromExistingTask
    Assert-Legacy active 1
    Stop-Installed

    Copy-Item -LiteralPath (Join-Path $fixture 'candidate\SwitchEnv.exe') -Destination $installed -Force
    $window = Open-FromExistingTask
    if ((Get-FileHash -LiteralPath $data).Hash -ne $before) { throw 'Starting the candidate rewrote legacy data.' }
    Assert-Legacy active 1
    Record 'in-place-upgrade' 'PASS' 'Rust reopened the unchanged C# data from the same path and was started by the existing task.'
    Activate-Control $window ([regex]::Unescape('\u505c\u7528 Sandbox migration probe')) -Toggle
    Activate-Control $window ([regex]::Unescape('\u786e\u8ba4\u5e94\u7528'))
    $null = Wait-For { (Get-Content -Raw -LiteralPath $data | ConvertFrom-Json).History.Count -eq 2 } 'Candidate disable was not committed.'
    Assert-Legacy inactive 2
    Record 'registry-write' 'PASS' 'Confirmed a real HKCU and HKLM registry restore, preserving both REG_EXPAND_SZ values and the history.'
    $startupLabel = [regex]::Unescape('\u7ba1\u7406\u5458\u5f00\u673a\u81ea\u542f')
    Activate-Control $window $startupLabel -Toggle
    $null = Wait-For { !(Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue) } 'The candidate did not remove its task.'
    Activate-Control $window $startupLabel -Toggle
    $null = Wait-For { Get-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue } 'The candidate did not restore its task.'
    Assert-Legacy inactive 2
    Record 'task-off-on' 'PASS' 'The candidate toggled the login task and the legacy program recognised the re-created task.'
    Stop-Installed

    $resumeScript = Join-Path $control 'Run-Upgrade.ps1'
    Copy-Item -LiteralPath $PSCommandPath -Destination $resumeScript -Force
    $action = New-ScheduledTaskAction -Execute (Join-Path $env:windir 'System32\WindowsPowerShell\v1.0\powershell.exe') `
        -Argument "-NoProfile -NoExit -ExecutionPolicy Bypass -File `"$resumeScript`" -Elevated -Resume"
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $account.Name
    $owner = New-ScheduledTaskPrincipal -UserId $account.User.Value -LogonType Interactive -RunLevel Highest
    $null = Register-ScheduledTask -TaskName $resumeTask -Action $action -Trigger $trigger -Principal $owner
    [ordered]@{InstallDirectory=$install; Report=$report; GuestBootUtc=(Current-Boot).ToString('o'); CandidateHash=(Get-FileHash -LiteralPath $installed).Hash} |
        ConvertTo-Json | Set-Content -LiteralPath $checkpoint -Encoding UTF8
    Record 'guest-restart' 'WAITING' 'Restarting only the Windows Sandbox guest to verify actual login startup.'
    & (Join-Path $env:windir 'System32\shutdown.exe') /r /t 15 /c 'SwitchEnvVar Windows Sandbox guest logon test'
    if ($LASTEXITCODE -ne 0) { throw 'The Windows Sandbox guest rejected its restart.' }
} catch {
    Record 'acceptance' 'FAILED' $_.Exception.Message
    throw
} finally {
    Stop-Installed
}
