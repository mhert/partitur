# What Partitur tells an agent

These files show every text Partitur says to an agent unasked, put together the way a session
receives it. The texts themselves are the files under [`prompts/`](../../prompts/README.md), one
text per file. Here they stand assembled, with the tags and the data the code adds, so this is
the place to read what your agents are told and to review a change of wording.

| File | Shows |
|---|---|
| [`plain.md`](plain.md) | What a plain session receives |
| [`orchestrator.md`](orchestrator.md) | What an orchestrator receives |
| [`child.md`](child.md) | What an orchestrator's child receives |
| [`tools.md`](tools.md) | Every tool of Partitur's server `partitur`: the roles it is offered to, its description and its input schema, as the server lists them |
| [`checker.md`](checker.md) | The prompt of the hidden session that judges whether an orchestrator's command writes |

A role's file follows the order in which the texts arrive: the system text, the tool guide, the
names of the tools the role is offered, a first prompt, and then each prompt Partitur writes
later. An orchestrator's file ends with what it reads when Partitur itself rejects a call.

## How to read them

A fence holds one text exactly as it is sent.

- What stands inside a tag whose name starts with `partitur-` was written by Partitur.
- `<instructions>` holds one of the project's `AGENTS.md` files, which Partitur puts ahead of a
  session's first prompt.
- `<child-message>` holds what a child wrote, quoted for its orchestrator.
- The rest of a prompt is what the user or another session wrote. It arrives as written. A
  decision at a gate starts with the sentence Partitur sends for it in the decider's name, such
  as `Plan approved. Execute it.` in `child.md`.
- A tool that `loads at the start` is listed with a mark that has the agent load it with the
  session. Claude Code may otherwise show its model only a tool's name until it looks the tool
  up.
- An input schema stands with the keys of every object in alphabetical order. The server may
  send them in another order, which means nothing in JSON.

## The sample

The files are rendered from one made-up run in the project `shop` at `/home/u/shop`. It has two
repositories: `api`, whose `AGENTS.md` is the line `Rust HTTP API of the shop`, and `web`, which
has none. Session ids are random, so the files show a name per session instead.

1. The plain session `Health check` (`plain01`) works in `api` and is reviewed after each unit
   of work. It proposes the session `Document the health check` (`plain02`), to be reviewed at
   the end, and the user approves.
2. The orchestrator `Checkout redesign` (`orch01`) proposes two children on the checked-out
   branches: `Add the endpoint` in `api` (`child01`) and `Build the form` in `web` (`child02`),
   the second to be reviewed at the end. The user approves.
3. `child01` asks for the approval of its plan, and the orchestrator approves it. `child02` asks
   which form library to use, gets the answer and finishes.
4. `child01` proposes a new title. The orchestrator proposes a third child, which the user
   rejects with a note.
5. The orchestrator proposes new settings, reviews at the end for `child01` and none for
   `child02`, and the user approves. Its next prompt to `child02` tells that child that its
   reviews are off.

The user approves every card as it starts, without changing a setting on it.

## Which channel carries the texts

The files are rendered per role, not per agent: the texts are the same for every agent. What
differs is the channel that carries the system text and the tool guide.

| Agent | System text | Tool guide |
|---|---|---|
| Claude Code | The standard `systemPrompt` of the request that opens the session, appended to the agent's own | The instructions of Partitur's tool server |
| Copilot CLI, opencode, Gemini CLI | The file `partitur.instructions.md` in the session's [instructions folder](../configuration.md#github-copilot) | The same file |
| Antigravity CLI, an agent Partitur does not know | `systemPrompt` when the agent says it takes one, else ahead of the first prompt of a session the agent creates | With the system text |
| Copilot CLI, opencode or Gemini CLI when the folder could not be written | As an agent Partitur does not know | With the system text |
| The command checker | None | None |

- A Claude Code adapter too old to say it takes a `systemPrompt` gets the system text ahead of
  the first prompt of a session it creates, and still reads the guide from the tool server.
- The tool server sends the guide to every agent. An agent other than Claude Code that shows
  its model a tool server's instructions therefore reads the guide twice. Whether one of the
  four others does is not verified.
- Text ahead of a first prompt is sent once. A session the agent resumes gets none, since its
  history holds it.
- Claude Code shows its model a tool server's instructions with every `<` written `&lt;`, so
  there the guide's tags read `&lt;partitur-tools>` and `&lt;partitur-workflow>`. The guide's
  sentences hold no `<` and arrive as they are.

The reason for a call Partitur rejected goes beside the answer to the permission request, and only
to Claude Code through the patched adapter. Any other agent learns the rejection alone.

Everything else is a prompt and reaches every agent the same way: the blocks ahead of a first
prompt, and the prompts Partitur writes itself. The tools are listed by Partitur's server, which
every session of every agent calls.

## What the files do not show

- **Lines for cases the sample does not reach.** They report data and are built in code, so no
  text under `prompts/` is missing here. A child's report may also name the settings that
  applied when its turn ended, say `(turn started by the user)` or `(turn started by the
  agent)`, `(failed: <error>)` or `(turn ended: <reason>)`. A started session's line names its
  branch and another mode than `checked-out` when it works on a branch or in a worktree. A
  rejection has no `note:` line when the user wrote none.
- **Your own configuration.** The note under the three proposing tools names the backends and
  models your configuration allows; the sample's allows `claude`. `show_html` is listed only
  to a session that can show HTML, which the sample's can.
- **The checker's facts as the app builds them.** The prompt in `checker.md` comes from the
  function that builds it, with the folders the app hands the checker of the sample's
  orchestrator written into the test.
- **What a tool call answers.** An answer reports what one call did and stays in code.
- **The agent's own system prompt.** Partitur's text is added to it and replaces nothing.

## Renewing the files

Never edit `plain.md`, `orchestrator.md`, `child.md`, `tools.md` or `checker.md`: a test renders
them from what the code sends, and CI fails when one differs.

1. Change the text under `prompts/`, or the code that builds a prompt.
2. Run `cargo test -p partitur-core --test prompts`. It writes the five files to
   `target/prompts/` and fails when one differs from its copy here, naming the first that does.
3. Copy them over: `cp target/prompts/*.md docs/prompts/`.
4. Read the diff of `docs/prompts/`: it is the change as an agent will see it.

This file is written by hand. Change it when a role's file gains a kind of section, the sample
changes, or an agent's channel does.
