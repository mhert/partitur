# Configuration

## Where things live

- Configuration: `$XDG_CONFIG_HOME/partitur/config.toml` (usually
  `~/.config/partitur/config.toml`); on macOS
  `~/Library/Application Support/mhert.partitur/config.toml`; on Windows
  `%APPDATA%\mhert\partitur\config\config.toml`.
- Projects, sessions and transcripts: `$XDG_DATA_HOME/partitur` (usually
  `~/.local/share/partitur`); on macOS `~/Library/Application Support/mhert.partitur/`,
  the same folder as the configuration; on Windows `%APPDATA%\mhert\partitur\data\`.
  Uninstalling Partitur on Windows leaves both folders in place.
- The data folder's format: `format.json` in that folder records the version of the stored data.
  Partitur does not start on a folder in a newer format than this Partitur knows: it reports
  the format it found and leaves the data alone, so update Partitur instead. The current
  format is 7: it records sessions that work on an existing branch or worktree, the
  [reviews](sessions.md#reviews) of a session, the settings an orchestrator proposed for
  its children with `configure_children` (see [Orchestration](orchestration.md)) together with
  the settings a child still waits to take, the images an agent showed, the host a project
  is on and the outcomes of the checks of an orchestrator's commands, none of which an older
  Partitur can read. Partitur raises a folder to format 7 before its first write of any kind,
  so an older Partitur refuses the folder cleanly instead. Data of formats 1 to 6 reads
  unchanged.
- The dismissed update: `update.json` in that data folder holds the release version whose
  notice you dismissed, so the notice stays away across restarts until a newer release. A file that cannot be read counts as nothing dismissed.
- A session's files: `projects/<project-id>/<session-id>/` in that data folder, holding
  `<session-id>_meta.json` (the session's record) and `<session-id>_history.jsonl` (its
  transcript, including the workflow reports of its [workflow](workflows.md)). Beside them
  `<session-id>_search.txt` holds the lowercase text of what the [search
  panel](keyboard.md) searches; it is derived from the history and records how much of the
  history it covers. Partitur catches it up with the rest of the history when it covers less,
  as after a crash or after an older Partitur wrote to the session, and builds it again when it
  is missing, covers more than the history holds or is written in another version of its
  format; deleting it loses nothing. That work runs in the background once the window's
  start has read the data folder.
- Partitur writes to the data folder in the background, one write after another in the order
  they happened, so the window never waits for the disk; closing the window finishes every
  write still pending. When a write fails, what it would have saved still shows in the window
  and the error bar says what could not be written; after a restart only what was saved is
  there.
- A project's settings: `projects/<project-id>/settings.toml` in that data folder. Partitur
  writes it, all in comments, when it first reads the project's settings; see
  [Settings](#settings).

## Command line

- `partitur` starts the application.
- `partitur --version` prints `partitur <version>` and exits. On Windows Partitur has no
  console, so it prints only when the output is redirected: `partitur --version | more`.
- `partitur --smoke` opens the window and exits with status 0 after its first frame. It
  works on throwaway configuration and data folders in a temporary directory, removed at
  the end, so it never reads or writes your own, and it ignores `PARTITUR_OPEN`. Where widgets
  are supported it also fails if the widget engine helper does not start. The release
  jobs run it to check that an installed package starts.
- Any other argument prints a usage line and exits with status 2.
- A `config.toml` that cannot be used, such as one that does not parse, no longer stops the
  start. The window opens on the built-in configuration, the error bar reports that the
  configuration could not be read, and the settings dialog opens showing the error.
- On Windows an error that stops the start, such as a data folder another Partitur holds,
  and a usage error are also shown in a message dialog, as nothing sees stderr there. Under
  `--smoke` they are only written to stderr.

## The configuration file

Every application-wide setting can be changed in the settings dialog: click the gear at the
top left of the toolbar or press `Ctrl ,` (`⌘,` on macOS). Its sections are General (the
worktree path, the link opener, the file opener and the check for updates), Backends, Hosts
(the [other computers](#hosts) whose agents you use) and Notifications. Changes apply as you
make them and only valid values are written to the file; sessions that are already running
keep the backend and settings they started with. The file stays editable by hand, with
comments and formatting kept when the dialog writes to it, and the dialog reads it again each
time it opens. If the file is broken, the dialog shows why; see [Command line](#command-line).
An invalid `worktree_path`, `link_opener`, `file_opener`, `command_check_model` or `notify`,
and a `default` that is missing or names no backend of the file, can be corrected in the
dialog. Anything else, such as a syntax error, an unknown key, a value of the wrong type or an
`update_check` or `thinking` value that is not one of the allowed ones, has to be corrected in
the file by hand; the dialog's Reload then reads it again.

The file names the agent backends and the one new sessions run on. Each session can be
moved to another backend from the picker next to Model and Effort.

```toml
default = "claude-main"

[backends.claude-main]
command = "claude-agent-acp"
env = { CLAUDE_CONFIG_DIR = "~/.claude-main" }

[backends.claude-work]
command = "claude-agent-acp"
args = []
env = { CLAUDE_CONFIG_DIR = "~/.claude-work" }
thinking = "summarized"
```

- Each key under `backends` is a backend's name: non-empty, without `/` or `\`.
- `command` is required. `args` (default none), `env` (default none) and `thinking`
  (`summarized` or `omitted`, default `summarized`) are optional.
- A bare `command` is looked up on `PATH`. On Windows `PATH` is read in any case (`Path`), the
  name is tried with each extension in `PATHEXT` (default `.COM;.EXE;.BAT;.CMD`) and never as
  written, so `npx` is `npx.cmd`, and the adapter runs by the found file's full path.
- On Windows each adapter runs under `partitur --job-run`, which ends the adapter's whole
  process tree, node and everything it started, when its session stops. The backend list
  still shows the configured command.
- An `env` value that is `~` or starts with `~/` or `~\` has that `~` replaced by the home
  directory; nothing else is expanded. The adapter inherits Partitur's environment plus
  these variables, which win over the login shell's on macOS (see below).
- `default` is required when more than one backend is configured; with one it may be left
  out. It is the backend of a project's first session; later ones start from the project's
  newest session. A backend added in the settings dialog beside the only one of a file
  without `default` makes that one the default.
- Without a configuration file, or without `backends` in it, there is one backend, `claude`,
  running `claude-agent-acp`. The first backend added in the settings dialog then goes into
  the file beside `[backends.claude]`, which is written as it ran, and `default = "claude"`.
- A backend whose command is `claude-agent-acp` runs, in this order: the adapter bundled with
  the release (beside the executable), when Claude Code is installed (on `PATH`, and on macOS
  in the login shell's), with the bundled Node.js or else the `node` on `PATH`; then the
  installed `claude-agent-acp` on `PATH`; then the adapter through `npx`. Any other missing command
  fails only the sessions opened on its backend, on every platform: the backends are resolved
  once the window opens, and opening a session on that backend fails with the message that
  the command is not on `PATH`, while every other backend works.
- A top-level `worktree_path` sets where new worktrees go, a top-level `link_opener` what
  a clicked link opens with, a top-level `file_opener` what a clicked file or folder opens
  with and a top-level `notify` which events send a desktop notification; see
  [Settings](#settings).
- A `window_frame` left in the file by an older version is ignored with a warning; the window
  always uses Partitur's own frame.
- A top-level `update_check` is `true` (the default) or `false`; any other value makes the
  file invalid.
  With `false` Partitur never contacts GitHub to look for a newer release; see
  [Updates](sessions.md#updates). A change made in the settings dialog applies at once:
  switching it on starts the first check a minute later, switching it off hides a notice
  already shown:

  ```toml
  update_check = false
  ```
- The old single `[backend]` block is no longer accepted; unknown keys are errors.

### Hosts

A host is another computer whose projects run there ([remote](remote.md)). The file names each
host this computer is paired with:

```toml
[hosts.host]
address = "host:7411"
file_opener = "code --remote ssh-remote+host -g {path}:{line}"
```

- Each key under `hosts` is a host's name: 1 to 32 letters, digits, `-`, `_` and `.`. Projects on
  the host are kept under this name.
- `address` is required: a name or an IP address, with a port or without one, which is then 7411.
  An IPv6 address with a port is in brackets, as in `[fd00::7]:7411`.
- `file_opener` is optional. It is the command *this* computer opens a file of that host with,
  written like the [global one](#settings). A `file_opener` of the project or repository wins over
  it, and the global one is never used for a host's file. Without any of them the file is not
  opened, and the error bar says where to set one.

The `Hosts` page of the settings dialog writes these entries:

- `+ Add a host` takes a name, an address and the code that `partitur pair` prints on the host.
  `Pair and add` pairs the two computers, writes the entry and connects.
- A row shows the host's name and address and whether it is `connected`, `connecting…` or
  `not connected`, with the reason and `Connect`. Unfolded, it changes the address, which the next
  connection uses, and the file opener.
- `Pair again` takes a new code, for a host whose certificate changed.
- `Remove` asks once more, then deletes the entry and forgets the pairing. A host that projects are
  on is not removed; the row names them.

An entry written by hand names a host, but only a code pairs with it: use `Pair again` in its row.

On the host itself, the table `serve` says where `partitur serve` listens:

```toml
[serve]
listen = "0.0.0.0:7411"
```

- `listen` is an IP address with a port; a name is refused.

A Partitur older than these two tables refuses a file that has one of them, as it does with every
unknown key.

## Window

The toolbar is the window's title bar: drag its empty area to move the window, double-click
it to maximize or restore it and right-click it for the window menu. On Linux and Windows it
has its own minimize, maximize and close buttons and the window resizes from its edges; on
macOS it keeps the native traffic lights at its left. The bar keeps working while a sheet or
the search panel is open.

## GitHub Copilot

GitHub Copilot CLI is a backend like any other: its entry runs `copilot --acp`. Claude and
Copilot backends mix in one file, and there may be any number of each. Every Copilot profile
keeps its configuration, login, sessions, skills and agents in its own `COPILOT_HOME`:

```toml
default = "claude-main"

[backends.claude-main]
command = "claude-agent-acp"
env = { CLAUDE_CONFIG_DIR = "~/.claude-main" }

[backends.copilot-main]
command = "copilot"
args = ["--acp"]
env = { COPILOT_HOME = "~/.copilot-main" }

[backends.copilot-work]
command = "copilot"
args = ["--acp"]
env = { COPILOT_HOME = "~/.copilot-work", COPILOT_GITHUB_TOKEN = "<token>" }
```

- Copilot is not bundled. Install it yourself: `npm install -g @github/copilot`,
  `brew install --cask copilot-cli` or `winget install GitHub.Copilot`. `copilot` is a plain
  command: it is looked up on `PATH` like any other (with `PATHEXT` on Windows, and on macOS
  on the login shell's `PATH`), and a missing one fails as any missing command does.
- `COPILOT_HOME` defaults to `~/.copilot`, so a backend without it in `env` shares that
  folder with the `copilot` you run in a terminal.
- Log each profile in outside Partitur, with its folder: `COPILOT_HOME=~/.copilot-work
  copilot login`. A session on a profile that is not logged in fails with Copilot's error.
- A profile may instead carry its own token in `COPILOT_GITHUB_TOKEN`, or use a provider with
  your own key through the `COPILOT_PROVIDER_*` variables; both go into its `env`.
- Copilot takes a token from `COPILOT_GITHUB_TOKEN` first, then `GH_TOKEN`, then
  `GITHUB_TOKEN`, and reads them from the inherited environment too. So a `GH_TOKEN` or
  `GITHUB_TOKEN` set in your shell can override a profile's login; a `COPILOT_GITHUB_TOKEN`
  in the profile's `env` wins over both.
- Copilot keeps the token of a login in the system's credential store (the Secret Service on
  Linux), and only the account records under `COPILOT_HOME`. Whether two `COPILOT_HOME`s keep
  two logins fully apart is not verified; a token per profile in `env` keeps them apart in any
  case.
- `thinking` applies to Claude Code only; on Copilot it has no effect.
- Partitur's instructions are two texts, each by the session's role. The system text says
  that the session runs in Partitur, gives an orchestrator and a child their role, a child
  with its orchestrator's title and session id, and says how to write links. The tool guide
  says when to use the tools the role is offered.
  [What Partitur tells an agent](prompts/README.md) shows both for every role, and the channel
  that carries them to each agent. Claude Code gets the system text in the system prompt of
  the request that opens the session, added to its own, and the tool guide as the instructions
  of Partitur's tool server. An installed `claude-agent-acp` too old to say it takes a system
  prompt gets the system text ahead of your first message of a new session instead.
  Copilot reads both from a folder: Partitur writes them to
  `agent-instructions/sessions/<process>/<session-id>.<n>/partitur.instructions.md` in its
  data folder, one folder for each open connection of a session in a folder of the running
  Partitur, named after its process id, and starts that adapter with
  `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` naming it. The folder is removed when the connection
  ends. When Partitur prepares `agent-instructions`, as the backends start or are reloaded, it
  removes from `sessions` what a Partitur no longer running left there, and keeps the folders
  of every Partitur still running, such as one started inside a session of another on the same
  data folder: a running Partitur holds a lock on its folder's `.lock` file. The folders named
  for a role (`plain`, `orchestrator`, `child`) and a file left directly in
  `agent-instructions` by an earlier version are removed too (and left, with a warning in the log, when they cannot be: no agent
  reads them any more). A value the backend's `env` or the inherited environment already sets
  is kept, with the folder appended after a comma. Copilot adds the file to the repository's own
  `AGENTS.md` or `CLAUDE.md`. When the files cannot be written, or `agent-instructions`
  cannot be prepared (Partitur then writes no session's folder, as nothing would keep another
  Partitur from removing it), every session opened on a backend given that folder, Claude
  Code's included, says so in its transcript:
  `Partitur's session folder could not be written; an agent that reads its instructions from
  that folder gets them another way, and Gemini CLI runs without Partitur's settings and
  policy`. The other way is that of an agent Partitur does not know: the system prompt of the
  request that opens the session when the agent says it takes one, else text ahead of your
  first message of a new session.
- Copilot updates itself unless `COPILOT_AUTO_UPDATE=false` is set; Partitur leaves that to
  you.
- Partitur speaks version 1 of the Agent Client Protocol with Copilot, which Copilot offers as
  a public preview. Nothing in the entry says it is Copilot: Partitur finds out when the agent
  starts, from the name `Copilot` it gives in its `initialize` answer.
  [Sessions](sessions.md#github-copilot) describes what differs in a Copilot session. A
  Copilot that speaks version 2 is recognised by its name too and handled the same way, held
  prompts included, but for how its tool calls are titled and named, which concerns version 1
  only.
- Any other agent, also one speaking version 1, is not treated as Copilot: its prompts are
  sent as they come, its subagents' updates are shown, a `partitur-<tool>` title is not taken
  as Partitur's own tool, and its orchestrator starts once. Like every agent it is still kept
  asking (`allow_all` off where it offers that). Partitur's instructions reach it in the
  system prompt of the request that opens the session when its `initialize` answer says it
  takes one, else as text ahead of your first message of a new session; a resumed session
  then gets none, as its history holds them.
- What goes out before the agent says who it is follows the entry's `command`. A command
  named `claude-agent-acp`, `copilot`, `opencode`, `gemini` or `agy` (whatever its folder
  and extension) gets only what its agent needs: the `COPILOT_CUSTOM_INSTRUCTIONS_DIRS` above
  and the request for Copilot's session events for Copilot, the `OPENCODE_CONFIG_CONTENT` of
  [opencode](#opencode), the `GEMINI_CLI_SYSTEM_SETTINGS_PATH` of [Gemini CLI](#gemini-cli),
  and an orchestrator's agent is started with its restricting arguments right away. Any
  other command, such as a wrapper script, gets all of them, since its agent is not known
  yet, and ignores the others'; its process then also holds `OPENCODE_CONFIG_CONTENT`, which
  carries the session's tools token. Its orchestrator's agent is started again once it named
  itself, and at most once.

## opencode

opencode is a backend like any other: its entry runs `opencode acp`.

```toml
[backends.opencode]
command = "opencode"
args = ["acp"]
```

- opencode is not bundled. Install it yourself; `opencode` is looked up on `PATH` like any
  other command.
- The provider and the model come from opencode's own configuration
  (`~/.config/opencode/opencode.json` or `opencode.jsonc`, and a project's `opencode.json`);
  the model picker shows the models opencode offers.
- Partitur sets `OPENCODE_CONFIG_CONTENT` for the process, which opencode merges over its own
  configuration. By default opencode runs every tool without asking; Partitur's permissions
  make every tool wait for Partitur's permission prompt but those that only read (`read`,
  `glob`, `grep`, `list`, `lsp`, `skill`, `todowrite`) and Partitur's own tools (each by its
  exact name). So an MCP tool of a server of your own, even one named `partitur_…`, and Code
  Mode's `execute`, ask too. `read` still asks for `.env` files, as opencode does.
- `edit`, `bash`, `webfetch`, `websearch`, `external_directory` and `task` (the tools that
  change files, run a command, reach the network or start a subagent) ask whatever else is
  configured: Partitur's rules for them come after every other rule, and opencode follows the
  last rule that matches. For an orchestrator it sets `edit`, `bash` and `task` to `deny`
  instead.
- In opencode an agent's own permissions (`agent.build.permission` and the like) come after
  the top-level ones, so Partitur sets its permissions for opencode's built-in agents `build`,
  `plan`, `general`, `explore`, `title` and `summary` as well, keeping what opencode denies
  them: plan mode stays read-only (an edit is denied, but in its plan folder
  `~/.opencode/plan`, where it asks), the subagents `general` and `explore` start no subagent
  of their own, and `explore` keeps to reading, searching, commands and the web. An agent of
  your own that sets a permission of the six to `allow` acts on it without asking, and one
  that allows another tool runs that tool unasked.
- Partitur's allowing of the reading tools comes after the rules of opencode's own
  configuration files, so a rule of yours for one of them belongs in the backend's
  `OPENCODE_CONFIG_CONTENT` (below), where it still decides.
- Subagents: in a plain session opencode asks before a subagent starts, and the subagent's own
  calls ask too, on the session that started it. An orchestrator's `task` is `deny`, so it
  may start none (a `deny` would reach a subagent too).
- opencode's own `question` tool is turned off (`deny`), so the model asks its questions
  through Partitur's.
- Partitur registers its tool server through the same configuration (`mcp.partitur`, with
  opencode's Code Mode off), not in the session, so that every call of Partitur's tools shows
  as that tool. The entry carries the session's token in an `Authorization` header, without
  which the tool server refuses the call, and sets `oauth` to `false`, since opencode would
  otherwise try OAuth against it. An `mcp.partitur` of your own is replaced. It names the
  instructions file of the session's folder in `instructions`.
- A value of `OPENCODE_CONFIG_CONTENT` in the backend's `env`, or else in Partitur's own
  environment, is kept: its `permission` follows Partitur's catch-all and reading rules, so it
  decides over them, and its `permissions` rules come before Partitur's six; an agent under
  `agents` (which replaces the same agent under `agent`) gets Partitur's rules after its own.
  Its servers are kept beside Partitur's, and Partitur's instructions are appended to its own.
  An empty value counts as none; a value that is not a JSON object is replaced.

  ```toml
  [backends.opencode-free]
  command = "opencode"
  args = ["acp"]
  env = { OPENCODE_CONFIG_CONTENT = '{"model":"opencode/big-pickle"}' }
  ```

- While opencode retries a model it cannot reach, the session shows a notice for each
  attempt, with the error; once opencode gives up, the turn fails with it.
- A rejected permission ends opencode's turn as cancelled; that is opencode's own way.
  [Sessions](sessions.md#opencode) describes what else differs in an opencode session.
- Partitur speaks version 1 of the Agent Client Protocol with opencode and recognises it by
  the name `OpenCode` in its `initialize` answer; nothing in the entry says it is opencode.

## Gemini CLI

Gemini CLI is a backend like any other: its entry runs `gemini --acp`.

```toml
[backends.gemini]
command = "gemini"
args = ["--acp"]

[backends.gemini-key]
command = "gemini"
args = ["--acp"]
env = { GEMINI_API_KEY = "<key>" }
```

- Gemini CLI is not bundled. Install it yourself: `npm install -g @google/gemini-cli`.
  `gemini` is looked up on `PATH` like any other command.
- Log in outside Partitur, by running `gemini` in a terminal once and choosing how. Partitur
  never logs an agent in. A session on a Gemini CLI that is not logged in fails with its error.
- Every Gemini backend shares `~/.gemini`: its settings, its saved login, its memory and its
  sessions.
- A `GEMINI_API_KEY` in a backend's `env` keeps that backend on its own key only while no
  Google login is saved in `~/.gemini`, or while the saved way to log in is the API key. Once
  a Google login is saved there, every backend uses that login and the key is not used.
- The model comes from Gemini CLI's own settings. `thinking` applies to Claude Code only; on
  Gemini CLI it has no effect.
- Partitur's instructions reach Gemini CLI through two files Partitur writes beside the
  session's instructions, in the folder of the session's connection
  (`agent-instructions/sessions/<process>/<session-id>.<n>/` in its data folder, see
  [GitHub Copilot](#github-copilot)): `gemini-settings.json` and `gemini-policy.toml`. Every
  adapter starts with `GEMINI_CLI_SYSTEM_SETTINGS_PATH` naming the `gemini-settings.json` in
  that folder, which Gemini CLI reads as its system settings, the settings that win over yours
  and the repository's. That file adds the folder to `context.includeDirectories`, turns on
  `context.loadMemoryFromIncludeDirectories` and lists `GEMINI.md`, `AGENTS.md` and
  `partitur.instructions.md` in `context.fileName`, so the instructions, the system text and
  the tool guide, load as memory beside
  the repository's own `GEMINI.md`. Gemini CLI's own system prompt is left as it is. Nothing is
  written into the repository or into `~/.gemini`.
- `context.fileName` replaces Gemini CLI's list of memory file names rather than adding to it.
  So a list of your own in `~/.gemini/settings.json` or in the repository's settings is
  replaced too: name your files in the platform's system settings (below) to keep them.
- The files are Partitur's, written for each connection, not for each backend. So a
  `GEMINI_CLI_SYSTEM_SETTINGS_PATH` in a backend's `env` is replaced, and the file it named is
  not read. One in Partitur's own environment is replaced too, but the file it names is kept:
  Partitur builds each `gemini-settings.json` over it, with its own keys set over that file's,
  its include directories, memory file names and admin policy paths kept. Without one, the
  platform's own system settings file (`/etc/gemini-cli/settings.json` on Linux,
  `/Library/Application Support/GeminiCli/settings.json` on macOS,
  `C:\ProgramData\gemini-cli\settings.json` on Windows) is kept the same way, as Gemini CLI
  would read it. A value naming a `gemini-settings.json` Partitur wrote for a connection (or,
  in an earlier version, for a role), as a Partitur started inside another's session inherits,
  counts as none. A file that cannot be read or holds no JSON object is left out, with a
  warning in the log when the backends start. Partitur reads it each time it writes a
  connection's files, so a change to it takes effect with the next session started.
- Gemini CLI asks before it edits files or runs commands because of the policy in
  `gemini-policy.toml`, which `adminPolicyPaths` in the settings names: `replace`,
  `write_file` and `run_shell_command` ask (`ask_user`) in a plain session and a child, and are
  denied in an orchestrator, in every approval mode, `autoEdit` included. Partitur's own tools
  are allowed. The policy sits in the admin tier, above your own policies and the repository's,
  and leaves your `~/.gemini/policies` in place. When the system admin policy folder
  (`/etc/gemini-cli/policies`, `/Library/Application Support/GeminiCli/policies` or
  `C:\ProgramData\gemini-cli\policies`) already holds `.toml` files, Gemini CLI ignores the
  admin policies of the settings: the administrator's policies then govern, and Partitur's
  does not apply. Partitur logs a warning when it finds such files as the backends start or are
  reloaded, when it prepares its instructions folder.
- On top of the policy, the session's Mode (`default`, `autoEdit`, `yolo`) is switched to
  `default`, as every agent is kept asking. YOLO mode is disabled
  (`security.disableYoloMode`), so choosing `yolo` in the picker is refused and the session
  stays in its mode.
- An orchestrator's Gemini CLI starts once when its files were written, as the policy denies
  it editing and commands.
- When the files cannot be written, every session opened on a backend given that folder says
  so in its transcript, as for Copilot. Gemini CLI then gets Partitur's instructions the other
  way named there and runs without Partitur's settings and policy,
  a plain session and a child kept asking by the Mode alone. An orchestrator is
  then started a second time, with `--approval-mode plan` in place of any `--approval-mode`
  in the backend's `args`, so that it cannot edit files or run commands; one whose `args`
  already select `plan` last (`--approval-mode plan` or `--approval-mode=plan`) starts once.
  Should Gemini CLI refuse that flag or mode, the orchestrator's session fails to open with
  Gemini CLI's error rather than run unguarded.
- Gemini CLI reports a call of an MCP tool with no name, titled with the tool's bare name and
  its arguments. A call whose tool part is exactly the name of one of Partitur's tools is shown
  as that tool, so `show_svg` and `show_html` draw in the transcript. That name is for display
  only: a permission Gemini CLI asks about such a call is asked of you, never allowed by
  Partitur on its own. Such a title does not say which server the tool is on, so a tool of a
  server of your own with the same name as one of Partitur's is shown under Partitur's name,
  but is never allowed unasked. And should Gemini CLI ask about Partitur's own tools, which it
  does if the policy's rule allowing them does not match them (not verified, below), you are
  asked about them.
- While Gemini CLI retries a model it cannot reach, the session shows a warning with Gemini
  CLI's retry message. The message Gemini CLI writes into its own history when its mode
  changes (`[MODE_UPDATE] …`) is not shown.
- Partitur speaks version 1 of the Agent Client Protocol with Gemini CLI and recognises it by
  the name `gemini-cli` in its `initialize` answer; nothing in the entry says it is Gemini CLI.
  The `GEMINI_CLI_SYSTEM_SETTINGS_PATH` goes to the process of an entry whose command is
  `gemini`, and of one whose command names no known agent, since it starts before the agent
  says who it is, and to every command that agent runs: a Gemini CLI run as a command inside
  such a session reads that session's settings too.
- Not verified against a running Gemini CLI, only read from its source: that the memory files
  of an include directory load when a session starts (and not only on `/memory reload`), how
  the lists in the system settings merge with yours, that the admin policy's `ask_user` and
  `deny` win over an `allow` of yours and hold in `autoEdit`, that the rule allowing
  Partitur's tools matches them, that `--approval-mode plan` is accepted where plan mode is
  not enabled in the settings and keeps Gemini CLI from editing and running commands, and
  whether a subagent's updates reach the session that started it (they are shown if they do).

## Antigravity CLI

Antigravity CLI is a backend like any other: its entry runs `agy acp`. Everything here is
built on its documentation and on guesses; no Antigravity CLI was available to try it
against, and every point that is not verified is listed at the end.

```toml
[backends.antigravity]
command = "agy"
args = ["acp", "--process-per-session"]
```

- Antigravity CLI is not bundled. Install it from <https://antigravity.google/docs/install/>.
  `agy` is looked up on `PATH` like any other command.
- Keep `--process-per-session` in the arguments. Without it, Partitur's tools may not reach the
  agent, and each session says so in its transcript.
- Log in outside Partitur, by running `agy acp --login` in a terminal once. Partitur never logs
  an agent in. A session on an Antigravity CLI that is not logged in fails with its error.
- Antigravity CLI shares `~/.gemini` with Gemini CLI: the saved login, the memory and the
  settings of one are those of the other. A `GEMINI_API_KEY` in the entry's `env` may log it
  in without Partitur's `authenticate`; whether it does is not verified.
- Partitur's instructions reach it in the system prompt of the request that opens the session
  when Antigravity CLI says it takes one, else as text ahead of your first message of a new
  session. A resumed session then gets none, as its history holds them, and they may be lost
  when Antigravity CLI compacts a long conversation (not verified).
- Antigravity CLI offers no control of what it does over ACP. Unless it offers a `mode`
  option with the value `default`, which Partitur then switches to, the session shows the
  notice that the agent offers no way to keep it asking, and its permissions follow Antigravity
  CLI's own policy.
- An orchestrator's Antigravity CLI is started again with `--mode plan`, in place of any
  `--mode` of your arguments, so that it cannot edit files or run commands. It is not started
  again when the last mode your arguments select is `plan` (`--mode plan` or `--mode=plan`).
  Should Antigravity CLI not accept `--mode plan`, it fails to start and the session fails
  with its error, rather than an orchestrator running unrestrained.
- A call of one of Partitur's tools that Antigravity CLI titles `mcp_partitur_<tool>` or
  `partitur/<tool>` is shown as that tool, so `show_svg` and `show_html` draw in the
  transcript. A title of a bare tool name, or of another server's tool, is not taken for
  Partitur's.
- The model comes from Antigravity CLI's own settings. `thinking` applies to Claude Code only;
  on Antigravity CLI it has no effect.
- Partitur speaks version 1 of the Agent Client Protocol with Antigravity CLI and recognises it
  by a name containing `antigravity`, in any case, in its `initialize` answer; nothing in the
  entry says it is Antigravity CLI.
- Not verified: that it answers with protocol version 1 and such a name, that
  `--process-per-session` and `--mode plan` are its arguments as named here and do what is
  described, that its plan mode keeps it from editing and running commands, whether it takes
  a system prompt, that instructions put ahead of a message survive its compaction, that a
  `GEMINI_API_KEY` logs it in, and how it titles the calls of Partitur's tools.

## The environment on macOS

An application started from the Finder or the Dock does not get the environment of your
shell, so its `PATH` lacks Homebrew, npm and `~/.local/bin`. Partitur then reads your login
shell's environment (`$SHELL`, else `/bin/zsh`, started as a login and interactive shell) in
the background while the window opens:

- Adapters, git and a configured `link_opener` get that environment, and wait for it on their
  own threads; the window never does. A session opened before it is known opens once it is.
- The lookup may take at most 5 seconds. A shell that takes longer, cannot be started or
  prints no environment is stopped, and Partitur keeps its own `PATH` (or the system folders
  without one) with `/opt/homebrew/bin`, `/usr/local/bin` and `~/.local/bin` added where
  they exist.
- The shell must accept `-l -i -c`, as sh-compatible shells and fish do. Others, such as csh
  and tcsh, do not, and Partitur takes the fallback folders above.
- The backends are resolved once the environment is known, on that `PATH`. A configured
  command that is missing is handled as above.
- Started from a terminal, Partitur already has the shell's environment and asks for nothing.
  On Linux it never asks.

## Settings

Some settings can be given at several levels, and the most specific level that sets one wins:
`config.toml` (global), then the project, then one of its repositories, then a folder inside a
repository. A setting is only allowed at the levels listed for it; anywhere else it is an
error.

| Setting               | Allowed at                  | Default                             |
| --------------------- | --------------------------- | ----------------------------------- |
| `worktree_path`       | global, project, repository | `{repo_path}/../{repo}-wt/{branch}` |
| `link_opener`         | global, project, repository | the system's default handler        |
| `file_opener`         | global, project, repository | the system's default handler        |
| `notify`              | global, project, repository | every event                         |
| `allowed_commands`    | global, project             | none                                |
| `command_check_model` | global, project             | none: you are asked                 |
| `backends`            | project                     | every backend                       |
| `models`              | project                     | every model                         |

`worktree_path` is the pattern of the folder a new Worktree session or child gets (also one
that adds a worktree for an existing branch; a branch's existing worktree keeps its folder):

- `{repo_path}` is the repository's folder, `{repo}` its name, `{project}` the project's name
  and `{branch}` the branch's name. Any other `{name}`, and a `{` that is never closed,
  is an error.
- A leading `~`, `~/` or `~\` stands for the home folder (without one, the pattern is an
  error); any other `~` stays as it is. A pattern that is still relative then is taken
  relative to the repository's folder, so `../trees/{branch}` puts the worktrees in `trees`
  beside it.
  `.` and `..` in the result are resolved without touching the disk, so the default puts the
  worktrees next to the repository, in `<repo>-wt`. A branch name with `/` makes nested
  folders.

`link_opener` is the command a link clicked in a transcript is opened with:

- Unset, a link goes to the system's default handler (`open` on macOS, `xdg-open` on Linux).
- The value is split on whitespace into a program and its arguments, and the link is added as
  the last argument, so `"firefox -P work"` runs `firefox -P work <link>`. No shell is
  involved and there is no quoting. A value without a program is an error.
- A repository session (also a worktree session or a child) takes it from its repository,
  then the project, then `config.toml`; a project session from the project, then
  `config.toml`.
- A change made in the settings dialog applies at once to the next link clicked. A change
  made in the file by hand applies once the settings dialog next opens and reads the file, if
  the file is valid, or at the next start. The program is started in the background; when it
  cannot be started, or the settings could not be read, the error bar says why and nothing
  opens.

`file_opener` is the command a file or folder clicked in a transcript is opened with:

- Unset, it goes to the system's default handler, which gets the absolute path only.
- The value is split on whitespace into a program and its arguments. `{path}` and `{line}` in
  an argument are replaced by the absolute path and the line the link points at (`1` when it
  names none), and then nothing is added; without them the path is added as the last
  argument. No shell is involved and there is no quoting. Examples: `code -g {path}:{line}`,
  `zed {path}:{line}`, `kitty nvim +{line} {path}`.
- A value without a program, a `{name}` other than `{path}` and `{line}`, and a `{` that is
  never closed are errors.
- It is resolved like `link_opener`: repository, then project, then `config.toml`, read when
  Partitur started or the project was first opened. For a project on a [host](#hosts) the host's
  own `file_opener` takes the place of the one at the top of `config.toml`, and of the system's
  default handler.

`allowed_commands` lists command patterns that an [orchestrator](orchestration.md)
may run without being judged: a command matching one counts as not writing inside the
repositories. It sits beside Partitur's built-in list of read-only commands and can only
allow, never deny:

- A pattern is a command written as in a shell, such as `jira issue move *`. It is matched
  against each simple command of a command line (the parts joined by `|`, `&&`, `||` and
  `;`), word by word after quoting is removed, so quoting does not matter.
- A `*` word at the end matches any remaining words, none included. A `*` inside a word
  matches any characters but whitespace.
- An entry that is empty, does not parse as one simple command, is a lone `*`, or has a `*`
  word before its last word, is an error.
- A more specific level replaces the list, as `notify` does.
- It has no field in the settings dialog: edit the file by hand. An error in it is shown
  in the dialog, which can not correct it.

`command_check_model` names the model that judges the commands of an orchestrator that no list
allows, written `<backend>/<model>` (for example `claude-main/haiku`). Only a backend that
runs Claude Code can judge; the name of any other makes the check fail and commands are asked.
The project's value replaces the global one. Unset, you are asked instead. A value that is not
`<backend>/<model>` is an error. The backend is looked up only when a command is checked: when
no backend of that name is configured, or the project's `backends` does not allow it, the
check is unavailable, you are asked, and the orchestrator shows the notice once (again only
after the setting changes). The Settings dialog has a field for it under General and on the
project's page. See [Orchestration](orchestration.md) for how commands are checked.

`backends` lists the backends of `config.toml` (by id or name) that an agent may suggest for a
proposed session and that the proposal's card offers. It restricts proposals only, not the
new-session sheet:

- Unset, every configured backend is allowed. The list's order is the order the card offers
  them in. A name that is not a configured backend is an error.
- It can only be set for the project.

`models` lists `<backend>/<model>` entries that restrict the models an agent may suggest and
the proposal's card offers. It restricts proposals only, not the new-session sheet:

- Unset, every model of a backend is allowed. A backend named in it offers only the models
  listed for it; the others stay unrestricted.
- An entry that is not `<backend>/<model>`, or that names a backend that is not configured
  or that `backends` does not allow, is an error.
- It can only be set for the project.

`notify` lists the events a desktop notification is sent for, by name. It is the one setting
whose value is a list of strings:

- Unset at every level, all of the events notify. `notify = []` turns notifications off.
  The notification about a newer release does not follow `notify`; only
  [`update_check`](#settings) governs it.
- A more specific level replaces the list; it does not merge with the less specific one.
- A name that is not one of the events below is an error. These are the events:
  - `permission`: a session gets a permission request that waits for the user.
  - `question`: a session asks the user a question (`ask_user`).
  - `gate`: a session reaches a workflow gate that waits for the user.
  - `proposal`: a session has an undecided proposal (an orchestrator's split or a proposed
    session).
  - `running`: a turn starts.
  - `idle`: the session's turn ended, or it does nothing for another reason (a stop before
    the prompt went out, a new agent, and so on).
  - `failed`: the session could not be created or broke down.
  - `interrupted`: Partitur's close left the session in a turn.
- Each event but `proposal` has a `child_` form (`child_permission`, `child_question`,
  `child_gate`, `child_running`, `child_idle`, `child_failed`, `child_interrupted`) for the
  children of an orchestrator.
- `done` and `child_done` from older files are still read as `idle` and `child_idle`.

All of the settings are given the same way:

- The global level is a top-level key of `config.toml`. An invalid value makes the file
  invalid: Partitur starts on the built-in configuration, and the settings dialog shows the
  error at the setting, where it can be corrected:

  ```toml
  worktree_path = "~/worktrees/{repo}/{branch}"
  link_opener = "firefox -P work"
  notify = ["permission", "question", "gate", "proposal"]
  allowed_commands = ["jira issue move *", "acli jira workitem transition *"]
  command_check_model = "claude-main/haiku"
  ```

- The project and repository levels live in the project's `settings.toml`, in these sections:
  `[project]`, `[repository.<name>]` and `[repository.<name>.folder."<path>"]`. Every value
  is a string, but the lists of `notify`, `allowed_commands`, `backends` and `models`, which
  are lists of strings.
  No setting can be set for a folder yet.

  ```toml
  [project]
  worktree_path = "~/worktrees/{project}/{repo}/{branch}"
  link_opener = "firefox -P work"
  notify = ["permission", "question", "gate", "proposal"]
  allowed_commands = ["jira issue move *"]
  command_check_model = "claude-work/haiku"
  backends = ["claude-work"]
  models = ["claude-work/opus", "claude-work/sonnet"]

  [repository.api]
  worktree_path = "{repo_path}/../api-trees/{branch}"
  link_opener = "chromium --new-window"
  notify = ["idle"]
  ```

- The settings dialog edits the project and repository levels: open it with the gear on a
  project's row, or pick the project's group in the dialog's sidebar. Each change applies at
  once to what happens next (the next worktree, link, notification or proposal), while
  running sessions keep the settings they started with. The file stays editable by hand; it
  is read again whenever the dialog opens, and a valid hand edit applies then. A mistake made
  by hand while Partitur runs is not applied: the dialog shows it, naming the section it is
  in, and the last valid settings keep working until the file is fixed. A mistake found when
  Partitur starts or the project is opened, or left in the file by a change the dialog
  wrote, stops the new-session sheet or the split card from creating anything and is shown
  there, and in the dialog, until the file is fixed. A link click reports it too.
