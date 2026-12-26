param(
  [string]$Executable,
  [string]$DataDir,
  [string]$Config
)
$ErrorActionPreference = 'Stop'
$exe = if ($Executable) { (Resolve-Path -LiteralPath $Executable).Path } else { Join-Path (Split-Path -Parent $PSScriptRoot) 'locall.exe' }
$launcher = Join-Path (Split-Path -Parent $exe) 'windows\locall-launch.exe'
$target = if (Test-Path -LiteralPath $launcher -PathType Leaf) { $launcher } else { $exe }

function Quote-Argument([string]$Value) {
  $escaped = [regex]::Replace($Value, '(\\*)"', '$1$1\"')
  '"' + [regex]::Replace($escaped, '(\\+)$', '$1$1') + '"'
}

$arguments = @('open')
if ($DataDir) { $arguments += @('--data-dir', (Resolve-Path -LiteralPath $DataDir).Path) }
if ($Config) { $arguments += @('--config', (Resolve-Path -LiteralPath $Config).Path) }
$launch = ($arguments | ForEach-Object { Quote-Argument $_ }) -join ' '
$protocol = 'HKCU:\Software\Classes\locall'
New-Item -Path "$protocol\shell\open\command" -Force | Out-Null
New-Item -Path "$protocol\DefaultIcon" -Force | Out-Null
Set-Item -Path "$protocol\DefaultIcon" -Value ('"' + $target + '",0')
Set-Item -Path $protocol -Value 'URL:Locall'
New-ItemProperty -Path $protocol -Name 'URL Protocol' -Value '' -PropertyType String -Force | Out-Null
Set-Item -Path "$protocol\shell\open\command" -Value ((Quote-Argument $target) + ' ' + $launch + ' "%1"')

$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut((Join-Path ([Environment]::GetFolderPath('Programs')) 'Locall.lnk'))
$shortcut.TargetPath = $target
$shortcut.IconLocation = "$target,0"
$shortcut.Arguments = $launch
if ($target -eq $exe) { $shortcut.WindowStyle = 7 }
$shortcut.Save()
