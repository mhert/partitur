#!/usr/bin/env sh
# Prove a built `Partitur.app` is signed, carries the patched adapter and the widget engine,
# starts, opens its window, starts the engine in its sandbox and finds the login shell's
# environment on macOS.
#
# Usage: scripts/smoke-macos.sh <Partitur.app> [expected-version]
#
# The bundle's signature is verified first, then the widget engine app's in Contents/Helpers.
# The engine's plist and those of its five helper apps must each keep the app off the Dock
# (LSUIElement), and the engine's minimum macOS must be CEF's, which is the `minos` of the
# framework binary's build version. With a second argument, `--version` must print
# exactly `partitur <expected-version>`; without one it is only printed. The adapter in
# Contents/Resources/adapter is then run with the Node.js it carries by
# scripts/adapter-initialize.mjs, and its answer to `initialize` must announce the widgets; that
# needs no Claude Code, so the check runs whether or not one is installed. The window run is
# `partitur --smoke`, which opens the real window on throwaway configuration and data folders
# and exits after the first frame. Its stdin is /dev/null, so it starts as from the Finder: with
# no terminal it asks the login shell for its environment, and in smoke mode it waits for that
# lookup before it exits, and it fails when the widget engine does not start. The run passes
# only if it exits with status 0, its log says the environment came from the login shell (one
# from the fallback folders fails it) and its log says the widget engine started sandboxed.
#
# Written for macOS's own /bin/sh and BSD tools. macOS has no `timeout`, so the run is started
# in the background and killed after 100 s: the engine may probe its sandbox on two starts of
# up to 40 s each, besides the window. It draws in software (ICED_BACKEND=vello-cpu): the
# machines this runs on have no usable GPU.
set -eu

app="${1:?usage: $0 <Partitur.app> [expected-version]}"
expected="${2:-}"
bin="$app/Contents/MacOS/partitur"

if ! codesign --verify --strict --verbose=2 "$app"; then
  echo "smoke: $app does not pass codesign --verify --strict" >&2
  exit 1
fi
echo "smoke ok: the signature verifies"

engine="$app/Contents/Helpers/partitur-widget-engine.app"
if ! codesign --verify --strict --verbose=2 "$engine"; then
  echo "smoke: $engine does not pass codesign --verify --strict" >&2
  exit 1
fi
echo "smoke ok: the widget engine's signature verifies"

# Without LSUIElement an engine or helper process would show a Dock icon and take the focus.
for plist in "$engine/Contents/Info.plist" "$engine/Contents/Frameworks/"*.app/Contents/Info.plist; do
  if [ "$(plutil -extract LSUIElement raw "$plist")" != true ]; then
    echo "smoke: $plist does not set LSUIElement to true" >&2
    exit 1
  fi
done
helpers="$(find "$engine/Contents/Frameworks" -maxdepth 1 -name '*.app' | wc -l | tr -d ' ')"
if [ "$helpers" -ne 5 ]; then
  echo "smoke: $engine holds $helpers helper apps, expected 5" >&2
  exit 1
fi
echo "smoke ok: no part of the widget engine has a Dock icon"

# CEF's framework plist names no minimum system version; its build version does.
framework="$engine/Contents/Frameworks/Chromium Embedded Framework.framework"
cef_min="$(vtool -show-build "$framework/Chromium Embedded Framework" |
  awk '$1 == "minos" { print $2; exit }')"
if [ -z "$cef_min" ]; then
  echo "smoke: no minos in the build version of $framework" >&2
  exit 1
fi
engine_min="$(plutil -extract LSMinimumSystemVersion raw "$engine/Contents/Info.plist")"
if [ "$engine_min" != "$cef_min" ]; then
  echo "smoke: the widget engine declares macOS $engine_min but CEF needs $cef_min" >&2
  exit 1
fi
echo "smoke ok: the widget engine declares CEF's minimum macOS"

version="$("$bin" --version)"
echo "$version"
if [ -n "$expected" ] && [ "$version" != "partitur $expected" ]; then
  echo "smoke: $bin reports '$version', expected 'partitur $expected'" >&2
  exit 1
fi
if [ -n "$expected" ]; then
  echo "smoke ok: --version is $expected"
else
  echo "smoke ok: --version runs (no version expected)"
fi

adapter="$app/Contents/Resources/adapter"
if [ ! -x "$adapter/node/bin/node" ]; then
  echo "smoke: $adapter carries no node/bin/node" >&2
  exit 1
fi
if command -v claude >/dev/null 2>&1; then
  echo "smoke: Claude Code is installed; the adapter check does not use it"
else
  echo "smoke: Claude Code is not installed; the adapter check does not need it"
fi
if ! "$adapter/node/bin/node" "$(dirname "$0")/adapter-initialize.mjs" "$adapter"; then
  echo "smoke: the adapter in $adapter failed its initialize check" >&2
  exit 1
fi
echo "smoke ok: the adapter announces the widgets and the rejections"

work="$(mktemp -d)"
log="$work/smoke.log"
pid=""
cleanup() {
  if [ -n "$pid" ]; then
    kill "$pid" 2>/dev/null || true
  fi
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' INT TERM

# Debug logging so a failed start says where it stopped.
RUST_LOG=partitur=debug ICED_BACKEND=vello-cpu "$bin" --smoke </dev/null 2>"$log" &
pid=$!

# A tenth of a second per round, 1000 rounds: 100 s, for two probing starts of the widget engine
# of 40 s each and the window.
waited=0
while kill -0 "$pid" 2>/dev/null; do
  if [ "$waited" -ge 1000 ]; then
    kill -9 "$pid" 2>/dev/null || true
    echo "smoke: $bin --smoke did not exit within 100 s" >&2
    break
  fi
  sleep 0.1
  waited=$((waited + 1))
done
status=0
wait "$pid" || status=$?
pid=""

echo "--- partitur --smoke log ---" >&2
cat "$log" >&2
echo "--- end of log ---" >&2

if [ "$status" -ne 0 ]; then
  echo "smoke: $bin --smoke exited with status $status" >&2
  # An engine that ends before its hello has told Partitur nothing, so it is started by itself
  # here: with its input at its end it starts CEF and stops again, and what it writes and how it
  # ends show why it did not start. A CEF that hangs while it starts is killed after 60 s.
  "$engine/Contents/MacOS/partitur-widget-engine" </dev/null >/dev/null &
  pid=$!
  waited=0
  while kill -0 "$pid" 2>/dev/null; do
    if [ "$waited" -ge 600 ]; then
      kill -9 "$pid" 2>/dev/null || true
      echo "smoke: the widget engine by itself did not end within 60 s" >&2
      break
    fi
    sleep 0.1
    waited=$((waited + 1))
  done
  engine_status=0
  wait "$pid" || engine_status=$?
  pid=""
  echo "smoke: the widget engine by itself exited with status $engine_status" >&2
  exit 1
fi
echo "smoke ok: the window opened and closed"

if ! grep -qF 'process environment from the login shell' "$log"; then
  echo "smoke: $bin did not take its environment from the login shell" >&2
  exit 1
fi
echo "smoke ok: the environment came from the login shell"

if ! grep -F 'the widget engine started' "$log" | grep -qF 'sandboxed=true'; then
  echo "smoke: the widget engine did not start in its sandbox" >&2
  exit 1
fi
echo "smoke ok: the widget engine started in its sandbox"
