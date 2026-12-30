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

$W = [System.IO.Path]::GetFullPath($WorkDir)
New-Item -ItemType Directory -Force -Path $W | Out-Null

$Src = Join-Path $W "src"
$Headers = Join-Path $Src "external\spirv-headers"
if (-not (Test-Path $Src)) {
    git clone --depth 1 -b $Tag https://github.com/KhronosGroup/SPIRV-Tools.git $Src
    if ($LASTEXITCODE -ne 0) { throw "git clone SPIRV-Tools ($Tag) failed." }
}
if (-not (Test-Path $Headers)) {
    git clone --depth 1 -b $Tag https://github.com/KhronosGroup/SPIRV-Headers.git $Headers
    if ($LASTEXITCODE -ne 0) { throw "git clone SPIRV-Headers ($Tag) failed." }
}

$BuildDir = Join-Path $W "build-win"
$useNinja = [bool](Get-Command ninja -ErrorAction SilentlyContinue)
$genArgs = if ($useNinja) { @("-G", "Ninja") } else { @("-A", "x64") }

$sw = [System.Diagnostics.Stopwatch]::StartNew()
cmake -S $Src -B $BuildDir @genArgs `
    -DCMAKE_BUILD_TYPE=Release `
    -DSPIRV_SKIP_TESTS=ON `
    -DSPIRV_WERROR=OFF `
    -DBUILD_SHARED_LIBS=ON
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
