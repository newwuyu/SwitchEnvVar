param([string]$Cargo = 'cargo')

$ErrorActionPreference = 'Stop'
$compiler = Join-Path $env:WINDIR 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$scratch = Join-Path $PSScriptRoot ('test-results\rust-store-compat\' + [Guid]::NewGuid().ToString('N'))
$null = New-Item -ItemType Directory -Path $scratch
$checker = Join-Path $scratch 'LegacyWire.exe'
$previousFixture = $env:SWITCHENV_LEGACY_WIRE_FIXTURE
$sources = @('Core.cs', 'Groups.cs', 'Moves.cs', 'Descriptions.cs', 'Store.cs', 'tests\LegacyWire.cs') |
    ForEach-Object { Join-Path $PSScriptRoot $_ }

try {
    & $compiler '/nologo' '/codepage:65001' '/reference:System.Runtime.Serialization.dll' ("/out:$checker") @sources
    if ($LASTEXITCODE -ne 0) { throw 'Could not compile the C# 0.2.3 compatibility check.' }
    & $checker seed $scratch
    if ($LASTEXITCODE -ne 0) { throw 'The C# store could not create a V1 fixture.' }
    $env:SWITCHENV_LEGACY_WIRE_FIXTURE = $scratch
    & $Cargo test --locked --manifest-path (Join-Path $PSScriptRoot 'Cargo.toml') --target x86_64-pc-windows-msvc --test migration real_csharp_roundtrip -- --ignored
    if ($LASTEXITCODE -ne 0) { throw 'The Rust store could not read or update the C# fixture.' }
    & $checker verify $scratch
    if ($LASTEXITCODE -ne 0) { throw 'The C# store could not read the Rust V2 output.' }
    Write-Output 'PASS C# V1 -> Rust recovery and V2 -> C# 0.2.3 state, journal, and profile export.'
} finally {
    $env:SWITCHENV_LEGACY_WIRE_FIXTURE = $previousFixture
}
