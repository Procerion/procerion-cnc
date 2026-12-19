# Installs Zig 0.17.1 into <ToolRoot>/zig-0.17.1 if it is missing, from the verified release
# archive. Zig is the cross compiler for Linux targets such as WAGO PFC200 (armhf): it builds
# the runtime (with cargo-zigbuild) and the program libraries (zig c++), on Windows without
# Docker or a vendor SDK. Prints the path to zig.exe.
param([Parameter(Mandatory = $true)][string]$ToolRoot)
$ErrorActionPreference = 'Stop'
$version = '0.17.1'
$toolRoot = Join-Path $ToolRoot "zig-$version"
$zig = Join-Path $toolRoot "zig-x86_64-windows-$version/zig.exe"
if (Test-Path -LiteralPath $zig) { Write-Output $zig; exit 0 }
New-Item -ItemType Directory -Path $toolRoot -Force | Out-Null
$archive = Join-Path $toolRoot "zig-x86_64-windows-$version.zip"
Write-Host "Downloading Zig $version"
$ProgressPreference = 'SilentlyContinue'
Invoke-WebRequest "https://ziglang.org/download/$version/zig-x86_64-windows-$version.zip" -OutFile $archive
if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne 'B03F477A1943673E02ACA0F570E8030DFFD536CE1F45CBC4D3326EC31159562E') {
    Remove-Item -LiteralPath $archive -Force
    throw 'The Zig archive differs from the verified release.'
}
Expand-Archive -LiteralPath $archive -DestinationPath $toolRoot -Force
Remove-Item -LiteralPath $archive -Force
if (-not (Test-Path -LiteralPath $zig)) { throw "$zig was not found after unpacking." }
Write-Output $zig
