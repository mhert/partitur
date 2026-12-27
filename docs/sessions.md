# Sessions

## Opening a project

`open project folder` at the end of the tree, or `PARTITUR_OPEN=<folder>` at the start, opens
a folder as a project. The folder is scanned for its repositories in the background: until the
scan and the project's `settings.toml` are read, the tree shows the folder's name and path
with a dim `scanning…`, and picking the same folder again meanwhile changes nothing. A folder
already known, by any spelling of its path, is rescanned and reopened with its sessions. A
folder that cannot be opened leaves the tree and the error bar says why.

With a [host](remote.md) in the settings, `open project folder` first asks for the machine. `This
computer` opens the folder dialog. A host opens a sheet that connects it and lists its folders:
click your way through them or type a path, and press `Open`. The host's name then stands beside
the project's. What differs in the sessions of such a project is said below where it does;
[Working on a host](remote.md#working-on-a-host) has it in one place.

## Starting a session

`+ new session` in the tree, or `N` on the Projects tab, opens the new-session sheet for a
project; the repository is picked in the sheet. A project has one `+ new session` row; for a
project with several repositories it reads `orchestrator or a single repo — chosen in the
sheet`. The sheet picks the session's settings before it exists.

- `Repo` is the first field. It picks what the session works on: `orchestrator · all N repos`
  for a project with several repositories, or one repository by name, followed by
  `· AGENTS.md` and `· CLAUDE.md` for the instruction files it has. A folder with one
  repository offers the folder and that repository; a project folder that is itself a
  repository offers just the folder. A project with a single repository, either way, also
  offers `orchestrator · for this repository` last; the plain session stays the default.
  A project with several repositories offers `session · for the whole project` last: a plain
  session in the project folder, for work that needs no split; the orchestrator stays the
  default.
  Picking another repository, or the orchestrator, restarts the agent there; the settings
  you picked stay, but for the `Existing` branch picked in the `Branch & worktree` box, which
  belonged to the repository before. The subline reads
  `N repos · children of an orchestrator inherit these settings` when the project has
  several repositories, and just `N repos` (`1 repo` for one) otherwise.
- Model and Effort come from the agent itself: Partitur starts it in the background as soon
  as the sheet opens, and both pickers say `loading…` until it answers.
- The settings start from the project's newest session, and from the default backend when
  the project has none. The remembered model is switched on in the agent as soon as it
  answers, so the Effort list is that model's. Picking a model refreshes the Effort list the
  same way, and picking another backend restarts the agent there.
- Effort keeps the remembered or picked value wherever the model's Effort list offers it,
  and takes the agent's own effort otherwise.
- `Auto-allow tool calls` grants every permission request of the session without asking.
- `Review` picks when the session's commits are shown to you for review: `None`,
  `After each unit` or `At the end` (see [Reviews](#reviews)). Every segment is disabled
  where the folder is not a git repository. When the session works in a folder other sessions
  use too, the row notes `shares <folder> with other sessions: their commits and edits count
  too`, with the home folder written as `~`. Once the session exists, only
  a child's orchestrator can change it, with `configure_children`, and you approve that
  first (see [Reviews](#reviews)). On an orchestrator's sheet it is the
  setting its children inherit.
- `Create session` (or `Enter`) adds the session to the tree, selects it and focuses its
  prompt. `Cancel`, `Escape` and a click on the backdrop close the sheet and leave nothing
  behind.
- The `Branch & worktree` box decides how the session uses git with two switches. The
  `folder` is `Main checkout` or `Worktree`; the `branch` is `As is`, `Existing` or `New`.
  Every segment is always shown, and one the session is not offered is disabled.
  - `Main checkout` + `As is` works in the repository as it is now and runs no git command.
    The box says which branch that is in its `checked out` row (`(detached)` without one) and
    notes `works in <repo> as it is now`.
  - `Main checkout` + `New` creates a branch and switches the repository itself to it;
    uncommitted changes come along, as with `git switch -c`.
  - `Main checkout` + `Existing` switches the repository itself to a branch that exists
    (`switches <repo> itself to <branch>`). Picking the branch the repository has already is
    the same as `As is`.
  - `Worktree` + `New` creates the branch in a new worktree and runs the agent there; the box
    shows the folder under `worktree at`, with the home folder written as `~`.
  - `Worktree` + `Existing` runs the agent in a worktree on a branch that exists: in the
    worktree the branch already has (`uses its existing worktree`, no git command), or in a
    new one made for it (`adds a worktree for it`, placed by the worktree pattern). The path
    shows in the `worktree at` row; the notes do not repeat it.
  - `As is` is not offered in a worktree: picking `Worktree` while `As is` is selected moves
    the branch choice to `New`.
- `name` and `base branch` apply to `New`. The name is trimmed and must be a valid git branch
  name that does not exist in the repository yet. The base is picked from the repository's
  local branches. A new Worktree must not exist as a folder already. What is wrong shows under
  the box and keeps `Create session` from working: `enter a branch name`,
  `"<name>" is not a valid git branch name`, `branch <name> already exists in <repo>`,
  `<path> already exists`. Whether the Worktree's
  folder exists is looked up in the background each time the box changes, so `<path> already
  exists` shows a moment after the name is typed. `Create session` looks again when pressed
  and waits for that answer, so a folder made meanwhile still refuses it. The split card of
  an orchestrator checks its children's worktree folders the same way, `Approve split`
  included.
- `Existing` shows an `existing` picker, a type-ahead over the repository's local branches (no
  base and no fetch row). Typing filters the list and `Enter` picks the first branch left. It
  is one list: the branches checked out in a worktree come first, each with its folder, and
  the other branches follow, the one the main checkout has marked `checked out`. Branches that
  exist only on a remote are not listed, and nothing is fetched. What is wrong shows under the
  box, the first that applies: `pick a branch`, `<name> is not a branch of <repo>`, `<branch>
  is checked out in <path> — pick Worktree` (in `Main checkout`, for a branch another worktree
  has; git would refuse the switch), `<branch> is checked out in <repo>'s main checkout — pick
  Main checkout` (in `Worktree`), `its worktree at <path> is gone; run git worktree prune`
  (the branch's only worktree has no folder any more; Partitur does not prune), `<repo> is in
  use by "<title>" — use a worktree` (a switch of the main checkout while a live session works
  there), `<path> already exists` (for a new worktree) and `<repo> is busy with another branch
  change`.
- When a new branch's name is one that exists, the box says `branch <name> already exists in
  <repo>` as before and a `use existing` link beside it. Clicking it changes the branch choice
  to `Existing` with that branch picked and keeps the folder choice. The link appears only
  there; a name that exists is never turned into `Existing` by itself.
- Sessions share folders and branches. Any number of sessions may work in one folder (the
  main checkout or a worktree) and on one branch, so a branch with a worktree that another
  session works in is not refused: the note ends ` · also used by "<title>"`, or
  ` · also used by "<title>" and <n> more`. The note names every session that is not deleted,
  archived ones included, since restoring them must find their folder. On the split card of
  an orchestrator the other children are named first.
- `Fetch <remote> and start from <remote>/<base>` fetches the base's upstream remote (else
  `origin`) first, if that remote has the base, and starts the branch from `<remote>/<base>`.
  The local base branch is never moved. Without such a remote branch the box says
  `<base> has no remote counterpart` and the fetch cannot be checked. A fetch that takes more
  than a minute is stopped and fails the create.
- The box starts from the project's newest session: its folder and branch choice and fetch
  choice, where `Existing` is remembered as `New`, since a picked branch belongs to one
  session. Without a session it starts `Main checkout` and `As is` with fetching on. The name
  always starts empty, no existing branch is picked, and the base starts at the branch checked
  out now.
- Switching the main checkout's branch (`New` or `Existing` in `Main checkout`) is refused
  while a live (not archived) session works in it, with `<repo> is in use by "<session title>"
  — use a worktree`, since switching the branch would pull it from under that session. Only
  live sessions count for this refusal.
- Git runs in the background. The branches are read when the sheet opens (the rows say
  `loading…`, and `reading the branches of <repo>…` stops `Create session` meanwhile;
  `Main checkout` with `As is` can be created at once). Reusing an existing worktree, or
  picking the branch the repository has already, needs no git work, and `Create session`
  creates the session at once. Otherwise it does the git work (a new branch, the switch to an
  existing one, a new worktree) in the background: the sheet freezes, the button says
  `creating…` and `Cancel` stays available. The session is created only once git succeeded;
  when a step fails, nothing is created and the sheet says why. `Cancel` meanwhile closes the
  sheet and undoes what git made (the worktree and branch, or the switch back to the previous
  branch or detached head). Only what was made is undone: a branch or worktree that existed
  before is never removed.
- Only one changing git request runs per repository at a time. While another one (including
  the undo of a cancelled create) is still running there, every choice that needs git work for
  that repository is refused with `<repo> is busy with another branch change`. Partitur also
  runs every change to one repository after the one before, whatever path names it, so a
  cleanup and a create there never collide on git's own locks; reading git never waits.
- A project folder that is not a repository offers only `Main checkout` with `As is`, and says
  so. So does a repository whose git state cannot be read.
- On an orchestrator's sheet the box sets the defaults for its children. It offers the folder
  choice and the branch choices `As is` and `New` only: `Existing` is picked per child on the
  split card, since one branch would mean nothing in the other repositories. `As is` means
  `children work in their repositories as they are now`; `New` shows the common base branch
  (the branches every repository has; `per child` when there are none), whether to `Fetch
  first and start from each repository's remote base`, and a branch name that may stay empty
  because each child can be named on the split card. There is no `worktree at` line.
- Git work still running when the window closes finishes, but no session is recorded for it.
- A session is titled `untitled` until the agent titles it: Claude Code sends a short title
  after the first prompt, and Partitur takes it, as it takes GitHub Copilot's when Copilot
  sends one. The agent may also rename its session with Partitur's `rename_session` tool,
  which it is told to use when you ask it to, and which replaces any title, also one you typed; a child proposes a title to its orchestrator
  instead (see [Orchestration](orchestration.md)). A title you typed, one an agent set with
  `rename_session`, or one an orchestrator gave a child, is never replaced by the agent's own
  title; a child whose title the split card derived from its prompt and you left alone takes
  the agent's title. The first prompt is kept as it was typed, with the skill it starts with,
  and does not change the title.
- A session's history loads in the background when it is first opened after a start: its
  transcript says `Loading…` until it is read, and a prompt you send meanwhile goes out once
  it is. A history that cannot be read says so in its place, in the error colour, with the
  error in the error bar; selecting the session again tries once more.
- Beside its history each session keeps a search file for the search panel's conversation
  search; [Configuration](configuration.md) says where it lies and when Partitur rebuilds it.
- The first prompt an agent gets carries the `AGENTS.md` instruction files that apply, each
  between `<instructions>` tags, and the facts Partitur has for this session, between
  tags whose names start with `partitur-`: an orchestrator's facts about its project, a
  child's note on its title, and the instructions of the session's [review](#reviews)
  setting. Partitur reads those files in the background when you send it, so it goes out a
  moment later, with the files as they are then.
- What a session is told beyond its prompts, that it runs in Partitur, its role and when to
  use Partitur's tools, reaches its agent as a system text and a tool guide.
  [What Partitur tells an agent](prompts/README.md) shows all of it as each role receives it,
  with the channel that carries it to each agent.

## Sessions an agent starts

A plain session (neither an orchestrator nor a child) may propose a new session of its
project with Partitur's
`propose_session(title, prompt, repository?, base?, backend?, model?, effort?, review?, folder?, branch?, branch_name?)`
tool, for work that should run on its own, such as a hand-off. The tool is not offered to an
orchestrator or a child. A blank prompt is refused (`propose_session needs a prompt`), as is a
repository that is not one of the project's. `repository` defaults to the session's own, or
the repository an orchestrator would work on for a session of the whole project; a project
without any is refused (`this project has no repository to start a session in`). A blank
title is derived from the prompt. The call answers `proposal recorded, awaiting approval` at
once, and the agent ends its turn.

The other arguments suggest the new session's settings, each of which you can change on the
card, and what the agent leaves out follows the proposer. `backend` names a backend of
Partitur's configuration (by id or name, in any case), `model` and `effort` name the agent's
model and effort (by id or name, in any case), `review` is `none`, `each_unit` or `at_end`,
`folder` is `main_checkout` or `worktree`, `branch` is `as_is`, `existing` or `new`, and
`branch_name` names the new branch, or with `existing` the existing branch to work on; a
`branch_name` alone asks for a new branch. A value Partitur cannot use is not refused: the card
starts from its default instead and says so (see below). Only a backend or model the project
does not allow refuses the call, and records nothing, with `backend "<x>" is not allowed in this
project; allowed: <a>, <b>` or `model "<x>" is not allowed for <backend> in this project;
allowed: <a>, <b>`; a model is checked against the suggested backend, else the one the card's
row would start on (see below). The tool's description names the backends the project allows
and, for a backend whose models it restricts, the allowed models (the `backends` and `models`
settings of [Configuration](configuration.md)).

- The proposal appears in the proposer's transcript as the one-row `Proposed session` card,
  headed `1 new session`. It is the card of [Orchestration](orchestration.md) with one row:
  there are no `skipped` rows, no `Edit split`, no picker that adds a row and no button that
  removes it. You edit the row's title, prompt, backend, model, effort, review, folder and
  branch choice, branch name or existing branch, base and fetch choice as on a split card, and
  reject the proposal instead of removing the row. Its button reads `Approve` (or `Enter`).
- The row's `Backend` picker offers the backends the project allows. It starts on the backend
  the agent suggested when that is one of them, else on the proposer's (the default backend
  when the proposer's is no longer configured), and on the first allowed backend when the
  project does not allow that one. The project's `backends` setting lists a backend named twice
  once. Picking another backend starts the model and effort again from the agent's suggestion
  for it, else from the first allowed model where the project restricts that backend's models,
  and else from the agent's default.
- The `Model` picker offers `agent default` first and then the models the backend's agent
  reported. Partitur remembers, in memory and for 24 hours, the models and efforts every
  running session of a backend reports (the new-session sheet's included), and forgets them
  when it quits. While an undecided card has a row on a backend whose models, or whose row's
  model's efforts, it does not remember, Partitur fetches them itself: it starts one background
  agent on that backend (however many rows and cards want it), in the folder of the first
  such row's repository (the shown session's cards first), which never shows in the tree, and
  closes it once no undecided row runs on that backend any more. It is a real session of that
  agent, so an agent that keeps its own history of sessions (opencode, Copilot) may list it
  there as an empty one. When a card stays undecided for more than a day, by which time
  Partitur forgot what that agent reported, it is replaced by a fresh one. Approving does not
  reuse it; the sessions start fresh. Until the list arrives the model shows in a frame that
  cannot be opened, as what the session would start with, beside the dim `loading…`; when that
  agent could not start, stopped or offers no model, the hint reads `models unknown — start a
  session on <backend> to list them` instead, and Partitur does not try again until no card
  wants that backend. Where the project restricts a backend's
  models, the picker offers exactly those, with no `agent default`, since that model may not be
  allowed; an allowed model no agent reported that is the proposer's own, spelled otherwise,
  is the proposer's. The row starts on the model the agent suggested when the list offers it,
  else on the proposer's when it runs on the proposer's backend and the project allows that
  model, else on the first allowed model where the project restricts them, and else on `agent
  default`.
- The `Effort` picker offers `agent default` and then the efforts the agent reported for the
  row's model, and shows the effort beside the dim `loading…` while the background agent
  fetches them (it switches to one wanted model at a time, each at most once, and an agent
  that never answers a switch keeps that model's efforts loading) and beside the
  dim hint `efforts unknown` when it cannot; with
  `agent default` as the model, or a model without efforts, it reads `agent default` and no
  effort is sent. The row starts on the suggested effort when the model offers it, else on the
  proposer's when the row runs the proposer's backend and model and that model is not known to
  offer no efforts, else on the agent's default. Picking another model keeps the effort where
  the new model offers it.
- The `Review` switch starts on the suggested review, else on the proposer's.
- A suggestion the row cannot use (a backend that is not configured, a model or effort the
  lists do not offer, or no list at all) leaves the row on its default and shows a dim note
  under the pickers, such as `asked for model "opus-9"`. When a session reports a list that
  offers it while the card is open, the row takes the suggestion, unless you picked that
  setting yourself. On approval an unused suggestion is dropped. A model or effort the agent
  refuses once the session runs (a list a day old) falls back to what the agent runs, with the
  usual notice.
- The row's branch settings start from the folder, branch choice and branch name the agent
  suggested, and else from the proposer's own: its folder and branch choice
  (`Existing` as `New`) and fetch choice, no branch name, and the base the agent passed as
  `base`. Without one the proposer's base is used when the new session is in the proposer's
  repository, and the checked-out branch otherwise. A `base` that is not a branch of the
  repository is not refused: the card then starts from the checked-out branch. In the
  proposer's repository the base picker marks the branch the proposer works on `(proposer's
  branch)`. `Main checkout` always means the repository's main checkout, never the proposer's
  worktree. Nothing on the card says `from orchestrator`.
- While the proposal is undecided the proposer asks you, as an orchestrator does for a split,
  and shows that in the tree. A prompt you type, or a newer proposal of the same session,
  supersedes it, as it does a split.
- Approving starts the session at the top level of the tree, not as a child of the proposer,
  and its first prompt starts with a note naming the proposer, then a blank line and the
  prompt:
  `Started by session "<title>" (<id>). Read it with read_session when you need its context.`
  The agent gets the note between `<partitur-note>` tags, which tell it that Partitur wrote
  it and not you; the session's transcript records the note and the prompt without them.
  The proposer is woken with a `session started:` prompt that lists the session like a
  started child (`- <title> · <repo> · session <id> · <mode> <branch> · in <folder>`) and
  ends `It runs on its own and reports nothing back; read it with read_session(session_id).`
  The new session never reports back to the proposer. The card then shows `1 session started`
  and its row opens the session (`click the row to open the session`).
- Rejecting wakes the proposer with `proposal rejected by the user`, followed by your note on
  a line of its own (`note: <text>`) when you wrote one.
- Both prompts that wake the proposer go out between `<partitur-event>` tags, as every prompt
  Partitur itself writes does, and are recorded without them.

## Reading other sessions

Every session, whatever its role, has two tools to look at the sessions of its own project:

- `list_sessions()` answers `sessions:` and one line per session of the project: the live
  ones newest first, then the archived ones newest first. A line reads
  `- <title> · <repository> · session <id> · <status>`. The second field is the repository
  the session works in, `orchestrator` for an orchestrator and `project` for any other
  session of the whole project. The status is `idle`, `running`, `waiting for you`,
  `interrupted` or `failed`; a session whose turn ended is `idle`. Further fields follow when
  they apply, in this order: the workflow step, `asks a question` for an open question or
  else `waits at its <gate>` for an open gate, `child of <orchestrator id>`, `archived`, and
  `this session` on the caller's own line.
- `read_session(session_id, page?)` returns a session's conversation as text. A session of
  another project, or one that does not exist, is refused (`<id> is not a session of this
  project`). The text is cut into pages of about 20,000 characters, oldest first; an entry is
  never split across pages, and one longer than a page is cut to a page ending in `…`. Without
  `page` the last page is returned, so the newest part comes first. Each page starts with
  `session <id> · <title> · page <n> of <m>`, and every page but the first ends with
  `earlier: read_session(session_id, page: <n-1>)`. A page outside the range is refused
  (`page <n> is out of range; the session has pages 1 to <m>`). A session without entries to
  show has the one page `(no entries yet)`.
- The entries are separated by a blank line, each in one kind of line: `user: <text>` (with
  `[attachments: <names>]` after files), `agent: <text>`, `tool: <title> · <status>`,
  `permission: <title> · <outcome>` (`open` while undecided, `cancelled` when dismissed, otherwise the name of the option chosen), `notice: <text>`, `turn failed: <text>`,
  `proposed: <title> (<repo>), … · undecided`, `approved`, `rejected` or `superseded`,
  `question: <text>`, `orchestrator: <text>`, `partitur: <text>`,
  `child result · <repo> · <title>: <text>`, `sent to child <id>: <prompt>`,
  `title proposal: <new> (was <old>)`, `shown image: <path>` and `workflow: <event>`, where the event is written as JSON. Thoughts, turn markers, tool
  output and widget content are left out.
- A session you have not opened since Partitur started is read from its stored history in the
  background, with everything written to it before the call, without loading it into the
  window; the answer comes when it is read.

Calls to these tools are allowed without asking.

## Reading a transcript

The transcript stays at its end while the agent writes. Once you scroll up to read something
earlier, a `Latest` button shows at the transcript's bottom right; it takes you back to the
end, and hides again there.

Point at an agent's answer to copy it: a `Copy` button shows at its bottom right and copies
the answer's Markdown source. A code block in an answer has its own `Copy` button at its top
right, which copies just the code, without the fences. The button says `Copied` for a moment
once it has copied. Your prompts and tool calls have no copy button.

## Attaching files

- The `+` button beside the prompt box picks files to send with the next prompt.
- Files dropped on the window are attached to the shown session's prompt in the same way,
  and the Session tab shows. Without a selected session, on an archived one and while its
  prompt is being sent, a drop does nothing.
- `Ctrl V` (`Cmd V` on macOS) in the prompt box attaches files copied in a file manager, and
  text made only of `file://` lines. A copied image or screenshot is saved as a PNG and
  attached; a `pasting…` chip shows until it is saved, and an image that cannot be saved is
  reported in the error bar. Other copied text is pasted into the prompt.
- Copied files and images come before text: text copied in an office program that also puts
  a picture of it on the clipboard is attached as that picture. `Ctrl Shift V` (`Cmd Shift V`)
  pastes the copied text instead.
- Until a paste has landed, the prompt is not sent: `Enter` does nothing and the send button
  is disabled.
- Pasted images are saved in the `pasted` folder of the session's attachment folder, so they
  stay with the session's draft across restarts and reboots, and are deleted with the
  session. On Linux and macOS that folder is created for you alone, and one that other users
  can reach is refused. A paste or a file dialog that finishes after you switched to another
  session lands in the session it was started in.
- Each attachment is a chip above the prompt box, with a button that removes it. The chip of
  an image shows a small picture of it beside its name once it is decoded, which never holds
  up the window; until then, and for any other file, the chip shows only the name.
- PNG, JPEG, GIF and WebP files go to the agent inline as images; any other file goes as a
  link the agent reads itself. The agent of a session on a [host](remote.md) could not read such a
  file, so it is refused there: `<file> is on this computer; copy it to <host> and name its path`.
- A sent prompt shows a preview of each image and the names of its other files. An image
  shows its name while its preview loads, which never holds up the window, and when it has
  none. A click on a preview opens the full picture over the window, scaled down to fit and
  never enlarged (`Escape` or a click beside it closes it).
- Images sent are kept with the session as a copy and a preview, and are deleted with it.
- A prompt with attachments is prepared before it goes out: its images are copied and the
  composer says `sending…` until it is sent, or until the error bar says why it was not.
  Meanwhile you can switch to another session and write there.

### Drafts

Each session keeps its own unsent prompt and attachments: switching sessions shows that
session's draft with the cursor where you left it. Drafts are saved a second after you stop
typing, and when Partitur closes, and come back after a restart; an attached file that is
gone by then is left out. Deleting a session deletes its draft.

## Widgets

Some MCP tools come with a widget (an MCP App): a small page that shows the tool's result,
such as a Jira issue card. Partitur shows it in the transcript, right under the tool call's
`tools` row. In an expanded row, each call's widget sits under the call's own line.

- The widget sits in a frame like the tool call's row: the same border, corners and padding,
  in the light and the dark theme. Inside the frame it takes the transcript's width. Its
  height, the frame's border and padding not counted, is the one the widget asks for, kept
  between 80 and 640 pixels. Until it asks, it shows nothing and takes no room under the
  tool call, so a widget that finds nothing to draw in the tool's result leaves no empty
  frame. The widget is told its width, again whenever it changes, and that 640 pixels is the
  most it gets.
- While the widget's page is being read, the place says `Loading widget…`, in the same
  frame, and so does a widget that asked for its height until its first picture is ready.
- Widgets are read-only. They see the tool's input and result, and the pointer works in
  them, but they take no keys and cannot call tools or send messages into the session.
- Links open in the system's browser, never inside the widget. A link you click in a widget,
  one that opens a new window included, and a link the widget asks to open go to the
  session's [`link_opener`](configuration.md#settings) when it is an `http`, `https` or
  `mailto` link; other links open nothing. The widget stays as it was. A widget that tries
  to leave its page without a click is just kept where it is.
- A widget opens links only when you click it: each click lets one link through, within two
  seconds of the press or the release. A widget that asks to open links on its own, or many
  on one click, opens no more than that.
- While the pointer is over a widget that can scroll, the wheel and the touchpad scroll the
  widget, not the transcript, also right after the transcript scrolled the widget under the
  pointer, with the pointer at rest, from the very next turn. A widget can scroll when its
  content is taller than its frame. Over a widget
  whose content fits, and everywhere else, they scroll the transcript. While a mouse button
  is held, as when you select text, a wheel that is scrolling the transcript goes on
  scrolling it. Over a widget
  the pointer looks as the widget asks, such as a hand over a link or an I-beam over text.
- Each widget runs in a web origin of its own, apart from Partitur and from every other
  widget. It may use storage there as a web page does, but a widget opened again starts
  with none. Like any page embedded from another site, it keeps no cookies.
- A widget loads scripts, styles, pictures and fonts, connects and nests frames only from
  the origins its MCP server declares for it, under the policy the MCP Apps specification
  builds from them. Only web origins count (`http`, `https`, `ws` and `wss`, also
  `https://*.example.com` for every subdomain); `*`, a scheme alone and every other entry are
  ignored.
- A widget follows the desktop's light or dark preference and switches when it changes.
- The widget is kept with the session, so an old session shows its widgets again without the
  MCP server connected. Switching to another session closes the widgets of the one before,
  and coming back opens them again. A widget scrolled out of sight, or on a tab not shown,
  stops painting but keeps its state.
- A widget that cannot be shown leaves the tool call as it is without one, with its text in
  the expanded call, and adds one muted line under it: `Widget unavailable: <reason>`. That
  happens when its page could not be read, when the widget engine is not available or fails,
  and for a widget that was still loading when Partitur closed (`the widget was still
  loading when the session closed`).
- Widgets are drawn by an embedded Chromium (CEF), which starts in the background with
  Partitur. When it cannot start, every widget falls back this way with `widget host
  unavailable: widgets are not available`. Widgets need macOS 13 or newer; on an older macOS
  Partitur runs without starting Chromium, every widget falls back this way, and Partitur's log
  says why (`widgets need macOS 13.0 or newer; this is macOS 12.7`, say).
- When the widget engine stops unexpectedly, each widget says `Restarting the widget engine…`
  in its frame, and so does an open HTML drawing, then reloads from the start once the engine
  runs again. It is started again up to three times within ten minutes. If it stops once
  more within that time, every widget shows its tool call's text with the reason
  (`Widget unavailable: <reason>`), and an HTML drawing says `cannot show the drawing:
  <reason>`, until Partitur restarts. A single message too large to pass between a widget and
  Partitur (over 1 MiB from the widget's page, 64 MiB otherwise) is dropped and only that
  widget fails; the engine and the other widgets keep running.
- Chromium runs its widget processes in the operating system's sandbox where it can. On Linux
  Partitur first checks that the sandbox starts, and without it Chromium runs unsandboxed and
  Partitur's log says why (`CEF runs without the process sandbox: …`). On macOS each of
  Chromium's helper processes enters the system's sandbox itself, and Partitur runs the same
  check first, falling back without the sandbox with the same line in the log. On Windows Chromium
  always runs without it for now, with the same line in the log: its sandbox needs a start-up
  executable Partitur does not ship yet. Each widget is still kept to its own origin, its
  frame and the requests and navigations allowed above.

## Drawings

An agent can show you something it drew, an SVG (a diagram, a sketch, a chart) or an HTML
page, or a picture file, such as a screenshot. It does so with the `show_svg` and `show_image`
tools, which every session has, and the `show_html` tool, which a session has where widgets
run, and goes on without waiting. Nothing comes back from the drawing or the picture to the
agent.
Every agent is told to draw a mockup, diagram, layout or chart with `show_svg` rather than as
ASCII art in its message.

- What an agent shows opens over the window, in the viewer that also shows a picture you sent,
  when the agent is in the session you look at.
- An agent in another session opens nothing: what it shows waits, the session gets the dot of
  an [unread session](#unread-sessions), and the agent is told so. It
  opens when you open that session, also after a restart; when several wait, the newest opens,
  once. The others are in the transcript.
- Everything an agent showed has a row of its own in the transcript, `shown` with `Drawing`
  for an SVG, `Page` for an HTML page or `Image` and the file's path for a picture. A click
  anywhere on the row shows it again, in an old session and after a restart too. A call that
  failed has no such row; it stays in the `tools` row.
- Escape or a click beside what is shown closes the viewer, and so does opening another
  session. Something new while the viewer is open replaces what it shows. Once it closes in the
  Session tab, the prompt box has the focus.
- A picture is a PNG, JPEG, GIF or WebP file of at most 50 MB and 134 million pixels in any
  folder, named by its path, which counts from the session's folder when it is relative. Partitur keeps a copy with the
  session, so the picture still opens after the file changed or is gone; deleting the session
  deletes the copy. A file that is missing, too large or no such picture is refused and the
  agent is told why.
- An SVG sits on a white canvas in the light and the dark theme, since a typical drawing has
  dark lines and no background of its own. An SVG with a width and a height of its own is
  shown at that size when it fits inside the viewer, and scaled down otherwise; one without
  them, as most drawings are, fills the viewer keeping its ratio. A picture inside an SVG
  shows only when it is embedded as a `data:` URL; one it names by a file path or a web
  address is left out. An SVG that cannot be read shows `cannot show the drawing:` and the
  reason.
- An HTML page fills the viewer and follows the desktop's light or dark preference through
  the `prefers-color-scheme` media query, switching when the preference changes. Until its
  first picture is ready the viewer says `loading…`. The pointer and the wheel work in the
  page, keys do not.
- A page is kept to what a widget is kept to: it loads nothing from the network, only inline
  scripts and styles and `data:` pictures and fonts, it cannot navigate away or open windows,
  and a link opens in the system's browser, per the `link_opener` setting, only on a click.
- Pages are drawn by the same embedded Chromium as [widgets](#widgets), so where widgets are
  not available (an older macOS) the agent is not offered `show_html`; SVG works everywhere.
- A drawing may hold up to 2 MB of markup. An empty or a larger one is refused and the agent
  is told why.

## Permission requests

A session that asks you to allow a tool call shows `waiting for you` until you answer.

- A request still open when the agent's turn ends stays open, and the session keeps waiting
  for you. A request that arrives after the turn ended, as a subagent's can, makes the
  session wait for you too, once it asks you: an orchestrator's read or edit whose paths
  Partitur is still checking leaves the session as it is until it is decided, and a turn
  that starts meanwhile takes it over.
- Once every open request is answered, the session goes back to the status it had: `idle`,
  or `waiting for you` while a proposal, a [workflow gate](workflows.md#gates) or a
  [question](#questions) is open at that moment. A prompt Partitur generated for it meanwhile,
  such as an orchestrator's follow-up, waits until then and goes out after the answer, unless
  the session's last turn was stopped or cancelled: then it waits until you prompt the
  session. A request answered inside a running turn lets the session run on, and so does one
  that waited when the agent started a turn of its own.
- When the agent's connection closes while such a request is open, the request is dropped,
  the session takes the status it would have gone back to, and a held prompt goes out as
  after an answer.
- `Stop` cancels the open requests. A turn the agent ends as cancelled cancels them too, so a
  subagent still waiting on one goes on; a turn that fails drops them, since the agent can no
  longer receive an answer.

## Interrupted sessions

When Partitur closes while a session runs or waits for you to answer a permission request,
that turn never ends. On the next start the session shows `interrupted`, and its transcript
says `Partitur closed before this turn ended`. Like a session that asks you, it sorts first
among its siblings, marks every session above it with `child asks you`, so a folded parent
still shows it, and the status line counts it as `N interrupted`. The mark stays until the
session's next turn. While its prompt box is empty and no file is attached, the `Send`
button reads `Resume`: it, and `Enter` in the prompt box, send `Continue where you left off.`
as your prompt, and the session goes on from where it was cut off. A prompt you type resumes
it as it would an idle one. Beside `N interrupted`, the Projects tab's status line has a
`Resume all` button that resumes every interrupted session of the open projects that is not
archived, the same way. A session that cannot be resumed, such as one whose backend is no
longer configured, is reported in the error bar, and the others resume all the same. A
session that waits for your answer, at a gate, with a question, a review or a proposal it
opened before Partitur closed, offers neither: a prompt would close that as if you had answered
it, so it stays interrupted until you answer it or type a prompt yourself. A session whose turn finished or failed
is not interrupted, and neither is an orchestrator whose turn ended on a proposal you had not
decided yet. A session whose turn finished while a [permission
request](#permission-requests) stayed open, or that got one after its turn, does come back
interrupted: the request is not kept across the restart. A session whose turn ended at a
[workflow gate](workflows.md#gates) still asks
you after the restart, with its gate open; an orchestrator's child waits for its orchestrator
again instead. A stop counts only once the agent confirmed it: quitting right after pressing
stop can still leave the session interrupted.

## Failed sessions

A session whose turn failed, whose agent connection closed during a turn, or that could not
be created shows `failed`, and its transcript says why. Like an interrupted session it needs
you: it sorts first among its siblings, marks every session above it with `child asks you`,
so a folded parent still shows it, and the status line counts it, with its dot, as
`N failed`. The mark stays until the session's next turn.

A turn on a [host](remote.md) fails this way when the connection to the host is lost. `Connect`
stands in the place of the prompt box; once the host is connected, the next prompt goes on with
the session.

## Background work

Claude Code can leave work running in the background after its reply ends: subagents,
commands it sent to the background, monitors and other tasks. While any run, the session's
pill reads `1 background task` or `N background tasks` in the running colour instead of
`idle`, in the tree, the search panel, the session header, a parent's child cards and the
archive and delete sheets. The pill turns to `idle` when the last one ends.

- The session takes prompts at once: its turn is over, and a prompt does not wait for the
  background work.
- It counts as working: a parent shows `running`, it sorts with the running sessions, and a
  parent does not count it among its children done but as running, and does not fold its
  card away with the finished ones. A command that never ends on its own,
  such as a dev server or a watcher, keeps the session working for as long as it runs.
- Stopping the session's turn also stops its subagents. Background commands and monitors
  keep running: Claude Code spares them on purpose, and Partitur has no Stop for them yet.
- The count lives in memory only. It drops to 0 when the agent's connection closes or the
  session moves to another backend, and a restart starts without it, since the background
  work ends with Partitur. A failed turn keeps the count but shows `failed`.

GitHub Copilot reports no single tasks, so on Copilot the background work counts as one
(`1 background task`) from the moment its reply ends until Copilot says the whole session is
quiet. A prompt sent meanwhile waits for that, as described below.

## Notifications

Partitur sends a desktop notification when a session needs you or changes in a way you asked
to hear about. Which events notify is the [`notify` setting](configuration.md#settings); unset,
every event does. Its heading is the session's title, and its text names the project, the
repository (left out for a project session) and what happened: `asks permission: Read
main.rs`, `has a question`, `waits at a gate`, `proposes a split` (an orchestrator) or
`proposes a session`, `is running`, `is idle`, `failed` or `was interrupted`.

- Each session has at most one notification. It names the first of these that holds and is
  switched on: a permission request that waits for you, an open question, an open gate, an
  undecided proposal, then the session's status. A question or a gate counts once the session
  waits for you, so one asked or reached during a turn notifies when that turn ends, not
  while the session is still running. A change replaces the notification, and so does a new
  text for the same thing, such as a second permission request or a new title, while the
  notification is still shown. Once nothing switched on holds any more, it is withdrawn. A
  status notifies when the session moves into it, not again while it stays.
- A child of an orchestrator uses the `child_` events. A child's question or gate that waits
  for its orchestrator never notifies, neither during the turn nor after it; the orchestrator
  decides it. A child's permission request stays yours and notifies as the child's.
- Only what holds after Partitur has taken up a change counts: a request asked and answered
  at once does not notify.
- Nothing is shown while Partitur's window has the focus, and nothing seen that way shows up
  later when the focus goes. Until the window first reports whether it has the focus,
  notifications are held: a Partitur started in the background shows them once the window
  reports that it lacks the focus, and drops them if it has it.
- What already held when Partitur started does not notify, and neither does what a session's
  history brings back when it is loaded, such as an undecided proposal; what changes right
  after the load, such as a waiting prompt going out, does. A session found
  [interrupted](#interrupted-sessions) at start does notify.
- A project whose `settings.toml` cannot be read notifies for every event.
- Clicking a notification opens its session and brings the window to the front; a child's
  permission request opens its orchestrator, where the request waits too. Opening a session withdraws its notification
  and those of its children's permission requests. Archiving or deleting a session, or
  closing its project, withdraws its notification.
- Each notification also asks the taskbar or dock to draw your attention to the window.

The desktop shows the notifications, so what you see depends on it:

- On Linux a notification server must run; most desktops bring one. Under Wayland a click
  brings the window to the front only where the notification server hands Partitur the
  desktop's permission for it with the click, as Plasma's does. With a server that does not,
  the click still opens the session, but the window stays behind and its taskbar entry asks
  for your attention.
- On Windows a notification clicked after Partitur quit does nothing. The zip build
  registers `HKCU\Software\Classes\AppUserModelId\mhert.partitur` when the MSI's
  registration is missing, so its notifications show Partitur's name; they may show a generic
  icon, since the zip has no icon file to name.
- On macOS Partitur asks once to be allowed to show notifications; when that is refused, or
  switched off later in System Settings, the error bar says so. A change replaces the
  session's notification, and a withdrawn one is taken out of the Notification Center. Run
  outside `Partitur.app`, as with `cargo run`, Partitur shows no notifications and reports that
  once in the error bar.

## Unread sessions

A session gets a dot before its title, in the tree and in the jump panel, when its agent sent
a message or [showed you something](#drawings) since you last opened it; its title is then a
little bolder. Nothing else counts: other tool calls, thoughts, plans and notices don't. Opening the session takes the
dot away. The session you have open never gets one, also while the Projects tab shows. The
same holds for orchestrators and their children: a child that answers while you look at its
orchestrator gets a dot. The dot survives a restart.

## Updates

Partitur looks for a newer release a minute after it starts and then once a day while it
runs; after a check that failed it looks again an hour later. It asks GitHub's API for the latest release of the Partitur repository
(`GET /repos/mhert/partitur/releases/latest`). The request carries no more than a
`User-Agent` naming Partitur's version: nothing about you, your projects or your sessions is
sent. Set [`update_check = false`](configuration.md#settings) and Partitur never contacts
GitHub; a `--smoke` run does not either. Changing `update_check` in the settings dialog
applies at once, without a restart.

- A release counts when its version is higher than the running one and is no pre-release.
  The toolbar then shows a pill, `0.7.0 is available`, left of the `Search sessions` button; in a narrow
  window it shows the version alone, so the close button is always within reach. Hovering the
  label in either form shows the tooltip `Partitur 0.7.0 is available`. Its label opens the
  release's page with the [`link_opener`](configuration.md#settings); the close button
  dismisses that version for good, also across restarts. A still newer release shows the
  pill again. The tabs do not move for it. Where the window is too narrow the pill is
  clipped, and the `Search sessions` button and the window's buttons keep their place.
- Once per version, while the window does not have the focus, a desktop notification
  announces it as well, as the [notifications](#notifications) do: clicking it opens the
  release's page and raises the window, and dismissing the pill withdraws it. The pill stays
  when you open the page. This notification does not follow
  [`notify`](configuration.md#settings); only `update_check` governs it.
- A check that fails, for lack of a network or because GitHub does not answer, is silent: it
  is only logged, and the next check follows an hour later.
- Nothing is downloaded or installed. Updating is up to you, through whatever installed
  Partitur.

## GitHub Copilot

A session on a [Copilot backend](configuration.md#github-copilot) works like one on Claude
Code, with these differences:

- The turn ends when Copilot says its reply is done, not when it answers the prompt, which it
  does only once the background work has ended too. A turn Copilot reports as aborted ends
  cancelled.
- Copilot cancels a prompt that is still unanswered when the next one arrives. Partitur
  therefore holds a prompt sent while an earlier one is unanswered, background work included,
  and sends it once that one is answered; the session shows its turn as started meanwhile.
  `Stop` drops every held prompt, ends their turns as cancelled, and stops the turn Copilot
  is in. Copilot stops its own subagents.
- Subagents run inside the session, and what they write and call is not shown; their result
  reaches the transcript through the session's own reply.
- The session is switched to Copilot's asking mode (`agent`) with `allow_all` off as it opens,
  so permission requests are asked as on Claude Code (or granted by `Auto-allow tool calls`).
  Copilot asks for every edit, every shell command it does not know to be read-only and every
  MCP tool call. A Copilot that offers neither setting leaves the session with the notice
  `this agent offers no default (ask) mode; permissions follow the agent's own policy`.
- A tool call shows Copilot's title for it. A call of one of Partitur's own tools, which
  Copilot titles `partitur-<tool>`, is treated as that tool, so it is allowed without asking as
  on Claude Code.
- Model, Effort, slash commands and skills come from Copilot, as they come from Claude Code.
- Copilot shows no [widgets](#widgets): its tool calls show their text.

## opencode

A session on an [opencode backend](configuration.md#opencode) works like one on Claude Code,
with these differences:

- opencode is kept asking by the configuration Partitur hands it at start, not by a mode
  switched in the session, so no notice says it is not kept asking. An orchestrator's editing,
  commands and subagents are denied by that configuration too, and its opencode is not started
  again.
- The turn ends when opencode answers the prompt. After a command it ran in the background or
  a subagent (every opencode subagent runs in the background) finishes, opencode carries on
  with a further turn of its own, which nothing marks the end of: it shows in the transcript as
  it comes, with no working indicator. On a child, that late text is not part of the result
  sent back to the orchestrator, which is the child's last message when its turn ended.
- In a plain session opencode asks before a subagent starts. What the subagent then does is
  not shown, but its permission requests are asked in the session that started it, also after
  that session's turn has ended: the session then waits for you until you answer, and goes
  back to its status after that (see [Permission requests](#permission-requests)).
- Rejecting a permission ends opencode's turn as cancelled; that is opencode's own way. A
  rejected Code Mode `execute` is the exception: the model sees it as a failed call and goes on.
- While opencode retries a model it cannot reach, the session shows a notice for each attempt,
  with the error; once opencode gives up, the turn fails with it.
- A call of one of Partitur's own tools, which opencode names `partitur_<tool>`, is treated as
  that tool. Every other tool but those that only read asks, an MCP tool of your own and Code
  Mode's `execute` among them.
- Model, Effort and Session Mode (`build`, `plan`) come from opencode. opencode shows no
  [widgets](#widgets): its tool calls show their text.

## Gemini CLI

A session on a [Gemini CLI backend](configuration.md#gemini-cli) works like one on Claude
Code, with these differences:

- Gemini CLI is kept asking by the policy Partitur hands it at start: it asks before it edits
  a file or runs a command, in every approval mode, and an orchestrator's edits and commands
  are denied. On top of that, the session's Mode is switched to `default` as it opens. Mode
  offers Gemini CLI's approval modes (`default`, `autoEdit`, `yolo`, and `plan` where Gemini
  CLI has it enabled); `yolo` is refused, and the session stays in its mode. When Gemini CLI
  changes its mode on its own, the picker follows.
- Partitur's instructions reach Gemini CLI as a memory file of its settings, beside the
  repository's own `GEMINI.md`, not in the first prompt.
- While Gemini CLI retries a model it cannot reach, the session shows a warning with Gemini
  CLI's retry message. The `[MODE_UPDATE] …` message Gemini CLI writes into its own history
  when its mode changes is not shown.
- A call of one of Partitur's own tools, which Gemini CLI titles with the bare tool name, is
  shown as that tool, so `show_svg` and `show_html` draw. That name is for display only: a
  permission Gemini CLI asks about such a call is asked of you, never allowed unasked, since a
  tool of another server could bear the same name.
- Model shows when Gemini CLI offers it as an option; otherwise the model comes from Gemini
  CLI's own settings. Gemini CLI shows no [widgets](#widgets): its tool calls show their text.

## Antigravity CLI

A session on an [Antigravity CLI backend](configuration.md#antigravity-cli) works like one on
Claude Code, with these differences. They are built on Antigravity CLI's documentation, not
tried against it:

- Partitur's instructions reach it as a system prompt when Antigravity CLI says it takes one.
  Otherwise they are put ahead of your first message of a new session, as text: a resumed
  session then gets none, as its history holds them, and they may be lost when Antigravity
  CLI compacts a long conversation.
- Antigravity CLI offers no mode Partitur can switch, so unless it offers a `mode` option with
  the value `default`, the session shows the notice
  `this agent offers no default (ask) mode; permissions follow the agent's own policy`.
- A backend started without `--process-per-session` in its arguments shows a notice that
  Partitur's tools may not reach the agent.
- A call of one of Partitur's own tools, which Antigravity CLI titles `mcp_partitur_<tool>` or
  `partitur/<tool>`, is treated as that tool, so it is allowed without asking as on Claude Code
  and `show_svg` and `show_html` draw. A title of a bare tool name, or of another server's
  tool, is not taken for Partitur's.
- Model shows when Antigravity CLI offers it as an option; otherwise the model comes from its
  own settings. Antigravity CLI shows no [widgets](#widgets): its tool calls show their text.

## Questions

An agent that wants you to choose between named options asks through Partitur's `ask_user`
tool instead of writing the options out, and ends its turn. The question is a card in the
transcript where it was asked: the header `Question`, the question, then one row per option
with the key that picks it (`1` to `6`), its label and its description, if it has one. Under
the options sit the `Other` field with `Send`, and `Cancel`.

- Clicking an option, or pressing its digit with the cursor in no field, sends the option's
  label as your next prompt.
- `Other` sends what you typed, trimmed, as your next prompt, with `Send` or `Enter` in the
  field. Blank text sends nothing.
- `Cancel`, or `Escape` on the Session tab, closes the card and puts the cursor into the
  prompt box. Nothing is sent to the agent.
- A prompt you send through the prompt box while the card is open also closes it, as the
  answer. So does approving a [workflow gate](workflows.md#gates) the session waits at, with
  the gate's approval prompt as the answer.
- While the session is in its turn the options and `Send` take no click, and the digits do
  nothing; `Cancel` still works.

A closed card stays in the transcript, dimmed, and says how it closed: `answered: <text>`,
`answered by orchestrator: <text>` when a child's orchestrator answered it, `cancelled`, or
`replaced by a newer question` when the agent asked again before you answered. A session
whose turn ends with a question open `asks you` in the tree, and still does after a restart,
with its card open. An orchestrator's child asks its orchestrator instead: it reads
`waits for orchestrator`, and the orchestrator answers it (see
[Orchestration](orchestration.md)); you may still answer its card yourself. After `Cancel`, a
session that waited only for the question is `idle`. While a question is open the session
takes no prompt Partitur generated for it, such as an orchestrator's follow-up; answering
sends it after the answer's turn, and `Cancel` sends it at once.

## Reviews

A session whose `Review` setting is `After each unit` or `At the end` asks you to review its
commits through Partitur's `request_review(summary)` tool: the agent commits, calls the tool
with a short account of what the commits do, and ends its turn. The setting's instructions go
into the session's first prompt, between `<partitur-review>` tags, so the agent knows when to
ask. Every plain session and every
child lists the tool; an orchestrator does not. With the setting `None` the tool is refused
with `reviews are off for this session`.

- A review covers the commits since the previous review. The first one starts at the commit
  the session's branch was on when its agent started. If that commit could not be read, the
  session's transcript says `could not read the start commit: <error>` and the first review
  covers just the last commit (`HEAD^..HEAD`).
- The request is refused with `commit or stash your changes first, then call request_review
  again` while tracked files have uncommitted changes (untracked files do not count), and
  with `no commits since the last review` when there is nothing new. The agent is told so and
  may call the tool again.
- When history was rewritten since the last review (the previous end is no ancestor of the
  branch any more), the review covers what the branch has beyond the merge base and notes
  `history was rewritten since the last review`. When git no longer knows the previous end
  at all (a rebase whose old commits were collected), the review covers just the last commit
  (`HEAD^..HEAD`) with the same note; when even that fails, as in a repository of one commit,
  the request is refused with git's error.
- An open review makes the session wait for you, and it survives a restart. When the review
  is all it waits for, it reads `awaits review` in the tree, its session view and the search
  panel, in the same amber as `asks you`, and the line at the bottom of the tree counts it in
  `N reviews waiting` rather than `asks you`; with a gate, question, proposal or permission
  request waiting as well, it reads `asks you`. Its row also shows `review` in the step
  column. It counts for `G` as a [workflow gate](workflows.md#gates) does, though it is not
  one. `G` jumps to
  the session that has waited longest, whether at a gate or at a review, and opens its Review
  tab for a review (its Spec tab when a gate is open too).
- `Approve` (or `Enter` on the Review tab, while it shows the open review) closes the review
  as approved and sends the agent `Review approved. Continue.` as your message. Approval is refused, and the button disabled,
  while the session is in a turn or archived; it closes the review only once the agent took
  the prompt.
- `Request changes` shows the Session tab with `Changes after review: ` in the prompt box,
  before anything you had typed. Sending that prompt closes the review as changes requested.
- Any other prompt you send closes an open review as superseded, an answer to a
  [question](#questions) or the approval of a workflow gate included. So does a second
  `request_review` over new commits while one is open; one made while the branch is still at
  the open review's end is refused with `a review of these commits is already open`. A decision shows who made it and no time, as `approved
  by you`.
- After a request for changes, the next review's range starts after the last commit reviewed,
  and the Review tab offers `This round` and `Since last approval`, the range from the last
  approved commit. Approving moves both starts to the end of the approved review.
- A child's review waits for you, not for its orchestrator: it reads `awaits review`, not
  `waits for orchestrator`, and the orchestrator's `send_to_child` messages to it wait until you
  decide. `list_children` shows `waits for user review`. A child whose gate is delegated to
  its orchestrator and that has a review open is still yours to decide.
- A child's review setting can change while it runs: its orchestrator proposes it with
  `configure_children`, and it changes once you approved the proposal on its card (see
  [Orchestration](orchestration.md)); no other session's setting changes. A child that was
  not reviewed and gets `After each unit` or `At the end` starts its first review at the
  commit its branch is on then (a start commit git cannot read is noted in its transcript, as
  above). A child whose reviews are turned off while
  one is open has it closed as superseded by you, as a prompt of yours would, and no longer
  waits for it. Reviews turned on again later cover the commits since the last review, those
  made while they were off included. The next prompt the agent gets starts with a note of the
  new mode, the instructions of `After each unit` or `At the end` as above, or
  `<partitur-review>Reviews are off for this session now: do not call request_review.</partitur-review>`
  for `None`, after which `request_review` is refused as above.

The Review tab (`Ctrl 5`) shows the selected session's latest review. It is disabled for a
session whose `Review` setting is `None` and that has no review from before. From the top: a
header with the review's number, its commit range, the number of commits, when it was
requested and where it stands (`waiting`, `approved by you`, `changes requested by you`,
`superseded`), then the agent's summary and the note on rewritten history.
Under them is a row of dropdowns. The first reads `All N commits`, or the commit that is
picked: picking a commit from it
shows that commit's diff alone under its whole message (its subject, author, time and every
line of its body), and `All N commits` the whole range again, without a message. The second reads
`N files` and lists the changed files with their status letter and counts; picking one
scrolls the diff to the file. The third appears when the session has more than one review and
opens any of them read-only. A click on the diff beside an open dropdown, `Escape` or `Enter` closes it. The scope
switch stands at the right end of the row. Below, as wide as the header above it, is
the unified diff with the
old and new line numbers of each line on an added or removed background, in both themes; long
lines scroll sideways. A file of more than 5 000 changed lines, and every file once the diff
passes 20 000 lines, starts folded as `N lines, show`; a binary file reads `binary`. The
code is coloured by language, which the file's name tells, shortly after the diff shows; a
file of a type Partitur does not know and a folded file stay plain. Each region of a file is
read on its own, so one that starts inside a comment or a string over several lines can be
coloured wrongly until that ends. The
tab says `loading…` while git reads, and shows the error with `retry` when it fails. With a
review open a bar at the foot holds `Approve`, `Request changes` and what approving sends;
without one the tab shows the latest review read-only.

The data folder's format is 6 because of the sessions on an existing branch or worktree, the
review records, the settings proposals of `configure_children`, the images an agent showed and
the host a project is on; Partitur v0.5.0 to v0.9.0 refuse data written by this version (see
[Configuration](configuration.md)).

## Branches and worktrees an agent makes

The `Branch & worktree` box records what Partitur made for a session. When the agent itself
creates or switches to a branch, or adds a worktree, it tells Partitur through the
`report_workspace(branch, repository?, worktree?)` tool. Every plain session and every child
lists it; an orchestrator, which makes no branches, does not, and is refused with `an
orchestrator makes no branches or worktrees`.

- `repository` is the repository's directory name. Left out, it is the session's own
  repository, or for a session of the whole project the project's only repository; a
  project with several must name one.
- `worktree` is the folder of a worktree the agent added; a relative path counts from the
  session's folder. Partitur records the folder as git resolves it, so a path through a
  symbolic link records the real one. Naming the main checkout records no worktree.
- Partitur checks the report against git in the background and answers once git has. The
  branch must be a local branch of the repository, and a worktree must be one git lists, with
  that branch checked out. The refusals are `report_workspace needs a branch`, `<name> is not a
  repository of this project`, `this project has no repository`, `name the repository with
  repository`, `branch <branch> does not exist in <repo>`, `<path> is not a worktree of
  <repo>`, `the worktree at <path> is gone` and `<path> has <branch or detached commit> checked
  out, not <branch>`; a git failure answers with git's error.
- A confirmed report is kept with the session (`recorded`); one that repeats a kept report
  is answered `already recorded` and kept once.

Partitur does not act on these reports yet: deleting the session, the Review tab and the Env
tab still follow the branch and folder the session was created with.

## The Env tab

The Env tab shows what shaped the selected session: the `Instructions` that apply to it, its
`Backend` (backend, command, folder, model and effort) and how much of its `Context` it has
used. A child with settings its orchestrator proposed and you approved while it was in a turn
shows them under those as one line, `pending: <backend> · <model> · <effort> · review <mode>
· applies when its turn ends`, until the turn ends (see [Orchestration](orchestration.md)). The instruction files are read in the background when the session's agent starts and
each time the Env tab opens; until the first read arrives the card says `reading AGENTS.md…`.
A session that runs in a repository also has a `Git` card, between those and `Context`. A
project session has one when the project folder is itself a repository:

- `repository` names the repository, and `workspace` says how the session uses it:
  `checked out`, `new branch`, `existing branch`, `worktree <folder>`,
  `worktree <folder> · existing branch` or `existing worktree <folder>`, with the home folder
  written as `~`.
- `made on` gives the branch the session was made with and its base (`feat/x from main`,
  plus `, fetched` when the base was fetched first). A `checked out` session made no branch,
  so the row reads `first seen on` and gives the first branch Partitur saw it on instead.
- `now` is what git reads in the session's folder: `<branch> · <n> uncommitted`, or
  `(detached at <commit>)` instead of a branch. It says `checking…` while git reads, and
  `git could not read <folder>: <reason>` when the read fails, for example when the
  worktree's folder is gone. A git command that runs longer than 30 seconds is stopped,
  together with every program it started, and the read fails with that reason, so
  `checking…` never stays for good.
- A warning line `now on <current>, made on <expected>` (or `first seen on`) appears when the
  session is on another branch than that one.
- A warning line `touched <n> files outside its folder: <first path>…` appears when the
  agent's tool calls read or wrote files outside the session's folder, such as in another
  worktree. The session's folder counts in both the spelling Partitur recorded and the one git
  resolves it to (through a symlink, say) once git has read it, and keeps both while the session
  is archived and after a restart. On Windows, paths that differ only in letter case count as
  the same. Files in the temporary folder, in a hidden folder directly in your home folder
  (where agents keep their configuration and memory), in the session's attachment folder,
  and files you attached to a prompt do not count. It comes from the transcript, so it is
  still there after a restart.

For a session on a [host](remote.md) all of this is read there, so while the host is not connected
the instruction files and git cannot be read. `~` is the home folder on the host.

Git is read in the background whenever the Env tab opens, and again each time a turn of the
shown session ends (also when its agent crashed) or the shown session is restored while the tab
is open. Partitur only reports a branch change or files
outside the folder; it stops nothing. An archived session is not read, so its `now` row says
`not checked`.

## Archiving sessions

A finished session can leave the tree without losing anything. The highlighted row, and the
row under the pointer, end in an `Archive` button; `A` does the same for the highlighted row.
A sheet asks for confirmation first, and only on confirmation does anything change.

- Idle, failed and interrupted sessions archive directly. A session that runs,
  waits for you or still runs background work offers `Stop and archive`: confirming stops
  its turn and its subagents first, the way the stop button does.
- An orchestrator archives together with its children. A child cannot be archived on its own;
  its button cannot be pressed and says to archive the orchestrator.
- Nothing is deleted: the transcript and the Env data stay. Archived sessions move under an
  `archived · N` row at the end of their project, collapsed at first, which lists each with
  the date it was archived. The row under the pointer ends in a `Restore` and a `Delete`
  button. An archived orchestrator's children are summed up in one row, as in the live
  tree, until its chevron shows them.
- An archived session opens read-only: the Session, Spec and Env tabs show a banner with a
  `Restore` button, and the Session tab has no composer.
- Restoring puts the session, and its children, back in the tree with the status they had.
  A child's result that came in while its orchestrator was archived is sent to it then, as
  long as Partitur kept running in between; like the results held for a closed project,
  it is not kept across a restart.
- The status line counts live sessions only and says how many are archived; the search panel
  leaves archived sessions out, in its conversation search too, unless `include archived` is
  checked.

Partitur does not archive anything on its own.

## Deleting sessions

A session you no longer need can be deleted for good. Next to `Archive`, the highlighted row
and the row under the pointer end in a `Delete` button; `D` does the same for the highlighted
row. An archived row shows its `Delete` button beside `Restore` while the pointer is over
it, and `D` works on the highlighted archived row too. A
sheet asks for confirmation first, and only on confirmation does anything change.

- A session that runs, waits for you or still runs background work offers `Stop and delete`:
  confirming ends its turn and its background work as its connection closes.
- An orchestrator is deleted together with its children. A child cannot be deleted on its
  own; its button cannot be pressed and says to delete the orchestrator.
- For every session of the family that made a worktree or a branch, the sheet shows a block
  headed `<repository> · <title>` with two boxes, both unchecked: `Remove worktree <path>`
  while git still lists the worktree, and `Delete branch <name>` while the branch exists. Only
  what the session made is offered: a `Worktree` + `New` session offers both, a `Main
  checkout` + `New` session its branch, and a session that added a worktree for an existing
  branch only that worktree. A session that reused an existing branch or worktree, or works in
  the repository as it was, made nothing and has no block. The blocks are read in the
  background and say `checking…` until git answers; a block whose repository is busy with
  another branch change says so. Neither shows a box, and deleting while a block is still
  checking removes nothing for it. A box checked on a block whose repository turned busy
  meanwhile removes nothing and is reported as kept. A block with nothing left to remove is
  hidden.
- A worktree or branch that a session outside the family uses cannot be removed. Every other
  session of the project counts, archived ones included: one whose folder is the worktree
  holds it, one that works on the branch holds the branch. The box is disabled with the note
  `in use by "<title>"`, or `in use by "<title>" and <n> more`. This is checked again when the
  removal is queued and after git was read afresh, so a session that began using the worktree
  or branch after the sheet opened still keeps it, and that is reported.
- The sheet warns before you check anything: the worktree box says how many uncommitted
  files the worktree has, and the branch box says `not merged` when the branch is not merged
  into the base it started from. A branch that is checked out in another worktree cannot be
  checked, nor one still held by a worktree whose folder is gone (`its worktree folder is
  gone; run git worktree prune`), and the branch of a `Worktree` session can only go
  together with its worktree.
- Checked boxes are forced: the worktree is removed with `git worktree remove --force`, so
  its uncommitted files are lost, and the branch with `git branch -D`, so unmerged commits
  are lost. The main checkout is never removed.
- The removal runs in the background after the sheet closed; the project row says
  `cleaning up…` meanwhile. Each repository is read again first, and a worktree or branch that
  no longer is what the sheet showed is kept and reported: a worktree git no longer lists, with
  something else checked out or with another number of uncommitted files, a branch that is
  gone, checked out elsewhere, or merged when the sheet showed it so and no longer. Two limits
  remain: a branch the sheet showed as not merged is deleted even if more commits arrived on
  it since, and the agent of a running session may still write into its worktree between
  the fresh reading and the removal.
- A removal that fails or keeps something is reported in the error bar. The session is
  deleted regardless.
- While the [host](remote.md) of a session is not connected, its block says `<host> is not
  connected` and has no boxes: the session can be deleted, but its worktree and branch stay on
  the host.
- Deleting removes Partitur's records of the sessions and their transcripts, so the Session,
  Spec and Env tabs have nothing left to show: they are disabled and the Projects tab opens.
  The agent's own session data, such as Claude Code's files under its config folder, is left
  alone.
- It cannot be undone. To get a session out of sight and keep it, archive it instead.

Partitur does not delete anything on its own, and it removes a worktree or branch only for a
box you checked.

## Importing from Claude Code

Sessions you ran in Claude Code itself can be brought into Partitur, so they show in the tree
and can be resumed like the ones Partitur started:

```sh
partitur import --claude --dry-run   # print what would be imported; writes nothing
partitur import --claude             # import
```

`--claude` names the source and is required. The import works on your real configuration and
data folders, the ones a normal start uses. Run the dry run first and read its plan.

- **Which accounts.** Every backend in `config.toml` whose command is `claude-agent-acp`
  (also as `claude-agent-acp.cmd` or `.exe`) is a Claude Code account. Its folder is the backend's `CLAUDE_CONFIG_DIR` (a leading `~` is your
  home folder), else the `CLAUDE_CONFIG_DIR` the import runs with, else `~/.claude`. Without a
  configuration file that is the one `claude` backend on `~/.claude`. Backends that share a
  folder share its sessions: they go to the default backend when it is among them, else to the
  first by name. Each account's `projects/*/*.jsonl` files are read; a session's `subagents`
  folder is not. Claude folders that no backend names are not read, and no Claude folder is
  ever written to.
- **What a session holds.** The imported session keeps Claude Code's session id and backend,
  so it resumes where it was left, and its title: the one you gave with `/rename`, else the one
  Claude Code generated, else the first prompt. Its history is the conversation as it last
  stood (a rewound branch is left out): your prompts, the agent's replies and thoughts, its
  tool calls with their results, and the images you sent, which are copied into the session's
  attachments. Text Claude Code wrote in your place, such as reminders and notices, is left
  out; a slash command shows as you typed it, and where a background task's notice let the
  agent go on by itself, the transcript shows that the agent continued on its own. It starts
  idle, as a plain session.
- **What is skipped.** The plan lists the skipped sessions grouped by reason, with up to five
  of their folders each:
  - `scratch`: it ran in the system's temporary folder or a `scratch-workspaces` folder;
  - `folder gone`: its folder no longer exists and lies in no project;
  - `already in Partitur`: a Partitur session on the same backend holds it already (an earlier
    import brought it in, or Partitur ran it), so running the import again only adds what is
    new;
  - `ran in Partitur`: Partitur drove it, so it is already in the tree;
  - `copies`: another file of the same account holds the same conversation and more;
  - `empty`: it holds no prompt and no reply;
  - `unreadable`: its file cannot be read as a session.
- **Where a session goes.** A session that ran in a project's folder goes into that project;
  in one of its repositories it is scoped to that repository. A session that ran in a linked
  git worktree goes where the worktree's main checkout belongs, and keeps the worktree as its
  folder. A session in no project makes a new one: the main checkout of its repository, else
  its folder, is opened as a project, as if it had been picked in the folder dialog. The plan
  marks each project `new` or `existing` and counts its sessions per scope. No project is
  made for a session that is skipped.
- **Partitur must be closed.** Partitur locks its data folder while it runs, and the import
  takes the same lock; when Partitur is running it stops with `Partitur is running; close it
  and run the import again`. The dry run needs no lock. A data folder written by a newer
  Partitur is refused. The lock is per data folder: a development build started next to the
  installed app on the same data folder is stopped by it too, so give one of them its own
  folder (on Linux with `XDG_DATA_HOME`).

The last line gives the totals, `Imported N, skipped M.` (`Would import N, skip M.` for the
dry run). A session that could not be written is listed with its file and counted as
`Failed F.`; what was written of it is removed again, the import goes on with the others and
exits with status 1. Running it again retries what failed.

On Windows `partitur.exe` opens no console, so, as with `--version`, the report is only seen
when the output is redirected (for example `partitur import --claude --dry-run > plan.txt`).
An error that stops the import is also shown in a message dialog.
