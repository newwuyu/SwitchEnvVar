#requires -Version 7.0
param(
    [string]$OpenSsl,
    [string]$ApplicationName = 'SwitchEnv.exe'
)

$ErrorActionPreference = 'Stop'
if ($ApplicationName.IndexOfAny([IO.Path]::GetInvalidFileNameChars()) -ge 0 -or
    [IO.Path]::GetExtension($ApplicationName) -ine '.exe' -or
    [IO.Path]::GetFileName($ApplicationName) -cne $ApplicationName) {
    throw 'Supply a single Windows executable file name.'
}
$account = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($account)
if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Run the update fixtures with a normal Windows user token.'
}

$repo = $PSScriptRoot
$root = Join-Path $repo ('test-results/updater-' + [Guid]::NewGuid().ToString('N'))
$install = Join-Path $root 'Installed 目录'
$data = Join-Path $install 'data'
$release = Join-Path $root 'signed'
$null = New-Item -ItemType Directory -Path $install,$release
$exe = Join-Path $install $ApplicationName
$processName = [IO.Path]::GetFileNameWithoutExtension($ApplicationName)
$sibling = Join-Path $install $(if ($ApplicationName -ieq 'SwitchEnv.exe') { 'SwitchEnvVar.exe' } else { 'SwitchEnv.exe' })
$scratch = Join-Path $install '.switchenv-update'
$result = Join-Path $scratch 'result.txt'
$report = Join-Path $root 'acceptance.jsonl'
$metadata = & cargo metadata --locked --no-deps --format-version 1 --manifest-path (Join-Path $repo 'Cargo.toml')
if ($LASTEXITCODE -ne 0) { throw 'Could not read the test version from Cargo metadata.' }
$version = (($metadata | ConvertFrom-Json).packages | Where-Object name -eq 'switchenvvar').version
if ($version -notmatch '^(\d+\.\d+\.\d+)') { throw 'The test version is not a semantic version.' }
$tagA = $Matches[1] + '-update-test.1'
$tagB = $Matches[1] + '-update-test.2'
$task = 'SwitchEnv.UpdateFixture.' + [Guid]::NewGuid().ToString('N')
$key = Join-Path $root 'test-key.pem'
$public = Join-Path $root 'test-public.der'
$privateKeyTool = if ($OpenSsl) { (Resolve-Path -LiteralPath $OpenSsl).Path } else {
    (Get-Command openssl.exe -All | Where-Object { (& $_.Source version) -match '^OpenSSL [3-9]\.' } | Select-Object -First 1).Source
}
if (!$privateKeyTool -or (& $privateKeyTool version) -notmatch '^OpenSSL [3-9]\.') {
    throw 'OpenSSL 3 or newer is required. Pass its path with -OpenSsl.'
}
$target = if ($env:CARGO_TARGET_DIR) { [IO.Path]::GetFullPath($env:CARGO_TARGET_DIR) } else { Join-Path $repo 'target' }
$env:CARGO_TARGET_DIR = $target
$previousKey = $env:SWITCHENV_UPDATE_PUBLIC_KEY
$previousVersion = $env:SWITCHENV_UPDATE_TEST_VERSION
$registered = $false

function Record([string]$Step, [string]$Detail) {
    @{ Step=$Step; Status='PASS'; Detail=$Detail } | ConvertTo-Json -Compress | Add-Content -LiteralPath $report
    Write-Host "PASS $Step $Detail"
}

function Run-OpenSsl {
    & $privateKeyTool @args
    if ($LASTEXITCODE -ne 0) { throw 'The OpenSSL command failed.' }
}

function Build-Fixture([string]$Version, [string]$Output) {
    $env:SWITCHENV_UPDATE_TEST_VERSION = $Version
    & cargo build --locked --features update-test --target x86_64-pc-windows-msvc --bin SwitchEnv
    if ($LASTEXITCODE -ne 0) { throw "Build failed for $Version." }
    Copy-Item -LiteralPath (Join-Path $target 'x86_64-pc-windows-msvc/debug/SwitchEnv.exe') -Destination $Output
}

function Hashed([string]$Path) { (Get-FileHash -LiteralPath $Path).Hash.ToLowerInvariant() }

function Launch-Fixture {
    $start = [Diagnostics.ProcessStartInfo]::new($exe)
    $start.WorkingDirectory = $install
    foreach ($argument in $args) { $start.ArgumentList.Add($argument) }
    [Diagnostics.Process]::Start($start)
}

function Fixture-Processes {
    [Diagnostics.Process]::GetProcessesByName($processName) |
        Where-Object { $_.Path -eq $exe }
}

function Wait-For([scriptblock]$Check, [string]$Failure) {
    $until = [DateTime]::UtcNow.AddSeconds(30)
    do {
        $answer = & $Check
        if ($answer) { return $answer }
        Start-Sleep -Milliseconds 100
    } while ([DateTime]::UtcNow -lt $until)
    throw $Failure
}

function Wait-Tray {
    Wait-For {
        Fixture-Processes | Where-Object {
            $callback = [SwitchEnvPreviewTest.Native]::TrayCallbackFor($_.Id)
            [SwitchEnvPreviewTest.Native]::HasTrayIcon($callback)
        } | Select-Object -First 1
    } 'The test program did not become resident in the tray.'
}

function Stop-Fixture {
    if ($registered -and (Get-ScheduledTask -TaskName $task).State -eq 'Running') {
        Stop-ScheduledTask -TaskName $task
    }
    foreach ($p in @(Fixture-Processes)) {
        if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
    }
}

function Start-Update([int]$ExpectedExit) {
    $process = Launch-Fixture '--update-fixture-install' $tagB $release $data
    if (!$process.WaitForExit(12000) -or $process.ExitCode -ne $ExpectedExit) {
        throw "Unexpected update command result for expected exit code $ExpectedExit."
    }
}

function Verify-Preserved([string]$ExpectedHash) {
    if ((Hashed $exe) -cne $ExpectedHash) { throw 'The original EXE path does not contain the expected version.' }
    if ((Hashed $sibling) -cne $oldHash) { throw 'The updater touched the other executable.' }
    foreach ($file in $stateHashes.Keys) {
        if ((Hashed (Join-Path $data $file)) -cne $stateHashes[$file]) { throw "Fixture data changed: $file" }
    }
    if ((Export-ScheduledTask -TaskName $task) -cne $taskXml) { throw 'The login task XML changed.' }
}

Write-Host "Acceptance directory: $root"
Push-Location -LiteralPath $repo
try {
    Run-OpenSsl genpkey -algorithm ED25519 -out $key
    Run-OpenSsl pkey -in $key -pubout -outform DER -out $public
    $der = [IO.File]::ReadAllBytes($public)
    if ($der.Length -ne 44 -or [Convert]::ToHexString($der[0..11]) -cne '302A300506032B6570032100') {
        throw 'The test public key is not an Ed25519 SubjectPublicKeyInfo.'
    }
    $env:SWITCHENV_UPDATE_PUBLIC_KEY = [Convert]::ToHexString($der[12..43]).ToLowerInvariant()
    $candidate = Join-Path $release 'SwitchEnvVar-update-windows-x64.exe'
    Build-Fixture $tagA $exe
    Build-Fixture $tagB $candidate
    $oldHash = Hashed $exe
    # Use identical bytes so a helper cannot pass by scanning for matching binaries.
    Copy-Item -LiteralPath $exe -Destination $sibling
    $newHash = Hashed $candidate
    if ($oldHash -eq $newHash) { throw 'The two fixture versions produced the same binary.' }

    $manifest = Join-Path $release 'SwitchEnvVar-update-windows-x64.json'
    $signature = Join-Path $release 'SwitchEnvVar-update-windows-x64.sig'
    [ordered]@{schema=1; target='windows-x64'; version=$tagB; size=(Get-Item -LiteralPath $candidate).Length; sha256=$newHash} |
        ConvertTo-Json -Compress | Set-Content -LiteralPath $manifest -Encoding utf8NoBOM
    Run-OpenSsl pkeyutl -sign -rawin -inkey $key -in $manifest -out $signature
    $validSignature = [IO.File]::ReadAllBytes($signature)

    $source = Get-Content -LiteralPath (Join-Path $repo 'test-cpui-preview.ps1') -Raw -Encoding UTF8
    $interop = [regex]::Match($source, "(?s)Add-Type -TypeDefinition @'\r?\n(?<body>.*?)\r?\n'@").Groups['body'].Value
    Add-Type -TypeDefinition $interop
    $action = New-ScheduledTaskAction -Execute $exe -WorkingDirectory $install -Argument "--startup --update-fixture --data-dir `"$data`""
    $trigger = New-ScheduledTaskTrigger -AtLogOn -User $account.Name
    $login = New-ScheduledTaskPrincipal -UserId $account.Name -LogonType Interactive -RunLevel Limited
    $null = Register-ScheduledTask -TaskName $task -Action $action -Trigger $trigger -Principal $login
    $registered = $true
    $taskXml = Export-ScheduledTask -TaskName $task
    Start-ScheduledTask -TaskName $task
    $null = Wait-Tray
    $stateHashes = @{}
    '{"always_admin":false}' | Set-Content -LiteralPath (Join-Path $data 'settings.json') -Encoding utf8NoBOM
    $null = New-Item -ItemType Directory -Path (Join-Path $data 'backups') -Force
    Copy-Item -LiteralPath (Join-Path $data 'state.json') -Destination (Join-Path $data 'backups\20261214-120000-fixture.json')
    foreach ($file in 'state.json','mock-environment.json','settings.json','backups\20261214-120000-fixture.json') {
        $stateHashes[$file] = Hashed (Join-Path $data $file)
    }
    Verify-Preserved $oldHash
    Record 'old-launch' "$tagA started from the dedicated Windows logon task."
    Stop-Fixture
    $null = Wait-For { !(Fixture-Processes) -and (Get-ScheduledTask -TaskName $task).State -ne 'Running' } 'The old fixture did not stop.'

    $tampered = [byte[]]$validSignature.Clone()
    $tampered[0] = $tampered[0] -bxor 1
    [IO.File]::WriteAllBytes($signature, $tampered)
    Start-Update 1
    [IO.File]::WriteAllBytes($signature, $validSignature)
    Verify-Preserved $oldHash
    Record 'invalid-signature' 'The modified signature was rejected before file replacement.'

    $expectedBytes = [IO.File]::ReadAllBytes($candidate)
    try {
        [IO.File]::WriteAllBytes($candidate, $expectedBytes[0..511])
        Start-Update 1
        Verify-Preserved $oldHash
        Record 'partial-download' 'A truncated executable was rejected before replacement.'
        $corrupt = [byte[]]$expectedBytes.Clone()
        $corrupt[511] = $corrupt[511] -bxor 1
        [IO.File]::WriteAllBytes($candidate, $corrupt)
        Start-Update 1
        Verify-Preserved $oldHash
        Record 'invalid-digest' 'A modified executable was rejected with its original signed manifest.'
    } finally {
        [IO.File]::WriteAllBytes($candidate, $expectedBytes)
    }
    if ((Hashed $candidate) -ne $newHash) { throw 'Could not restore the signed test candidate.' }

    $pending = Join-Path $data 'pending.json'
    $null = New-Item -ItemType File -Path $pending
    try {
        Start-Update 1
        Verify-Preserved $oldHash
        if (!(Test-Path -LiteralPath $pending)) { throw 'Pending transaction marker removed.' }
        Record 'pending-transaction' 'The application refused to replace a binary during an unfinished transaction.'
    } finally {
        Remove-Item -LiteralPath $pending -ErrorAction SilentlyContinue
    }

    $reject = Join-Path $data 'reject-update-probe'
    New-Item -ItemType File -Path $reject | Out-Null
    Start-Update 0
    $null = Wait-For { (Test-Path -LiteralPath $result) -and (Get-Content -LiteralPath $result -Raw) -match '已恢复上一版' } 'The helper did not record rollback.'
    $null = Wait-Tray
    Verify-Preserved $oldHash
    Remove-Item -LiteralPath $reject
    Record 'automatic-rollback' "$tagB failed its startup probe. The helper restored and started $tagA. Configuration and logon task matched."
    Stop-Fixture
    $null = Wait-For { (Get-ScheduledTask -TaskName $task).State -ne 'Running' } 'The fixture task did not stop after rollback.'
    Start-ScheduledTask -TaskName $task
    $null = Wait-Tray
    Verify-Preserved $oldHash
    Record 'logon-task-after-rollback' 'The original Windows task launched the restored executable on demand.'
    Stop-Fixture

    $rejectHandoff = Join-Path $data 'reject-update-handoff'
    New-Item -ItemType File -Path $rejectHandoff | Out-Null
    Start-Update 0
    $null = Wait-For { (Test-Path -LiteralPath $result) -and (Get-Content -LiteralPath $result -Raw) -match '新版未完成启动就已退出' } 'The helper did not restore the old build after a failed normal startup.'
    $null = Wait-Tray
    Verify-Preserved $oldHash
    Remove-Item -LiteralPath $rejectHandoff
    Record 'normal-startup-rollback' 'The probe passed but the real application exited without acknowledging startup. The previous version was restored.'
    Stop-Fixture

    Start-Update 0
    $null = Wait-For { (Test-Path -LiteralPath $result) -and (Get-Content -LiteralPath $result -Raw) -match '已更新到' } 'The helper did not record a successful upgrade.'
    $null = Wait-Tray
    Verify-Preserved $newHash
    Record 'in-place-upgrade' "$tagB started from the same executable path. Configuration and logon task matched."
    Stop-Fixture
    $null = Wait-For { (Get-ScheduledTask -TaskName $task).State -ne 'Running' } 'The fixture task did not stop.'
    Start-ScheduledTask -TaskName $task
    $null = Wait-Tray
    Verify-Preserved $newHash
    Record 'logon-task-after-upgrade' 'The original Windows task launched the new executable on demand.'
    Stop-Fixture

    # Model interruption at the point immediately after ReplaceFileW. The same
    # signed B executable and verified A backup remain at the transaction paths.
    $transaction = Join-Path $scratch 'transaction.json'
    $journal = [ordered]@{previous_sha256=$oldHash; next_sha256=$newHash}
    if ($ApplicationName -ine 'SwitchEnv.exe') {
        $journal.application = $ApplicationName
        $journal.runner_ack = $true
    }
    $journal | ConvertTo-Json -Compress | Set-Content -LiteralPath $transaction -Encoding utf8NoBOM
    $null = Wait-For { (Get-ScheduledTask -TaskName $task).State -ne 'Running' } 'The fixture task did not stop.'
    Start-ScheduledTask -TaskName $task
    $null = Wait-For { !(Test-Path -LiteralPath $transaction) } 'The interrupted update was not recovered.'
    $null = Wait-Tray
    Verify-Preserved $oldHash
    Record 'interrupted-update' 'The next launch recovered the saved pre-update executable and retained the same logon task and data.'
    Record 'original-name' "$ApplicationName retained its path. The sibling EXE, preferences, backup, configuration and logon task are intact."

    @{ previous=$oldHash; candidate=$newHash; report=$report } | ConvertTo-Json -Compress
} finally {
    try {
        Stop-Fixture
        if ($registered) { Unregister-ScheduledTask -TaskName $task -Confirm:$false }
    } finally {
        if (Test-Path -LiteralPath $key) { Remove-Item -LiteralPath $key }
        $env:SWITCHENV_UPDATE_PUBLIC_KEY = $previousKey
        $env:SWITCHENV_UPDATE_TEST_VERSION = $previousVersion
        Pop-Location
    }
}
