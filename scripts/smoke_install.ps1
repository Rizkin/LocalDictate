# Clean-machine check: install the built installer silently, confirm the Start
# Menu shortcut, transcribe a sample with only the bundled model, uninstall.
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$p = Start-Process (Join-Path $root "installer\output\LocalDictate-Setup.exe") -ArgumentList '/VERYSILENT','/SUPPRESSMSGBOXES','/TASKS=""' -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "installer exit $($p.ExitCode)" }
$app = "$env:LOCALAPPDATA\Programs\LocalDictate"
if (-not (Test-Path "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\LocalDictate.lnk")) { throw "no Start Menu shortcut" }
$cache = "$env:LOCALAPPDATA\moonshine_voice"
if (Test-Path $cache) { Rename-Item $cache moonshine_voice.hidden }
try {
    $wav = Join-Path $root ".venv\Lib\site-packages\moonshine_voice\assets\beckett.wav"
    $text = (& "$app\localdictate-tray.exe" --transcribe-wav $wav | Out-String).Trim()
} finally {
    if (Test-Path "$cache.hidden") { Rename-Item "$cache.hidden" moonshine_voice }
}
Write-Host "Transcript: $text"
if ($text -notmatch 'Fail better') { throw "unexpected transcript" }
$u = Start-Process "$app\unins000.exe" -ArgumentList '/VERYSILENT' -Wait -PassThru
if ($u.ExitCode -ne 0) { throw "uninstaller exit $($u.ExitCode)" }
Write-Host "Clean install smoke test passed."
