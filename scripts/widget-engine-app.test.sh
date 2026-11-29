#!/usr/bin/env sh
# Tests for scripts/widget-engine-app.sh, against a stand-in CEF folder and engine binary: the
# app's layout (the engine, CEF's framework with its symlink kept, the five helper apps), the
# plists' names, identifiers and version, a second run replacing the first, the ad hoc signing
# order through a stand-in codesign, and the failures. Needs no real CEF and no macOS.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
script="$root/scripts/widget-engine-app.sh"
fail=0

check() {
  desc="$1"; got="$2"; want="$3"
  if [ "$got" = "$want" ]; then echo "ok   - $desc"
  else echo "FAIL - $desc (got '$got', want '$want')"; fail=1; fi
}

work="$(mktemp -d)/with space"
mkdir -p "$work"
trap 'rm -rf "$(dirname "$work")"' EXIT

fw="Chromium Embedded Framework.framework"
mkdir -p "$work/cef/$fw/Libraries" "$work/cef/$fw/Resources"
: > "$work/cef/$fw/Chromium Embedded Framework"
: > "$work/cef/$fw/Libraries/libcef_sandbox.dylib"
: > "$work/cef/$fw/Resources/icudtl.dat"
ln -s Resources "$work/cef/$fw/Current"
echo engine > "$work/engine"

# Files and symlinks under $1, one per line, joined by '|'.
listing() { (cd "$1" && find . \( -type f -o -type l \) | LC_ALL=C sort | tr '\n' '|'); }

# A stand-in codesign first on the PATH for every run: the real one would reject the stand-in
# content on macOS. It logs its last argument only when CODESIGN_LOG is set. plutil stays real
# where there is one, since the plists are real.
mkdir -p "$work/bin"
cat > "$work/bin/codesign" <<'SH'
#!/bin/sh
for last; do :; done
if [ -n "${CODESIGN_LOG:-}" ]; then printf '%s\n' "$last" >> "$CODESIGN_LOG"; fi
SH
chmod +x "$work/bin/codesign"
PATH="$work/bin:$PATH"

app="$work/out/partitur-widget-engine.app"
helpers="partitur-widget-engine Helper|partitur-widget-engine Helper (GPU)|partitur-widget-engine Helper (Renderer)|partitur-widget-engine Helper (Plugin)|partitur-widget-engine Helper (Alerts)"

want="./Contents/Frameworks/$fw/Chromium Embedded Framework|./Contents/Frameworks/$fw/Current|./Contents/Frameworks/$fw/Libraries/libcef_sandbox.dylib|./Contents/Frameworks/$fw/Resources/icudtl.dat|"
want="$want./Contents/Frameworks/partitur-widget-engine Helper (Alerts).app/Contents/Info.plist|./Contents/Frameworks/partitur-widget-engine Helper (Alerts).app/Contents/MacOS/partitur-widget-engine Helper (Alerts)|"
want="$want./Contents/Frameworks/partitur-widget-engine Helper (GPU).app/Contents/Info.plist|./Contents/Frameworks/partitur-widget-engine Helper (GPU).app/Contents/MacOS/partitur-widget-engine Helper (GPU)|"
want="$want./Contents/Frameworks/partitur-widget-engine Helper (Plugin).app/Contents/Info.plist|./Contents/Frameworks/partitur-widget-engine Helper (Plugin).app/Contents/MacOS/partitur-widget-engine Helper (Plugin)|"
want="$want./Contents/Frameworks/partitur-widget-engine Helper (Renderer).app/Contents/Info.plist|./Contents/Frameworks/partitur-widget-engine Helper (Renderer).app/Contents/MacOS/partitur-widget-engine Helper (Renderer)|"
want="$want./Contents/Frameworks/partitur-widget-engine Helper.app/Contents/Info.plist|./Contents/Frameworks/partitur-widget-engine Helper.app/Contents/MacOS/partitur-widget-engine Helper|"
want="$want./Contents/Info.plist|./Contents/MacOS/partitur-widget-engine|"

sh "$script" "$work/cef" "$work/engine" "$work/out"
first="$(listing "$app")"
check "the app holds the engine, the framework and five helper apps" "$first" "$want"
check "Current is still a symlink" "$([ -L "$app/Contents/Frameworks/$fw/Current" ] && echo yes || echo no)" "yes"

old_ifs="$IFS"; IFS='|'
for name in $helpers; do
  exe="$app/Contents/Frameworks/$name.app/Contents/MacOS/$name"
  check "$name holds the engine" "$(cat "$exe")" "engine"
  check "$name is executable" "$([ -x "$exe" ] && echo yes || echo no)" "yes"
done
IFS="$old_ifs"
check "the engine is executable" "$([ -x "$app/Contents/MacOS/partitur-widget-engine" ] && echo yes || echo no)" "yes"

plist="$app/Contents/Info.plist"
gpu="$app/Contents/Frameworks/partitur-widget-engine Helper (GPU).app/Contents/Info.plist"
plain="$app/Contents/Frameworks/partitur-widget-engine Helper.app/Contents/Info.plist"
check "the engine's plist keeps it off the Dock" "$(grep -c '<key>LSUIElement</key>' "$plist")" "1"
check "the engine's plist names its identifier" "$(grep -c '<string>mhert.partitur.widget-engine</string>' "$plist")" "1"
check "without a version the plists carry 0.0.0" "$(grep -c '0\.0\.0' "$plist")" "2"
check "the helper's plist carries 0.0.0 too" "$(grep -c '0\.0\.0' "$gpu")" "2"
check "the GPU helper's executable" "$(grep -c '<string>partitur-widget-engine Helper (GPU)</string>' "$gpu")" "2"
check "the GPU helper's CFBundleExecutable" "$(grep -c '<key>CFBundleExecutable</key> *<string>partitur-widget-engine Helper (GPU)</string>' "$gpu")" "1"
check "the GPU helper's identifier" "$(grep -c '<string>mhert.partitur.widget-engine.helper.gpu</string>' "$gpu")" "1"
check "the plain helper's identifier" "$(grep -c '<string>mhert.partitur.widget-engine.helper</string>' "$plain")" "1"
check "a helper's plist keeps it off the Dock" "$(grep -c '<key>LSUIElement</key>' "$gpu")" "1"

sh "$script" "$work/cef" "$work/engine" "$work/out"
check "a second run gives the same listing" "$(listing "$app")" "$first"

sh "$script" "$work/cef" "$work/engine" "$work/versioned" 1.2.3
vplist="$work/versioned/partitur-widget-engine.app/Contents/Info.plist"
check "the version is written twice" "$(grep -c '1\.2\.3' "$vplist")" "2"
check "a helper's plist carries the version" "$(grep -c '1\.2\.3' "$work/versioned/partitur-widget-engine.app/Contents/Frameworks/partitur-widget-engine Helper (GPU).app/Contents/Info.plist")" "2"
check "no token is left" "$(grep -rl '@' "$work/versioned/partitur-widget-engine.app" --include=Info.plist | wc -l | tr -d ' ')" "0"

CODESIGN_LOG="$work/codesign.log" sh "$script" "$work/cef" "$work/engine" "$work/signed"
s="$work/signed/partitur-widget-engine.app"
wantlog="$s/Contents/Frameworks/$fw
$s/Contents/Frameworks/partitur-widget-engine Helper.app
$s/Contents/Frameworks/partitur-widget-engine Helper (GPU).app
$s/Contents/Frameworks/partitur-widget-engine Helper (Renderer).app
$s/Contents/Frameworks/partitur-widget-engine Helper (Plugin).app
$s/Contents/Frameworks/partitur-widget-engine Helper (Alerts).app
$s"
check "the framework, the helpers and the engine app are signed in that order" "$(cat "$work/codesign.log")" "$wantlog"

rm -rf "$work/cef2" && mkdir -p "$work/cef2"
if sh "$script" "$work/cef2" "$work/engine" "$work/o2" 2>"$work/stderr"; then status=0; else status=$?; fi
check "without the framework it exits 1" "$status" "1"
check "the failure names the framework" "$(grep -c 'Chromium Embedded Framework.framework' "$work/stderr")" "1"

if sh "$script" "$work/cef" "$work/missing" "$work/o3" 2>"$work/stderr"; then status=0; else status=$?; fi
check "without the engine binary it exits 1" "$status" "1"
check "the failure names the engine binary" "$(grep -c "$work/missing" "$work/stderr")" "1"

if sh "$script" "$work/cef" 2>/dev/null; then status=0; else status=$?; fi
check "wrong usage exits 2" "$status" "2"

if [ "$fail" -eq 0 ]; then echo ok; fi
exit "$fail"
