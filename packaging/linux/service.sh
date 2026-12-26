#!/usr/bin/env bash
set -euo pipefail
action=${1:-status}
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
unit_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
name="${LOCALL_UNIT_NAME:-locall}.service"
unit="$unit_dir/$name"

quote_systemd() {
  local value=$1
  value=${value//\\/\\\\}
  value=${value//\"/\\\"}
  value=${value//%/%%}
  value=${value//\$/\$\$}
  printf '"%s"' "$value"
}

prepare() {
    binary="${1:-$script_dir/../locall}"
    if [[ ! -x "$binary" ]]; then binary=$(command -v locall); fi
    binary=$(realpath -- "$binary")
    web_dir="${2:-$(dirname -- "$binary")/dist}"
    if [[ ! -f "$web_dir/index.html" && -f /usr/share/locall/web/index.html ]]; then
      web_dir=/usr/share/locall/web
    fi
    web_dir=$(realpath -m -- "$web_dir")
    config=${3:-}
    if [[ -n "$config" ]]; then
      [[ -f "$config" ]] || { printf 'Missing JSON config: %s\n' "$config" >&2; exit 1; }
      config=$(realpath -- "$config")
    fi
    data_dir=${4:-}
    if [[ -n "$data_dir" ]]; then data_dir=$(realpath -- "$data_dir"); fi
    mkdir -p -- "$unit_dir"
    {
      printf '[Unit]\nDescription=Locall encrypted TCP and UDP forwarding\nAfter=network-online.target\n\n[Service]\nType=simple\nExecStart='
      quote_systemd "$binary"
      if [[ -n "$config" ]]; then
        printf ' --config '
        quote_systemd "$config"
      fi
      if [[ -n "$data_dir" ]]; then
        printf ' --data-dir '
        quote_systemd "$data_dir"
      fi
      printf ' run --desktop --web-dir '
      quote_systemd "$web_dir"
      printf '\nRestart=on-failure\nRestartSec=5\nUMask=0077\nTimeoutStopSec=30\n\n[Install]\nWantedBy=default.target\n'
    } > "$unit"
    systemctl --user daemon-reload
}

case "$action" in
  install)
    prepare "${@:2}"
    printf 'Installed, stopped, and not enabled. Run: %s enable\n' "$0"
    ;;
  start-node)
    prepare "${@:2}"
    systemctl --user start "$name"
    ;;
  stop-node)
    if [[ "$(systemctl --user show --property=LoadState --value "$name")" == loaded ]]; then
      systemctl --user stop "$name"
    fi
    ;;
  enable-boot)
    prepare "${@:2}"
    systemctl --user enable "$name"
    ;;
  disable|disable-boot) systemctl --user disable "$name" ;;
  boot-status) systemctl --user is-enabled --quiet "$name" ;;
  enable) systemctl --user enable --now "$name" ;;
  start|stop|restart|status) systemctl --user "$action" "$name" ;;
  uninstall)
    systemctl --user disable --now "$name"
    rm -f -- "$unit"
    systemctl --user daemon-reload
    printf 'User service removed. Node data is preserved.\n'
    ;;
  *) printf 'Usage: %s install [binary] [web-directory] [config.json] [data-directory] | enable | disable | start | stop | restart | status | uninstall\n' "$0" >&2; exit 2 ;;
esac
