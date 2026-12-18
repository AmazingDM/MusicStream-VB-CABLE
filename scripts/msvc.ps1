# Configure MSVC + Windows SDK for the Rust msvc target in this PowerShell session.
# Usage: . .\msvc.ps1
$__oldEap = $ErrorActionPreference
$ErrorActionPreference = 'Stop'

$pf86 = ${env:ProgramFiles(x86)}
$pf = $env:ProgramFiles
$vswhere = "$pf86\Microsoft Visual Studio\Installer\vswhere.exe"
$vsDir = $null
if (Test-Path $vswhere) {
    $vsDir = & $vswhere -all -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath |
        Where-Object { Test-Path (Join-Path $_ 'VC\Auxiliary\Build\vcvars64.bat') } |
        Select-Object -First 1
}
if (-not $vsDir) {
    $vsDir = @(
        "$pf86\Microsoft Visual Studio\2022\BuildTools"
        "$pf\Microsoft Visual Studio\2022\Community"
    ) | Where-Object { Test-Path (Join-Path $_ 'VC\Auxiliary\Build\vcvars64.bat') } | Select-Object -First 1
}
if (-not $vsDir) { throw 'Visual Studio C++ tools not found' }

$msvcRoot = Get-ChildItem (Join-Path $vsDir 'VC\Tools\MSVC') -Directory |
    Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
$sdkRoot = (Get-ItemProperty "HKLM:\SOFTWARE\Microsoft\Windows Kits\Installed Roots").KitsRoot10
$sdkVer = Get-ChildItem (Join-Path $sdkRoot 'Lib') -Directory -Filter '10.*' |
    Where-Object {
        (Test-Path -LiteralPath "$sdkRoot\bin\$($_.Name)\x64\rc.exe") -and
        (Test-Path -LiteralPath "$($_.FullName)\um\x64\winsqlite3.lib") -and
        (Test-Path -LiteralPath "$($_.FullName)\ucrt\x64\libucrt.lib")
    } | Sort-Object { [version]$_.Name } -Descending | Select-Object -First 1
if (-not $sdkVer) { throw 'Windows SDK with rc.exe, winsqlite3.lib and static UCRT not found' }

$env:Path = @(
    "$($msvcRoot.FullName)\bin\Hostx64\x64"
    "$($sdkRoot)\bin\$($sdkVer.Name)\x64"
    "$env:Path"
) -join ';'

$env:LIB = @(
    "$($msvcRoot.FullName)\lib\x64"
    "$($sdkRoot)\Lib\$($sdkVer.Name)\ucrt\x64"
    "$($sdkRoot)\Lib\$($sdkVer.Name)\um\x64"
) -join ';'

$env:INCLUDE = @(
    "$($msvcRoot.FullName)\include"
    "$($sdkRoot)\Include\$($sdkVer.Name)\ucrt"
    "$($sdkRoot)\Include\$($sdkVer.Name)\um"
    "$($sdkRoot)\Include\$($sdkVer.Name)\shared"
    "$($sdkRoot)\Include\$($sdkVer.Name)\winrt"
    "$($sdkRoot)\Include\$($sdkVer.Name)\cppwinrt"
) -join ';'

Write-Host "MSVC: $($msvcRoot.Name)  SDK: $($sdkVer.Name)"
$ErrorActionPreference = $__oldEap
