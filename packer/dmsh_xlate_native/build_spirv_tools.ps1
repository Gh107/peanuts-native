# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
# Builds desktop SPIRV-Tools-shared (libSPIRV-Tools-shared.dll) on Windows.
# Pinned to the same Vulkan SDK tag as packer/dmsh_xlate_android/build_spirv_tools.sh.
# Usage: build_spirv_tools.ps1 -WorkDir <dir> [-Tag vulkan-sdk-1.4.363.0]
param(
    [Parameter(Mandatory = $true)]
    [string]$WorkDir,
    [string]$Tag = "vulkan-sdk-1.4.363.0"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

foreach ($tool in @("git", "cmake")) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) {
        throw "$tool is required on PATH."
    }
}

function Test-MsvcX64 {
    if (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) { return $false }
    if (-not (Get-Command link.exe -ErrorAction SilentlyContinue)) { return $false }
    if ($env:VSCMD_ARG_TGT_ARCH) { return ($env:VSCMD_ARG_TGT_ARCH -eq "x64") }
    $banner = (& cmd.exe /c "cl.exe 2>&1") -join "`n"
    return ($banner -match "\b(x64|AMD64)\b")
}

function Import-VsVars64 {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vcvars = $null
    if (Test-Path $vswhere) {
        $inst = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if ($inst) {
            $cand = Join-Path $inst "VC\Auxiliary\Build\vcvars64.bat"
            if (Test-Path $cand) { $vcvars = $cand }
        }
    }
    if (-not $vcvars) {
        foreach ($ver in @("18", "2022", "2019")) {
            foreach ($ed in @("BuildTools", "Community", "Professional", "Enterprise")) {
                $cand = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\$ver\$ed\VC\Auxiliary\Build\vcvars64.bat"
                if (Test-Path $cand) { $vcvars = $cand; break }
                $cand64 = "${env:ProgramFiles}\Microsoft Visual Studio\$ver\$ed\VC\Auxiliary\Build\vcvars64.bat"
                if (Test-Path $cand64) { $vcvars = $cand64; break }
            }
            if ($vcvars) { break }
        }
    }
    if (-not $vcvars) {
        throw "Visual Studio C++ Build Tools (vcvars64.bat) not found. Required for Ninja x64 builds."
    }
    Write-Host "Loading MSVC x64 environment from $vcvars"
    $envLines = cmd.exe /c "`"$vcvars`" >nul && set"
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to initialize MSVC environment via $vcvars"
    }
    foreach ($line in $envLines) {
        $idx = $line.IndexOf('=')
        if ($idx -gt 0) {
            [System.Environment]::SetEnvironmentVariable($line.Substring(0, $idx), $line.Substring($idx + 1), "Process")
        }
    }
    if (-not (Test-MsvcX64)) {
        throw "MSVC x64 toolchain (cl.exe/link.exe) still unavailable after loading $vcvars"
    }
}

function Assert-GitTag([string]$RepoDir, [string]$ExpectedTag) {
    $actual = (& git -C $RepoDir describe --tags --exact-match 2>$null)
    if ($LASTEXITCODE -ne 0 -or "$actual".Trim() -ne $ExpectedTag) {
        throw "$RepoDir is checked out at '$("$actual".Trim())', expected exact tag '$ExpectedTag'."
    }
}

$W = [System.IO.Path]::GetFullPath($WorkDir)
New-Item -ItemType Directory -Force -Path $W | Out-Null

$Src = Join-Path $W "src"
$Headers = Join-Path $Src "external\spirv-headers"
if (-not (Test-Path $Src)) {
    git clone --depth 1 -b $Tag https://github.com/KhronosGroup/SPIRV-Tools.git $Src
    if ($LASTEXITCODE -ne 0) { throw "git clone SPIRV-Tools ($Tag) failed." }
} else {
    Assert-GitTag $Src $Tag
}
if (-not (Test-Path $Headers)) {
    git clone --depth 1 -b $Tag https://github.com/KhronosGroup/SPIRV-Headers.git $Headers
    if ($LASTEXITCODE -ne 0) { throw "git clone SPIRV-Headers ($Tag) failed." }
} else {
    Assert-GitTag $Headers $Tag
}

$BuildDir = Join-Path $W "build-win"
$useNinja = [bool](Get-Command ninja -ErrorAction SilentlyContinue)
if ($useNinja -and -not (Test-MsvcX64)) {
    Import-VsVars64
}
$genArgs = if ($useNinja) { @("-G", "Ninja") } else { @("-A", "x64") }

$sw = [System.Diagnostics.Stopwatch]::StartNew()
cmake -S $Src -B $BuildDir @genArgs `
    -DCMAKE_BUILD_TYPE=Release `
    -DSPIRV_SKIP_TESTS=ON `
    -DSPIRV_WERROR=OFF
if ($LASTEXITCODE -ne 0) { throw "cmake configure failed." }

cmake --build $BuildDir --config Release --target SPIRV-Tools-shared --parallel
if ($LASTEXITCODE -ne 0) { throw "cmake build SPIRV-Tools-shared failed." }
$sw.Stop()

$candidates = @(
    (Join-Path $BuildDir "source\Release\SPIRV-Tools-shared.dll"),
    (Join-Path $BuildDir "source\SPIRV-Tools-shared.dll"),
    (Join-Path $BuildDir "source\Release\libSPIRV-Tools-shared.dll"),
    (Join-Path $BuildDir "source\libSPIRV-Tools-shared.dll")
)
$built = $candidates | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $built) {
    throw "Built SPIRV-Tools-shared.dll not found under $BuildDir."
}

$outDll = Join-Path $W "libSPIRV-Tools-shared.dll"
Copy-Item -Force $built $outDll
$size = (Get-Item $outDll).Length
Write-Host ("Built {0} ({1:N0} bytes, {2:F2} s, tag {3})" -f $outDll, $size, $sw.Elapsed.TotalSeconds, $Tag)
