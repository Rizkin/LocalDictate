# Downloads moonshine.dll, onnxruntime.dll (into .venv) and the small-streaming
# English model (into the Moonshine cache under %LOCALAPPDATA%).
param([string]$MoonshineVersion = "0.1.6")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$py = Join-Path $root ".venv\Scripts\python.exe"
if (-not (Test-Path $py)) { python -m venv (Join-Path $root ".venv"); if ($LASTEXITCODE -ne 0) { throw "venv failed" } }
& $py -m pip install --quiet "moonshine-voice==$MoonshineVersion"
if ($LASTEXITCODE -ne 0) { throw "pip install failed" }
& $py -m moonshine_voice.download --stt --language en --model-arch 4
if ($LASTEXITCODE -ne 0) { throw "model download failed" }
