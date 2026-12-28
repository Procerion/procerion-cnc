# Builds the CNC package org.procerion.cnc from its own workspace cnc/: the CNC tool Studio starts
# for a project and as the engine's setup (procerion-cnc), the operator panel
# (procerion-cnc-panel) into packages/org.procerion.cnc/bin/, and the CNC engine the runtime starts
# beside itself (procerion-cnc-engine) into bin/service/<target>/: for this computer (the runtime
# Studio starts with "Simulate") and, with Zig and cargo-zigbuild as for the runtime, for the WAGO
# PFC200 (linux-arm). Studio installs the engine on a PLC over the control port when a program
# uses it. -NoArm builds only for this computer.
param([switch]$NoArm)
$ErrorActionPreference = 'Stop'
# This computer as the packages name it: windows-x86_64, linux-x86_64, macos-aarch64 or macos-x86_64.
$hostTarget = if ($IsMacOS) {
    if ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq 'Arm64') { 'macos-aarch64' } else { 'macos-x86_64' }
} else { 'linux-x86_64' }
$projectRoot = Split-Path -Parent $PSScriptRoot
$target = 'armv7-unknown-linux-gnueabihf'
$glibc = '2.28'
Push-Location $projectRoot
try {
    $bin = Join-Path $projectRoot 'packages/org.procerion.cnc/bin'
    cargo build --release --locked --manifest-path cnc/Cargo.toml
    if ($LASTEXITCODE -ne 0) { throw 'Building the CNC tools failed.' }
    $windows = [System.Environment]::OSVersion.Platform -eq 'Win32NT'
    $suffix = if ($windows) { '.exe' } else { '' }
    $tools = if ($IsMacOS) { Join-Path $bin $hostTarget } else { $bin }
    New-Item -ItemType Directory -Path $tools -Force | Out-Null
    foreach ($name in 'procerion-cnc', 'procerion-cnc-panel') {
        Copy-Item -LiteralPath (Join-Path $projectRoot "cnc/target/release/$name$suffix") -Destination (Join-Path $tools "$name$suffix") -Force
    }
    $here = Join-Path $bin $(if ($windows) { 'service/windows-x86_64' } else { "service/$hostTarget" })
    New-Item -ItemType Directory -Path $here -Force | Out-Null
    Copy-Item -LiteralPath (Join-Path $projectRoot "cnc/target/release/procerion-cnc-engine$suffix") -Destination (Join-Path $here "procerion-cnc-engine$suffix") -Force
    if (-not $NoArm) {
        $zig = (& (Join-Path $PSScriptRoot 'install-zig.ps1') -ToolRoot (Join-Path $projectRoot '.studio/toolchains') | Select-Object -Last 1)
        $env:PATH = (Split-Path -Parent (Resolve-Path $zig)) + [IO.Path]::PathSeparator + $env:PATH
        if (-not ((rustup target list --installed) -contains $target)) {
            rustup target add $target
            if ($LASTEXITCODE -ne 0) { throw "Could not install the Rust target $target." }
        }
        if (-not (Get-Command cargo-zigbuild -ErrorAction SilentlyContinue)) {
            cargo install cargo-zigbuild --version 0.24.1 --locked
            if ($LASTEXITCODE -ne 0) { throw 'Could not install cargo-zigbuild.' }
        }
        # The short 8.3 path: cargo-zigbuild's wrappers cannot start from a path with spaces.
        $cache = Join-Path $env:LOCALAPPDATA 'cargo-zigbuild'
        New-Item -ItemType Directory -Path $cache -Force | Out-Null
        $env:CARGO_ZIGBUILD_CACHE_DIR = (New-Object -ComObject Scripting.FileSystemObject).GetFolder($cache).ShortPath
        cargo zigbuild --release --locked --manifest-path cnc/Cargo.toml -p procerion-cnc-engine --target "$target.$glibc"
        if ($LASTEXITCODE -ne 0) { throw 'Cross-compiling the CNC engine failed.' }
        $arm = Join-Path $bin 'service/linux-arm'
        New-Item -ItemType Directory -Path $arm -Force | Out-Null
        Copy-Item -LiteralPath (Join-Path $projectRoot "cnc/target/$target/release/procerion-cnc-engine") -Destination (Join-Path $arm 'procerion-cnc-engine') -Force
    }
    # Procerion's licences and the notices of the third-party parts go with the package.
    foreach ($file in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'THIRD-PARTY-NOTICES.md') {
        Copy-Item -LiteralPath (Join-Path $projectRoot $file) -Destination (Join-Path $bin $file) -Force
    }
    Write-Output "The CNC package is built: $bin"
} finally { Pop-Location }
