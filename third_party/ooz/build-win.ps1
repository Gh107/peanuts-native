# SPDX-License-Identifier: GPL-3.0-only
# Copyright (C) 2026 davdxpx
# Builds unoodle.exe on Windows (x64) from the pinned upstream ooz sources in this folder.
# Keeps all 9 files in build.sh's SOURCES list untouched (app/build.gradle nxPackUnoodleCheck verifies their digest).
# Copies sources to a temp directory, verifies SHA-256 of kraken.cpp and stdafx.h, applies ooz-port.patch,
# ooz-guards.patch, ooz-multiarrays.patch, and Windows-only ooz-win.patch (adds _O_BINARY stdin/stdout mode,
# VirtualAlloc guard pages, and MSVC compatibility), then compiles with MSVC cl.exe.
# Usage: build-win.ps1 -OutExe <path\to\unoodle.exe>
param(
    [Parameter(Mandatory = $true)]
    [string]$OutExe
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$Z = $PSScriptRoot
$PinnedHashes = @{
    "kraken.cpp" = "20c48a30db54efa7681f8c9c674f2a16f081373872d033885a6fdf244b9cff01"
    "stdafx.h"   = "92b798615ee1ac90ed53a2685fc62dfbe7133d5ba69e567733d8081d420cf701"
}
$Sources = @(
    "kraken.cpp", "stdafx.h", "unoodle.cpp",
    "ooz-port.patch", "ooz-guards.patch", "ooz-multiarrays.patch",
    "ooz-arm64.patch", "ooz_neon.h", "build.sh"
)

function Get-Sha256Hex([string]$Path) {
    return (Get-FileHash -Algorithm SHA256 -Path $Path).Hash.ToLowerInvariant()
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
        throw "unoodle: Visual Studio C++ Build Tools (vcvars64.bat) not found."
    }
    Write-Host "Loading MSVC x64 environment from $vcvars"
    $envLines = cmd.exe /c "`"$vcvars`" >nul && set"
    if ($LASTEXITCODE -ne 0) { throw "Failed to initialize MSVC environment via $vcvars" }
    foreach ($line in $envLines) {
        $idx = $line.IndexOf('=')
        if ($idx -gt 0) {
            [System.Environment]::SetEnvironmentVariable($line.Substring(0, $idx), $line.Substring($idx + 1), "Process")
        }
    }
    if (-not (Test-MsvcX64)) {
        throw "unoodle: MSVC x64 toolchain (cl.exe/link.exe) still unavailable after loading $vcvars"
    }
}

foreach ($entry in $PinnedHashes.GetEnumerator()) {
    $p = Join-Path $Z $entry.Key
    $got = Get-Sha256Hex $p
    if ($got -ne $entry.Value) {
        throw "unoodle: $p is not the pinned upstream file (expected sha256 $($entry.Value), got $got)"
    }
}

# Compute the exact same UNOODLE_SOURCE digest as build.sh.
$sha = [System.Security.Cryptography.SHA256]::Create()
try {
    foreach ($f in $Sources) {
        $bytes = [System.IO.File]::ReadAllBytes((Join-Path $Z $f))
        [void]$sha.TransformBlock($bytes, 0, $bytes.Length, $null, 0)
    }
    [void]$sha.TransformFinalBlock([byte[]]@(), 0, 0)
    $srcSha = [System.BitConverter]::ToString($sha.Hash).Replace("-", "").ToLowerInvariant()
} finally {
    $sha.Dispose()
}

# Locate patch.exe (PATH or Git for Windows).
$patchCmd = Get-Command patch.exe -ErrorAction SilentlyContinue
if (-not $patchCmd) { $patchCmd = Get-Command patch -ErrorAction SilentlyContinue }
$patchExe = if ($patchCmd) {
    $patchCmd.Source
} elseif (Test-Path "C:\Program Files\Git\usr\bin\patch.exe") {
    "C:\Program Files\Git\usr\bin\patch.exe"
} else {
    throw "unoodle: patch.exe is required (install Git for Windows or put patch on PATH)."
}

if (-not (Test-MsvcX64)) {
    Import-VsVars64
}

$OutFull = [System.IO.Path]::GetFullPath($OutExe)
$OutDir = Split-Path -Parent $OutFull
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$Stage = "$OutFull.src"
$tmpOut = "$OutFull.tmp"
if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
New-Item -ItemType Directory -Force -Path $Stage | Out-Null

try {
    foreach ($f in @("kraken.cpp", "stdafx.h", "unoodle.cpp")) {
        Copy-Item -Force (Join-Path $Z $f) (Join-Path $Stage $f)
    }

    foreach ($p in @("ooz-port.patch", "ooz-guards.patch", "ooz-multiarrays.patch", "ooz-win.patch")) {
        $patchBytes = [System.IO.File]::ReadAllBytes((Join-Path $Z $p))
        $psi = [System.Diagnostics.ProcessStartInfo]::new($patchExe)
        $psi.Arguments = "-s -d `"$Stage`" -p1 --binary --no-backup-if-mismatch"
        $psi.RedirectStandardInput = $true
        $psi.RedirectStandardError = $true
        $psi.UseShellExecute = $false
        $proc = [System.Diagnostics.Process]::Start($psi)
        try {
            $proc.StandardInput.BaseStream.Write($patchBytes, 0, $patchBytes.Length)
            $proc.StandardInput.BaseStream.Flush()
            $proc.StandardInput.BaseStream.Close()
            $err = $proc.StandardError.ReadToEnd()
            $proc.WaitForExit()
            if ($proc.ExitCode -ne 0) {
                throw "unoodle: failed applying $p (exit $($proc.ExitCode)): $err"
            }
        } finally {
            $proc.Dispose()
        }
    }

    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    Push-Location $Stage
    try {
        # Note: relative source names keep build-machine paths out of the binary.
        # MSVC does not perform TBAA strict aliasing and wraps signed integer overflow natively.
        & cl.exe /nologo /O2 /MT /W0 /EHsc /I. `
            /DUNOODLE_NO_TARGETVER /DUNOODLE_NO_KRAKEN_MAIN `
            "/DUNOODLE_SOURCE=\`"$srcSha\`"" `
            unoodle.cpp kraken.cpp `
            "/Fe:$tmpOut" `
            /link /OPT:REF /OPT:ICF /INCREMENTAL:NO
        if ($LASTEXITCODE -ne 0) {
            throw "unoodle: cl.exe failed with exit code $LASTEXITCODE"
        }
    } finally {
        Pop-Location
    }
    $sw.Stop()

    Move-Item -Force $tmpOut $OutFull
    $size = (Get-Item $OutFull).Length
    Write-Host ("Built {0} ({1:N0} bytes, {2:F2} s, unoodle_source={3})" -f $OutFull, $size, $sw.Elapsed.TotalSeconds, $srcSha)
} finally {
    if (Test-Path $Stage) { Remove-Item -Recurse -Force $Stage }
    foreach ($sidecar in @($tmpOut, "$OutFull.lib", "$OutFull.exp", "$tmpOut.lib", "$tmpOut.exp")) {
        if (Test-Path $sidecar) { Remove-Item -Force $sidecar }
    }
}
