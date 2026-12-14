param([string]$Tag)

$ErrorActionPreference = 'Stop'
Push-Location -LiteralPath $PSScriptRoot
try {
    $metadata = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw 'Could not read Cargo package metadata.' }
    $metadata = $metadata | ConvertFrom-Json
    $version = ($metadata.packages | Where-Object name -eq 'switchenvvar').version
    if (!$version -or $version.Contains('+')) { throw 'Release builds require a version without build metadata.' }
    if ($Tag -and $Tag -cne "v$version") { throw "Tag $Tag must match Cargo package version v$version." }

    $target = 'x86_64-pc-windows-msvc'
    & cargo build --locked --release --features windows-integration --target $target --bin SwitchEnv
    if ($LASTEXITCODE -ne 0) { throw 'Windows x64 release compilation failed.' }
    $executable = Join-Path $metadata.target_directory "$target/release/SwitchEnv.exe"
    $output = Join-Path $PSScriptRoot 'dist'
    $null = New-Item -ItemType Directory -Path $output -Force
    $archive = Join-Path $output "SwitchEnvVar-$version-windows-x64-portable.zip"
    Compress-Archive -LiteralPath $executable,(Join-Path $PSScriptRoot 'LICENSE') -DestinationPath $archive -Force
    Copy-Item -LiteralPath $archive -Destination (Join-Path $output 'SwitchEnvVar-Portable-x64.zip') -Force
    & (Join-Path $PSScriptRoot 'installer\build.ps1') -Executable $executable -Version $version -OutputDirectory $output
    if ($LASTEXITCODE -ne 0) { throw 'Setup packaging failed.' }
    $archive
} finally {
    Pop-Location
}
