#!/usr/bin/env bash
set -euo pipefail
action=${1:-status}
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
name=${LOCALL_UNIT_NAME:-locall}
label=fun.eztools.locall.agent
if [[ "$name" != locall ]]; then label="$label.${name#locall-}"; fi
domain="gui/$(id -u)"
plist="$HOME/Library/LaunchAgents/$label.plist"

xml() {
  local value=$1
  value=${value//&/\&amp;}
  value=${value//</\&lt;}
  value=${value//>/\&gt;}
  value=${value//\"/\&quot;}
  printf '%s' "$value"
}

prepare() {
    local path=$1
    binary="${2:-$script_dir/../locall}"
    [[ -x "$binary" ]] || { printf 'Missing executable: %s\n' "$binary" >&2; exit 1; }
    binary="$(cd -- "$(dirname -- "$binary")" && pwd)/$(basename -- "$binary")"
    web_dir="${3:-$(dirname -- "$binary")/dist}"
    if [[ -d "$web_dir" ]]; then web_dir=$(cd -- "$web_dir" && pwd); fi
    config_arguments=
    if [[ -n "${4:-}" ]]; then
      [[ -f "$4" ]] || { printf 'Missing JSON config: %s\n' "$4" >&2; exit 1; }
      config="$(cd -- "$(dirname -- "$4")" && pwd)/$(basename -- "$4")"
      config_arguments="<string>--config</string><string>$(xml "$config")</string>"
    fi
    data_arguments=
    if [[ -n "${5:-}" ]]; then
      data_dir=$(cd -- "$5" && pwd)
      data_arguments="<string>--data-dir</string><string>$(xml "$data_dir")</string>"
    fi
    umask 077
    mkdir -p -- "$(dirname -- "$path")" "$HOME/Library/Logs/fun.eztools.locall"
    cat > "$path" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>$label</string>
  <key>AssociatedBundleIdentifiers</key><array><string>fun.eztools.locall</string></array>
  <key>ProgramArguments</key><array><string>$(xml "$binary")</string>$config_arguments$data_arguments<string>run</string><string>--desktop</string><string>--web-dir</string><string>$(xml "$web_dir")</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>ThrottleInterval</key><integer>5</integer>
  <key>StandardOutPath</key><string>$(xml "$HOME/Library/Logs/fun.eztools.locall/stdout.log")</string>
  <key>StandardErrorPath</key><string>$(xml "$HOME/Library/Logs/fun.eztools.locall/stderr.log")</string>
</dict></plist>
PLIST
    plutil -lint "$path"
}

case "$action" in
  install|install-only|enable-boot)
    prepare "$plist" "${@:2}"
    launchctl enable "$domain/$label"
    if [[ "$action" == install ]]; then launchctl bootstrap "$domain" "$plist"; fi
    ;;
  supported) launchctl print "$domain" ;;
  boot-status) [[ -f "$plist" ]] ;;
  start-node)
    if launchctl print "$domain/$label" >/dev/null 2>&1; then
      launchctl kickstart "$domain/$label"
    else
      runtime_plist="$5/host-launch.plist"
      prepare "$runtime_plist" "${@:2}"
      launchctl enable "$domain/$label"
      launchctl bootstrap "$domain" "$runtime_plist"
    fi
    ;;
  stop-node)
    if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
    ;;
  start)
    launchctl enable "$domain/$label"
    launchctl bootstrap "$domain" "$plist"
    ;;
  stop) launchctl bootout "$domain/$label" ;;
  status) launchctl print "$domain/$label" ;;
  disable-boot) rm -f -- "$plist" ;;
  uninstall)
    if launchctl print "$domain/$label" >/dev/null 2>&1; then launchctl bootout "$domain/$label"; fi
    rm -f -- "$plist"
    printf 'LaunchAgent removed. Node data is preserved.\n'
    ;;
  *) printf 'Usage: %s install [binary] [web-directory] [config.json] [data-directory] | install-only | disable-boot | start | stop | status | uninstall\n' "$0" >&2; exit 2 ;;
esac
