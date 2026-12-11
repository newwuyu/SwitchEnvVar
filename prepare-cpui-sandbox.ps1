param(
    [string]$Candidate = (Join-Path $PSScriptRoot 'target\x86_64-pc-windows-msvc\debug\SwitchEnv.exe'),
    [string]$OutputDirectory = (Join-Path $PSScriptRoot 'dist\cpui-sandbox')
)

$ErrorActionPreference = 'Stop'
$candidatePath = (Resolve-Path -LiteralPath $Candidate).Path
$output = [IO.Path]::GetFullPath($OutputDirectory)
$mapped = Join-Path $output 'input'
$legacy = Join-Path $mapped 'legacy'
$native = Join-Path $mapped 'candidate'
$reports = Join-Path $output 'results'
New-Item -ItemType Directory -Path $native,$reports -Force | Out-Null
& (Join-Path $PSScriptRoot 'build.ps1') -OutputDirectory $legacy
Copy-Item -LiteralPath $candidatePath -Destination (Join-Path $native 'SwitchEnv.exe') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'tests\sandbox\Run-Upgrade.ps1') -Destination $mapped -Force
Set-Content -LiteralPath (Join-Path $mapped 'run-in-windows-sandbox.marker') -Value 'Windows Sandbox test fixtures' -Encoding ASCII

$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$checker = Join-Path $mapped 'LegacyGuest.exe'
$sources = @('Core.cs','Groups.cs','Moves.cs','Descriptions.cs','Store.cs','WindowsEnvironment.cs','WindowsStartup.cs','AdminBootstrap.cs','tests\sandbox\LegacyGuest.cs') |
    ForEach-Object { Join-Path $PSScriptRoot $_ }
& $compiler '/nologo' '/codepage:65001' '/reference:System.Runtime.Serialization.dll' '/reference:System.Xml.Linq.dll' '/reference:Microsoft.CSharp.dll' ("/out:$checker") @sources
if ($LASTEXITCODE -ne 0) { throw 'Could not compile the legacy Windows Sandbox fixture.' }

$hostPath = [Security.SecurityElement]::Escape($mapped)
$reportPath = [Security.SecurityElement]::Escape($reports)
$launcher = Join-Path $output 'SwitchEnvVar-Upgrade.wsb'
$configuration = @"
<Configuration>
  <Networking>Disable</Networking>
  <MappedFolders>
    <MappedFolder><HostFolder>$hostPath</HostFolder><SandboxFolder>C:\SwitchEnvInput</SandboxFolder><ReadOnly>true</ReadOnly></MappedFolder>
    <MappedFolder><HostFolder>$reportPath</HostFolder><SandboxFolder>C:\SwitchEnvResults</SandboxFolder><ReadOnly>false</ReadOnly></MappedFolder>
  </MappedFolders>
  <LogonCommand><Command>powershell.exe -NoProfile -NoExit -ExecutionPolicy Bypass -File C:\SwitchEnvInput\Run-Upgrade.ps1</Command></LogonCommand>
</Configuration>
"@
Set-Content -LiteralPath $launcher -Value $configuration -Encoding UTF8
Write-Output $launcher
