#!/usr/bin/env bash
# Build a drag-to-Applications DMG for the macOS h-agent binary.
# Usage: macos-dmg.sh <binary> <output.dmg> [version]
set -euo pipefail

if [ "$#" -lt 2 ]; then
  echo "usage: $0 <binary> <output.dmg> [version]" >&2
  exit 2
fi

binary="$1"
output="$2"
version="${3:-0.0.0}"

if [ ! -f "${binary}" ]; then
  echo "macos-dmg: binary not found: ${binary}" >&2
  exit 1
fi

stage="$(mktemp -d "${TMPDIR:-/tmp}/h-agent-dmg.XXXXXX")"
trap 'rm -rf "${stage}"' EXIT

app="${stage}/H-Agent.app"
mkdir -p "${app}/Contents/MacOS" "${app}/Contents/Resources"
cp "${binary}" "${app}/Contents/MacOS/h-agent"
chmod 755 "${app}/Contents/MacOS/h-agent"

cat > "${app}/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>H-Agent</string>
  <key>CFBundleDisplayName</key><string>H-Agent</string>
  <key>CFBundleIdentifier</key><string>com.haijiawe.h-agent</string>
  <key>CFBundleVersion</key><string>${version}</string>
  <key>CFBundleShortVersionString</key><string>${version}</string>
  <key>CFBundleExecutable</key><string>h-agent</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF

# Ad-hoc sign the bundle so Gatekeeper records a stable local identity even
# without an Apple Developer certificate. Users of the self-signed build still
# clear quarantine explicitly (documented in scripts/install/README.md).
if command -v codesign >/dev/null 2>&1; then
  codesign --force --deep --sign - "${app}" >/dev/null 2>&1 || true
fi

ln -s /Applications "${stage}/Applications"

mkdir -p "$(dirname "${output}")"
rm -f "${output}"
hdiutil create \
  -volname "H-Agent ${version}" \
  -srcfolder "${stage}" \
  -ov \
  -format UDZO \
  "${output}"

echo "built ${output}"
