param(
    [Parameter(Mandatory)][string]$Executable,
    [Parameter(Mandatory)][string]$Version,
    [Parameter(Mandatory)][string]$OutputDirectory
)
$ErrorActionPreference='Stop'
$tools=Join-Path $PSScriptRoot '..\target\installer-tools'
$null=New-Item -ItemType Directory -Path $tools -Force
$tools=(Resolve-Path -LiteralPath $tools).Path
function Get-VerifiedTool([string]$Name,[string]$Uri,[string]$Hash) {
    $path=Join-Path $tools $Name
    if(!(Test-Path -LiteralPath $path)){
        Invoke-WebRequest -Uri $Uri -OutFile $path -MaximumRetryCount 2 -TimeoutSec 120
    }
    if((Get-FileHash -LiteralPath $path).Hash -cne $Hash){throw "Unexpected SHA-256 for $Name"}
    $path
}
$archive=Get-VerifiedTool 'tools.innosetup.6.7.3.nupkg' 'https://api.nuget.org/v3-flatcontainer/tools.innosetup/6.7.3/tools.innosetup.6.7.3.nupkg' 'F780898E402FF80612CC8D9FCB8C6E02932BD1CB4C900FFDAA31F9341CFB49F4'
$language=Get-VerifiedTool 'ChineseSimplified-is-6_7_3.isl' 'https://raw.githubusercontent.com/jrsoftware/issrc/is-6_7_3/Files/Languages/Unofficial/ChineseSimplified.isl' '7D544B9BB1D142CFA11F2E5D3CC8ABE2E55F8E066C5124E3772675AA236E1278'
if($Version -notmatch '^\d+\.\d+\.\d+(-[A-Za-z0-9.-]+)?$'){throw 'Invalid application version.'}
if((Get-Item -LiteralPath $Executable).VersionInfo.ProductVersion -cne $Version){throw 'EXE metadata version mismatch.'}
$dir=Join-Path $tools ('compiler-'+[guid]::NewGuid().ToString('N'))
try {
    [IO.Compression.ZipFile]::ExtractToDirectory($archive,$dir)
    $iscc=Join-Path $dir 'tools\ISCC.exe'
    $source=(Resolve-Path -LiteralPath $Executable).Path
    $hash=(Get-FileHash -LiteralPath $source).Hash
    $numericVersion=($Version -split '-',2)[0]
    $script=Join-Path $PSScriptRoot 'SwitchEnvVar.iss'
    & $iscc '/Qp' "/DAppVersion=$Version" "/DNumericVersion=$numericVersion" "/DAppExe=$source" "/DPayloadHash=$hash" "/DChineseMessages=$language" "/O$OutputDirectory" $script
    if ($LASTEXITCODE){throw "Inno Setup compilation failed with exit code $LASTEXITCODE"}
    $out=Join-Path $OutputDirectory 'SwitchEnvVar-Setup-x64.exe'
    if(!(Test-Path -LiteralPath $out)){throw 'Missing installer.'}
    $out
} finally {
    if(Test-Path -LiteralPath $dir){
        $full=(Resolve-Path -LiteralPath $dir).Path
        if ((Split-Path -Parent $full) -eq $tools -and (Split-Path -Leaf $full) -cmatch '^compiler-[a-f0-9]{32}$'){
            Remove-Item -LiteralPath $full -Recurse -Force
        }
    }
}
