#!/usr/bin/env bash
set -euo pipefail
mode=${1:-install}
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
version=${2:-}
destination=${3:-$HOME/Applications/Locall.app}
data_dir=${4:-}
config=${5:-}

apple_string() {
  local value=$1
  value=${value//\\/\\\\}
  value=${value//\"/\\\"}
  printf '"%s"' "$value"
}

source_file=$(mktemp -t locall-desktop)
trap 'rm -f -- "$source_file"' EXIT
{
  printf 'on run\n  my openLocall("")\nend run\n\non open location incoming\n  my openLocall(incoming)\nend open location\n\non openLocall(incoming)\n'
  if [[ "$mode" == bundle ]]; then
    printf '  set executablePath to (do shell script "/usr/bin/dirname " & quoted form of (POSIX path of (path to me))) & "/../locall"\n'
  elif [[ "$mode" == package ]]; then
    printf '  set executablePath to (POSIX path of (path to me)) & "/Contents/MacOS/locall"\n'
  elif [[ "$mode" == install ]]; then
    binary=${2:-$script_dir/../locall}
    [[ -x "$binary" ]] || { printf 'Missing executable: %s\n' "$binary" >&2; exit 1; }
    binary="$(cd -- "$(dirname -- "$binary")" && pwd)/$(basename -- "$binary")"
    version=$("$binary" --version)
    version=${version##* }
    printf '  set executablePath to '
    apple_string "$binary"
    printf '\n'
  else
    printf 'Usage: %s install [binary] [application.app] [data-directory] [config.json] | bundle|package version [application.app]\n' "$0" >&2
    exit 2
  fi
  printf '  set launchCommand to quoted form of executablePath\n'
  if [[ -n "$data_dir" ]]; then
    printf '  set launchCommand to launchCommand & " --data-dir " & quoted form of '
    apple_string "$(cd -- "$data_dir" && pwd)"
    printf '\n'
  fi
  if [[ -n "$config" ]]; then
    config="$(cd -- "$(dirname -- "$config")" && pwd)/$(basename -- "$config")"
    printf '  set launchCommand to launchCommand & " --config " & quoted form of '
    apple_string "$config"
    printf '\n'
  fi
  printf '  set launchCommand to launchCommand & " open"\n  if incoming is not "" then set launchCommand to launchCommand & " " & quoted form of incoming\n  do shell script launchCommand\nend openLocall\n'
} > "$source_file"
mkdir -p -- "$(dirname -- "$destination")"
osacompile -o "$destination" "$source_file"
plist="$destination/Contents/Info.plist"
plutil -replace CFBundleIdentifier -string fun.eztools.locall "$plist"
plutil -replace CFBundleShortVersionString -string "${version%%[-+]*}" "$plist"
plutil -replace CFBundleVersion -string "${version%%[-+]*}" "$plist"
# Newer osacompile versions name an asset catalog icon that overrides CFBundleIconFile.
if plutil -extract CFBundleIconName raw -o - "$plist" >/dev/null 2>&1; then
  plutil -remove CFBundleIconName "$plist"
fi
cp "$script_dir/Locall.icns" "$destination/Contents/Resources/Locall.icns"
plutil -replace CFBundleIconFile -string Locall.icns "$plist"
plutil -replace CFBundleName -string Locall "$plist"
plutil -replace NSLocalNetworkUsageDescription -string "Connect directly to nearby devices for pairing and access to shared services." "$plist"
mkdir -p -- "$destination/Contents/Resources/zh-Hans.lproj"
printf '%s\n' '"NSLocalNetworkUsageDescription" = "在局域网内直连设备，完成配对并访问共享服务。";' > "$destination/Contents/Resources/zh-Hans.lproj/InfoPlist.strings"
plutil -replace LSUIElement -bool true "$plist"
plutil -replace CFBundleURLTypes -xml '<array><dict><key>CFBundleURLName</key><string>fun.eztools.locall.invite</string><key>CFBundleURLSchemes</key><array><string>locall</string></array></dict></array>' "$plist"
# The PKG signs after adding the daemon and WebUI.
if [[ "$mode" != package ]]; then
  codesign --force --sign - "$destination"
fi
if [[ "$mode" == install ]]; then
  /System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister -f "$destination"
fi
