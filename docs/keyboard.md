# Keyboard

On macOS, `Ctrl` in this document means `⌘` (Command): the shortcuts follow the platform's
command key.

- `Tab` switches to the next tab and `Shift Tab` to the previous one, skipping the disabled
  ones and wrapping around; `Ctrl 1` to `Ctrl 5` select
  Projects, Session, Spec, Env and Review. The Session and Env tabs are enabled while a
  session is selected, the Spec tab for a session that reports a [workflow](workflows.md), and
  the Review tab for a session that is [reviewed](sessions.md#reviews) or has a review. A tab
  that becomes disabled while shown gives way to the Session tab, or to the Projects tab
  when no session is selected.
- `G` selects the session that has waited longest at a gate you decide or at a
  [review](sessions.md#reviews), on every tab, and opens its Spec tab for a gate or its Review
  tab for a review (a session waiting at both shows its gate); a child whose gate waits for
  its orchestrator is skipped. It does nothing when no session waits for you.
- `Alt ↑` and `Alt ↓` open the session above or below the selected one in the Projects tree,
  on every tab and in the prompt box, skipping folded projects and archived sessions and
  stopping at the first and the last. The tab stays when the new session has it, otherwise
  the Session tab shows.
- `Ctrl ,` (`⌘,` on macOS) opens the settings, as does the gear at the toolbar's left end;
  `Escape` closes them.
- `Ctrl F` (`⌘F` on macOS) opens the search panel; the toolbar's `Search sessions` button does
  the same. Type to filter the sessions of all open projects by title, move with the arrow
  keys, `Enter` opens the highlighted session, `Escape` closes the panel. Sessions waiting for
  you come first, then running ones, then failed and interrupted ones, and idle ones last,
  whatever you type;
  within each, the best match comes first, and at most 8 are listed. Archived sessions are
  listed only while its `include archived` box is checked, after the live ones, and the box
  applies to the conversation search below too.
  From 3 characters (blanks around the query do not count) the panel also searches the
  conversations and lists up to 6 more sessions under `Found in conversation`, each with a
  one-line snippet of the matching message, in lowercase. A session that is listed by title
  and also matched in its conversation shows the snippet on its title row instead. The panel
  searches what you sent, the agent's replies and the results of child sessions; tool calls
  and their output, permission requests and thoughts are not searched.
  The words of the query may come in any order, each matches from the start of a word, and
  a small typo is forgiven: none in a word of fewer than 4 letters, 1 in a word of 4 to 7, 2
  from 8. A message that holds the query as a phrase ranks first, then one that holds all its
  words, then one that holds them spread over several messages; within each, matches without
  typos come first, then your own prompts before the agent's replies, then the most recent.
  `Searching…` shows until the first answer to a query, and the earlier results stay while you
  type; `Nothing found in conversations` says there was no hit. `Still indexing older
  sessions…` shows while some sessions have no search file yet: after the update that brings
  this search, Partitur indexes the existing sessions in the background, and once it is done
  the query in the panel is searched again.
- On the Projects tab the arrow keys move the highlighted row, skipping the rows of a folded
  project, `Enter` opens its session, `N` opens the new-session sheet for its project, `A`
  archives its session and `D` deletes it.
  After folding the project that held the highlighted row, `N` opens the sheet for that
  project until a row is highlighted again. The status line names `Enter`, `G`, `N` and `A`.
- On the Projects tab `F2` edits the highlighted session's title: `Enter` keeps what you
  typed (a blank title changes nothing) and `Escape` keeps the old one. While the title
  field is open no other key reaches the tree. A click anywhere on a session's row, title
  included, opens the session; only the chevron folds its children instead.
- The chevron in a project header folds the project's rows away under the header and opens
  them again; Partitur remembers which projects are folded. Opening a session from elsewhere
  (the search panel, a card) opens its folded project. The header's close button `×` shows
  only while the pointer is over the header.
- While the picture viewer is open, `Escape` or a click beside the picture closes it; no other key reaches the window.
- In the archive sheet `Enter` archives and `Escape` cancels, and in the delete sheet `Enter`
  deletes and `Escape` cancels; no other key reaches the window while either is open.
- In the new-session sheet `Enter` creates the session and `Escape` cancels; no other key
  reaches the window while it is open.
- The cursor goes into the prompt box whenever the Session tab shows a session: when you
  open a session (from the tree, the jump panel, `G`, `Alt ↑/↓` or a card), switch to the
  Session tab, or send. It does not while the session waits for a decision a key makes there
  (an open question, a gate, a proposed split), so `1` to `6` and `Enter` keep working. Click
  outside the box to use `G`, `Enter` and the digits.
- In the prompt `Enter` sends and `Shift Enter` breaks the line. In the empty prompt of an
  [interrupted](sessions.md#interrupted-sessions) session `Enter` resumes it. `Ctrl V` (`Cmd V` on macOS)
  attaches copied files and a copied image and pastes other copied text; `Ctrl Shift V`
  always pastes the text (see [Attaching files](sessions.md#attaching-files)).
  `Ctrl Backspace` and `Ctrl Delete` delete the word before and after the cursor (`⌥⌫` and
  `⌥⌦` on macOS); with text selected they delete just the selection. In an empty prompt `↑`
  fills in the last prompt you sent in this session and further `↑` goes further back; `↓`
  comes forward again and past the newest leaves the box empty. Only the text comes back, not
  the attachments. Editing the recalled text ends the recall, and the arrows move the cursor
  again.
- On the Session tab, while the session's [question](sessions.md#questions) card is open, `1`
  to `6` pick the option of that number when the cursor is in no field (in a field a digit is
  just a digit), `Enter` in its `Other` field sends what you typed, and `Escape` cancels the
  question and puts the cursor into the prompt box, whatever has the focus. The digits do
  nothing while the session is in its turn.
- On the Session, Spec, Env and Review tabs `Escape` stops the selected session's running
  turn, as the `Stop` button does, also while the cursor is in the prompt box (which keeps
  it). Whatever is open takes `Escape` first: the jump panel, a sheet, the picture viewer, the
  title field, a Review dropdown, an open question. In another text field `Escape` only
  leaves the field, and while a picker's menu is open it stops nothing. In an orchestrator it
  stops only the orchestrator's own turn. With no turn running it does nothing.
- On the Session tab, with the cursor in no field, `Enter` approves the gate a session waits
  at, and does nothing while the gate cannot be approved; without an open gate it approves an
  orchestrator's proposed split. On the Spec tab `Enter` approves only the gate, never a
  proposed split.
- On the Review tab, with the cursor in no field, `Enter` approves the open review and
  nothing else: never a gate or a proposed split, and nothing while an older review is shown.
  While one of its dropdowns is open, `Enter` and `Escape` only close it.
