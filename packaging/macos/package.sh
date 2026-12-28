#!/usr/bin/env bash
set -euo pipefail

payload=$1
output=$2
version=$3
script_dir=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
staging="$work/root"

app="$staging/Applications/Locall.app"
bash "$script_dir/desktop.sh" package "$version" "$app"
install -m 755 "$payload/locall" "$app/Contents/MacOS/locall"
cp -R "$payload/dist" "$payload/third-party" "$app/Contents/Resources/"
cp "$payload"/LICENSE-* "$payload/THIRD-PARTY-NOTICES.txt" "$app/Contents/Resources/"
mkdir -p "$staging/usr/local/bin"
ln -s /Applications/Locall.app/Contents/MacOS/locall "$staging/usr/local/bin/locall"

codesign --force --sign - "$app/Contents/MacOS/locall"
codesign --force --sign - "$app"

# The CLI link targets the app in /Applications, including when upgrading.
cat > "$work/components.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0">
<array>
  <dict>
    <key>RootRelativeBundlePath</key><string>Applications/Locall.app</string>
    <key>BundleIsRelocatable</key><false/>
  </dict>
</array>
</plist>
PLIST
pkgbuild --root "$staging" --component-plist "$work/components.plist" \
  --install-location / --identifier fun.eztools.locall --version "$version" "$output"
