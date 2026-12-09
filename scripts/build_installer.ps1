# Builds installer\output\LocalDictate-Setup.exe
#
# Needs: Rust (cargo), Inno Setup (ISCC.exe), Visual Studio Build Tools (for the
# app-local VC++ runtime DLLs), moonshine.dll + onnxruntime.dll in dist-rust\
# (or the .venv moonshine_voice package), and the Moonshine small-streaming-en
# model (downloaded once by the Python package into %LOCALAPPDATA%\moonshine_voice).
#
# Usage:  powershell -ExecutionPolicy Bypass -File scripts\build_installer.ps1 [-Version 2.0.1]
param([string]$Version = "2.0.1")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$stage = Join-Path $root "installer\stage"

function Find-First($paths) { foreach ($p in $paths) { if ($p -and (Test-Path $p)) { return (Resolve-Path $p).Path } } return $null }

# 1. Release build
& cargo build --release --manifest-path (Join-Path $root "rust\Cargo.toml")
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

# 2. Locate inputs
$venvMs = Join-Path $root ".venv\Lib\site-packages\moonshine_voice"
$moonshineDll = Find-First @((Join-Path $root "dist-rust\moonshine.dll"), (Join-Path $venvMs "moonshine.dll"))
$onnxDll = Find-First @((Join-Path $root "dist-rust\onnxruntime.dll"), (Join-Path $venvMs "onnxruntime.dll"))
$model = Find-First @($env:LOCALDICTATE_MOONSHINE_MODEL_DIR,
    "$env:LOCALAPPDATA\moonshine_voice\moonshine_voice\Cache\download.moonshine.ai\model\small-streaming-en\quantized_26_11_02")
$crt = Get-ChildItem "${env:ProgramFiles(x86)}\Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT", "$env:ProgramFiles\Microsoft Visual Studio\*\*\VC\Redist\MSVC\*\x64\Microsoft.VC14*.CRT" -Directory -ErrorAction SilentlyContinue |
    Sort-Object FullName -Descending | Select-Object -First 1
$iscc = Find-First @("$env:LOCALAPPDATA\Programs\Inno Setup 7\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe", "${env:ProgramFiles(x86)}\Inno Setup 7\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 7\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe")
foreach ($pair in @(@("moonshine.dll", $moonshineDll), @("onnxruntime.dll", $onnxDll), @("Moonshine model", $model), @("VC++ redist", $crt), @("ISCC.exe", $iscc))) {
    if (-not $pair[1]) { throw "Missing: $($pair[0])" }
}

# 3. Stage
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force "$stage\models\small-streaming-en" | Out-Null
Copy-Item (Join-Path $root "rust\target\release\localdictate-tray.exe") $stage
Copy-Item $moonshineDll, $onnxDll $stage
Copy-Item (Join-Path $root "rust\assets\localdictate.ico") $stage
foreach ($dll in "vcruntime140.dll", "vcruntime140_1.dll", "msvcp140.dll", "msvcp140_1.dll") {
    Copy-Item (Join-Path $crt.FullName $dll) $stage
}
Copy-Item "$model\*" "$stage\models\small-streaming-en"

# 4. Compile installer
& $iscc "/DAppVersion=$Version" (Join-Path $root "installer\LocalDictate.iss")
if ($LASTEXITCODE -ne 0) { throw "ISCC failed" }
Get-Item (Join-Path $root "installer\output\LocalDictate-Setup.exe") | Select-Object FullName, Length
