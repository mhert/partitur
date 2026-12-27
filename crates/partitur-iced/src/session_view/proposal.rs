//! The proposed split: an undecided proposal of children as a table, editable before it is
//! decided.
//!
//! Every undecided proposal of the current session gets a [`ProposalDraft`] as soon as it
//! shows up (see [`sync_drafts`]). The card lists the draft's children, one row each: the
//! repository, the title over the prompt and the child's branch mode with the new branch's
//! name or the existing branch picked, its review mode and, when they are not the proposer's,
//! its backend and model, and when the child starts. The project's repositories without a
//! child follow as muted `skipped` rows. A click on a child's row turns it into a form that
//! edits the title, the prompt, the backend, model, effort and review (see [`settings`]), the
//! auto-allow switch and the child's branch settings, or removes the child; a click on a
//! skipped row adds a child for that repository
//! and opens its form. `Edit split` opens every form at once and adds a picker that offers
//! each of the project's repositories for a further child. Under the card, `Approve split`
//! (or Enter) starts the draft's children, and `Reject` sends the optional rejection note to
//! the orchestrator.
//!
//! A child's branch settings are two switches, as in the new-session sheet: the `folder`
//! (`Main checkout` or `Worktree`) and the `branch` (`As is`, `Existing` or `New`), where `As
//! is` cannot be picked in a worktree and moving to a worktree from it makes a new branch
//! there. A new branch shows its name, the base it starts from and whether that base is
//! fetched first; an existing branch shows a type-ahead picker over the repository's local
//! branches, those with a worktree first, whose list each child keeps between redraws in the
//! draft and which is built anew only when a check lists other branches. In a worktree the
//! form shows the folder it is. Under the settings, and in the row when nothing is wrong, a
//! dim line says what the core notes about the branch: that the child uses a branch's
//! existing worktree or adds one, switches the main checkout to it or works in it as it is
//! now, and which other children and sessions work in the same folder, the children first.
//! When a new branch's name names a branch that exists already, a `use existing` link beside
//! that problem, in the row as in the form, makes the child work on that branch in the same
//! folder.
//!
//! Every child, also one added on the card, starts from the branch settings the orchestrator
//! keeps for its children, with the folder, branch and branch name the orchestrator suggested
//! for it applied, and from the backend, model, effort and review the core starts it with
//! ([`App::proposal_start`]), and a dim `from orchestrator` marks each value that still equals
//! the orchestrator's: the backend, model, effort and review, the folder, the branch kind, the
//! new branch's name, the base and the fetch choice, never the existing branch picked. Each
//! time the drafts are synced, a suggested model or effort the user did not pick is taken once
//! an agent of the child's backend reports it ([`SplitDraft::settle`]). The core keeps the
//! children of each draft's last check as the card's rows and fetches the model lists they
//! lack with a background agent, which it closes once no row needs it, so the card only reads
//! those lists. The core checks the children in their own repositories when the draft is made,
//! after every edit, after a suggestion was taken and after every git answer, never while
//! drawing, since a check can ask git again; only an edit of their branch settings, or a child
//! added or removed, reads again what git failed to read. A row says `loading…` until
//! git has described its repository, and else why the child cannot start, if it cannot, in the
//! failure colour.
//! `Approve split` and Enter do nothing while any child is loading or has a problem; while one
//! has a problem, a line over the buttons names the first such child's repository and its
//! problem, and how many more children have one, so the reason shows even when that row is
//! scrolled out of view.
//!
//! While the approval's git work is in flight the card is locked: Approve reads `approving…`,
//! and no field, row, picker or button of the card takes input, nor does Enter; the rest of
//! the window works as usual. The approval holds its repositories busy meanwhile, which the
//! card does not show as a problem. Why an approval failed shows under the card, which is
//! editable again then.
//!
//! A plain session's proposal of one sibling session is the same card with one row, headed
//! `Proposed session` and without `skipped` rows, `Edit split`, the picker that adds a child or
//! the button that removes one: the user rejects it instead. Its Approve button reads
//! `Approve`, and its row offers the same switches, picker and link. The row starts from the
//! proposer's branch settings (its mode and fetch choice, the base the agent suggested, else
//! the proposer's own base in the proposer's repository, and no branch name) and from the
//! backend, model, effort and review the core starts it with, and no value is marked `from
//! orchestrator`. In the proposer's repository the base picker marks the branch the proposer
//! works on `(proposer's branch)`.
//! Once approved, the decision shows as the same one-row card headed `Proposed session`, whose
//! row opens the session that started.

use iced::widget::Widget as _;
use std::fmt;

use iced::widget::{
    Column, Row, button, column, container, pick_list, row, space, text, text_editor, text_input,
    toggler,
};
use iced::{Alignment, Border, Element, Length, Task, Theme, border};
use partitur_core::{
    App, AppError, Approval, BackendId, Blocker, BranchChoice, BranchKind, BranchMode, ChildCheck,
    ChildChoice, ConfigValueId, Decision, Entry, Folder, MachinePath, Picked, ProposalId,
    ProposedChild, RepositoryId, RepositoryNode, ReviewMode, SessionId, SessionViewModel,
    SplitDraft, StartSettings, Suggested, TitleSource,
};

use super::entries::LINE;
use super::{SessionMessage, repository_name, settings_proposal, sync_markdown};
use crate::app::{self, Message, State};
use crate::branch_controls::{
    ExistingPick, PICKER_PADDING, PICKER_WIDTH, base_picker, existing_picker, fetch_toggle,
    folder_segments, frame, kind_segments, mode_label, switch, use_existing_link,
};
use crate::controls::with_chevron;
use crate::ellipsis::keep_start;
use crate::icon::{Icon, icon};
use crate::{badge, home_path, style, theme};
use settings::{Proposer, RowSettings};

/// The placeholder of the picker that adds a child.
const ADD_CHILD: &str = "add child";

/// The placeholder of the note that goes to the orchestrator with a rejection.
pub(super) const REJECTION_NOTE: &str = "rejection note (optional)";

/// What the card's header says about its rows.
const HINT: &str = "click a row to edit its brief";

/// What stands for the prompt of a child that has none yet.
const NO_BRIEF: &str = "no brief yet";

/// The title of a split's card.
const SPLIT_TITLE: &str = "Proposed split";

/// The title of a proposed session's card.
const SIBLING_TITLE: &str = "Proposed session";

/// What a row says when its child starts on approval.
const STARTS_NOW: &str = "starts now";

/// What the row of a proposed session says once it started.
const STARTED: &str = "started";

/// What the header of an approved session's card says about its row.
const OPEN_HINT: &str = "click the row to open the session";

/// What the header of a proposed session's card says about it.
const SIBLING_SUMMARY: &str = "1 new session";

/// What the header of a proposed session's card says once it started.
const DECIDED_SIBLING_SUMMARY: &str = "1 session started";

/// What marks a branch setting that still equals the orchestrator's.
const FROM_ORCHESTRATOR: &str = "from orchestrator";

/// What a row says while git has not described the child's repository yet, and what the
/// model and effort pickers say while their lists are fetched.
const LOADING: &str = "loading…";

/// The modes a child can pick: every folder with every branch kind it has.
const MODES: [BranchMode; 5] = [
    BranchMode::CheckedOut,
    BranchMode::NewBranch,
    BranchMode::ExistingBranch,
    BranchMode::Worktree,
    BranchMode::ExistingWorktree,
];

/// The width of the column that names the repository, in logical pixels.
const REPOSITORY_WIDTH: f32 = 110.0;

/// The width of the column that says when a child starts.
const STARTS_WIDTH: f32 = 150.0;

/// The width of the labels in front of a child's branch settings.
const BRANCH_LABEL_WIDTH: f32 = 90.0;

/// The space between two columns of the table.
const COLUMN_GAP: f32 = 14.0;

/// The space between the card and the buttons that decide it.
const ACTIONS_GAP: f32 = 14.0;

/// The most characters of a repository's name its column shows.
const REPOSITORY_BUDGET: usize = 14;

/// The corner radius of what touches the card's border from inside: the card's own, less
/// the border.
const INNER_RADIUS: f32 = style::CARD_RADIUS - 1.0;

/// An undecided proposal as the user is editing it on its card: the core's [`SplitDraft`],
/// which holds what is typed and answers what can be approved, and what only the card knows.
#[derive(Debug)]
pub struct ProposalDraft {
    /// The children, the note and the core's last check of them.
    pub(crate) split: SplitDraft,
    /// The editor of each child's prompt. It is index-aligned with `split.children`: the
    /// editor at a position belongs to the child there, its text is that child's prompt in
    /// `split`, and every edit that adds, removes or changes a child changes both.
    pub(crate) prompts: Vec<text_editor::Content>,
    /// Which children show their form.
    pub(crate) editing: Editing,
    /// The existing-branch picker of each child, index-aligned with `split.children` like
    /// `prompts`; each lists the branches the last check of its child offers.
    pub(crate) picks: Vec<ExistingPick>,
    /// What each child can pick for its backend, model and effort, index-aligned with
    /// `split.children` like `prompts`, as the app answered after the last edit or change.
    pub(crate) settings: Vec<RowSettings>,
    /// The home folder of the machine the children work on, which their paths are written from.
    home: Option<MachinePath>,
}

/// Which children of a draft show the form that edits them instead of their row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Editing {
    /// No child: each one is a row.
    #[default]
    Nothing,
    /// The child at this position, whose row the user clicked.
    Row(usize),
    /// Every child, after `Edit split`.
    All,
}

impl Editing {
    /// Whether the child at `index` shows its form.
    fn shows(self, index: usize) -> bool {
        match self {
            Self::Nothing => false,
            Self::Row(row) => row == index,
            Self::All => true,
        }
    }
}

/// An interaction on an approval card; the child it concerns is given by its position.
#[derive(Debug, Clone, PartialEq)]
pub enum ProposalMessage {
    /// The user edited a child's prompt.
    EditPrompt(usize, text_editor::Action),
    /// The user edited a child's title.
    EditTitle(usize, String),
    /// The user switched a child's auto-allow on or off.
    SetAutoAllow(usize, bool),
    /// The user picked the folder a child works in.
    SetFolder(usize, Folder),
    /// The user picked the kind of branch a child works on in its folder.
    SetKind(usize, BranchKind),
    /// The user picked the existing branch a child works on.
    SetExisting(usize, String),
    /// The user pressed `use existing`: the child works on the existing branch its new
    /// branch's name names, in the same folder.
    UseExisting(usize),
    /// The user edited the name of a child's new branch.
    EditBranch(usize, String),
    /// The user picked the branch a child's new branch starts from.
    SetBase(usize, String),
    /// The user switched fetching a child's base first on or off.
    SetFetch(usize, bool),
    /// The user picked the backend a child runs on.
    SetBackend(usize, BackendId),
    /// The user picked the model a child runs, `None` for the agent's default.
    SetModel(usize, Option<ConfigValueId>),
    /// The user picked the effort a child runs at, `None` for the agent's default.
    SetEffort(usize, Option<ConfigValueId>),
    /// The user picked when a child's commits are shown for review.
    SetReview(usize, ReviewMode),
    /// The user removed a child.
    Remove(usize),
    /// The user added a child in this repository.
    Add(RepositoryId),
    /// The user clicked a child's row, which becomes its form.
    OpenRow(usize),
    /// The user left the form of the one child that showed it.
    CloseRow,
    /// The user pressed `Edit split`: every child shows its form, or none any more.
    ToggleEditAll,
    /// The user edited the rejection note.
    EditNote(String),
    /// The user approved the proposal with the draft's children.
    Approve,
    /// The user rejected the proposal with the draft's note.
    Reject,
}

impl ProposalDraft {
    /// A draft of the proposed `children` as the orchestrator proposed them, each granting
    /// permission requests without asking when `auto_allow`, starting from the branch
    /// settings `branch` gives it and the backend, model, effort and review `start` gives it,
    /// without a note, with every child shown as a row and not checked yet.
    pub(crate) fn from_entry(
        children: &[ProposedChild],
        auto_allow: bool,
        branch: impl Fn(&ProposedChild) -> BranchChoice,
        start: impl Fn(&ProposedChild) -> StartSettings,
    ) -> Self {
        let split = SplitDraft::from_entry(children, auto_allow, branch, start);
        let prompts = split
            .children
            .iter()
            .map(|child| text_editor::Content::with_text(&child.prompt))
            .collect();
        let picks = split
            .children
            .iter()
            .map(|_| ExistingPick::default())
            .collect();
        Self {
            split,
            prompts,
            editing: Editing::default(),
            picks,
            settings: Vec::new(),
            home: None,
        }
    }

    /// Asks `app` again what each child of the card of `session` can pick.
    fn sync_settings(&mut self, app: &App, session: &SessionId) {
        self.settings = self
            .split
            .children
            .iter()
            .map(|child| RowSettings::of(app, session, child))
            .collect();
    }

    /// Keeps a picker for every child and each picker's list in step with the branches the
    /// last check of its child offers, their worktrees written with `~` for the home folder of the
    /// machine of `session`, which the draft is of, as `app` knows it now; what is typed in a
    /// picker survives while its branches stay the same.
    fn sync_picks(&mut self, app: &App, session: &SessionId) {
        self.home = app.session_home(session).cloned();
        self.picks
            .resize_with(self.split.children.len(), ExistingPick::default);
        for (index, pick) in self.picks.iter_mut().enumerate() {
            let options = self
                .split
                .check_of(index)
                .map(|check| check.existing_options.as_slice())
                .unwrap_or_default();
            pick.sync(options, self.home.as_ref());
        }
    }
}

/// Creates a draft for every undecided proposal of the current session that has none yet,
/// its children granting permission requests without asking when the session does and
/// starting from the session's branch settings for its children, or, for a proposed
/// sibling, from the proposer's settings for its siblings, and from the backend, model, effort
/// and review the core starts each with, and checks it. Then every draft takes the suggestions
/// agents reported since, and a draft whose children this changed is checked again, without
/// reading again what git failed to read, so the core keeps its rows as they are now and
/// fetches the model lists they need; the card only reads those lists. Each draft then asks
/// again what its children can pick.
///
/// Called from [`sync_markdown`], which runs after every backend event, selection and new
/// session, so the view finds a draft for every pending proposal.
pub(crate) fn sync_drafts(state: &mut State) {
    make_drafts(state);
    settings_proposal::make_drafts(state);
    // What agents reported since may offer a suggestion a child could not use before.
    for ((session, id), draft) in &mut state.session.proposals {
        let before = draft.split.children.clone();
        draft.split.settle(&state.app, session);
        if draft.split.children != before {
            // A draft that is no longer wanted goes with the next refresh of the checks.
            let _wanted = draft.split.check(&mut state.app, session, id, false);
            draft.sync_picks(&state.app, session);
        }
    }
    settings_proposal::settle(state);
    settings_proposal::sync_rows(state);
    for ((session, _), draft) in &mut state.session.proposals {
        draft.sync_settings(&state.app, session);
    }
    settings_proposal::sync_options(state);
}

/// Creates and checks a draft for every undecided proposal of the current session that has
/// none yet, as [`sync_drafts`] describes.
fn make_drafts(state: &mut State) {
    let Some(model) = state.app.session_view() else {
        return;
    };
    let defaults = model.child_defaults.clone().unwrap_or_default();
    let branch = |child: &ProposedChild| match &model.siblings {
        Some(siblings) => siblings.for_child(child),
        None => defaults.clone(),
    };
    let mut made = Vec::new();
    for entry in model.entries {
        if let Entry::Proposal {
            id,
            children,
            decision: None,
        } = entry
        {
            let key = (model.id.clone(), id.clone());
            if !state.session.proposals.contains_key(&key) {
                let app = &state.app;
                let start = |child: &ProposedChild| start_of(app, &model.id, model.review, child);
                let draft = ProposalDraft::from_entry(children, model.auto_allow, branch, start);
                state.session.proposals.insert(key.clone(), draft);
                made.push(key);
            }
        }
    }
    for (session, id) in made {
        if let Some(draft) = state
            .session
            .proposals
            .get_mut(&(session.clone(), id.clone()))
        {
            // A draft made just now is for an undecided proposal of the current session.
            let _wanted = draft.split.check(&mut state.app, &session, &id, false);
            draft.sync_picks(&state.app, &session);
        }
    }
}

/// The backend, model, effort and review the core starts `child`, proposed by `session`,
/// with; for a session that is gone, which has no card to show, its default backend and the
/// `review` given.
fn start_of(
    app: &App,
    session: &SessionId,
    review: ReviewMode,
    child: &ProposedChild,
) -> StartSettings {
    app.proposal_start(session, child)
        .unwrap_or_else(|_| StartSettings {
            backend: app.default_backend().clone(),
            model: None,
            effort: None,
            review,
        })
}

/// Lets the core check the children of every draft again, which takes in what git answered
/// and how the sessions changed since; called after every git answer and after every
/// change of the sessions. A draft whose proposal was decided meanwhile, by an approval
/// that waited for git, or whose orchestrator is gone, is dropped.
pub(crate) fn refresh_checks(state: &mut State) {
    let app = &mut state.app;
    state.session.proposals.retain(|(session, id), draft| {
        let undecided = draft.split.check(app, session, id, false);
        draft.sync_picks(app, session);
        undecided
    });
    // The sessions changed: a child's turn may have ended or its pending settings applied.
    settings_proposal::settle(state);
    settings_proposal::sync_rows(state);
    for ((session, _), draft) in &mut state.session.proposals {
        draft.sync_settings(&state.app, session);
    }
    settings_proposal::sync_options(state);
}

/// Whether the approval of the proposal `id` of the session `model` is in flight, which
/// locks its card.
fn approving(model: &SessionViewModel<'_>, id: &ProposalId) -> bool {
    model
        .approval
        .as_ref()
        .is_some_and(|approval| approval.proposal == *id && approval.pending)
}

/// The split card of the proposal `id` of the session `model`, editing `draft`, over the
/// buttons that decide the proposal; the card of a proposed session for a plain `model`.
pub(crate) fn card<'a>(
    model: &SessionViewModel<'_>,
    id: &ProposalId,
    draft: &'a ProposalDraft,
) -> Element<'a, Message> {
    debug_assert_eq!(draft.prompts.len(), draft.split.children.len());
    let locked = approving(model, id);
    let sibling = model.siblings.is_some();
    let defaults = model.child_defaults.as_ref();
    let taken: Vec<&RepositoryId> = draft
        .split
        .children
        .iter()
        .map(|child| &child.repository)
        .collect();
    let skipped = skipped(model, &taken);
    let editing_all = draft.editing == Editing::All && !sibling;
    // The last row touches the card's rounded corners, unless the picker follows it.
    let last = draft
        .split
        .children
        .len()
        .saturating_add(skipped.len())
        .saturating_sub(1);
    let rounded = |position: usize| position == last && !editing_all;
    let proposer = Proposer::of(model);
    let children = draft
        .split
        .children
        .iter()
        .zip(&draft.prompts)
        .enumerate()
        .map(|(index, (child, editor))| {
            let name = repository_name(model, &child.repository);
            let check = draft.split.check_of(index);
            let settings = draft.settings.get(index);
            if draft.editing.shows(index) {
                let edit = Edit {
                    id,
                    index,
                    check,
                    defaults,
                    proposer: proposer_branch(model, &child.repository),
                    removable: !sibling,
                    locked,
                };
                let parts = Parts {
                    editor,
                    pick: draft.picks.get(index),
                    settings,
                    proposer: &proposer,
                    home: draft.home.as_ref(),
                };
                form(&edit, &name, child, &parts, !editing_all)
            } else {
                let at = UseExisting { id, index };
                let summary = settings::summary(child, settings, &proposer);
                draft_row(&at, &name, child, check, summary, locked, rounded(index))
            }
        });
    let skipped_rows = skipped.iter().enumerate().map(|(offset, repository)| {
        let add = (!locked).then(|| message(id, ProposalMessage::Add(repository.id.clone())));
        let position = draft.split.children.len().saturating_add(offset);
        let row = skipped_row(&repository.name, add, rounded(position));
        container(row)
            .id(widget(id, &format!("skipped-{}", repository.id)))
            .boxed()
    });
    let picker = editing_all.then(|| add_row(model, id, locked));
    let header = header(model, draft.split.children.len(), skipped.len());
    let rows = children.chain(skipped_rows).chain(picker);
    let mut card = column![table(header, Some(HINT), rows)].spacing(ACTIONS_GAP);
    let failed = model
        .approval
        .as_ref()
        .filter(|approval| approval.proposal == *id && !approval.pending)
        .and_then(|approval| approval.error.clone());
    // A locked card's own repositories are busy, which is no reason to show.
    let blocked = draft.split.blocker().filter(|_| !locked).map(
        |Blocker {
             index,
             problem,
             count,
         }| {
            let name = draft
                .split
                .children
                .get(index)
                .map(|child| repository_name(model, &child.repository))
                .unwrap_or_default();
            match count {
                1 => format!("Cannot approve: {name}: {problem}"),
                more => format!(
                    "Cannot approve: {name}: {problem} (and {} more)",
                    more.saturating_sub(1)
                ),
            }
        },
    );
    for failure in [failed, draft.split.checks.as_ref().err().cloned(), blocked]
        .into_iter()
        .flatten()
    {
        card = card.push(text(failure).size(theme::SMALL).style(failed_ink).boxed());
    }
    card.push(actions(id, draft, locked, model.away.is_some(), sibling))
        .boxed()
}

/// The row of the draft's child at `at`, which works in the repository `name`, as the last
/// `check` found it, with the `settings` line of its backend and model when it has one; a
/// click opens its form unless the card is `locked`, and `rounded` as for a [`child_row`].
fn draft_row<'a>(
    at: &UseExisting<'_>,
    name: &str,
    child: &'a ChildChoice,
    check: Option<&ChildCheck>,
    settings: Option<String>,
    locked: bool,
    rounded: bool,
) -> Element<'a, Message> {
    let (id, index) = (at.id, at.index);
    let open = (!locked).then(|| message(id, ProposalMessage::OpenRow(index)));
    let summary = Summary {
        review: child.review,
        settings,
    };
    let branch = branch_summary(&child.branch, summary, check, locked, Some(at));
    let row = child_row(
        name,
        &child.title,
        &child.prompt,
        Some(branch),
        STARTS_NOW,
        open,
        rounded,
    );
    container(row)
        .id(widget(id, &format!("row-{index}")))
        .boxed()
}

/// The split card of an undecided proposal of `children` that has no draft: the same
/// table, which takes no clicks and offers no decision.
pub(super) fn read_only<'a>(
    model: &SessionViewModel<'_>,
    children: &'a [ProposedChild],
) -> Element<'a, Message> {
    let taken: Vec<&RepositoryId> = children.iter().map(|child| &child.repository).collect();
    let skipped = skipped(model, &taken);
    let rows = children.iter().map(|child| {
        child_row(
            &repository_name(model, &child.repository),
            &child.title,
            &child.prompt,
            None,
            STARTS_NOW,
            None,
            false,
        )
    });
    let skipped_rows = skipped
        .iter()
        .map(|repository| skipped_row(&repository.name, None, false));
    table(
        header(model, children.len(), skipped.len()),
        None,
        rows.chain(skipped_rows),
    )
}

/// The card of the proposal `id` of a plain session `model` that the user approved, with
/// the session it `started`: the one-row `Proposed session` card, whose row names the
/// session's branch and opens it. `None` for any other decision, which the timeline words.
pub(super) fn decided<'a>(
    model: &SessionViewModel<'_>,
    id: &ProposalId,
    decision: &'a Decision,
) -> Option<Element<'a, Message>> {
    let Decision::Approved(started) = decision else {
        return None;
    };
    if model.siblings.is_none() || started.is_empty() {
        return None;
    }
    let last = started.len().saturating_sub(1);
    let rows = started.iter().enumerate().map(|(index, session)| {
        let open = Message::SelectSession(session.session.clone());
        let branch = BranchChoice {
            mode: session.mode,
            branch: session.branch.clone().unwrap_or_default(),
            existing: session.branch.clone(),
            ..BranchChoice::default()
        };
        let row = child_row(
            &repository_name(model, &session.repository),
            &session.title,
            &session.prompt,
            Some(branch_summary(
                &branch,
                Summary::default(),
                None,
                false,
                None,
            )),
            STARTED,
            Some(open),
            index == last,
        );
        container(row)
            .id(widget(id, &format!("row-{index}")))
            .boxed()
    });
    let header = Header {
        title: SIBLING_TITLE,
        summary: DECIDED_SIBLING_SUMMARY.to_owned(),
    };
    Some(table(header, Some(OPEN_HINT), rows))
}

/// The repositories of the session's project that none of `taken`, the repositories of a
/// proposal's children, names, in project order; none for a proposed session, which leaves
/// no repository out.
fn skipped<'m>(
    model: &'m SessionViewModel<'_>,
    taken: &[&RepositoryId],
) -> Vec<&'m RepositoryNode> {
    if model.siblings.is_some() {
        return Vec::new();
    }
    model
        .repositories
        .iter()
        .filter(|repository| !taken.contains(&&repository.id))
        .collect()
}

/// What the card's header says: its title, and what the proposal comes to.
struct Header {
    title: &'static str,
    summary: String,
}

/// The header of a proposal of `model` with `children` that leaves `untouched` repositories
/// without one: `Proposed split` with its [`summary`], or `Proposed session` for a plain
/// session's proposal.
fn header(model: &SessionViewModel<'_>, children: usize, untouched: usize) -> Header {
    if model.siblings.is_some() {
        Header {
            title: SIBLING_TITLE,
            summary: SIBLING_SUMMARY.to_owned(),
        }
    } else {
        Header {
            title: SPLIT_TITLE,
            summary: summary(children, untouched),
        }
    }
}

/// What the card's header says the split comes to: how many child sessions it starts and,
/// when there are any, how many repositories it leaves `untouched`.
fn summary(children: usize, untouched: usize) -> String {
    let sessions = if children == 1 {
        "1 child session".to_owned()
    } else {
        format!("{children} child sessions")
    };
    match untouched {
        0 => sessions,
        1 => format!("{sessions} · 1 repo untouched"),
        several => format!("{sessions} · {several} repos untouched"),
    }
}

/// The card: its `header` and, at the right, `hint`; the names of the columns; then `rows`,
/// parted by hairlines.
fn table<'a>(
    header: Header,
    hint: Option<&'a str>,
    rows: impl Iterator<Item = Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut header = row![
        text(header.title)
            .size(theme::HEADING)
            .font(theme::UI_SEMIBOLD),
        text(header.summary).style(style::muted),
        space::horizontal(),
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if let Some(hint) = hint {
        header = header.push(text(hint).size(theme::SMALL).style(style::muted).boxed());
    }
    let column_name = |name| {
        text(name)
            .size(theme::SMALL)
            .font(theme::UI_MEDIUM)
            .style(style::muted)
    };
    let columns = cells(
        column_name("Repo").boxed(),
        column_name("Brief").boxed(),
        column_name("Starts").boxed(),
    );
    let mut table = column![
        container(header).padding([10, 14]),
        style::hairline(|tokens| tokens.border),
        container(columns).padding([6, 14]),
    ];
    for row in rows {
        table = table
            .push(style::hairline(|tokens| tokens.border_soft))
            .push(row);
    }
    framed(table)
}

/// `card` in the frame of a proposal's card: the panel colour inside the rounded border.
pub(super) fn framed(card: Column<Element<'_, Message>>) -> Element<'_, Message> {
    // The padding keeps the rows off the border, which a hovered row would paint over.
    container(card)
        .padding(1)
        .width(Length::Fill)
        .clip(true)
        .style(|theme: &Theme| {
            let tokens = theme::tokens(theme);
            container::Style {
                background: Some(tokens.panel.into()),
                border: Border::default()
                    .rounded(style::CARD_RADIUS)
                    .width(1)
                    .color(tokens.border_split),
                ..container::Style::default()
            }
        })
        .boxed()
}

/// One line of the table: the repository, the brief and when the child starts, each in
/// its column and all starting at the line's top.
fn cells<'a>(
    repository: Element<'a, Message>,
    brief: Element<'a, Message>,
    starts: Element<'a, Message>,
) -> Row<Element<'a, Message>> {
    row![
        container(repository).width(REPOSITORY_WIDTH),
        container(brief).width(Length::Fill),
        container(starts).width(STARTS_WIDTH),
    ]
    .spacing(COLUMN_GAP)
    .align_y(Alignment::Start)
}

/// A repository's name as its column writes it, in the font of a child's row.
fn repository_cell<'a>(name: &str) -> iced::widget::Text<'a> {
    text(keep_start(name, REPOSITORY_BUDGET)).line_height(LINE)
}

/// The row of a child in the repository `name`: the title over the prompt and, when given,
/// its `branch` line, and when the child `starts`. A click sends `on_press`; `rounded` says
/// that the row is the card's last, whose corners follow the card's.
fn child_row<'a>(
    name: &str,
    title: &'a str,
    prompt: &str,
    branch: Option<Element<'a, Message>>,
    starts: &'a str,
    on_press: Option<Message>,
    rounded: bool,
) -> Element<'a, Message> {
    let mut brief = Column::<Element<'_, Message>>::new().spacing(2);
    if !title.trim().is_empty() {
        brief = brief.push(text(title).line_height(LINE).boxed());
    }
    let prompt = prompt.trim();
    brief = brief.push(if prompt.is_empty() {
        text(NO_BRIEF).line_height(LINE).style(style::muted).boxed()
    } else {
        text(prompt.to_owned())
            .line_height(LINE)
            .style(style::soft)
            .boxed()
    });
    if let Some(branch) = branch {
        brief = brief.push(branch);
    }
    let line = cells(
        repository_cell(name).font(theme::UI_MEDIUM).boxed(),
        brief.boxed(),
        text(starts).line_height(LINE).style(style::muted).boxed(),
    );
    table_row(line, on_press, rounded)
}

/// A child row's line about its branch: the mode and the branch, the new one's name or the
/// existing one picked, none as it is; under it `loading…` while its repository is not read
/// yet, else the problem `check` found, unless the card is `locked` by its approval, whose
/// own repositories the check finds busy, with the `use existing` link of `use_existing`
/// beside it when the check offers one; else what the check notes about the branch. A child
/// that is reviewed says `review: ` and its mode after the branch, and then what `summary`
/// says of its backend and model.
fn branch_summary<'a>(
    branch: &BranchChoice,
    summary_of: Summary,
    check: Option<&ChildCheck>,
    locked: bool,
    use_existing: Option<&UseExisting<'_>>,
) -> Element<'a, Message> {
    let mut summary = row![
        text(mode_label(branch.mode))
            .size(theme::SMALL)
            .style(style::muted)
    ]
    .spacing(6);
    let name = match branch.mode.kind() {
        BranchKind::New => branch.branch.trim(),
        BranchKind::Existing => branch.existing.as_deref().unwrap_or_default(),
        BranchKind::AsIs => "",
    };
    if !name.is_empty() {
        summary = summary.push(
            text(name.to_owned())
                .size(theme::SMALL)
                .font(theme::MONO)
                .style(style::soft)
                .boxed(),
        );
    }
    let review = summary_of.review;
    if !review.is_none() {
        summary = summary.push(
            text(format!("review: {}", review.label().to_lowercase()))
                .size(theme::SMALL)
                .style(style::muted)
                .boxed(),
        );
    }
    if let Some(settings) = summary_of.settings {
        summary = summary.push(
            text(settings)
                .size(theme::SMALL)
                .style(style::muted)
                .boxed(),
        );
    }
    let mut lines = column![summary].spacing(2);
    if let Some(note) = note(check, locked, use_existing) {
        lines = lines.push(note);
    }
    lines.boxed()
}

/// What a child's row says besides its branch: its review mode, and its backend and model
/// when they are not the proposer's.
#[derive(Debug, Default)]
struct Summary {
    review: ReviewMode,
    settings: Option<String>,
}

/// The line under a child's branch settings in its row, as [`branch_summary`] describes it;
/// `None` when there is nothing to say.
fn note<'a>(
    check: Option<&ChildCheck>,
    locked: bool,
    use_existing: Option<&UseExisting<'_>>,
) -> Option<Element<'a, Message>> {
    let check = check?;
    if check.loading {
        return Some(dim(LOADING));
    }
    match (&check.problem, use_existing) {
        (Some(_), _) if locked => None,
        (Some(problem), Some(use_existing)) => Some(problem_line(problem, check, use_existing)),
        (Some(problem), None) => Some(problem_text(problem)),
        (None, _) => check.note.as_deref().map(dim),
    }
}

/// The dim small `line`.
pub(super) fn dim<'a>(line: &str) -> Element<'a, Message> {
    text(line.to_owned())
        .size(theme::SMALL)
        .style(style::dim)
        .boxed()
}

/// `problem` in the failure colour.
fn problem_text<'a>(problem: &str) -> Element<'a, Message> {
    text(problem.to_owned())
        .size(theme::SMALL)
        .style(failed_ink)
        .boxed()
}

/// The `use existing` link of one child: the card of the proposal `id` and the child's
/// position `index`.
struct UseExisting<'u> {
    id: &'u ProposalId,
    index: usize,
}

/// Why the child cannot start, `problem`, and beside it the `use existing` link of
/// `use_existing` when `check` offers it, which it does only while the problem is that the
/// new branch's name names one that exists already.
fn problem_line<'a>(
    problem: &str,
    check: &ChildCheck,
    use_existing: &UseExisting<'_>,
) -> Element<'a, Message> {
    if check.use_existing.is_none() {
        return problem_text(problem);
    }
    let UseExisting { id, index } = *use_existing;
    let link = use_existing_link(Some(message(id, ProposalMessage::UseExisting(index))));
    row![
        problem_text(problem),
        container(link).id(widget(id, &format!("use-existing-{index}"))),
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .boxed()
}

/// The style of a line that says what keeps the split from being approved.
fn failed_ink(theme: &Theme) -> text::Style {
    style::ink(|tokens| tokens.failed.fg)(theme)
}

/// The row of the repository `name` that gets no child, all muted. A click sends
/// `on_press`; `rounded` as for a [`child_row`].
fn skipped_row<'a>(name: &str, on_press: Option<Message>, rounded: bool) -> Element<'a, Message> {
    let line = cells(
        repository_cell(name).style(style::muted).boxed(),
        text("—").line_height(LINE).style(style::dim).boxed(),
        text("skipped")
            .line_height(LINE)
            .style(style::muted)
            .boxed(),
    );
    table_row(line, on_press, rounded)
}

/// `line` as a row of the table that sends `on_press` when clicked and lights up under the
/// pointer; with the bottom corners of the card when `rounded`.
pub(super) fn table_row(
    line: Row<Element<'_, Message>>,
    on_press: Option<Message>,
    rounded: bool,
) -> Element<'_, Message> {
    let corners = if rounded {
        border::bottom(INNER_RADIUS)
    } else {
        border::radius(0)
    };
    button(line)
        .padding([10, 14])
        .width(Length::Fill)
        .style(move |theme: &Theme, status| {
            let tokens = theme::tokens(theme);
            let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
            button::Style {
                background: hovered.then(|| tokens.border_soft.into()),
                text_color: tokens.text,
                border: Border::default().rounded(corners),
                ..button::Style::default()
            }
        })
        .on_press_maybe(on_press)
        .boxed()
}

/// What the form of one child works with: the card of the proposal `id`, the child's
/// position `index`, what the last check said about it, the orchestrator's branch settings
/// for its children, the branch a proposed session's proposer works on in the child's
/// repository, whether the child can be removed and whether the card is `locked` by its
/// approval.
struct Edit<'e> {
    id: &'e ProposalId,
    index: usize,
    check: Option<&'e ChildCheck>,
    defaults: Option<&'e BranchChoice>,
    proposer: Option<&'e str>,
    removable: bool,
    locked: bool,
}

impl Edit<'_> {
    /// The message that edits the child, unless the card is locked.
    fn send<T: 'static>(
        &self,
        edit: fn(usize, T) -> ProposalMessage,
    ) -> Option<impl Fn(T) -> Message + 'static> {
        let (id, index) = (self.id.clone(), self.index);
        (!self.locked).then_some(move |value| message(&id, edit(index, value)))
    }

    /// The id of the form's widget `name`, numbered with the child's position.
    fn widget(&self, name: &str) -> iced::widget::Id {
        widget(self.id, &format!("{name}-{}", self.index))
    }
}

/// What the form of one child shows besides the child: the editor of its prompt, its
/// existing-branch picker, what it can pick for its backend, model and effort, the
/// proposer its values are compared with and the home folder its paths are written from.
struct Parts<'a, 'p> {
    editor: &'a text_editor::Content,
    pick: Option<&'a ExistingPick>,
    settings: Option<&'p RowSettings>,
    proposer: &'p Proposer<'p>,
    home: Option<&'p MachinePath>,
}

/// The form of the child, as `edit` describes it, which works in the repository `name`: its
/// title, its prompt, its backend, model, effort and review, its branch settings, its
/// auto-allow switch and, when it is removable, the button that removes it; when `closable`,
/// also the link that turns the form back into the child's row.
fn form<'a>(
    edit: &Edit<'_>,
    name: &str,
    child: &'a ChildChoice,
    parts: &Parts<'a, '_>,
    closable: bool,
) -> Element<'a, Message> {
    let (editor, pick) = (parts.editor, parts.pick);
    let (id, index, editable) = (edit.id, edit.index, !edit.locked);
    let title = text_input("title", &child.title)
        .id(edit.widget("title"))
        .on_input_maybe(edit.send(ProposalMessage::EditTitle))
        // A field without a submit lets Enter through to the window, where it approves the
        // split; submitting the title as it is keeps the key in the field.
        .on_submit(message(
            id,
            ProposalMessage::EditTitle(index, child.title.clone()),
        ))
        .padding([5, 8])
        .style(field);
    let mut prompt = text_editor(editor)
        .id(edit.widget("prompt"))
        .placeholder("brief")
        .padding([6, 8])
        .line_height(LINE)
        .style(area);
    if let Some(on_action) = edit.send(ProposalMessage::EditPrompt) {
        prompt = prompt.on_action(on_action);
    }
    let auto_allow = toggler(child.auto_allow)
        .label("auto-allow")
        .size(14)
        .spacing(6)
        .text_size(theme::SMALL)
        .style(style::switch)
        .on_toggle_maybe(edit.send(ProposalMessage::SetAutoAllow));
    let small = |word| text(word).size(theme::SMALL);
    let mut controls = row![
        container(auto_allow).id(edit.widget("auto")),
        space::horizontal(),
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    if edit.removable {
        let remove = button(small("remove"))
            .padding([3, 6])
            .style(style::danger_button)
            .on_press_maybe(editable.then(|| message(id, ProposalMessage::Remove(index))));
        controls = controls.push(container(remove).id(edit.widget("remove")).boxed());
    }
    if closable {
        let done = button(small("done"))
            .padding([3, 0])
            .style(style::link_button)
            .on_press_maybe(editable.then(|| message(id, ProposalMessage::CloseRow)));
        controls = controls.push(container(done).id(edit.widget("done")).boxed());
    }
    let settings = settings::rows(edit, child, parts.settings, parts.proposer);
    let branch = branch_form(edit, &child.branch, pick, parts.home);
    let line = row![
        container(repository_cell(name).font(theme::UI_MEDIUM))
            .width(REPOSITORY_WIDTH)
            .padding([5, 0]),
        column![title, prompt, settings, branch, controls].spacing(8),
    ]
    .spacing(COLUMN_GAP);
    container(line).padding([10, 14]).boxed()
}

/// A child's branch settings in its form, as `edit` describes the child: the folder switch
/// and the branch switch; for a new branch its name, the base picker (which marks the
/// proposer's branch) and the fetch checkbox; for an existing branch the picker over the
/// repository's local branches; in a worktree the folder it is, written with `~` under
/// `home`; then what the check notes about the branch and the problem it found, with the `use
/// existing` link beside the problem when the check offers it. The folder and the branch
/// kind are marked each when it equals the orchestrator's, the name as typed, the base and
/// fetch as they apply once git has described the repository; the existing branch never is.
fn branch_form<'a>(
    edit: &Edit<'_>,
    branch: &'a BranchChoice,
    pick: Option<&'a ExistingPick>,
    home: Option<&MachinePath>,
) -> Element<'a, Message> {
    let defaults = edit.defaults;
    let (id, index) = (edit.id, edit.index);
    let (folder, kind) = (branch.mode.folder(), branch.mode.kind());
    let folders = switch(
        &folder_segments(&MODES),
        folder,
        |folder| widget(id, &format!("folder-{index}-{}", folder_slug(folder))),
        edit.send(ProposalMessage::SetFolder),
    );
    let kinds = switch(
        &kind_segments(&MODES, folder),
        kind,
        |kind| widget(id, &format!("kind-{index}-{}", kind_slug(kind))),
        edit.send(ProposalMessage::SetKind),
    );
    let mut lines = column![
        setting(
            "folder",
            folders,
            defaults.is_some_and(|defaults| defaults.mode.folder() == folder),
        ),
        setting(
            "branch",
            kinds,
            defaults.is_some_and(|defaults| defaults.mode.kind() == kind),
        ),
    ]
    .spacing(6);
    let check = edit.check.cloned().unwrap_or_default();
    match kind {
        BranchKind::New => {
            for line in new_branch(edit, branch, &check) {
                lines = lines.push(line);
            }
        }
        BranchKind::Existing => {
            let picker = match pick {
                Some(pick) => existing_picker(
                    pick,
                    branch.existing.as_deref(),
                    check.loading,
                    edit.send(ProposalMessage::SetExisting),
                ),
                None => frame(dim(LOADING)),
            };
            let picker = container(picker).id(edit.widget("existing"));
            lines = lines.push(setting("existing", picker.boxed(), false));
        }
        BranchKind::AsIs => {}
    }
    if folder == Folder::Worktree
        && let Some(worktree) = &check.worktree
    {
        let folder = text(home_path::abbreviated(worktree, home))
            .size(theme::SMALL)
            .font(theme::MONO)
            .style(style::soft);
        lines = lines.push(setting("worktree at", folder.boxed(), false));
    }
    if let Some(note) = &check.note {
        lines = lines.push(dim(note));
    }
    if let Some(problem) = check.problem.as_deref().filter(|_| !edit.locked) {
        lines = lines.push(problem_line(problem, &check, &UseExisting { id, index }));
    }
    lines.boxed()
}

/// The settings of a child's new branch in its form, as [`branch_form`] describes them: its
/// name, its base and whether the base is fetched first.
fn new_branch<'a>(
    edit: &Edit<'_>,
    branch: &'a BranchChoice,
    check: &ChildCheck,
) -> [Element<'a, Message>; 3] {
    let (defaults, id, index) = (edit.defaults, edit.id, edit.index);
    let name = text_input("name of the new branch", &branch.branch)
        .id(edit.widget("branch"))
        .on_input_maybe(edit.send(ProposalMessage::EditBranch))
        // As in the title, Enter stays in the field instead of approving the split.
        .on_submit(message(
            id,
            ProposalMessage::EditBranch(index, branch.branch.clone()),
        ))
        .width(PICKER_WIDTH)
        .padding(PICKER_PADDING)
        .size(theme::SMALL)
        .font(theme::MONO)
        .style(field);
    let base = base_picker(
        &check.bases,
        check.base.as_deref(),
        edit.proposer,
        check.loading,
        edit.widget("base"),
        edit.send(ProposalMessage::SetBase),
    );
    // While git reads, the base and fetch rows show what the child wants; then what
    // applies, which the mark compares with the orchestrator's.
    let fetch = if check.loading {
        branch.fetch
    } else {
        check.fetch
    };
    // An orchestrator without a common base leaves each child on its checked-out branch.
    let base_inherited = defaults.is_some_and(|defaults| match &defaults.base {
        Some(_) if !check.loading => check.base == defaults.base,
        _ => defaults.base == branch.base,
    });
    let fetch_inherited = defaults.is_some_and(|defaults| defaults.fetch == fetch);
    let fetch = fetch_toggle(
        fetch,
        check.fetch_remote.as_deref(),
        check.base.as_deref(),
        check.loading,
        edit.widget("fetch"),
        edit.send(ProposalMessage::SetFetch),
    );
    [
        setting(
            "branch name",
            name.boxed(),
            defaults.is_some_and(|defaults| defaults.branch == branch.branch),
        ),
        setting("base branch", base, base_inherited),
        setting("", fetch, fetch_inherited),
    ]
}

/// The name a folder has in the ids of its segments.
fn folder_slug(folder: Folder) -> &'static str {
    match folder {
        Folder::MainCheckout => "main",
        Folder::Worktree => "worktree",
    }
}

/// The name a branch kind has in the ids of its segments.
fn kind_slug(kind: BranchKind) -> &'static str {
    match kind {
        BranchKind::AsIs => "as-is",
        BranchKind::Existing => "existing",
        BranchKind::New => "new",
    }
}

/// One branch setting of a child's form: the muted `label` in its column, then `control`
/// and, when it equals the orchestrator's (`inherited`), the dim mark that says so.
fn setting<'a>(
    label: &'a str,
    control: Element<'a, Message>,
    inherited: bool,
) -> Element<'a, Message> {
    labelled(label, control, inherited.then(|| mark(None)))
}

/// The dim mark of a value that still equals the orchestrator's, found by `id` when given.
fn mark<'a>(id: Option<iced::widget::Id>) -> Element<'a, Message> {
    let mark = container(text(FROM_ORCHESTRATOR).size(theme::SMALL).style(style::dim));
    match id {
        Some(id) => mark.id(id).boxed(),
        None => mark.boxed(),
    }
}

/// One setting of a child's form: the muted `label` in its column, then `control` and the
/// `mark` when given.
pub(super) fn labelled<'a>(
    label: &'a str,
    control: Element<'a, Message>,
    mark: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let mut line = row![
        text(label)
            .size(theme::SMALL)
            .width(BRANCH_LABEL_WIDTH)
            .style(style::muted),
        control,
    ]
    .spacing(10)
    .align_y(Alignment::Center);
    if let Some(mark) = mark {
        line = line.push(mark);
    }
    line.boxed()
}

/// The card's last line while every child shows its form: the picker that adds a child in
/// any of the project's repositories; while the card is `locked`, only its placeholder.
fn add_row<'a>(
    model: &SessionViewModel<'_>,
    id: &ProposalId,
    locked: bool,
) -> Element<'a, Message> {
    let on_add = id.clone();
    let picker: Element<'a, Message> = if locked {
        container(text(ADD_CHILD).size(theme::SMALL).style(style::muted))
            .padding([4, 8])
            .boxed()
    } else {
        let picker = pick_list(
            None::<RepositoryChoice>,
            add_choices(model),
            RepositoryChoice::to_string,
        )
        .on_select(move |picked| message(&on_add, ProposalMessage::Add(picked.id)))
        .placeholder(ADD_CHILD)
        .on_open(Message::Picker(true))
        .on_close(Message::Picker(false))
        .text_size(theme::SMALL)
        .padding([4, 8])
        .handle(pick_list::Handle::None)
        .style(|theme: &Theme, _status| {
            let tokens = theme::tokens(theme);
            pick_list::Style {
                text_color: tokens.text_soft,
                placeholder_color: tokens.muted,
                handle_color: tokens.muted,
                background: tokens.panel.into(),
                border: outline(theme, false),
            }
        })
        .menu_style(style::menu);
        with_chevron(picker)
    };
    let line = row![
        icon(Icon::Plus, |tokens| tokens.muted),
        container(picker).id(widget(id, "add")),
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    container(line).padding([10, 14]).boxed()
}

/// The buttons under the card: approve, edit every child at once, and reject with the
/// note written between them; for a proposed `sibling`, Approve reads `Approve` and there is
/// nothing to edit at once. While the card is `locked` by its approval, Approve reads
/// `approving…` and nothing takes input. While the session's host is `away` the split can be edited
/// but not decided.
fn actions<'a>(
    id: &ProposalId,
    draft: &'a ProposalDraft,
    locked: bool,
    away: bool,
    sibling: bool,
) -> Element<'a, Message> {
    // A disabled Approve offers no key: Enter does nothing while the card is locked.
    let label = if locked {
        row![text("approving…").font(theme::UI_SEMIBOLD)]
    } else {
        let approve = if sibling { "Approve" } else { "Approve split" };
        row![
            text(approve).font(theme::UI_SEMIBOLD),
            badge::key_cap_on_primary("Enter"),
        ]
    };
    let approve = button(label.spacing(8).align_y(Alignment::Center))
        .padding([7, 16])
        .style(style::primary_button)
        .on_press_maybe(
            (!locked && !away && draft.split.approvable())
                .then(|| message(id, ProposalMessage::Approve)),
        );
    let edit_label = if draft.editing == Editing::All {
        "Done editing"
    } else {
        "Edit split"
    };
    let editable = !locked;
    let edit = button(text(edit_label))
        .padding([7, 14])
        .style(style::outlined_button)
        .on_press_maybe(editable.then(|| message(id, ProposalMessage::ToggleEditAll)));
    let on_note = id.clone();
    let note = text_input(REJECTION_NOTE, &draft.split.note)
        .id(widget(id, "note"))
        .on_input_maybe(
            editable.then_some(move |note| message(&on_note, ProposalMessage::EditNote(note))),
        )
        // As in a child's title, Enter stays in the field instead of approving the split.
        .on_submit(message(
            id,
            ProposalMessage::EditNote(draft.split.note.clone()),
        ))
        .padding([7, 10])
        .style(field);
    let reject = button(text("Reject"))
        .padding([7, 14])
        .style(style::outlined_button)
        .on_press_maybe((editable && !away).then(|| message(id, ProposalMessage::Reject)));
    let mut buttons = row![approve];
    if !sibling {
        buttons = buttons.push(edit.boxed());
    }
    buttons
        .push(note.boxed())
        .push(reject.boxed())
        .spacing(10)
        .align_y(Alignment::Center)
        .boxed()
}

/// A text field of the card: the panel colour inside an outline, with a muted value while
/// the field is disabled.
pub(super) fn field(theme: &Theme, status: text_input::Status) -> text_input::Style {
    let tokens = theme::tokens(theme);
    let focused = matches!(status, text_input::Status::Focused { .. });
    let value = if status == text_input::Status::Disabled {
        tokens.muted
    } else {
        tokens.text
    };
    text_input::Style {
        background: tokens.panel.into(),
        border: outline(theme, focused),
        placeholder: tokens.muted,
        value,
        selection: tokens.selection,
    }
}

/// The box a child's prompt is edited in, drawn like a [`field`].
fn area(theme: &Theme, status: text_editor::Status) -> text_editor::Style {
    let tokens = theme::tokens(theme);
    let focused = matches!(status, text_editor::Status::Focused { .. });
    let value = if status == text_editor::Status::Disabled {
        tokens.muted
    } else {
        tokens.text
    };
    text_editor::Style {
        background: tokens.panel.into(),
        border: outline(theme, focused),
        placeholder: tokens.muted,
        value,
        selection: tokens.selection,
    }
}

/// The outline of an input of the card, which stands out while the input is `focused`.
fn outline(theme: &Theme, focused: bool) -> Border {
    let tokens = theme::tokens(theme);
    let color = if focused {
        tokens.muted
    } else {
        tokens.border_input
    };
    Border::default()
        .rounded(style::ROW_RADIUS)
        .width(1)
        .color(color)
}

/// Applies `message` to the draft of the current session's proposal `id` and returns the
/// follow-up work; a message for a proposal without a draft, or one whose approval is in
/// flight, is ignored. An edit of the children's branch settings, and adding or removing a
/// child, lets the core check the children again; a pick of a child's backend, model, effort
/// or review does not.
///
/// Approving and rejecting go through the core [`App`], which records the decision in the
/// transcript; the draft is dropped once it succeeded, and kept with the reason in the error
/// bar when the app refuses. An approval that waits for git keeps the draft.
pub(crate) fn update(state: &mut State, id: ProposalId, message: ProposalMessage) -> Task<Message> {
    let Some((current, auto_allow, review, defaults)) = state
        .app
        .session_view()
        .filter(|model| !approving(model, &id))
        .map(|model| {
            let defaults = model.child_defaults.clone().unwrap_or_default();
            (model.id, model.auto_allow, model.review, defaults)
        })
    else {
        return Task::none();
    };
    let key = (current.clone(), id.clone());
    let Some(draft) = state.session.proposals.get_mut(&key) else {
        return Task::none();
    };
    match message {
        ProposalMessage::Approve => {
            let choices = draft.split.choices();
            // A pending approval keeps the card until git has made the children's branches.
            let decided = state
                .app
                .approve_proposal(current, id, choices)
                .map(|approval| matches!(approval, Approval::Started(_)));
            decided_by(state, &key, decided)
        }
        ProposalMessage::Reject => {
            let note = draft.split.rejection_note();
            let decided = state.app.reject_proposal(current, id, note).map(|()| true);
            decided_by(state, &key, decided)
        }
        edit => {
            // A child added on the card starts as one proposed in its repository without
            // suggestions.
            let app = &state.app;
            let start = |repository: &RepositoryId| {
                let added = ProposedChild {
                    repository: repository.clone(),
                    prompt: String::new(),
                    title: String::new(),
                    title_source: TitleSource::Given,
                    base: None,
                    suggested: Suggested::default(),
                };
                start_of(app, &current, review, &added)
            };
            // A pick of a backend, model, effort or review changes no branch setting, so the
            // check after it reads nothing again that git failed to read.
            let split = &mut draft.split;
            let changed = match edit {
                ProposalMessage::SetBackend(index, backend) => {
                    split.set_backend(app, &current, index, backend);
                    false
                }
                ProposalMessage::SetModel(index, model) => {
                    split.set_model(app, &current, index, model);
                    false
                }
                ProposalMessage::SetEffort(index, effort) => {
                    split.set_effort(index, effort);
                    false
                }
                ProposalMessage::SetReview(index, review) => {
                    split.set_review(index, review);
                    false
                }
                edit => edit_draft(draft, edit, auto_allow, start, defaults),
            };
            // The draft was found undecided on the current session above. The check keeps
            // the core's rows as they are now, so it fetches the model lists they need.
            let _wanted = draft.split.check(&mut state.app, &current, &id, changed);
            draft.sync_picks(&state.app, &current);
            draft.sync_settings(&state.app, &current);
            Task::none()
        }
    }
}

/// Applies the edit `message` to `draft`; a child it adds grants permission requests without
/// asking when `auto_allow`, starts from the backend, model, effort and review `start` and
/// from the branch settings `branch`. Returns whether the children's branch settings changed,
/// or children were added or removed, so the check after it reads again what git failed to
/// read.
fn edit_draft(
    draft: &mut ProposalDraft,
    message: ProposalMessage,
    auto_allow: bool,
    start: impl FnOnce(&RepositoryId) -> StartSettings,
    branch: BranchChoice,
) -> bool {
    match message {
        ProposalMessage::EditPrompt(index, action) => {
            if let (Some(child), Some(editor)) = (
                draft.split.children.get_mut(index),
                draft.prompts.get_mut(index),
            ) {
                editor.perform(action);
                child.prompt = editor.text();
            }
            false
        }
        ProposalMessage::EditTitle(index, title) => {
            if let Some(child) = draft.split.children.get_mut(index) {
                child.title = title;
            }
            false
        }
        ProposalMessage::SetAutoAllow(index, enabled) => {
            if let Some(child) = draft.split.children.get_mut(index) {
                child.auto_allow = enabled;
            }
            false
        }
        ProposalMessage::SetFolder(..)
        | ProposalMessage::SetKind(..)
        | ProposalMessage::SetExisting(..)
        | ProposalMessage::UseExisting(_)
        | ProposalMessage::EditBranch(..)
        | ProposalMessage::SetBase(..)
        | ProposalMessage::SetFetch(..) => edit_branch(draft, message),
        ProposalMessage::Remove(index) => {
            let removed = index < draft.split.children.len();
            if removed {
                draft.split.children.remove(index);
                draft.prompts.remove(index);
                if index < draft.picks.len() {
                    draft.picks.remove(index);
                }
                // The positions after the removed child shifted, so a single open form
                // would now be another child's.
                if matches!(draft.editing, Editing::Row(_)) {
                    draft.editing = Editing::Nothing;
                }
            }
            removed
        }
        ProposalMessage::Add(repository) => {
            let start = start(&repository);
            // The new child has nothing to show in a row yet, so its form opens.
            if draft.editing != Editing::All {
                draft.editing = Editing::Row(draft.split.children.len());
            }
            draft.split.children.push(ChildChoice {
                repository,
                title: String::new(),
                prompt: String::new(),
                auto_allow,
                review: start.review,
                branch,
                backend: start.backend,
                model: start.model,
                effort: start.effort,
                suggested: Suggested::default(),
                picked: Picked::default(),
            });
            draft.prompts.push(text_editor::Content::new());
            true
        }
        ProposalMessage::OpenRow(index) => {
            if index < draft.split.children.len() {
                draft.editing = Editing::Row(index);
            }
            false
        }
        ProposalMessage::CloseRow => {
            if matches!(draft.editing, Editing::Row(_)) {
                draft.editing = Editing::Nothing;
            }
            false
        }
        ProposalMessage::ToggleEditAll => {
            draft.editing = if draft.editing == Editing::All {
                Editing::Nothing
            } else {
                Editing::All
            };
            false
        }
        ProposalMessage::EditNote(note) => {
            draft.split.note = note;
            false
        }
        // A decision is no edit, and a pick of a backend, model, effort or review needs the
        // app; `update` takes each to the app.
        ProposalMessage::Approve
        | ProposalMessage::Reject
        | ProposalMessage::SetBackend(..)
        | ProposalMessage::SetModel(..)
        | ProposalMessage::SetEffort(..)
        | ProposalMessage::SetReview(..) => false,
    }
}

/// Applies the edit `message` of a child's branch settings to `draft`; returns whether they
/// changed, so the core checks the children again. A branch kind the child's folder does not
/// offer changes nothing, nor does `use existing` while the last check offers no branch, nor
/// any message that is no edit of branch settings.
fn edit_branch(draft: &mut ProposalDraft, message: ProposalMessage) -> bool {
    match message {
        ProposalMessage::SetFolder(index, folder) => {
            change_branch(draft, index, |branch| branch.set_folder(folder))
        }
        ProposalMessage::SetKind(index, kind) => {
            let mut changed = false;
            change_branch(draft, index, |branch| changed = branch.set_kind(kind)) && changed
        }
        ProposalMessage::SetExisting(index, name) => {
            change_branch(draft, index, |branch| branch.existing = Some(name))
        }
        ProposalMessage::UseExisting(index) => {
            let offered = draft
                .split
                .check_of(index)
                .and_then(|check| check.use_existing.clone());
            offered
                .is_some_and(|name| change_branch(draft, index, |branch| branch.use_existing(name)))
        }
        ProposalMessage::EditBranch(index, name) => {
            change_branch(draft, index, |branch| branch.branch = name)
        }
        ProposalMessage::SetBase(index, base) => {
            change_branch(draft, index, |branch| branch.base = Some(base))
        }
        ProposalMessage::SetFetch(index, fetch) => {
            change_branch(draft, index, |branch| branch.fetch = fetch)
        }
        _ => false,
    }
}

/// Applies `change` to the branch settings of the child at `index` of `draft`; returns
/// whether there is such a child.
fn change_branch(
    draft: &mut ProposalDraft,
    index: usize,
    change: impl FnOnce(&mut BranchChoice),
) -> bool {
    let child = draft.split.children.get_mut(index);
    let found = child.is_some();
    if let Some(child) = child {
        change(&mut child.branch);
    }
    found
}

/// Settles the draft `key` after the app took a decision on it: `decided` says whether the
/// proposal is decided now, which drops the draft, or why the app refused.
fn decided_by(
    state: &mut State,
    key: &(SessionId, ProposalId),
    decided: Result<bool, AppError>,
) -> Task<Message> {
    if app::report(&mut state.error, decided) == Some(true) {
        state.session.proposals.remove(key);
    }
    // The decision is now in the transcript.
    sync_markdown(state);
    Task::none()
}

/// Approves the newest undecided proposal of the current session with its draft, as its
/// `Approve split` (or `Approve`) button does. Like the button, it does nothing while the draft has no
/// children, while a child is loading or has a problem, while the approval is in flight,
/// and when no proposal is undecided.
pub(crate) fn approve_newest(state: &mut State) -> Task<Message> {
    let newest = state.app.session_view().and_then(|model| {
        model.entries.iter().rev().find_map(|entry| match entry {
            Entry::Proposal {
                id, decision: None, ..
            } => Some(((model.id.clone(), id.clone()), approving(&model, id))),
            _ => None,
        })
    });
    let Some((key, locked)) = newest else {
        return Task::none();
    };
    let approvable = state
        .session
        .proposals
        .get(&key)
        .is_some_and(|draft| draft.split.approvable());
    if locked || !approvable {
        return Task::none();
    }
    let (_, id) = key;
    update(state, id, ProposalMessage::Approve)
}

/// The branch the plain session `model` works on, when it proposes a session in its own
/// `repository`; `None` for an orchestrator, and for any other repository.
fn proposer_branch<'m>(
    model: &'m SessionViewModel<'_>,
    repository: &RepositoryId,
) -> Option<&'m str> {
    model
        .siblings
        .as_ref()
        .filter(|siblings| siblings.repository.as_ref() == Some(repository))
        .and_then(|siblings| siblings.proposer_branch.as_deref())
}

/// The project's repositories the picker offers for a new child, in project order.
fn add_choices(model: &SessionViewModel<'_>) -> Vec<RepositoryChoice> {
    model
        .repositories
        .iter()
        .map(|repository| RepositoryChoice {
            id: repository.id.clone(),
            name: repository.name.clone(),
        })
        .collect()
}

/// The id of the widget `name` on the card of the proposal `id`.
fn widget(id: &ProposalId, name: &str) -> iced::widget::Id {
    iced::widget::Id::from(format!("proposal-{id}-{name}"))
}

/// `message` for the card of the proposal `id`.
fn message(id: &ProposalId, message: ProposalMessage) -> Message {
    Message::Session(SessionMessage::Proposal(id.clone(), message))
}

/// One repository in the picker that adds a child, shown by its name.
#[derive(Debug, Clone, PartialEq)]
struct RepositoryChoice {
    id: RepositoryId,
    name: String,
}

impl fmt::Display for RepositoryChoice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.name)
    }
}

pub(super) mod settings;

#[cfg(test)]
mod tests;
