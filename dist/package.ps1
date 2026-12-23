# Package release binaries into the archive install.ps1 expects.
#   dist/package.ps1 <dir with bascule.exe, bascule-app.exe>  <out dir>  [<version>]
param([Parameter(Mandatory)] [string]$Bin, [Parameter(Mandatory)] [string]$Out, [string]$Version = '0.0.0')
$ErrorActionPreference = 'Stop'
$here = Split-Path $PSScriptRoot
$stage = Join-Path ([IO.Path]::GetTempPath()) "claude-bascule-package-$([guid]::NewGuid())"
New-Item -ItemType Directory -Force -Path $stage, $Out | Out-Null
try {
    Copy-Item (Join-Path $Bin 'bascule.exe'), (Join-Path $Bin 'bascule-app.exe') $stage
    Copy-Item -Recurse (Join-Path $here 'extension\chrome') (Join-Path $stage 'chrome-extension')
    # The browser extension says the app's version; the installer comes along, since it is what puts the
    # previous version back when this one does not last.
    $manifest = Join-Path $stage 'chrome-extension\manifest.json'
    $text = [IO.File]::ReadAllText($manifest) -replace '("version":\s*")[^"]*"', "`${1}$Version`""
    [IO.File]::WriteAllText($manifest, $text)
    Copy-Item (Join-Path $here 'dist\install.ps1') $stage
    Compress-Archive -Force -Path (Join-Path $stage '*') -DestinationPath (Join-Path $Out 'claude-bascule-windows-x86_64.zip')
} finally {
    Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
}
