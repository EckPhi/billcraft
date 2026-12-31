# Builds the Windows installer with Inno Setup 6.
param(
    [Parameter(Mandatory)] [string] $Binary,
    [Parameter(Mandatory)] [string] $Installer,
    [Parameter(Mandatory)] [string] $Cosign
)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$root = Split-Path $PSScriptRoot
$Binary = (Resolve-Path $Binary).Path
$Installer = [IO.Path]::GetFullPath($Installer, (Get-Location).Path)
# The app has no console, so PowerShell only waits for it when it reads the output.
$version = (& $Binary --version | Out-String).Trim() -replace '^billcraft ', ''
if ($version -notmatch '^\d+\.\d+\.\d+') { throw "Unexpected version: $version" }
$fileVersion = $Matches[0]

$staging = Join-Path ([IO.Path]::GetTempPath()) "billcraft-$(New-Guid)"
New-Item -ItemType Directory $staging | Out-Null
try {
    Copy-Item $Binary (Join-Path $staging 'billcraft.exe')
    Copy-Item $Cosign (Join-Path $staging 'billcraft-cosign.exe')
    Copy-Item "$root/assets/licenses/cosign.txt" (Join-Path $staging 'Cosign-LICENSE.txt')
    Copy-Item "$root/assets/licenses/noto-sans.txt" (Join-Path $staging 'Noto-Sans-LICENSE.txt')

    # A new Windows does not have the Visual C++ runtime. Microsoft allows apps to bring it along.
    $runtime = Get-ChildItem "$env:ProgramFiles\Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT" -Directory |
        Sort-Object { [version] $_.Parent.Parent.Name } | Select-Object -Last 1
    foreach ($file in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll') {
        Copy-Item (Join-Path $runtime $file) $staging
    }
    $dumpbin = Get-ChildItem "$env:ProgramFiles\Microsoft Visual Studio\*\*\VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe" | Select-Object -Last 1
    foreach ($file in & $dumpbin /nologo /dependents $Binary | Select-String '^\s+((vcruntime|msvcp|vcomp|concrt)\S*\.dll)\s*$') {
        $name = $file.Matches[0].Groups[1].Value
        if (-not (Test-Path (Join-Path $staging $name))) { throw "The installer does not have $name" }
    }

    $compiler = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
    & $compiler /Q "/DVersion=$version" "/DFileVersion=$fileVersion" "/DRoot=$root" "/DStaging=$staging" `
        "/DOutputDir=$(Split-Path $Installer)" "/DOutputName=$([IO.Path]::GetFileNameWithoutExtension($Installer))" `
        "$root/packaging/windows/billcraft.iss"
} finally {
    Remove-Item -Recurse -Force $staging
}
Get-Item $Installer
