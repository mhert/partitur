<img src="packaging/linux/mhert.partitur.svg" width="96" alt="The Partitur icon: a session tree whose nodes are note heads">

# Partitur

**The score for your coding agents.** *Partitur* is German for a conductor's score.

Partitur is a native desktop app for running AI coding agents across a whole application, not
just one repository. Agents work spec-driven: a session that follows the
[superpowers](https://github.com/obra/superpowers) workflow shows where it stands, from
brainstorm through design, plan and execution to finish, and stops at every gate until you
approve. The [BMAD Method](https://github.com/bmad-code-org/BMAD-METHOD) (6.12) is reported
the same way. An orchestrator splits a change into one session per repository; the children
work in parallel and report back. It speaks the Agent Client Protocol: Claude Code, GitHub
Copilot, opencode, Gemini CLI and Antigravity CLI are supported.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/tree-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/tree-light.png">
  <img alt="The session tree: two projects with their orchestrators and sessions, each with its status, context usage and last activity" src="docs/images/tree-light.png" width="100%">
</picture>

## What it does

### One plan, many repositories

- **Split a change.** An orchestrator proposes one child session per repository. Edit, approve
  or reject the split before anything runs, and give each child its own backend, model, effort,
  review setting and branch.
- **Follow the children.** A bar sums up how many are done, running or waiting, and the flow
  rail names the child at work on each task of the plan. A child's questions and gates go to the
  orchestrator, which decides them or asks you; permission requests always stay yours.
- **Change course midway.** The orchestrator can propose another backend, model, effort or
  review setting for a running child. Nothing changes until you approve the card.
- **Hand work off.** A plain session can propose a new session for work that should run on its
  own, and every session can list and read the other sessions of its project.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/split-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/split-light.png">
  <img alt="An orchestrator's proposed split: one child session per repository, waiting for approval" src="docs/images/split-light.png" width="100%">
</picture>

### Spec-driven, with you at the gates

- **Superpowers.** The design and the plan open in the Spec tab; approve them, or request
  changes, before execution starts. The flow rail shows the task at work and its test-driven
  phase, and `G` jumps to the session that has waited longest.
- **BMAD.** An orchestrator leads the run with one child per workflow, from the brief and PRD
  through sprint planning to each story's build, review and the retrospective. Each document
  and verdict waits at its gate.
- **Questions as cards.** An agent that needs a choice shows its options as a card. Click one,
  press its number or type your own answer.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/spec-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/spec-light.png">
  <img alt="The Spec tab: the flow rail above, the plan with its tasks, and the gate bar to approve it or request changes" src="docs/images/spec-light.png" width="100%">
</picture>

### Review what the agent commits

- **Reviews.** Choose per session whether the agent asks for a review after each unit of work
  or at the end. The Review tab shows the commits since the last review with their messages and
  a diff coloured by language; approve them, or request changes, and the agent goes on.
- **New or existing branches.** Start a session in the main checkout or a worktree, on the
  branch as it is, a new one, or one that already exists, including a worktree it already has.
  Cleanup leaves branches and worktrees that other sessions share or that were there before,
  and says why.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/review-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/review-light.png">
  <img alt="The Review tab: the commits an agent made since the last review, their diff, and the buttons to approve them or request changes" src="docs/images/review-light.png" width="100%">
</picture>

### Let another computer do the work

- **Agents on a host.** Pair Partitur with a Linux computer in your network, and the agents of
  a project run there, with their linters and tests, while the sessions and transcripts stay on
  yours. Projects on a host sit in the same tree as your own.
- **Paired with a code.** `partitur pair` on the host prints a code that works once; the Hosts
  page of the settings takes it. From then on the two computers know each other by certificate.
- **Runs as a service.** The Arch and Debian packages bring a systemd user service, and the host
  stays awake for as long as a computer is connected.

See [Another computer's agents](docs/remote.md).

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/host-dark.png">
  <source media="(prefers-color-scheme: light)" srcset="docs/images/host-light.png">
  <img alt="The sheet that opens a folder on another computer, with its folders and the git repositories among them" src="docs/images/host-light.png" width="100%">
</picture>

### Every agent at a glance

- **A tree, not an editor.** The main window shows the sessions of each project with their live
  status and workflow step, `asks you` where one waits for you, and a dot where an agent answered
  since you last looked. Archive what is done and restore it later.
- **Search.** `Ctrl F` finds a session by its title or by what was said in it, and forgives
  small typos.
- **What shaped a session.** The Env tab shows its instruction files, model, effort and backend.
- **Desktop notifications** when a session needs you, with a click that opens it. Choose which
  events notify, and for which project.
- **Pick up where you left off.** Every session keeps its own prompt draft and attachments
  across restarts, and `↑` in an empty prompt recalls earlier ones. Sessions that were cut off
  when Partitur closed resume with one click, or all at once.
- **Files in and out.** Drop or paste files and screenshots onto the window to attach them.
  Paths and URLs in an answer are links, and files open in the editor you set, at the right
  line. Copy an answer or a code block with one click.
- **Agents can draw.** An agent can show you a diagram as an SVG, a whole HTML page or a picture
  file such as a screenshot, in a viewer over the window. All of it stays in the transcript, so
  you can open it again. HTML pages need the embedded Chromium; the others work everywhere.
- **Widgets inline.** A tool whose MCP server ships an MCP App shows its widget right under the
  tool call, drawn by an embedded Chromium on the GPU. On macOS they need macOS 13 or newer;
  on an older macOS Partitur runs and widgets fall back to the tool's text.

### Your agents, your rules

- **Built on ACP.** Claude Code, GitHub Copilot CLI, opencode, Gemini CLI and Antigravity CLI
  keep their own setup, instruction files and accounts; several accounts can run side by side as
  backends.
- **Orchestrators don't touch your code.** Partitur denies an orchestrator's edits outside its
  planning folders, such as `docs/`. On Claude Code it can run commands that write nothing in the
  repositories; a model you choose can judge the ones Partitur does not know, and without one you
  are asked. On the other supported agents an orchestrator gets no shell.
- **Only you clean up.** Branches and worktrees are removed only when you tick their box.
- **Settings in the window.** `Ctrl ,` opens them for the app, a project or a repository:
  backends, hosts, worktree paths, openers and notifications. A project can restrict the
  backends and models its agents may propose. It is all plain TOML, and edits by hand keep their
  comments.
- **Bring your Claude Code sessions.** `partitur import --claude` puts the sessions you ran in
  Claude Code into the tree, in their projects, ready to resume.
- **Native and fast.** Written in Rust with iced, in light and dark. Git and agent work run in
  the background, so the window stays responsive, and a notice tells you when a newer release is
  out.

## Install

Releases are on the [releases page](https://github.com/mhert/partitur/releases). `SHA256SUMS`
beside the files covers every one of them; download it next to whatever you took and check
what arrived before installing it:

```sh
sha256sum --ignore-missing -c SHA256SUMS
```

On macOS the same check is:

```sh
shasum -a 256 --ignore-missing -c SHA256SUMS
```

**Arch** — the built package, or the `PKGBUILD` beside it to build your own:

```sh
sudo pacman -U partitur-<version>-1-x86_64.pkg.tar.zst
```

**Debian and Ubuntu** — take the file built for the distro you are on,
`partitur_<version>_amd64_debian13.deb` or `partitur_<version>_amd64_ubuntu24.04.deb`:

```sh
sudo apt install ./partitur_<version>_amd64_debian13.deb
```

**Other Linux** — an AppImage, for the distros the packages above were not built for. It runs
on a glibc of 2.35 or newer. Nothing is installed: make it executable and run it.

```sh
chmod +x partitur-<version>-x86_64.AppImage
./partitur-<version>-x86_64.AppImage
```

The packages put Partitur in your application menu with its icon.

**macOS** — take `partitur-<version>-aarch64-macos.tar.gz` for Apple silicon or
`partitur-<version>-x86_64-macos.tar.gz` for an Intel Mac. It runs on macOS 11 or newer, with
widgets from macOS 13. Unpack it and drag `Partitur.app` into Applications:

```sh
tar -xzf partitur-<version>-aarch64-macos.tar.gz
```

The app is signed but not notarized, so macOS refuses the first open. Open System Settings ›
Privacy & Security and choose "Open Anyway", or clear the download's quarantine flag:

```sh
xattr -dr com.apple.quarantine /Applications/Partitur.app
```

Started from the Finder or the Dock, Partitur reads your login shell's environment, so it finds
`node`, `npx` and `git` where your terminal does. Its configuration and data live in
`~/Library/Application Support/mhert.partitur/`.

**Windows** — run `partitur-<version>-x86_64-windows.msi`. It installs Partitur into
`C:\Program Files\Partitur` with a Start menu entry, and Settings › Apps removes it again.
A Partitur installed with the earlier `…-setup.exe` (v0.2.1 and before) must be removed in
Settings › Apps first.
Rather not install? `partitur-<version>-x86_64-windows.zip` holds the same files; unpack it
anywhere and start `partitur.exe` from there. In PowerShell, compare the download's hash with
its line in `SHA256SUMS`:

```powershell
Get-FileHash -Algorithm SHA256 partitur-<version>-x86_64-windows.msi
```

Releases are Authenticode-signed once the project's certificate is set up; until then the
release notes say that the Windows files are not signed, and SmartScreen stops the first start
with "Windows protected your PC". Choose "More info", then "Run anyway". How signing works, and
how to check a signature, is in [docs/code-signing.md](docs/code-signing.md). Partitur is a window without a console, so
`--version` prints only when its output is redirected: `partitur --version | more`. Its
configuration and data live in `%APPDATA%\mhert\partitur\`; uninstalling leaves them there.

### What it needs

Every package carries the Claude Code ACP adapter, patched to show widgets and to tell Claude why
Partitur rejected a call, and the embedded Chromium (CEF) that draws the widgets. The adapter
runs on the Node.js the `.deb`, the AppImage, the macOS bundle and the Windows packages carry; the
Arch package depends on the distribution's `nodejs` instead. The packages depend on `git`, and the
`.deb` packages recommend Node.js, npm and `xdg-desktop-portal`, which apt installs by default.
You need:

- Claude Code, installed and logged in, with `claude` on `PATH`: the bundled adapter runs it.
  Without one, Partitur runs the unpatched adapter through `npx`, which needs Node.js and
  npm, and shows no widgets.
- For GitHub Copilot backends, the Copilot CLI (`npm install -g @github/copilot`, Homebrew or
  winget), installed and logged in, with `copilot` on `PATH`. It is not bundled, and its
  sessions show no widgets. See [Configuration](docs/configuration.md#github-copilot).
- For opencode backends, opencode with a model configured, and `opencode` on `PATH`. It is not
  bundled either. See [Configuration](docs/configuration.md#opencode).
- For Gemini CLI backends, Gemini CLI, installed and logged in, with `gemini` on `PATH`. For
  Antigravity CLI backends, Antigravity CLI, with `agy` on `PATH`. Neither is bundled. See
  [Gemini CLI configuration](docs/configuration.md#gemini-cli) and
  [Antigravity CLI configuration](docs/configuration.md#antigravity-cli).
- git 2.36 or newer; an older one is refused with a message that says so. On macOS, the
  Xcode command line tools (`xcode-select --install`) or Homebrew's. On Windows, Git for
  Windows (`winget install Git.Git`), with `git` on `PATH`.
- The superpowers skills or the BMAD Method (6.12) in your agent, for the spec-driven
  workflow.

### From source

You need the Rust toolchain (pinned in `rust-toolchain.toml`), the same things as above, and
CMake and Ninja, which build CEF's C++ wrapper on every platform (on macOS, `brew install cmake
ninja`). Building the helper downloads CEF (about 330 MB) unless `CEF_PATH` names a
distribution laid out by cef-rs's `export-cef-dir`.

```sh
cargo build -p partitur-widget-engine   # the helper that draws widgets; without it they show text
cargo run -p partitur
```

The widgets are drawn by the helper `partitur-widget-engine`, which Partitur starts from beside
its own executable, so build it first (and again after pulling changes to it). On macOS the
helper is an app that `scripts/widget-engine-app.sh` assembles from CEF's distribution, which
`CEF_PATH` must name:
`sh scripts/widget-engine-app.sh "$CEF_PATH" target/debug/partitur-widget-engine target/debug`.

`PARTITUR_OPEN=<folder>` opens a folder as a project at startup, as if it had been picked in
the folder dialog. `RUST_LOG` filters the log
on stderr (default `partitur=info`).

## Quick start

1. Click `open project folder` and pick one repository, or a folder holding several. With a
   host set up, pick the computer first.
2. Click `+ new session` (or press `N` on the Projects tab) and pick a repository, or the
   orchestrator.
3. Write a prompt. Review what comes back: an orchestrator's proposed split, or a design or
   plan at its gate, and approve it.

## Documentation

- [Configuration](docs/configuration.md): backends, accounts, hosts, worktree paths and other
  settings.
- [Keyboard](docs/keyboard.md): every shortcut.
- [Sessions](docs/sessions.md): starting, new and existing branches and worktrees, drafts,
  widgets and drawings, questions, reviews, notifications, archiving, deleting and importing from
  Claude Code.
- [Orchestration](docs/orchestration.md): how an orchestrator splits, steers and collects work.
- [Another computer's agents](docs/remote.md): pairing with a host, working on it and running one.
- [Workflow reporting](docs/workflows.md): the flow rail, the Spec tab and the gates of a
  superpowers session, and BMAD workflows and runs.
- [What Partitur tells an agent](docs/prompts/README.md): every text a session receives from
  Partitur, per role, rendered from the code.
- [Windows code signing](docs/code-signing.md): what is signed, and how to check a signature.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --all-features -- -D warnings
cargo deny check
ICED_TEST_BACKEND=vello-cpu cargo test --workspace --all-features
```

## License

[MIT](LICENSE)
