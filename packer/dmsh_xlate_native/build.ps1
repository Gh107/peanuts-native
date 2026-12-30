# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
# Builds the desktop NativeAOT translator shared library (libdmsh_xlate.dll) on Windows.
# Usage: build.ps1 -OutDir <dir> [-Rid win-x64]
param(
    [Parameter(Mandatory = $true)]
    [string]$OutDir,
    [string]$Rid = "win-x64"
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$Here = $PSScriptRoot
$Proj = Join-Path $Here "dmsh_xlate_native.csproj"
$TreePy = [System.IO.Path]::GetFullPath((Join-Path $Here "../xlate_tree.py"))

if (-not (Get-Command dotnet -ErrorAction SilentlyContinue)) {
    throw "dotnet SDK 10.0 is required on PATH."
}

# Locate a real Python 3 interpreter (avoid the WindowsApps store stub).
function Find-Python3 {
    foreach ($cand in @("python", "py", "python3")) {
        $cmd = Get-Command $cand -ErrorAction SilentlyContinue
        if (-not $cmd) { continue }
        $argsList = if ($cand -eq "py") { @("-3", "-c", "import sys; print(sys.version_info[0])") } else { @("-c", "import sys; print(sys.version_info[0])") }
        try {
            $out = & $cmd.Source @argsList 2>$null
            if ($LASTEXITCODE -eq 0 -and "$out".Trim() -eq "3") {
                return @{ Exe = $cmd.Source; Args = $(if ($cand -eq "py") { @("-3") } else { @() }) }
            }
        } catch {
            continue
        }
    }
    throw "Python 3 is required to compute obj/tree.sha via packer/xlate_tree.py."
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
        throw "Visual Studio C++ Build Tools (vcvars64.bat) not found. NativeAOT requires the x64 MSVC linker."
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

if (-not (Test-MsvcX64)) {
    Import-VsVars64
}

$py = Find-Python3
$env:PYTHONUTF8 = "1"
$objDir = Join-Path $Here "obj"
New-Item -ItemType Directory -Force -Path $objDir | Out-Null
$treeSha = (& $py.Exe @($py.Args) $TreePy).Trim()
if ($LASTEXITCODE -ne 0 -or $treeSha -notmatch '^[0-9a-f]{16}$') {
    throw "Failed to compute tree SHA from $TreePy (got '$treeSha')."
}
[System.IO.File]::WriteAllText((Join-Path $objDir "tree.sha"), "$treeSha`n", [System.Text.UTF8Encoding]::new($false))

$OutFull = [System.IO.Path]::GetFullPath($OutDir)
New-Item -ItemType Directory -Force -Path $OutFull | Out-Null

$sw = [System.Diagnostics.Stopwatch]::StartNew()
$nativeObj = Join-Path $objDir "Release\net10.0\$Rid\native"
if (Test-Path $nativeObj) { Remove-Item -Recurse -Force $nativeObj }

dotnet publish $Proj -c Release -r $Rid -nologo -o $OutFull
if ($LASTEXITCODE -ne 0) {
    throw "dotnet publish failed with exit code $LASTEXITCODE."
}
$sw.Stop()

switch -Regex ($Rid) {
    "^win-"   { $built = "dmsh_xlate.dll";   $final = "libdmsh_xlate.dll" }
    "^linux-" { $built = "dmsh_xlate.so";    $final = "libdmsh_xlate.so" }
    "^osx-"   { $built = "dmsh_xlate.dylib"; $final = "libdmsh_xlate.dylib" }
    default   { throw "Unsupported RID: $Rid" }
}

$builtPath = Join-Path $OutFull $built
$finalPath = Join-Path $OutFull $final
if (-not (Test-Path $builtPath)) {
    throw "Expected NativeAOT output missing: $builtPath"
}
Move-Item -Force $builtPath $finalPath

foreach ($sidecar in @("dmsh_xlate.pdb", "dmsh_xlate.lib", "dmsh_xlate.exp", "libdmsh_xlate.pdb", "libdmsh_xlate.lib", "libdmsh_xlate.exp")) {
    $sp = Join-Path $OutFull $sidecar
    if (Test-Path $sp) { Remove-Item -Force $sp }
}

& $py.Exe @($py.Args) $TreePy --check-lib $finalPath
if ($LASTEXITCODE -ne 0) {
    throw "xlate_tree.py --check-lib failed for $finalPath"
}

$size = (Get-Item $finalPath).Length
Write-Host ("Built {0} ({1:N0} bytes, {2:F2} s, tree {3})" -f $finalPath, $size, $sw.Elapsed.TotalSeconds, $treeSha)
