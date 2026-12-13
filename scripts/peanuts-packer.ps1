# Peanuts Native's packer on Windows: scripts\peanuts-packer.bat runs this. The same commands as scripts/peanuts-packer.command on macOS:
# on first use it finds a working environment (android/environment.yml: Python 3.14 with Tk, Capstone 5, lz4, zbic, spirv-val, the .NET 10 runtime) or makes one:
# it downloads micromamba (github.com/mamba-org/micromamba-releases) when there is none on PATH, and the packages from conda-forge, about 400 MB in all,
# into <folder>\peanuts\ (asked once). The environment's path is remembered in .peanuts-env in the repository (not committed). Usage:
#   scripts\peanuts-packer.bat                       the window
#   scripts\peanuts-packer.bat pack <game> [...]     scripts/pack_android.py <game folder | .nup file> [its options]
#   scripts\peanuts-packer.bat check                 check the environment's tools
#   scripts\peanuts-packer.bat setup [<folder>]      make (or remake) the environment in <folder>\peanuts\
#   scripts\peanuts-packer.bat python [...]          the environment's Python, set up as for the packer
# Environment: PEANUTS_ENV names the environment to use (the prefix of a conda environment made from android/environment.yml).
# One made before the rename (BANANATIVE_ENV, .bananative-env, <folder>\bananative\) is found and used where it is: a conda environment cannot move.
$ErrorActionPreference = 'Stop'
$Repo = Split-Path -Parent $PSScriptRoot
$Conf = Join-Path $Repo '.peanuts-env'
$OldConf = Join-Path $Repo '.bananative-env'   # where it was remembered before the rename
$Yml = Join-Path $Repo 'android\environment.yml'
$Check = Join-Path $Repo 'scripts\packer_env.py'

function Say([string]$m) { [Console]::Error.WriteLine($m) }
function Die([string]$m) { Say "[RED] $m"; exit 1 }
function Remembered { foreach ($c in $Conf, $OldConf) { if (Test-Path $c) { return (Get-Content $c -TotalCount 1).Trim() } } return '' }

function Test-Usable([string]$e) {   # an environment whose Python runs and whose tools pass packer_env.py's check
    if (-not $e) { return $false }
    $py = Join-Path $e 'python.exe'
    if (-not (Test-Path $py)) { return $false }
    & $py $Check --quiet *> $null
    return ($LASTEXITCODE -eq 0)
}

function Find-Env {   # PEANUTS_ENV, the remembered one, an active conda environment, then a micromamba / conda environment named peanuts* (or bananative*, made before the rename)
    foreach ($e in @($env:PEANUTS_ENV, $env:BANANATIVE_ENV, (Remembered), $env:CONDA_PREFIX)) { if (Test-Usable $e) { return $e } }   # BANANATIVE_ENV: set before the rename
    foreach ($mm in 'micromamba', 'mamba', 'conda') {
        if (-not (Get-Command $mm -ErrorAction SilentlyContinue)) { continue }
        $list = & $mm env list 2>$null
        foreach ($line in $list) {
            $e = ($line -split '\s+' | Where-Object { $_ })[-1]
            if ($e -match '\\(peanuts|bananative)[^\\]*$' -and (Test-Usable $e)) { return $e }
        }
    }
    return $null
}

function Get-Micromamba([string]$base) {   # one on PATH, one downloaded earlier into <base>, else downloaded now
    $c = Get-Command micromamba -ErrorAction SilentlyContinue
    if ($c) { return $c.Source }
    $exe = Join-Path $base 'micromamba.exe'
    if (Test-Path $exe) { return $exe }
    Say "downloading micromamba (win-64) into $base"
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $ProgressPreference = 'SilentlyContinue'
    try { Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/mamba-org/micromamba-releases/releases/latest/download/micromamba-win-64' -OutFile "$exe.part" }
    catch { Die "the download failed: $_" }
    Move-Item -Force "$exe.part" $exe
    return $exe
}

function Invoke-Setup([string]$folder) {   # make the environment in <folder>\peanuts\env (asked when no folder is given)
    if (-not $folder) {
        $def = Split-Path -Parent $Repo
        Say 'The packer needs its tools (Python 3.14, spirv-val, the .NET 10 runtime: about 400 MB).'
        Say 'They go into <folder>\peanuts\. The drive with your game dumps is a good place.'
        $folder = Read-Host "Folder [$def]"
        if (-not $folder) { $folder = $def }
    }
    if (-not (Test-Path -PathType Container $folder)) { Die "no folder $folder" }
    $root = (Resolve-Path $folder).Path; $base = Join-Path $root 'peanuts'
    if (-not (Test-Path $base) -and (Test-Path (Join-Path $root 'bananative'))) { $base = Join-Path $root 'bananative' }   # a setup from before the rename: its downloads are used again
    New-Item -ItemType Directory -Force $base | Out-Null
    $mm = Get-Micromamba $base
    $envDir = Join-Path $base 'env'
    Say "making the environment $envDir from android\environment.yml (a few minutes)"
    $env:MAMBA_ROOT_PREFIX = Join-Path $base 'mamba'; $env:PIP_CACHE_DIR = Join-Path $base 'mamba\pip'
    & $mm create -y -p $envDir -f $Yml | Out-Host
    if ($LASTEXITCODE -ne 0) { Die 'micromamba create failed' }
    if (-not (Test-Usable $envDir)) { & (Join-Path $envDir 'python.exe') $Check | Out-Host; Die "the new environment's tools do not all work (above)" }
    Set-Content -Path $Conf -Value $envDir -Encoding ascii
    Say "ready: $envDir"
    return $envDir
}

$cmd = if ($args.Count -gt 0) { $args[0] } else { 'gui' }
$rest = @(if ($args.Count -gt 1) { $args[1..($args.Count - 1)] })   # @(): an if's one result comes out as a string, and @rest would pass its letters
if ($cmd -eq 'setup') { Invoke-Setup ($(if ($rest.Count) { $rest[0] } else { '' })) | Out-Null; exit 0 }

$envDir = Find-Env
if ($envDir) {
    if ((Remembered) -ne $envDir -or -not (Test-Path $Conf)) { Set-Content -Path $Conf -Value $envDir -Encoding ascii }
} else {
    $old = Remembered
    if ($old -and (Test-Path (Join-Path $old 'python.exe'))) { Say "the environment $old lacks a tool:"; & (Join-Path $old 'python.exe') $Check }
    if ($old -match '\\(peanuts|bananative)\\env$') { Say 'remaking it (its packages are cached)'; $envDir = Invoke-Setup (Split-Path -Parent (Split-Path -Parent $old)) }
    else { $envDir = Invoke-Setup '' }
}
$py = Join-Path $envDir 'python.exe'
$env:PATH = (@($envDir, (Join-Path $envDir 'Library\bin'), (Join-Path $envDir 'Scripts')) -join ';') + ';' + $env:PATH
$dn = Join-Path $envDir 'dotnet'
if (Test-Path $dn) { $env:DOTNET_ROOT = $dn }
switch ($cmd) {
    'gui' { & $py (Join-Path $Repo 'scripts\pack_gui.py') @rest }
    'pack' { & $py (Join-Path $Repo 'scripts\pack_android.py') @rest }
    'check' { & $py $Check }
    'python' { & $py @rest }
    default { Die "unknown command $cmd (gui, pack, check, setup, python)" }
}
exit $LASTEXITCODE
