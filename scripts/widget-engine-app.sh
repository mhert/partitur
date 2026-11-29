#!/usr/bin/env sh
# Assembles the widget engine app Partitur starts on macOS.
#
# Usage: widget-engine-app.sh <cef-dir> <engine-binary> <out-dir> [version]
#
# <cef-dir> holds `Chromium Embedded Framework.framework` (as export-cef-dir lays it out),
# <engine-binary> is the built partitur-widget-engine, <version> defaults to 0.0.0. Writes
# <out-dir>/partitur-widget-engine.app, replacing one that is there: the engine in Contents/MacOS,
# CEF's framework copied with its symlinks kept, and the five helper apps CEF starts (Helper,
# Helper (GPU), (Renderer), (Plugin) and (Alerts), each a copy of the engine under its own name
# and identifier) in Contents/Frameworks. The plists come from packaging/macos/widget-engine with
# their tokens replaced. When `codesign` is on the PATH the framework, each helper app and last
# the engine app are signed ad hoc, and when `plutil` is, every plist is linted. Runs on any
# system with a POSIX sh, so tests can run it on Linux. Fails with 1 when the framework or the
# engine binary is missing, with 2 on wrong usage.
set -eu

if [ "$#" -lt 3 ] || [ "$#" -gt 4 ]; then
  echo "usage: $0 <cef-dir> <engine-binary> <out-dir> [version]" >&2
  exit 2
fi
cef="$1"
engine="$2"
out="$3"
version="${4:-0.0.0}"
templates="$(cd "$(dirname "$0")/.." && pwd)/packaging/macos/widget-engine"
framework="Chromium Embedded Framework.framework"

if [ ! -d "$cef/$framework" ]; then
  echo "widget-engine-app: $cef misses $framework" >&2
  exit 1
fi
if [ ! -f "$engine" ]; then
  echo "widget-engine-app: the engine binary $engine is missing" >&2
  exit 1
fi

app="$out/partitur-widget-engine.app"
frameworks="$app/Contents/Frameworks"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$frameworks"

cp "$engine" "$app/Contents/MacOS/partitur-widget-engine"
chmod 755 "$app/Contents/MacOS/partitur-widget-engine"
sed "s/@VERSION@/$version/g" "$templates/Info.plist" > "$app/Contents/Info.plist"
cp -RP "$cef/$framework" "$frameworks/$framework"

# One helper app: its name, then the identifier's suffix.
helper() {
  name="partitur-widget-engine Helper$1"
  dir="$frameworks/$name.app/Contents"
  mkdir -p "$dir/MacOS"
  cp "$engine" "$dir/MacOS/$name"
  chmod 755 "$dir/MacOS/$name"
  sed -e "s/@VERSION@/$version/g" -e "s/@NAME@/$name/g" \
    -e "s/@IDENTIFIER@/mhert.partitur.widget-engine.helper$2/g" \
    "$templates/Helper-Info.plist" > "$dir/Info.plist"
}
helper "" ""
helper " (GPU)" ".gpu"
helper " (Renderer)" ".renderer"
helper " (Plugin)" ".plugin"
helper " (Alerts)" ".alerts"

if command -v plutil >/dev/null 2>&1; then
  plutil -lint "$app/Contents/Info.plist" "$frameworks"/*.app/Contents/Info.plist >/dev/null
fi

if command -v codesign >/dev/null 2>&1; then
  codesign --force --sign - "$frameworks/$framework"
  for name in "" " (GPU)" " (Renderer)" " (Plugin)" " (Alerts)"; do
    codesign --force --sign - "$frameworks/partitur-widget-engine Helper$name.app"
  done
  codesign --force --sign - "$app"
fi
