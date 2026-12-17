#!/usr/bin/env sh
# Checks that vendor/winit is iced's winit fork, at the revision partitur-iced names, with
# vendor/winit.patch and nothing else, and that the build uses it: the manifest patches the fork's
# winit and dpi with the vendored copy, the lock file names one winit, without a source, the patch
# applies to the pristine fork exactly where it says, and the result equals the vendored copy file
# for file. So a hand-edit of the copy, a patch that no longer fits and a half-done upgrade all
# fail here.
#
#   sh scripts/winit-vendor.test.sh [pristine-dir]
#
# With a folder, that is the pristine fork and nothing is downloaded; without one the fork's
# archive at the revision comes from github.com. WINIT_MANIFEST, WINIT_ICED_MANIFEST, WINIT_LOCK
# and WINIT_PATCH name another manifest, partitur-iced manifest, lock file and patch, which shows
# the failures without touching the tree. Needs curl, tar and patch.
set -eu

root="$(cd "$(dirname "$0")/.." && pwd)"
manifest="${WINIT_MANIFEST:-Cargo.toml}"
iced_manifest="${WINIT_ICED_MANIFEST:-crates/partitur-iced/Cargo.toml}"
lock="${WINIT_LOCK:-Cargo.lock}"
patch_file="${WINIT_PATCH:-vendor/winit.patch}"
case "$manifest" in /*) ;; *) manifest="$root/$manifest" ;; esac
case "$iced_manifest" in /*) ;; *) iced_manifest="$root/$iced_manifest" ;; esac
case "$lock" in /*) ;; *) lock="$root/$lock" ;; esac
case "$patch_file" in /*) ;; *) patch_file="$root/$patch_file" ;; esac
vendored="$root/vendor/winit"
# What the vendored copy keeps of the crate.
kept="Cargo.toml build.rs LICENSE README.md src dpi"
fail=0

ok() { echo "ok   - $1"; }
bad() { echo "FAIL - $1"; fail=1; }

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Without these lines of the manifest cargo builds the fork from GitHub, whatever the lock file
# still says.
if grep -qx '\[patch."https://github.com/iced-rs/winit.git"\]' "$manifest" 2> /dev/null &&
  grep -qx 'winit = { path = "vendor/winit" }' "$manifest" &&
  grep -qx 'dpi = { path = "vendor/winit/dpi" }' "$manifest"; then
  ok "the manifest patches the fork's winit and dpi with the vendored copy"
else
  bad "the manifest patches the fork's winit and dpi with the vendored copy"
fi

# The fork's revision, as partitur-iced names it.
rev="$(sed -n 's|^winit = { git = "https://github.com/iced-rs/winit.git", rev = "\([0-9a-f]*\)".*|\1|p' "$iced_manifest" 2> /dev/null | head -n 1)"
if [ -n "$rev" ]; then
  ok "partitur-iced names the fork's revision ($rev)"
else
  bad "partitur-iced names the fork's revision"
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

# The pristine fork: the folder given, else GitHub's archive of the revision.
pristine="${1:-}"
if [ -z "$pristine" ] && [ -n "$rev" ]; then
  url="https://github.com/iced-rs/winit/archive/$rev.tar.gz"
  if curl -fsSL --retry 3 --connect-timeout 20 --max-time 120 -o "$work/winit.tar.gz" "$url" &&
    tar -xzf "$work/winit.tar.gz" -C "$work"; then
    pristine="$work/winit-$rev"
  else
    echo "could not get $url"
  fi
fi
if [ -n "$pristine" ] && [ -f "$pristine/Cargo.toml" ] && [ -d "$pristine/src" ] &&
  [ -d "$pristine/dpi" ]; then
  ok "the pristine fork is there"
else
  bad "the pristine fork is there"
  bad "the patch applies (not tried without the pristine fork)"
  bad "the vendored copy is the pristine fork with the patch (not compared)"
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
  ok "the vendored copy is the pristine fork with the patch"
else
  bad "the vendored copy is the pristine fork with the patch"
  sed -e "s|$expected|pristine+patch|g" -e "s|$vendored|vendor/winit|g" "$work/difference"
fi

exit "$fail"
