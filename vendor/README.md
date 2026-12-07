# Vendored crates

## winit

`vendor/winit` is winit 0.30.13 from crates.io with one change, `winit.patch`. The workspace's
`Cargo.toml` uses it in place of the published crate through `[patch.crates-io]` and keeps it
out of the workspace (`exclude`), so Partitur's lints, formatting and test gates do not apply to
it. The copy holds what a build needs: `Cargo.toml`, `build.rs`, `src/`, `LICENSE` and
`README.md`, without upstream's examples, tests and docs.

### Why it is patched

Clicking a desktop notification should bring Partitur's window to the front. iced asks winit
for that with `Window::focus_window`, which does nothing on Wayland in winit 0.30, because
Wayland raises a window only with an xdg-activation token that comes from the user's action.
The notification server hands out such a token with the click. The patch adds
`winit::platform::wayland::set_focus_token(Option<String>)`, which stores the token for the
next `focus_window` call. On Wayland, `focus_window` then takes the token (each one is used
once) and activates the window's surface with it. Without a token it does nothing, as before.
Every changed line is marked with a `// partitur:` comment.

### Redoing it on a winit upgrade

1. Find the winit version that iced_winit asks for. It must be the version `cargo tree -i winit`
   shows, so that the tree keeps exactly one winit.
2. Replace `vendor/winit` with that version from `~/.cargo/registry/src/*/winit-<version>`.
   Copy only `Cargo.toml`, `build.rs`, `src/`, `LICENSE` and `README.md`.
3. Apply the patch from inside the copy with `patch -p1 < ../winit.patch`, and fix any rejected
   hunks by hand. Search for `partitur:` to check that every change made it.
4. Write `winit.patch` again from inside `vendor/`, with `P` pointing at the pristine copy:
   `for f in $(diff -rq "$P/src" winit/src | awk '{print $2}' | sed "s|$P/||"); do diff -u --label "a/$f" --label "b/$f" "$P/$f" "winit/$f"; done > winit.patch`.
5. Run `cargo build -p partitur` and check the lock file: its `winit` entry must have no
   `source` line.
6. Run `sh scripts/winit-vendor.test.sh`, which CI runs too. It downloads the pristine crate of
   the lock file's version, applies `winit.patch` and fails until the result equals `vendor/winit`
   file for file and the lock file names one winit without a source.
