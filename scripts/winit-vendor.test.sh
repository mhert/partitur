#!/usr/bin/env sh
# Checks that vendor/winit is the published winit with vendor/winit.patch and nothing else, and
# that the build uses it: the manifest patches winit with the vendored copy, the lock file names
# one winit, without a source, the patch applies to the pristine crate of that version exactly
# where it says, and the result equals the vendored copy file for file. So a hand-edit of the
# copy, a patch that no longer fits and a half-done upgrade all fail here.
#
#   sh scripts/winit-vendor.test.sh [pristine-dir]
#
# With a folder, that is the unpacked pristine crate and nothing is downloaded; without one the
# crate comes from static.crates.io. WINIT_MANIFEST, WINIT_LOCK and WINIT_PATCH name another
# manifest, lock file and patch, which shows the failures without touching the tree. Needs curl,
# tar and patch.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
manifest="${WINIT_MANIFEST:-Cargo.toml}"
lock="${WINIT_LOCK:-Cargo.lock}"
patch_file="${WINIT_PATCH:-vendor/winit.patch}"
case "$manifest" in /*) ;; *) manifest="$root/$manifest" ;; esac
case "$lock" in /*) ;; *) lock="$root/$lock" ;; esac
case "$patch_file" in /*) ;; *) patch_file="$root/$patch_file" ;; esac
vendored="$root/vendor/winit"
# What the vendored copy keeps of the crate.
kept="Cargo.toml build.rs LICENSE README.md src"
fail=0

ok() { echo "ok   - $1"; }
bad() { echo "FAIL - $1"; fail=1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Without this line of the manifest cargo builds the published winit, whatever the lock file
# still says.
if grep -qx 'winit = { path = "vendor/winit" }' "$manifest" 2> /dev/null; then
  ok "the manifest patches winit with the vendored copy"
else
  bad "the manifest patches winit with the vendored copy"
fi

if [ ! -f "$lock" ]; then
  bad "the lock file has one winit, without a source (no lock file at $lock)"
  exit 1
fi
# The lock file's winit entries: each is a paragraph with the line `name = "winit"`. Counted are
# the entries and those of them with a source; the version is the first entry's.
found="$(awk -v RS= -F '\n' '
  {
    winit = 0; source = 0; version = ""
    for (i = 1; i <= NF; i++) {
      if ($i == "name = \"winit\"") winit = 1
      if (index($i, "source = ") == 1) source = 1
      if (index($i, "version = \"") == 1) version = substr($i, 12, length($i) - 12)
    }
    if (winit) { count++; sourced += source; if (count == 1) first = version }
  }
  END { print count + 0, sourced + 0, first }' "$lock")"
count="${found%% *}"
rest="${found#* }"
sourced="${rest%% *}"
version="${rest#* }"
if [ "$count" = 1 ] && [ "$sourced" = 0 ] && [ -n "$version" ]; then
  ok "the lock file has one winit, without a source ($version)"
else
  bad "the lock file has one winit, without a source ($count entries, $sourced with a source)"
fi

# The pristine crate: the folder given, else the published archive of the lock file's version.
pristine="${1:-}"
if [ -z "$pristine" ] && [ -n "$version" ]; then
  url="https://static.crates.io/crates/winit/winit-$version.crate"
  if curl -fsSL --retry 3 --connect-timeout 20 --max-time 120 -o "$work/winit.crate" "$url" &&
    tar -xzf "$work/winit.crate" -C "$work"; then
    pristine="$work/winit-$version"
  else
    echo "could not get $url"
  fi
fi
if [ -n "$pristine" ] && [ -f "$pristine/Cargo.toml" ] && [ -d "$pristine/src" ]; then
  ok "the pristine crate is there"
else
  bad "the pristine crate is there"
  bad "the patch applies (not tried without the pristine crate)"
  bad "the vendored copy is the pristine crate with the patch (not compared)"
  exit 1
fi

expected="$work/expected"
mkdir "$expected"
for name in $kept; do cp -R "$pristine/$name" "$expected/"; done

# No fuzz, so a patch whose context no longer matches fails, and never a question, so an
# already patched folder fails too.
if [ -s "$patch_file" ] &&
  (cd "$expected" && patch -p1 -s -N -F0 --no-backup-if-mismatch < "$patch_file"); then
  ok "the patch applies"
else
  bad "the patch applies"
fi
# A patch that did not apply leaves reject files, which are no part of the comparison.
find "$expected" \( -name '*.rej' -o -name '*.orig' \) -exec rm -f {} +

if diff -r "$expected" "$vendored" > "$work/difference"; then
  ok "the vendored copy is the pristine crate with the patch"
else
  bad "the vendored copy is the pristine crate with the patch"
  sed -e "s|$expected|pristine+patch|g" -e "s|$vendored|vendor/winit|g" "$work/difference"
fi

exit "$fail"
