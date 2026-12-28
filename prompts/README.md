# The texts Partitur says to an agent

This folder holds every text Partitur says to an agent unasked, one text per file. A crate
compiles in the files it uses with `include_str!`, so nothing reads them at run time and a change
takes effect with the next build.

[`docs/prompts/`](../docs/prompts/README.md) shows the texts assembled: what a session of each
role receives, in the order it arrives. Review a change of wording there.

## The folders

| Folder | Holds |
|---|---|
| `system/` | The system text: what Partitur is, an orchestrator's and a child's role, how to write links |
| `guide/` | The first line of the tool guide, which the tool server sends as its instructions |
| `tools/` | Per tool: `<tool>.md` is what the tool says about itself, `<tool>.when.md` the guide's sentence on when to use it, `<tool>.orchestrator.md` what an orchestrator is told instead |
| `workflow/<module>/` | Per workflow module: `guide.md` for every session, `orchestrator.md` for an orchestrator on top, `tools/<tool>.md` per report tool |
| `first-prompt/` | What goes ahead of a session's first prompt: the review block and the notes |
| `events/` | The sentences of the prompts Partitur writes itself, such as a child's wait |
| `check/` | The prompt of the command checker |
| `rejections/` | What an agent reads as the reason for a call Partitur rejected itself |

## The rules of a file

- A file holds one text and ends in exactly one line break (LF). The text is the file without
  that line break.
- `{name}` is a hole, which the code fills with `format!`. A hole without a value and a value
  without a hole do not compile. In a file with holes a literal brace is written twice (`{{`).
- A file holds sentences. The tags around them (`<partitur-…>`, `<child-message>`) and the lines
  that report data are built by the code that knows the data, so no file holds such a tag. The
  `<command>` pair in `check/command.md` is no tag of that kind: it frames a hole in the middle
  of one text.
- No module lists the texts: the folder is the list. The module that uses a file names its path
  in `text!` or `fill!` (`text.rs` of `partitur-core` and of `partitur-workflow`). A test fails
  on a file that no crate compiles in, on a line break other than LF and on a tag of Partitur's.

## What stays in code, and why

| Stays | Why |
|---|---|
| What a tool call answers or refuses with | It reports what one call did, beside the code that decided it |
| An argument's description | The schema is generated from the argument's definition |
| Labels and lines that report data, such as `session <id>`, `children started:`, `(failed: <error>)`, `Repositories:` and the note that names the allowed backends | They frame data the code has, and say nothing without it |
| The texts sent in the user's name | The window shows and pre-fills them, and stored transcripts are read by them |
| Notices to the user | They are not for an agent |
