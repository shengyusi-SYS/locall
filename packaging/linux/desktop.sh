#!/usr/bin/env bash
set -euo pipefail
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
binary=$(realpath -- "${1:-$script_dir/../locall}")
data_home="${XDG_DATA_HOME:-$HOME/.local/share}"
desktop_dir="$data_home/applications"
install -Dm644 "$script_dir/fun.eztools.Locall.svg" "$data_home/icons/hicolor/scalable/apps/fun.eztools.Locall.svg"

desktop_argument() {
  local value=$1
  value=${value//\\/\\\\}
  value=${value//\"/\\\"}
  value=${value//\$/\\\$}
  value=${value//\`/\\\`}
  value=${value//\\/\\\\}
  value=${value//%/%%}
  printf '"%s"' "$value"
}

mkdir -p -- "$desktop_dir"
{
  printf '[Desktop Entry]\nType=Application\nName=Locall\nComment=Connect your devices\nIcon=fun.eztools.Locall\nTerminal=false\nCategories=Network;\nMimeType=x-scheme-handler/locall;\nExec=/usr/bin/env '
  desktop_argument "$binary"
  if [[ -n "${2:-}" ]]; then
    printf ' --data-dir '
    desktop_argument "$(realpath -- "$2")"
  fi
  if [[ -n "${3:-}" ]]; then
    printf ' --config '
    desktop_argument "$(realpath -- "$3")"
  fi
  printf ' open %%u\n'
} > "$desktop_dir/fun.eztools.Locall.desktop"
if command -v update-desktop-database >/dev/null; then update-desktop-database "$desktop_dir"; fi
if command -v xdg-mime >/dev/null; then xdg-mime default fun.eztools.Locall.desktop x-scheme-handler/locall; fi
