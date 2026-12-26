$ErrorActionPreference = 'Stop'
$bundle = Split-Path -Parent $PSScriptRoot
& (Join-Path $PSScriptRoot 'desktop.ps1') -Executable (Join-Path $bundle 'locall.exe')
& (Join-Path $PSScriptRoot 'locall-launch.exe') open @args
exit $LASTEXITCODE
