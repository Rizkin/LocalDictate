$ErrorActionPreference = 'Stop'

if (-not $env:LOCALAPPDATA) { throw 'LOCALAPPDATA is missing.' }

$release = Join-Path (Split-Path -Parent $PSScriptRoot) 'rust\target\release'
$install = Join-Path $env:LOCALAPPDATA 'Programs\LocalDictate'
$files = @('localdictate-tray.exe', 'localdictate.exe', 'moonshine.dll', 'onnxruntime.dll')

foreach ($file in $files) {
    $artifact = Get-Item -LiteralPath (Join-Path $release $file)
    if ($artifact.PSIsContainer -or $artifact.Length -eq 0) {
        throw "Invalid release artifact: $($artifact.FullName)"
    }
}

foreach ($file in $files) {
    $target = Join-Path $install $file
    if (Test-Path -LiteralPath $target -PathType Container) {
        throw "Expected an installed file at $target."
    }
}

foreach ($process in Get-Process -Name 'localdictate*' -ErrorAction SilentlyContinue) {
    if (-not $process.HasExited) {
        Stop-Process -Id $process.Id -ErrorAction Stop
        if (-not $process.WaitForExit(10000)) {
            throw "LocalDictate process $($process.Id) did not exit."
        }
    }
}

New-Item -ItemType Directory -Path $install -Force | Out-Null
$existing = @($files | Where-Object { Test-Path -LiteralPath (Join-Path $install $_) })
$backup = $null
if ($existing.Count -gt 0) {
    $backup = Join-Path $install "backup-$([DateTime]::UtcNow.ToString('yyyyMMdd-HHmmss-fffffff'))"
    New-Item -ItemType Directory -Path $backup | Out-Null
    foreach ($file in $existing) {
        Copy-Item -LiteralPath (Join-Path $install $file) -Destination (Join-Path $backup $file)
    }
}

$copied = [System.Collections.Generic.List[string]]::new()
try {
    foreach ($file in $files) {
        $copied.Add($file)
        Copy-Item -LiteralPath (Join-Path $release $file) -Destination (Join-Path $install $file) -Force
    }

    $tray = Join-Path $install 'localdictate-tray.exe'
    Start-Process -FilePath $tray -WorkingDirectory $install -WindowStyle Hidden
} catch {
    foreach ($file in $copied) {
        $target = Join-Path $install $file
        if ($file -in $existing) {
            Copy-Item -LiteralPath (Join-Path $backup $file) -Destination $target -Force
        } elseif (Test-Path -LiteralPath $target) {
            Remove-Item -LiteralPath $target
        }
    }
    throw
}

Write-Host "Deployed and launched $tray"
if ($backup) { Write-Host "Previous files backed up in $backup" }
