<#
.SYNOPSIS
  Builds the release executable and the RustyKanali MSI installer.

.DESCRIPTION
  Needs the Rust toolchain and the .NET SDK. WiX is restored as a local
  .NET tool from dotnet-tools.json, so nothing is installed globally.
  Running this script accepts the WiX Toolset v7 EULA for the build.
  The MSI is written to target\installer.

.PARAMETER Arch
  The processor architecture: x64 (the default) or arm64. An arm64 build
  cross-compiles to aarch64-pc-windows-msvc, which needs the MSVC ARM64
  build tools and the rustup target.

.PARAMETER SkipCargo
  Package the existing release executable without building it.
#>
param(
    [ValidateSet('x64', 'arm64')]
    [string]$Arch = 'x64',
    [switch]$SkipCargo
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    # x64 builds for the host. arm64 names its target.
    $targetArgs = @()
    $releaseDir = 'target\release'
    if ($Arch -eq 'arm64') {
        $targetArgs = @('--target', 'aarch64-pc-windows-msvc')
        $releaseDir = 'target\aarch64-pc-windows-msvc\release'
    }

    if (-not $SkipCargo) {
        cargo build --release --locked @targetArgs
        if ($LASTEXITCODE -ne 0) { throw 'cargo build failed.' }
    }

    $metadata = cargo metadata --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'cargo metadata failed.' }
    $version = ($metadata.packages | Where-Object name -eq 'rustykanali').version
    # MSI versions are numeric. A prerelease such as 0.2.0-beta.1 installs as 0.2.0.
    $msiVersion = ($version -split '[-+]')[0]

    $executable = Join-Path $root "$releaseDir\RustyKanali.exe"
    if (-not (Test-Path $executable)) { throw "Missing $executable." }

    $output = Join-Path $root "target\installer\RustyKanali-$version-$Arch.msi"
    New-Item -ItemType Directory -Force (Split-Path $output) | Out-Null

    dotnet tool restore
    if ($LASTEXITCODE -ne 0) { throw 'dotnet tool restore failed.' }

    # The project maintainer accepted the WiX Toolset v7 EULA (Open Source
    # Maintenance Fee, https://wixtoolset.org/osmf/) for builds of this project.
    dotnet tool run wix -- build (Join-Path $PSScriptRoot 'RustyKanali.wxs') `
        -acceptEula wix7 `
        -arch $Arch `
        -d "Version=$msiVersion" `
        -d "Executable=$executable" `
        -d "Icon=$(Join-Path $root 'assets\branding\icon.ico')" `
        -o $output
    if ($LASTEXITCODE -ne 0) { throw 'wix build failed.' }

    Write-Host "Built $output"
}
finally {
    Pop-Location
}
