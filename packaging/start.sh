#!/usr/bin/env bash
set -euo pipefail
bundle_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
case "$(uname -s)" in
  Linux) bash "$bundle_dir/linux/desktop.sh" "$bundle_dir/locall" ;;
  Darwin) bash "$bundle_dir/macos/desktop.sh" install "$bundle_dir/locall" ;;
esac
exec "$bundle_dir/locall" open "$@"
