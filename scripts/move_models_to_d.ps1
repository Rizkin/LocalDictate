$ErrorActionPreference = 'Stop'

if (-not $env:LOCALAPPDATA) { throw 'LOCALAPPDATA is missing.' }
if (-not (Test-Path -LiteralPath 'D:\' -PathType Container)) { throw 'D:\ is unavailable.' }

$source = Join-Path $env:LOCALAPPDATA 'LocalDictate\models'
$destination = 'D:\LocalDictate\models'

function Get-ModelFiles([string] $root) {
    $pending = [System.Collections.Generic.Stack[string]]::new()
    $pending.Push($root)
    while ($pending.Count -gt 0) {
        $directory = Get-Item -LiteralPath ($pending.Pop()) -Force
        if (-not $directory.PSIsContainer -or ($directory.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "Expected a normal directory: $($directory.FullName)"
        }
        foreach ($item in Get-ChildItem -LiteralPath $directory.FullName -Force) {
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "Cannot safely copy a reparse point: $($item.FullName)"
            }
            if ($item.PSIsContainer) {
                $pending.Push($item.FullName)
            } else {
                $item
            }
        }
    }
}

if ([IO.Path]::GetFullPath($source) -eq [IO.Path]::GetFullPath($destination)) {
    throw 'Source and destination resolve to the same path.'
}
$source = (Get-Item -LiteralPath $source -Force).FullName
if (@(Get-ModelFiles $source).Count -eq 0) { throw "No model files found at $source." }

$destinationParent = Split-Path -Parent $destination
if (Test-Path -LiteralPath $destinationParent) {
    $parent = Get-Item -LiteralPath $destinationParent -Force
    if (-not $parent.PSIsContainer -or ($parent.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Expected a normal destination parent: $destinationParent"
    }
}
if (Test-Path -LiteralPath $destination) {
    Get-ModelFiles $destination | Out-Null
}

& robocopy.exe $source $destination /E /COPY:DAT /XJ /R:2 /W:1
if ($LASTEXITCODE -ge 8) { throw "Robocopy failed with exit code $LASTEXITCODE." }

$sourceFiles = @(Get-ModelFiles $source)
if ($sourceFiles.Count -eq 0) { throw 'Source files disappeared during the copy.' }
$sourceBytes = [int64]0
$copiedBytes = [int64]0
foreach ($file in $sourceFiles) {
    $relative = $file.FullName.Substring($source.Length).TrimStart('\')
    $current = Get-Item -LiteralPath $file.FullName -Force
    $copy = Get-Item -LiteralPath (Join-Path $destination $relative) -Force
    if ($current.PSIsContainer -or $copy.PSIsContainer -or $current.Length -ne $copy.Length) {
        throw "Byte count differs for $relative."
    }
    $sourceBytes += $current.Length
    $copiedBytes += $copy.Length
}

Write-Host "Verified $($sourceFiles.Count) files. Source $sourceBytes bytes. Destination $copiedBytes bytes for the same files."
$quotedSource = $source.Replace("'", "''")
Write-Host "After verifying the app loads the models from D:, optional manual cleanup:"
Write-Host "Remove-Item -LiteralPath '$quotedSource' -Recurse"
