# Orchestration

A project session in a project with at least two repositories besides the project folder
itself is an orchestrator: it plans the work across the repositories and hands it to child
sessions, one per repository, instead of changing anything itself. In a project with a single
repository, picking `orchestrator · for this repository` in the sheet makes one too; all of
its children then work in that repository, which is the project folder itself when the
folder is the repository. In a project with several repositories, picking
`session · for the whole project` instead makes a plain session in the project folder, which
is no orchestrator.

- Partitur gives an orchestrator six tools through its own MCP server `partitur`, which
  serves every session (every session gets the workflow reporting tools of
  [Workflow reporting](workflows.md), `list_sessions`, `read_session`, `show_svg`,
  `show_image`, `ask_user` and, once the widget engine runs, `show_html`; plain sessions also
  get `rename_session`, `propose_session`, `request_review` and `report_workspace`, children get `propose_title` in
  place of `rename_session` and no `propose_session`, an orchestrator gets `rename_session`
  but neither `request_review` nor `report_workspace`, and the core refuses these six from a
  session that is not an orchestrator):
  `propose_children` proposes child sessions (a repository, a prompt and a title each, and
  optionally the settings `propose_session` takes: `base`, `backend`, `model`, `effort`,
  `review`, `folder`, `branch` and `branch_name`, see [Sessions](sessions.md)),
  `send_to_child` sends a follow-up prompt to one of its children (queued while the child is
  mid-turn, unless a gate or question is open) or decides the child's gate (see below),
  `configure_children` proposes new backend, model, effort and review settings for running
  children (see below),
  `list_children` lists its children with their title, repository, session id, status and
  where each stands in its workflow, `cancel_child` stops a child's current turn (its result
  then reaches the orchestrator as a child result marked cancelled) and drops every follow-up
  the orchestrator sent it that has not gone out yet, also of a child that is idle, naming how
  many it dropped, and `get_child_result`
  returns a child's last final message, its status and where it stands. Calls to these tools
  are allowed without asking.
- Each session reaches the server on a URL of its role (`/<session>`,
  `/<session>/orchestrator` or `/<session>/child`), which lists only that role's tools; a
  call of another role's tool is an unknown tool. Every role also gets `list_sessions` and
  `read_session`, which look at the other sessions of the project, and a plain session
  alone gets `propose_session`, which proposes one new session on a one-row card (see
  [Sessions](sessions.md)). `rename_session(title, session_id?)` renames
  the orchestrator, or with `session_id` one of its own children; any other session is
  refused (`<id> is not a child of this session`). The title is put on one line, every run of
  whitespace one space, and cut after 60 characters with `…`; a blank one is refused. It may
  replace a title you typed. Claude Code's own title never replaces it.
  `list_children` marks a title you typed with `set by you`, and the tool's description tells
  the orchestrator to weigh such a title against a child's proposal.
- A child never renames itself: its `rename_session` is refused, and it gets
  `propose_title(title)` instead. Its first prompt starts with a note in `<partitur-note>`
  tags, naming its title and telling it to propose a new one with `propose_title` when its
  work drifts from it. Its role is no part of that prompt: it stands in the child's system
  text, in a `<partitur-role>` block that names its orchestrator by title and session id (by
  session id alone when the title is not known): the orchestrator started the child and
  decides for it, the child's final message reaches it as the result, a gate or `ask_user`
  ends the child's turn and the orchestrator answers with the next prompt, and `read_session`
  with the orchestrator's id shows what it does. `propose_title`
  answers `sent to the orchestrator` at once and leaves the child's title as it is. The
  proposal, cleaned like a renamed title, reaches the orchestrator as a prompt marked
  `title proposal · <repository> · <title>`, followed by the child's session id, the
  proposed title, `(the current title was set by the user)` when you typed the child's
  current title, and a line saying it may accept the title with `rename_session` or keep the
  current one. Proposals that arrive while the orchestrator is busy wait with the child
  results, delivered one per turn in the order they arrived. A newer proposal of a child
  replaces one of its proposals that still waits, and a proposal names the child's title, and
  whether you typed it, as they are when it goes out.
- Children started before agents could rename sessions keep the title source they were saved
  with: a title the orchestrator gave them and you approved unchanged counts as typed by you,
  so `list_children` and their proposals mark it `set by you`.
- The orchestrator's role stands in its system text, in a `<partitur-role>` block: that it may
  inspect but never change the repositories, that work in them happens through the children it
  proposes, and how a child's result, gates and questions reach it. Its first prompt starts
  with a `<partitur-project>` block of facts: the project's name and root, the workflow
  folders it may edit in, and the project's repositories, each with the first line of its
  `AGENTS.md`. Its six orchestration tools are not repeated there. The server lists them with
  a mark that loads them with the session, since Claude Code may otherwise show its model
  only their names until it looks one up.
- The superpowers block of an orchestrator's [tool guide](workflows.md#the-tools) tells one
  that works with the superpowers skills to run brainstorming and writing-plans itself,
  writing the design and the plan into `docs/superpowers/` and opening their gates in its own
  session, and to propose children only once you approved the plan, each given the plan's
  absolute path and the tasks it executes. Checkpoints in the plan stop a child for the
  orchestrator, not for you.
- What Partitur itself writes to an orchestrator after that goes out between
  `<partitur-event>` tags, so the agent can tell it from what you typed: that its children
  started, a child's result or wait, a title proposal, and your decision on a proposal. The
  texts this document quotes of them stand between those tags. What a child wrote is quoted
  inside them,
  between `<child-message>` tags, and a `<` of it that would close such a block or open one
  of Partitur's is written `&lt;`. The orchestrator's transcript and `read_session` show these
  prompts without the tags.
- [What Partitur tells an agent](prompts/README.md) shows the role, the first prompt and each
  of these prompts as an orchestrator and a child receive them.
- A proposal appears in the orchestrator's transcript as the `Proposed split` card: a table
  with one row per child (repository, title and prompt, and `<backend> · <model>` when either
  is not the orchestrator's) and a muted `skipped` row for every
  repository of the project that gets no child. A click on a child's row turns it into a
  form for its title, prompt, auto-allow toggle, `Backend`, `Model`, `Effort` and `Review`
  pickers and branch settings, with a button that removes the child; a click on a skipped row
  adds a child for that repository, which starts as one proposed without suggestions. The
  pickers, the suggestions they start from, the `asked for <setting> "<value>"` notes and the
  project's `backends` and `models` restrictions work as on the one-row card of
  [Sessions](sessions.md#sessions-an-agent-starts), with the orchestrator as the proposer: a
  row whose backend's models, or whose model's efforts, Partitur does not remember shows
  `loading…` while one background agent per backend fetches them for every undecided card. A
  dim `from orchestrator` marks a child's backend, model, effort and review while each still
  equals the orchestrator's. While the project's `backends` or `models` setting names a backend
  that is not configured, the card cannot be approved and says why. `Edit split` opens every form at
  once and offers a picker that adds a further child for any repository. `Approve split`
  (or `Enter`, while the cursor is in no field) starts the children as edited; `Reject`
  sends the orchestrator the optional rejection note written next to it (approving carries
  no note). An orchestrator whose turn ends with its split undecided waits for you (`asks
  you` in the tree) until you decide; child results still reach it meanwhile, and each turn
  they start ends waiting for you again. A prompt you type instead of deciding supersedes
  the split, as does a newer split the orchestrator proposes: the card closes with `The
  split was superseded before you decided.` and no longer holds the orchestrator. A split
  whose approval is in flight is not superseded.
- `configure_children(children: [{session_id, backend?, model?, effort?, review?}])` proposes
  new settings for running children, one entry per child, at least one. A setting left out
  stays as the child has it; `backend` (by id or name), `model` and `effort` (by id or
  name, in any case) and `review` (`none`, `each_unit` or `at_end`) are named as in
  `propose_children`, and the git settings, the title and the auto-allow toggle cannot be
  changed this way. The call answers `proposal recorded, awaiting approval` and records
  the `New settings` card; the tool's description tells the orchestrator to end its turn, that
  a change for a child in a turn applies when that turn ends and that a backend change starts
  a new agent that remembers nothing of the child's conversation, so it should send the child
  what it needs with `send_to_child` afterwards. While the card is undecided the orchestrator
  waits for you (`asks you`) as it does for a split, and still takes your prompts and child
  results; unlike a split, the card is not superseded by a prompt you type or by a newer
  proposal, and stays open until you decide it.
  - The call is refused, and nothing recorded, with `unknown child <id>` for a session that
    does not exist, `<id> is not a child of this session`, `child <id> is archived`, `<id> is
    named twice`, and with the project's rules for `propose_children`: `backend "<name>" is not
    allowed in this project; allowed: <names>` and `model "<model>" is not allowed for
    <backend> in this project; allowed: <models>`, where the model is checked against the
    backend the entry suggests, else the one the child runs (once a change still pending for
    it applies). A value Partitur cannot use is not refused: the row starts on the child's
    value and notes `asked for <setting> "<value>"` as on the split card.
  - The card is headed `New settings for 1 child` or `New settings for N children`, with one
    row per child, `<repository> · <title>` as the session tree knows the child (the decided
    card names it the same way). A row lists what it changes as `Backend`,
    `Model`, `Effort` and `Review` lines, `<current> → <new>` (`agent default` for a model or
    effort the agent chooses; the review as `None`, `After each unit` or `At the end`), or
    `no change` when it changes nothing. When the child still has a change pending, its
    current values are the ones it will run once that applies, written `<current> pending →
    <new>`. A row that moves the child to another backend adds the dim line `the new agent
    remembers none of its conversation`, and a row that changes something for a child in a
    turn adds `applies when its turn ends`. A click on a row opens it into the `Backend`,
    `Model` and `Effort` pickers and the `Review` switch of the split card, with the notes of
    suggestions it does not use, and `done` closes it. A row starts on the suggested backend
    when it is configured and the project allows it, else on the backend the child runs; the
    model and effort stay the child's on the child's own backend (the suggested ones where
    offered) and start afresh on another backend, as a split card's row does for a backend
    other than the proposer's: the first allowed model where the project restricts the
    backend's models, else `agent default`; the review is the suggested one, else the
    child's. The rows follow the children while the card is open: a setting the orchestrator
    did not suggest and you did not pick follows what the child runs, so another card
    approved meanwhile, a model or effort you change in the child's own view or an agent's
    fallback is kept rather than undone by approving this card; a child that is deleted or
    archived meanwhile loses its row. `Approve` (or `Enter`, while the cursor is in no field)
    and `Reject` with its optional note work as on the split card. A card left without a row
    has `Approve` disabled and says `no child left to configure`; `Reject` still decides it. A
    decided card says `settings approved by you`, or `rejected by you` with the note; an
    approved card lists each configured child, `<repository> · <title>`, over the settings it
    got, `<backend> · <model> · <effort> · review <mode>` (the review as `None`, `After each
    unit` or `At the end`), and the outcome below, in the words of the wake prompt.
  - Approving checks every row before it applies any: an empty list of rows (`no child left
    to configure`), a row for an archived child, or one that moves its child to a backend that
    is no longer configured, is refused with the reason and nothing changes. A row equal to what its child runs (once its pending change applies) changes
    nothing. The orchestrator is woken with `settings approved by the user` and one line per
    child, `- <title> · session <id> · <backend> · <model> · <effort> · review <mode> ·
    <outcome>`, with `agent default` for a model or effort the agent chooses and the review as
    the tools spell it. The outcome is `applied` (its agent is attached or starting),
    `recorded; takes effect when it next starts` (it has no agent now), `applies when its turn
    ends` or `unchanged`. A rejection wakes it with `proposal rejected by the user` and, when
    you wrote one, `note: <note>`.
  - A child that is not in a turn gets its settings at once. A backend change switches an
    attached or starting agent to the new backend, which has no memory of earlier turns, and
    keeps a child's `asks you` or decision wait as it was, and a `Failed` child so; any other
    child becomes `idle`. A child without an agent gets the new backend, model and effort
    written onto its record, with the notice `switched to <backend>; the new agent has no
    memory of earlier turns` when it has a transcript, and starts on them. On the same backend
    an attached agent is asked to switch model and effort, and a child without one records
    them for its next start. Setting an attached child's model or effort to `agent default`
    sends nothing to the running agent: it keeps its current value until its agent next
    starts. A review change is described under [Reviews](sessions.md#reviews): turning
    reviews off closes an open review as superseded by you and releases the child, whose
    queued follow-up then goes out.
  - A child in a turn keeps the approved settings pending, saved with it, until its turn
    ends, whatever way: with the result, at a gate or with a question open, after a failure,
    or when the connection to its agent closes or its agent cannot start. They apply before
    the result reaches the orchestrator and before a follow-up queued for the child goes
    out, which then runs on them. A permission request that outlasts the turn holds them
    back until the last one is answered. A second approved change for a child whose earlier one
    is still pending replaces the settings it names and keeps the rest: its card starts from
    the pending settings, so only what that card suggests or you pick on it differs. The
    child's Env tab shows them in its `Backend` card as one line, `pending: <backend> · <model>
    · <effort> · review <mode> · applies when its turn ends` (`agent default` for a model or
    effort the agent chooses, the review as the tools spell it). A model or effort you pick in
    the child's own view meanwhile replaces the pending one while the pending settings stay on
    the child's backend, and a backend you switch it to replaces the pending backend, with the
    agent's default model and effort, so the end of the turn does not undo your newer choice.
    Pending settings that cannot be applied when the turn ends, for a backend no longer
    configured, are dropped with the notice `settings not applied: <reason>` (`backend "<id>"
    is not configured`) in the child's transcript. Pending settings do not wait for a restart:
    at load they are written onto the child's record as for a child without an agent, and one
    that cannot be applied is dropped with the same notice.
  - The orchestrator hears of settings that applied after the turn in the next
    `child result` or `child waits` prompt of that child, as the line
    `settings applied: <backend> · <model> · <effort> · review <mode>` under the workflow-step
    line, or under the session line for a child without one (`agent default` for a model or
    effort the agent chooses). A child keeps the line until a result or wait of it goes out, so
    a turn whose report is held back, or never made, passes it on to the next. Settings that
    applied only once a permission was answered after the turn get their line on the child's
    next result, as do those applied when the connection closed after a turn; settings applied
    at load carry no line. No other prompt is added to the orchestrator's turn.
- A child's [review](sessions.md#reviews) goes to you, not to the orchestrator: a child with
  one open reads `awaits review` in the tree, never `waits for orchestrator`, and an
  orchestrator's `send_to_child` messages to it wait until you decide. `list_children` shows
  such a child as `waits for user review`. `request_review` is in the child's tools, and
  refused with `reviews are off for this session` when its `Review` setting is `None`; each
  child's `Review` picker starts from the orchestrator's sheet unless the orchestrator
  suggested another. A child whose gate is delegated to
  the orchestrator and that has a review open waits for you.
- Every child has branch settings of its own, with the same folder and branch choices (`Main
  checkout` or `Worktree`; `As is`, `Existing` or `New`), rules and messages as the
  new-session sheet, in its form on the card; the row shows its choice and the branch name or
  existing branch. They start from the defaults of the orchestrator's sheet, which offers
  `As is` and `New` only, with the folder, branch choice and branch name the orchestrator
  suggested for the child applied, and a dim `from orchestrator` marks each value that still equals
  them (never the existing branch picked). The orchestrator's branch name is only a default: a
  child making a new branch needs a name of its own, and no two children may make one branch
  name or one worktree folder in a repository (which also keeps two children from adding a
  worktree for one existing branch). Children may share the worktree an existing branch
  already has; the note names the other children first, then other sessions
  (` · also used by "<title>"`). A child that switches its main checkout (`New` or `Existing`
  in `Main checkout`) needs its repository's checked-out folder to itself, as in the
  new-session sheet, and also against the other children (`<repo> is in use by another child
  — use a worktree`). A child that switches the main checkout to a branch another child puts
  in a worktree is refused with `<branch> is checked out in <path> — pick Worktree`. When a
  new branch's name exists already, a `use existing` link beside the problem makes the child
  work on that branch in the same folder; the child's branch choice then differs from the
  orchestrator's, so its `from orchestrator` mark goes.
- The card checks each child in its own repository, in the background. A row says
  `loading…` until git has described its repository, and then names what keeps the child from
  starting, in the failure colour. `Approve split` (and `Enter`) does nothing while a child is
  loading or has such a problem. While one has a problem, a line over the buttons says so even
  when its row is scrolled away: `Cannot approve: <repo>: <problem>`, with `(and <n> more)`
  when other children have one too. A repository on a detached HEAD has no branch to start
  from, so a child there needs a base picked (`pick a base branch`).
- Approving is all or nothing. The git work of every child runs first, in the background:
  `Approve split` says `approving…` and the card is locked, while the rest of the window keeps
  working. Only once all of it succeeded are the children started. When a step fails, what
  the approval made is undone, the proposal stays undecided and the card is editable again
  with the reason below it.
- In the tree an orchestrator starts folded, with one row under it that sums up its
  children: `2 children · api running · web idle`, each child as its repository and status.
  The orchestrator's chevron shows the children's own rows instead; Partitur remembers which
  orchestrators are expanded. Opening a child from elsewhere (the search panel, a card) expands
  the orchestrators above it.
- Approving starts the children under the orchestrator in the tree and tells the
  orchestrator their session ids, and for each child its mode (`worktree`, `new branch`,
  `checked-out`, `existing branch` or `worktree on existing branch`), the branch it works on
  and the folder it works in (`<title> · <repository> · session <id> · worktree <branch> · in
  <folder>`); rejecting tells it the note. Each child runs on the backend, model, effort and
  review its row shows, which start from the orchestrator's backend with its model and effort
  unless the orchestrator suggested others; a child whose model or effort is `agent default`
  starts with the agent's own, and a child whose backend is no longer configured when it starts
  runs on the default backend with the agent's own model and effort. Their auto-allow toggle
  starts at the orchestrator's.
- When a child's turn ends, its final message reaches the orchestrator as a prompt marked
  `child result · <repository> · <title>`, followed by the child's session id and, for a child
  that reports a workflow, its step as the tree shows it (`execute · task 4/11`). The message
  follows between `<child-message>` tags, which hold `(no final message)` when the child
  wrote none. Results that
  arrive while the orchestrator is busy wait, and are delivered one per turn in the order they
  arrived. `list_children` adds the same step to each child's line, and with it what the child
  waits for, as in
  `- Fix API · api · session <id> · waiting for you · execute · task 4/11 · waits at its checkpoint`;
  `get_child_result` adds that line under its header. A child without a workflow adds no step.
- From the decision on, the orchestrator's transcript is a timeline: your decision, each
  child's result (`<repository> reported back:` over the child's message, or
  `<repository> waits at its <gate>:` and `<repository> asks:` for a child that waits for
  it), what the orchestrator answered, each prompt it sent a child with `send_to_child` (with
  its decision, `approved` or `changes requested`, when it decided a gate, and a link that
  opens the child), each title a child proposed (`<repository> proposes the title
  "<title>"`, with a link that opens the child), your own prompts (in the same bubble on
  the right as in any other session, with a preview of each image they were sent with, which opens the picture, and the names of other files) and the
  prompts Partitur wrote, with the orchestrator's thoughts and tool calls in between. Its
  last line names the children it waits for, a child that waits for its decision among
  them, and the ones that ask you.
- Above the transcript a strip sums up the children. A bar splits into one segment per state,
  as wide as its share, over a line that counts them (`51 finished · 1 running`; also
  `waiting`, `interrupted` and `failed`). A child is finished when its status is `idle` and
  no background task of it runs; the header's `N of M children done` counts the same. Each
  child still at work gets a card (repository, title, status, context usage) that opens it.
  The finished ones fold behind `Show finished (N)`, which `Hide finished` undoes; the choice
  holds per orchestrator until Partitur quits. The cards show at most four lines at once and
  scroll through the rest, so the transcript keeps its room.
- `Stop children`, under an orchestrator's prompt while a child is in a turn, stops the turn
  of every child, as `Stop` does for one session: a child that waits for a permission answer
  has the request cancelled and its turn stopped. Each stopped child reports its turn to the
  orchestrator as cancelled.
- An orchestrator may inspect but never change the repositories: its edit, delete and move
  permission requests are denied, with a notice in its transcript, and so are its commands
  that write inside them (see below). Only its free folders are its own to write in: an edit
  whose files all lie inside `docs/`, `.superpowers/` or BMAD's output folder of its working
  folder is asked like any other request, or granted when its auto-allow is on. The `docs/` of
  a repository below that folder is not free. BMAD's output folder is the `output_folder` of
  the `[core]` table of `_bmad/config.toml` in that folder (a leading `{project-root}/` dropped)
  when it names a relative folder, and `_bmad-output/` otherwise. Partitur reads that file
  anew for each such request, so a change to it counts from the next request on. The files
  must be named by absolute paths, and a `..` or a symbolic link that leads out of a folder,
  or a dangling link, does not count as inside. Read and search requests are asked
  like in any other session, or granted when its auto-allow is on, except that a read (not a
  search) whose files all lie inside the worktrees of its children (symbolic links resolved)
  is granted without asking, so it can look at what its children made. Partitur resolves the
  paths of a read or an edit, and reads BMAD's configuration, in the background, which takes
  a moment: until then the request waits, unanswered and not granted. Its card says
  `checking paths…` and its allow buttons cannot be pressed, and turning on auto-allow
  meanwhile grants nothing, though denying it or `Stop` still answer it.
  When a path cannot be checked at all, the request is decided as one whose files lie
  outside: an edit is denied and a read asked. An orchestrator of Claude Code reads as the
  call's result that a rule of Partitur rejected it, not you, and that a child session is the
  place for the change ([the texts](prompts/orchestrator.md#when-partitur-rejects-a-call)). Any
  other agent only learns that the call was rejected, and so does Claude Code when its adapter is
  not the patched one Partitur's packages carry but, say, the one `npx` runs. The denial applies
  only to tool calls that ask Partitur for permission, so calls your own Claude Code allow-rules
  already permit (the settings under the Claude config folder in use) are not denied. Likewise
  Partitur never sees Copilot's own allow-rules (`--allow-tool`, or an `allow_always` answer Copilot
  keeps for a folder), so it cannot deny a call Copilot never asks about. Third-party MCP tools,
  which report the kind `other`, are not denied either.
- An orchestrator's commands (execute requests) are denied only when they write inside its
  working folder, its repositories or its children's worktrees, outside the free folders
  above: when they create, change, move or delete files there or change a repository, as a
  commit, a checkout or a new branch does. Tests and builds count too, since they leave files
  behind. Effects elsewhere (moving a Jira ticket, closing a GitHub issue, a file in `/tmp`) are
  fine, and so are `git status` and `git fetch`, which update only git's own caches and
  remote-tracking refs. A command that does not write is asked like a read, or granted when its
  auto-allow is on. Partitur decides in this order:
  1. Commands that pass an allowlist are not writing, with no model involved. The command is
     split into simple commands at `|`, `&&`, `||` and `;`, and each must be allowed. The
     built-in table knows read-only programs: listing and reading files (`ls`, `cat`, `head`,
     `tail`, `wc`, `file`, `stat`, `tree`, `pwd`, `realpath`, `du`, `df` and the like), search
     (`rg`, `grep`, `find`, `fd`), text filters (`sort`, `uniq`, `cut`, `tr`, `jq`, `column`,
     `diff`, `echo`, `printf`), a read-only part of `git` (`status`, `log`, `show`, `diff`,
     `blame`, `rev-parse`, `ls-files`, `ls-tree`, `cat-file`, `describe`, `shortlog`, `branch`
     and `tag` as listings, `remote -v`, `worktree list`) and of `gh` (`issue`, `pr`, `release`
     and `run` views and lists, `repo view`, and `api` as a plain `GET`). The table refuses the
     flags that write or run another program (`find -delete` and `-exec`, `sort -o`,
     `rg --pre`, `fd -x`, `git --output`, `gh api -X POST`), and `git` may be preceded only by
     `--no-pager`: neither `-c` nor `-C <path>` is allowed, since an orchestrator may write
     its free folders and could plant a repository there. Your own patterns in
     [`allowed_commands`](configuration.md#settings) add to the table; they can only allow.
  2. Anything Partitur cannot read completely never passes the allowlist: command
     substitution, subshells, here-docs, `eval`, `xargs`, `env` or `sudo` prefixes, variable
     assignments, and output redirections other than to `/dev/null`.
  3. What the allowlist does not allow goes to the model of
     [`command_check_model`](configuration.md#settings), in a hidden checker session, a
     command of several lines as well. The model is told the protected and the free folders,
     read as for an edit. It answers `writes` (the request is denied, and the agent reads
     that the command checker rejected it and the model's reason, where it reads the reason of a
     denied edit), `no_writes` (not writing) or `unsure`. An unreadable answer, an error, a
     timeout or no model at all means you are asked.

  The card of a checked command keeps a line with what came of the check: the verdict and the
  model's reason (`checker · does not write · <reason>`), or why there is none
  (`checker · no answer within 30 seconds`, `checker · unreadable answer`, `checker · failed`).
  The line stays once the request is settled and after a restart. A command the checker
  rejected says `rejected by the command checker`. A command the allowlist passed, or one you
  answered before the verdict, has no such line.

  A command that contains `<command` or `</command`, or a control character other than a tab or
  a line feed, is never sent to the model: it is asked, and its card says so. Only a backend that
  runs Claude Code can check commands; with any other, the checker fails with
  `only Claude Code can check commands` and commands are asked.

  While the model checks, the request waits unanswered, as a path check does. Its card says
  `checking command…` and its allow buttons cannot be pressed; turning on auto-allow meanwhile
  grants nothing, though denying it or `Stop` still answer it; a check still waiting its turn is
  then dropped, and the verdict of a running one changes nothing. Whatever is asked after a
  check (unsure, a timeout, an unavailable checker, a command that cannot be sent, no model, a
  request without command text) stays asked even when auto-allow is turned on later. A check
  that gives no answer within 30 seconds counts as unsure and is cancelled; the checks of one
  orchestrator run one at a time. Closing the project asks about the commands its checkers were
  still judging. An orchestrator's command card never offers to allow always, and neither
  auto-allow nor a check picks such an option: Claude Code would keep it as a rule (`git log`
  for every `git log …`) and later run commands it matches, writing ones among them, without
  asking Partitur. Each command is granted once. An orchestrator's Claude Code is started with
  `CLAUDE_BASH_MAINTAIN_PROJECT_WORKING_DIR=1`, so its shell goes back to its working folder
  after every command: a `cd` never carries over into the next command, which is judged as
  running in that folder.

  The checker is locked down so that a fooled model can do nothing. Its session has no tools,
  none of your Claude Code settings (so none of your allow-rules or hooks), no MCP servers and
  no Partitur tools, runs in an empty folder of its own, is not in the tree, is not stored
  (Claude Code keeps no session file of it either), closes with its orchestrator and has every
  permission request it still makes denied. When it does not start within 30 seconds or breaks
  down, the pending and later checks are asked and a notice shows once in the orchestrator's
  transcript: `command check unavailable: <error>; commands are asked`. The next unknown command
  tries to start it again. When `command_check_model` names a backend that is not configured, or
  that the project's `backends` does not allow
  (`backend "<name>" is not allowed in this project`), no checker starts, commands are asked and
  the notice shows once, again only once the setting names another backend. Without
  `command_check_model`, no checker starts, and commands the lists do not allow are asked. Calls
  your own Claude Code allow-rules permit never reach Partitur, so they bypass all of this. Only
  Claude Code's commands are checked: Partitur trusts only its command text to be the whole
  command line it runs, and only in the session's working folder. Orchestrators on GitHub
  Copilot, opencode, Gemini CLI and Antigravity CLI have their shell tool removed as described
  below; on any other agent the shell stays, and every command it asks about is asked of you,
  whatever the lists say, even with auto-allow on.
- An orchestrator on [GitHub Copilot](configuration.md#github-copilot) is also started
  without Copilot's editing and shell tools, so it cannot change anything even where Copilot
  would not ask: once Copilot has said who it is, its process is started once more with
  `--excluded-tools=edit,create,apply_patch,bash,powershell` after the backend's arguments.
  When those arguments already hold `--excluded-tools=<list>`, the tools the list lacks are
  appended to it instead, and when it already names them all, the process is not started
  again. Write your own list in that `=` form: Partitur leaves the space-separated form
  (`--excluded-tools <list>`) alone and adds its own list after it. The first process opens no
  session, and nothing of it shows. Its children start once, with every tool. A Copilot that
  does not say who it is (no `agentInfo` in its `initialize` answer) is not recognised and
  keeps every tool, so only the denial of its permission requests protects the orchestrator.
- An orchestrator on [opencode](configuration.md#opencode) is denied editing, commands and
  subagents by the configuration Partitur hands opencode at start (`edit`, `bash` and `task`
  set to `deny`, after every other rule), so opencode does not offer those tools at all and the
  process is never started again. Every other tool but those that only read and Partitur's own
  still asks. A child on opencode asks as a plain session does; text opencode streams after a
  child's turn has ended (once a background command or subagent of it finishes) is shown in the
  child but is not part of the result sent back to the orchestrator.
- An orchestrator on [Gemini CLI](configuration.md#gemini-cli) is denied editing and commands
  by the policy Partitur hands Gemini CLI at start (`replace`, `write_file` and
  `run_shell_command` set to `deny` in the admin tier, above your own policies and the
  repository's, in every approval mode), so it is never started again. When its policy could
  not be written, it is started a second time with `--approval-mode plan` instead, so that it
  cannot change anything; should Gemini CLI refuse that, the session fails to open with its
  error. A child on Gemini CLI asks as a plain session does. An administrator's own policies
  in the system admin policy folder make Gemini CLI ignore Partitur's, and then only the
  denial of its permission requests protects the orchestrator; Partitur logs a warning when it
  finds such policies.
- An orchestrator on [Antigravity CLI](configuration.md#antigravity-cli) is started again with
  `--mode plan` after the backend's arguments, any other `--mode` removed, so that it cannot
  edit files or run commands. It is not started again when the last mode the arguments select
  is already `plan`. The first process opens no session, and nothing of it shows. Should
  Antigravity CLI not accept `--mode plan`, the session fails with its error rather than run
  unrestrained. Its children start once. That plan mode does what its documentation says is
  not verified.
- A child never waits for you (see
  [Workflow reporting](workflows.md#orchestrators-and-children)). Its role text says so and
  names its orchestrator (see above). The
  orchestrator's role text tells it that its children's gates and questions reach it as
  `child waits` prompts, to decide them with `send_to_child`, to ask you with `ask_user` when
  you should decide and pass the answer on, and never to ask you to open a child.
- A child's turn that ends at a gate, or with a question open (one it asked with `ask_user`),
  reaches the orchestrator at once, through the same queue as the child results, as a prompt
  marked `child waits`. It reads like a child result, with the line of where the child stands
  telling what it waits for, and a closing line after the child's message that says how to
  decide:

  ```
  <partitur-event>
  child waits · api · Fix API
  session <id>
  execute · task 4/11 · waits at its checkpoint
  <child-message>
  <the child's final message>
  </child-message>
  Decide with send_to_child(session_id, decision: "approve" or "changes", prompt). Ask the user with ask_user first when the user should make this decision.
  </partitur-event>
  ```

  For a question the line under the session id reads `<step> · asks: <question>`, or
  `asks: <question>` for a child without a workflow, followed by
  `options: <label> · <label>` when it offers options, and the closing line is
  `Answer with send_to_child(session_id, prompt); the prompt is the child's answer. Ask the
  user with ask_user first when the user should answer.` A turn that ends with both a gate
  and a question open is reported as the question, and answering it closes both. A turn
  that failed is reported as a child result, whatever is open.
- `send_to_child(session_id, prompt, decision?)` decides what the child waits for; `decision`
  is `approve` or `changes`. At a gate, once the child's turn ended, `approve` closes the gate
  as your approve button does: the child gets the gate's fixed approval text (such as
  `Continue.` or `Document approved. Continue.`), followed by the prompt after a blank line
  when one is given, and the workflow moves on as on your approval. `changes` needs a prompt
  and sends it after the gate's change prefix (such as `Before continuing: ` or
  `Changes to the plan: `). A question is answered by a prompt without a decision, as if you
  had answered its card. Everything else is refused, with the reason as the tool's answer:
  - a gate without a decision: `child <id> waits at its <gate>; send decision "approve" or
    "changes"`, the gate named in its workflow's word (`design`, `plan` or `checkpoint` for
    superpowers 7, `document`, `story order`, `readiness verdict`, `build plan`, `build`,
    `review verdict` or `retrospective verdict` for BMAD 6.12);
  - a question with a decision: `child <id> asks a question; answer it with a prompt and no
    decision`;
  - a decision while nothing is open: `child <id> has no open gate`;
  - a decision, or a prompt that would answer a question, once the child waits for something
    newer than the `child waits` the orchestrator was told about (you decided in the child
    and it stopped again meanwhile): `child <id> now waits at its <gate>; that wait reaches
    you as a child waits prompt`, or for a question `child <id> now asks another question; it
    reaches you as a child waits prompt`. The newer wait's own `child waits` follows, so a
    decision never closes a gate or answers a question the orchestrator has not seen;
  - a decision, or a prompt to a child at a gate or with a question, while the child is still
    in its turn: `child <id> is still in its turn`;
  - a blank prompt, unless the decision is `approve`: `send_to_child needs a prompt`.

  Without a decision and with nothing open, the prompt is a follow-up: it is sent at once, or
  queued while the child is mid-turn. A queued follow-up goes out when the child's turn ends
  with nothing open; when it ends at a gate or with a question open, the follow-up waits
  until the gate is decided or the question answered or dismissed, so it never drives the
  child past what the orchestrator is about to decide. A turn that is stopped (the user's
  `Stop`, `Stop children` or `cancel_child`) sends no queued follow-up when it ends: they are
  held. The next `send_to_child` to that child, idle with nothing open, sends the held ones
  first, oldest first, one turn each, and its own prompt after them, and answers
  `child <id> held 1 earlier prompt since its turn was cancelled; it goes out now and this one
  follows it`. To drop the held ones instead, the orchestrator calls `cancel_child` first.
- The child's transcript records a decision as the orchestrator's:
  `Checkpoint passed by orchestrator at 14:02`, `Document approved by orchestrator at 14:02`,
  `Changes to the plan requested by orchestrator at 14:02` or
  `Checkpoint answered by orchestrator at 14:02`, and the card of a question it answered reads
  `answered by orchestrator: <text>`. A decision the orchestrator passes on after asking you
  is recorded as its own, since it acted.
- You may still decide in the child, with its gate bar, approve button, `Request changes` or
  question card; that is recorded as yours. A `child waits` of the child still queued is then
  dropped, and if the orchestrator acts on one it already got, a decision is refused with
  `child <id> has no open gate`, or with the `now waits` refusal above once the child waits
  again. `Cancel` on a child's question closes it without an answer in the same way: the
  child becomes `idle`, or runs the follow-up queued for it, and the orchestrator hears from
  it again after its next turn.
- In the tree a child that waits for its orchestrator reads `waits for orchestrator`, not
  `asks you`, and marks none of the sessions above it. `N gates waiting` and `G` count only
  the gates you decide.
- An orchestrator at a gate of its own, or with a question to you open, holds the child
  results, `child waits` and title proposals back, delivered one per turn once you decided or
  answered, so a child's wait never takes over a turn while you have not answered.
- A child whose orchestrator is archived waits for you, as any session does, with `asks you`
  in the tree and its gate counted for `G` and `N gates waiting`. Restoring the orchestrator
  hands the wait to it.
- A child's wait survives a restart. A `child waits` that had not reached the orchestrator
  when Partitur closed is sent after the next start, and one that had is not sent twice. A
  child whose report fails then keeps waiting for you, and the error bar says why.
- A child's permission request stays yours to answer: the orchestrator never grants one. It
  marks every session above the child with `child asks you`, and the orchestrator's session
  shows it as a card above the timeline's last line, `<repository> asks to <title>`, with a
  link that opens the child and a button per option, which answers the request for the
  child. The cards come oldest first, and one leaves once its request is settled, there or
  in the child. A child with a permission request waiting counts as asking you, not as
  waiting for its orchestrator.
- A session waiting for you, one a quit interrupted, or one whose turn failed marks every
  session above it in the tree with `child asks you`.

A headless end-to-end check drives one orchestration against a real agent, in a throwaway
project with the repositories `api` and `web` and a throwaway data folder. It needs a
logged-in Claude Code, Copilot, opencode, Gemini CLI or Antigravity CLI; the adapter inherits
the environment, so `CLAUDE_CONFIG_DIR` (or `COPILOT_HOME`) picks the login. `PARTITUR_E2E_COMMAND` overrides the adapter command
(default `claude-agent-acp`, run through `npx` when it is not installed), and
`PARTITUR_E2E_ARGS` adds arguments after it, split on whitespace. Partitur's instructions are
written to the throwaway data folder and the adapter is given that folder, as the app does.

```sh
CLAUDE_CONFIG_DIR=~/.claude-main cargo run -p partitur --example orchestrate
PARTITUR_E2E_COMMAND=copilot PARTITUR_E2E_ARGS=--acp cargo run -p partitur --example orchestrate
PARTITUR_E2E_COMMAND=gemini PARTITUR_E2E_ARGS=--acp cargo run -p partitur --example orchestrate
PARTITUR_E2E_COMMAND=agy PARTITUR_E2E_ARGS="acp --process-per-session" \
  cargo run -p partitur --example orchestrate
```

It prints every state transition on one line, approves the proposal as proposed, and exits
with status 0 once the orchestrator has both children's results, or 1 after 300 seconds or a
failure. It switches auto-allow on for the orchestrator and for every child, so a headless run
never waits on a permission (the orchestrator's changing calls are still denied). The
temporary folders are removed afterwards, but the adapter keeps the sessions' history for the
temporary project under the Claude config folder it ran with (`$CLAUDE_CONFIG_DIR/projects`),
or Copilot under its `COPILOT_HOME`.

The backend's ignored round-trip test sends one prompt to a real agent the same way, chosen by
the same two variables:

```sh
PARTITUR_E2E=1 cargo test -p partitur-backend-acp --test connection real_adapter -- --ignored
PARTITUR_E2E=1 PARTITUR_E2E_COMMAND=copilot PARTITUR_E2E_ARGS=--acp \
  cargo test -p partitur-backend-acp --test connection real_adapter -- --ignored
```
