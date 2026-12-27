//! Plain data the UI renders, built by [`App`](crate::App) so views stay free of logic.
//!
//! A session that asks you, that Partitur's close interrupted or whose turn failed needs
//! attention: it sorts first among its siblings and marks every session above it, so it shows
//! in the tree even below a folded parent.
//!
//! A child session that waits for its orchestrator at a gate or with a question is marked
//! delegated: it does not need the user, so it marks neither itself nor the sessions above it
//! as needing attention, its step does not count as a gate waiting for the user, and it sorts
//! with the running sessions. The permission requests of an orchestrator's children that
//! wait for the user are part of the orchestrator's session view, so the user can answer
//! them there.
//!
//! A session node says whether the session is unread: its agent sent a message or showed
//! something since the user last showed the session.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::archive::Archived;
use crate::backend::{ConfigCategory, ConfigChoice, ConfigOption, PermissionOption};
use crate::git::{CommitInfo, Diff};
use crate::git_card::{Boundary, GitCardView, LiveGit, outside_paths};
use crate::host::{HostView, NotConnected};
use crate::ids::{
    BackendId, BackendInfo, ConfigValueId, PermissionId, ProjectId, ProposalId, RepositoryId,
    ReviewId, SessionId,
};
use crate::instructions::{InstructionChain, InstructionScope};
use crate::machine_path::{Machine, MachinePath};
use crate::orchestrator::orchestrated_repositories;
use crate::peers::SiblingDefaults;
use crate::project::{Project, Repository};
use crate::review::{OpenReview, ReviewDecision, ReviewMode, ReviewScope};
use crate::session::{BranchChoice, BranchMode, Fold, Scope, Session, Status};
use crate::tool_call::ToolRole;
use crate::transcript::{Entry, Transcript};
use crate::workflow;
use crate::workflow::Decider;
use crate::workflow::display::{
    BlockMark, DocRef, GateView, OutlineBlock, OutlineLine, RailView, ReportedDoc,
};

pub use crate::workflow::display::StepCell;

/// Everything the navigation tree shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeModel {
    /// The open projects, in the order they were opened.
    pub projects: Vec<ProjectNode>,
    /// The folders being opened as projects, in the order they were picked, until each is
    /// ready or failed.
    pub opening: Vec<OpeningNode>,
}

/// A folder being opened as a project, while its scan or its settings are on their way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpeningNode {
    /// The folder's name.
    pub name: String,
    /// The folder as it was picked.
    pub folder: MachinePath,
}

/// One open project in the navigation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectNode {
    /// The project's identity.
    pub id: ProjectId,
    /// Display name.
    pub name: String,
    /// The folder the project was opened from.
    pub root: MachinePath,
    /// The names of the agent instruction files in the project root, as
    /// [`Project::instruction_files`] lists them.
    pub instruction_files: Vec<String>,
    /// The host the project is on, `None` for one of this computer.
    pub host: Option<HostView>,
    /// The project's live top-level sessions, those needing you first, then the running ones,
    /// then the rest.
    pub sessions: Vec<SessionNode>,
    /// The project's archived top-level sessions with the sessions below them, the latest
    /// archived first; sessions archived together keep the order of the live list (by need,
    /// then the most recently active, then the newest).
    pub archived: Vec<SessionNode>,
    /// The project's repositories other than the project root itself, as discovered.
    pub repositories: Vec<RepositoryNode>,
    /// How many repositories the project has, counting the project root when it is one: a
    /// project that is itself a single repository counts 1 while
    /// [`repositories`](Self::repositories) is empty.
    pub repository_count: usize,
    /// Whether a removal a delete asked for runs in one of the project's repositories.
    pub cleaning: bool,
    /// Whether the project's sessions are shown below it in the tree.
    pub fold: Fold,
}

/// The transcripts `App` has loaded.
pub(crate) trait LoadedTranscripts {
    /// The transcript of `session`, `None` while it is not loaded.
    fn transcript(&self, session: &SessionId) -> Option<&Transcript>;
}

/// How many background tasks each session's agent runs, as `App` knows it.
pub(crate) trait BackgroundTasks {
    /// The number of background tasks `session`'s agent runs; 0 when none.
    fn background(&self, session: &SessionId) -> usize;
}

/// What `App` knows of its sessions beyond what is stored: the transcripts loaded so far,
/// how many background tasks each session's agent runs, which sessions wait
/// for their orchestrator and which wait for the user only at a review.
#[derive(Clone, Copy)]
pub(crate) struct Live<'a> {
    /// The transcripts loaded so far.
    pub(crate) transcripts: &'a dyn LoadedTranscripts,
    /// The background tasks running.
    pub(crate) background: &'a dyn BackgroundTasks,
    /// The sessions that wait for their orchestrator, not for the user.
    pub(crate) delegated: &'a HashSet<SessionId>,
    /// The sessions that wait for the user only at the review of their commits.
    pub(crate) reviewing: &'a HashSet<SessionId>,
}

impl Live<'_> {
    /// The number of background tasks `session`'s agent runs.
    fn background(&self, session: &SessionId) -> usize {
        self.background.background(session)
    }
}

/// Whether a session at `status` shows its `background` instead of its status: it does while
/// any run and it is [`Idle`](Status::Idle).
pub fn background_shown(status: Status, background: usize) -> bool {
    background > 0 && status == Status::Idle
}

/// Where a session at `own` stands, shown over the work below it: an [`Idle`](Status::Idle)
/// session shows [`Running`](Status::Running) while a session below it is at work
/// (`below_at_work`), since the work is not over while its children still run; any other
/// status shows as it is.
pub fn status_over_work(own: Status, below_at_work: bool) -> Status {
    if own == Status::Idle && below_at_work {
        Status::Running
    } else {
        own
    }
}

/// Whether a session at `status` running `background` is still at work: running, waiting for
/// you, or showing background tasks that run.
pub(crate) fn at_work(status: Status, background: usize) -> bool {
    matches!(status, Status::Running | Status::WaitingForYou)
        || background_shown(status, background)
}

/// One session in the navigation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent fact the tree shows, not a state"
)]
pub struct SessionNode {
    /// The session's identity.
    pub id: SessionId,
    /// Display title.
    pub title: String,
    /// Where the session stands: its own status [over the work](status_over_work) below it, so
    /// an `Idle` session with a session below it at work (showing `Running` or
    /// `WaitingForYou`, or running background tasks) shows `Running`.
    pub status: Status,
    /// How many background tasks the session's agent runs; 0 when none.
    pub background: usize,
    /// Whether this session, or a session below it, is waiting for you, was interrupted or
    /// failed. A
    /// [`delegated`](Self::delegated) session does not wait for you.
    pub attention: bool,
    /// Whether the session waits at a gate or with a question for its orchestrator, which
    /// decides for it, rather than for you; its status is still `WaitingForYou`.
    pub delegated: bool,
    /// The name of the repository the session works in; empty for a session of the whole
    /// project.
    pub scope_label: String,
    /// The id of the backend the session runs on, which may no longer be configured.
    pub backend: String,
    /// Whether the session is an orchestrator, which hands its work to child sessions.
    pub orchestrator: bool,
    /// The latest context usage as `(used, size)` tokens. Known only for a session whose
    /// transcript is loaded (it was created or selected since the start) and whose agent
    /// reported a usage; `None` otherwise.
    pub usage: Option<(u64, u64)>,
    /// The prompt that started the session, empty when none was recorded.
    pub first_prompt: String,
    /// The skill the first prompt starts with, `None` when it names none.
    pub skill: Option<String>,
    /// When the session was last active, in seconds since the Unix epoch.
    pub active_at: u64,
    /// Whether the session's children are shown below it in the tree.
    pub expanded: bool,
    /// Sessions spawned from this one, those needing you first, as the project's sessions are.
    pub children: Vec<SessionNode>,
    /// When the session was archived, `None` while it is live.
    pub archived: Option<Archived>,
    /// Where the session stands in its workflow, `None` for a session that reports none.
    /// The gate of a [`delegated`](Self::delegated) session does not count as waiting.
    pub step: Option<StepCell>,
    /// Whether a review of the session's commits waits for your decision. It is always
    /// yours to decide, so it waits for you even in a child with an orchestrator.
    pub review_waiting: bool,
    /// Whether the review is all the session waits for you for: no gate, question,
    /// proposal or permission request of it waits as well. Its status is still
    /// `WaitingForYou`.
    pub awaits_review: bool,
    /// Whether the session's agent sent a message or showed something since the user last
    /// showed it.
    pub unread: bool,
}

/// What the UI shows of a session's workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowView {
    /// The flow rail.
    pub rail: RailView,
    /// The outline's blocks.
    pub outline: Vec<OutlineBlock>,
    /// The documents the workflow works on.
    pub documents: Vec<DocRef>,
    /// The gate waiting for the user, `None` when none waits.
    pub gate: Option<GateView>,
}

impl WorkflowView {
    /// The view of the workflow `session` follows, `None` for a session that reports none.
    ///
    /// An orchestrator's documents and outline go on with every document its children in
    /// `sessions` reported, oldest child first and archived ones included: each keyed
    /// `{child id}/{key}`, labelled `{child title} · {label}`, its path joined to the
    /// child's folder, and each with an outline block headed by the child's title.
    ///
    /// The row of an orchestrator's own document that a child which is not archived works on
    /// ([`workflow::at_work`]) is current and names the child as its worker: the child's
    /// repository in `project` as the tree names it, or its title when it works in the whole
    /// project, followed by ` · ` and its phase once it reported one. Several children on one
    /// row are joined by `, `, oldest first. A row already done names no worker.
    #[must_use]
    pub fn of(session: &Session, sessions: &[Session], project: &Project) -> Option<Self> {
        let (rail, mut outline, mut documents, gate) = workflow::view(session.workflow.as_ref()?);
        if session.role.is_orchestrator() {
            let mut children: Vec<&Session> = sessions
                .iter()
                .filter(|child| child.role.parent() == Some(&session.id))
                .collect();
            children.sort_by_key(|child| child.created_at);
            for child in children.iter().filter(|child| child.archived.is_none()) {
                mark_worker(&mut documents, child, project);
            }
            for (block, document) in children.into_iter().flat_map(child_documents) {
                outline.push(block);
                documents.push(document);
            }
        }
        Some(Self {
            rail,
            outline,
            documents,
            gate,
        })
    }

    /// The document keyed `key`, `None` when the workflow has none of that key.
    #[must_use]
    pub fn document(&self, key: &str) -> Option<&DocRef> {
        self.documents.iter().find(|document| document.key == key)
    }

    /// The key of the document shown when the user picked none: the current block's
    /// document, or for a block without one the document of the nearest block before it that
    /// has one, else the first document.
    #[must_use]
    pub fn default_document(&self) -> Option<&str> {
        self.outline
            .iter()
            .position(|block| block.current)
            .and_then(|current| {
                self.outline
                    .get(..=current)?
                    .iter()
                    .rev()
                    .find_map(|block| block.doc.as_deref())
            })
            .or_else(|| self.documents.first().map(|document| document.key.as_str()))
    }
}

/// Names `child`, of a session in `project`, as the worker of the row of `documents` it works
/// on, unless that row is done, and marks the row current.
fn mark_worker(documents: &mut [DocRef], child: &Session, project: &Project) {
    let Some(at) = child.workflow.as_ref().and_then(workflow::at_work) else {
        return;
    };
    let row = documents
        .iter_mut()
        .filter(|document| document.key == at.doc)
        .filter_map(|document| document.tasks.as_mut())
        .flat_map(|tasks| tasks.rows.iter_mut())
        .find(|row| row.n == at.row && !row.done);
    let Some(row) = row else {
        return;
    };
    let mut who = scope_label(project, &child.scope);
    if who.is_empty() {
        who.clone_from(&child.title);
    }
    if let Some(phase) = at.phase {
        who = format!("{who} · {phase}");
    }
    row.worker = Some(match row.worker.take() {
        Some(before) => format!("{before}, {who}"),
        None => who,
    });
    row.current = true;
}

/// The documents `child` reported, each with the outline block that opens it on its
/// orchestrator's Spec tab.
fn child_documents(child: &Session) -> Vec<(OutlineBlock, DocRef)> {
    let Some(status) = child.workflow.as_ref() else {
        return Vec::new();
    };
    let (_, _, documents, _) = workflow::view(status);
    documents
        .into_iter()
        .filter_map(|document| {
            let reported = document.reported?;
            let key = format!("{}/{}", child.id, document.key);
            let block = OutlineBlock {
                label: child.title.clone(),
                mark: BlockMark::None,
                lines: vec![OutlineLine::Note(document.label.clone())],
                doc: Some(key.clone()),
                current: false,
            };
            let document = DocRef {
                key,
                label: format!("{} · {}", child.title, document.label),
                reported: Some(ReportedDoc {
                    path: child.cwd.join(reported.path).as_path().to_path_buf(),
                    ..reported
                }),
                tasks: document.tasks,
            };
            Some((block, document))
        })
        .collect()
}

/// One repository in the navigation tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryNode {
    /// The repository's identity within its project.
    pub id: RepositoryId,
    /// Display name.
    pub name: String,
    /// The names of the agent instruction files in the repository, as
    /// [`Repository::instruction_files`] lists them.
    pub instruction_files: Vec<String>,
}

/// Everything the session view shows for the selected session.
///
/// The entries are borrowed from the session's transcript, so building the view copies none
/// of them; [`revision`](Self::revision) tells the view when they changed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent fact the session view shows, not a state"
)]
pub struct SessionViewModel<'a> {
    /// The session's identity.
    pub id: SessionId,
    /// The project's name, the parent session's title when there is one, and the title.
    pub breadcrumb: Vec<String>,
    /// Where the session stands.
    pub status: Status,
    /// How many background tasks the session's agent runs; 0 when none.
    pub background: usize,
    /// Whether a session below this one is waiting for you; this session's own status is in
    /// [`status`](Self::status).
    pub attention: bool,
    /// Whether the session waits at a gate or with a question for its orchestrator rather
    /// than for you, as [`SessionNode::delegated`] says.
    pub delegated: bool,
    /// Whether the session waits for you only at the review of its commits, as
    /// [`SessionNode::awaits_review`] says.
    pub awaits_review: bool,
    /// Whether the session is an orchestrator, which can propose children.
    pub orchestrator: bool,
    /// The sessions spawned from this one, newest first, each with its context usage when
    /// its transcript is loaded and its agent reported one.
    pub children: Vec<SessionNode>,
    /// The project's repositories other than the project root itself, in project order, for
    /// adding a child session on the card; for an orchestrator, the repositories it works on,
    /// which are the root repository when it is the project's only one.
    pub repositories: Vec<RepositoryNode>,
    /// The transcript entries, oldest first.
    pub entries: &'a [Entry],
    /// Changes whenever the entries change.
    pub revision: u64,
    /// The latest context usage as `(used, size)` tokens, if the agent reported any.
    pub usage: Option<(u64, u64)>,
    /// The model picker, when the backend offers one.
    pub model: Option<ChoiceView>,
    /// The reasoning effort picker, when the backend offers one.
    pub effort: Option<ChoiceView>,
    /// Whether permission requests are granted without asking.
    pub auto_allow: bool,
    /// Whether the session can be resumed without a typed prompt: Partitur's close
    /// interrupted it and nothing of it waits for the user's answer.
    pub resumable: bool,
    /// When the session's commits are shown for review; an orchestrator's mode is the
    /// default of its children.
    pub review: ReviewMode,
    /// The configured backends the session can be switched to, sorted by id (the order the
    /// app was loaded with).
    pub backends: Vec<BackendInfo>,
    /// The backend the session runs on, which may be one no longer in
    /// [`backends`](Self::backends).
    pub backend: BackendId,
    /// The folder the agent runs in, which the paths of its tool calls are shown relative
    /// to.
    pub cwd: MachinePath,
    /// When the session was archived, `None` while it is live. An archived session is shown
    /// read-only.
    pub archived: Option<Archived>,
    /// For an orchestrator, the branch settings its children start from; `None` for any
    /// other session.
    pub child_defaults: Option<BranchChoice>,
    /// For a session that is neither an orchestrator nor a child, the branch settings the
    /// siblings it proposes start from; `None` for any other session.
    pub siblings: Option<SiblingDefaults>,
    /// For an orchestrator, the approval of one of its proposals that is in flight or failed
    /// last; `None` when there is none.
    pub approval: Option<ApprovalView>,
    /// The session's workflow, `None` for a session that reports none.
    pub workflow: Option<WorkflowView>,
    /// The permission requests of the session's children that wait for the user, oldest
    /// first, as [`App::child_permissions`](crate::App::child_permissions) lists them.
    pub child_permissions: Vec<ChildPermission>,
    /// The session's permission requests whose paths are still being resolved; until they
    /// are decided, their options that allow cannot be chosen.
    pub resolving_permissions: Vec<PermissionId>,
    /// The session's permission requests whose command a checker still judges; until the
    /// verdict, their options that allow cannot be chosen.
    pub checking_commands: Vec<PermissionId>,
    /// The folder holding the attachments sent in this session, `None` when the store cannot
    /// name it.
    pub attachment_dir: Option<PathBuf>,
    /// The host the session is on, while it is not connected; `None` for a session of this
    /// computer and of a host that is there. Nothing can be sent to the session's agent
    /// meanwhile, and it has no agent.
    pub away: Option<HostView>,
    /// Whether the session's history is still loading in the background; it has no entries
    /// until it arrives.
    pub loading: bool,
    /// Whether the latest load of the session's history failed; it has no entries then, and
    /// selecting the session again loads it again.
    pub load_failed: bool,
}

/// What the view of a session shows that the app knows beyond its record and its transcript,
/// each as the field of [`SessionViewModel`] of the same name says.
pub(crate) struct SessionViewParts {
    /// Whether the session's history is still loading.
    pub(crate) loading: bool,
    /// Whether the latest load of the session's history failed.
    pub(crate) load_failed: bool,
    /// The approval of one of its proposals in flight or failed last.
    pub(crate) approval: Option<ApprovalView>,
    /// The permission requests of its children that wait for the user.
    pub(crate) child_permissions: Vec<ChildPermission>,
    /// Its permission requests whose paths are still being resolved.
    pub(crate) resolving_permissions: Vec<PermissionId>,
    /// Its permission requests whose command a checker still judges.
    pub(crate) checking_commands: Vec<PermissionId>,
    /// Whether it can be resumed without a typed prompt.
    pub(crate) resumable: bool,
    /// The folder holding its attachments, `None` when the store cannot name it.
    pub(crate) attachment_dir: Option<PathBuf>,
    /// The host it is on, while it is not connected.
    pub(crate) away: Option<HostView>,
}

/// A permission request of a child session that waits for the user, shown in its
/// orchestrator's session and answered there for the child.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChildPermission {
    /// The child that asks.
    pub child: SessionId,
    /// The display name of the repository the child works in.
    pub repository: String,
    /// The request.
    pub permission: PermissionId,
    /// The request's title, as the child's own card shows it.
    pub title: String,
    /// The choices the request offers.
    pub options: Vec<PermissionOption>,
}

/// One configuration picker: the value in effect and the values to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceView {
    /// The value in effect.
    pub current: ConfigValueId,
    /// The current value's label, or its id when the choices do not name it.
    pub current_name: String,
    /// The values the user can pick from.
    pub choices: Vec<ConfigChoice>,
}

/// Everything the new-session sheet shows about the session being prepared.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent fact the sheet shows, not a state"
)]
pub struct DraftView {
    /// The name of the project the session is prepared in.
    pub project: String,
    /// The repository's name for a repository session, `None` for a project session.
    pub repository: Option<String>,
    /// How many repositories the project has, the root included when it is one.
    pub repositories: usize,
    /// What the session will work on.
    pub scope: Scope,
    /// The scopes to pick from: the project first, labelled `orchestrator · all N repos` when
    /// the session would be an orchestrator and with the project's name otherwise, then each
    /// repository below the root by name, then, in a project with a single repository,
    /// `orchestrator · for this repository`, or, in a project whose project session is an
    /// orchestrator, the plain project session `session · for the whole project`.
    pub scopes: Vec<ScopeChoice>,
    /// Whether the session will be an orchestrator.
    pub orchestrator: bool,
    /// The backend the warm session runs on.
    pub backend: BackendId,
    /// The configured backends to pick from, sorted by id (the order the app was loaded
    /// with).
    pub backends: Vec<BackendInfo>,
    /// The model picker.
    pub model: DraftChoice,
    /// The reasoning effort picker.
    pub effort: DraftChoice,
    /// Whether the session will grant permission requests without asking.
    pub auto_allow: bool,
    /// When the session's commits are shown for review: `None` while review is not offered,
    /// whatever was chosen.
    pub review: ReviewMode,
    /// Whether the session can be reviewed: false when its folder is no git repository,
    /// where the session is created with no review.
    pub review_offered: bool,
    /// The folder the session shares with other sessions, when it works in the main checkout
    /// as it is or in a worktree that exists already, so their commits and edits count too.
    pub review_shares: Option<MachinePath>,
    /// How far the warm session has started.
    pub warmup: Warmup,
    /// The branch and worktree box.
    pub branch: BranchView,
    /// Whether the git work of Create is in flight.
    pub creating: bool,
    /// Why the last Create failed; cleared by the next change to the draft or Create.
    pub failure: Option<String>,
}

impl DraftView {
    /// Whether Create can be pressed: no create is in flight, the warm session did not fail
    /// and nothing in the branch box blocks it.
    pub fn can_create(&self) -> bool {
        !self.creating && !matches!(self.warmup, Warmup::Failed(_)) && self.branch.blocker.is_none()
    }
}

/// A scope the new-session sheet offers, with the label its picker shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeChoice {
    /// What the session would work on.
    pub scope: Scope,
    /// Whether picking this creates an orchestrator.
    pub orchestrator: bool,
    /// The label: a repository's name, followed by ` · AGENTS.md` and ` · CLAUDE.md` for the
    /// instruction files it has, or the project's or an orchestrator's label.
    pub label: String,
}

impl fmt::Display for ScopeChoice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.label)
    }
}

/// One local branch the branch box offers to work on, with where it is checked out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingOption {
    /// The branch.
    pub name: String,
    /// The worktree it is checked out in, never the main checkout nor a prunable one; `None`
    /// when it has none.
    pub worktree: Option<MachinePath>,
    /// Whether the main checkout has it checked out.
    pub main: bool,
    /// Whether its only worktree is prunable, its folder gone.
    pub gone: bool,
}

/// The branch and worktree box of the new-session sheet.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BranchView {
    /// The modes offered, in the order Worktree, New branch, Checked-out, Existing branch,
    /// Existing worktree.
    pub modes: Vec<BranchMode>,
    /// The mode picked.
    pub mode: BranchMode,
    /// The new branch's name, as typed.
    pub branch: String,
    /// Whether git has not answered about the repositories yet.
    pub loading: bool,
    /// The branches the new branch can start from, sorted; empty while loading.
    pub bases: Vec<String>,
    /// The branch it starts from; `None` on an orchestrator sheet whose repositories have no
    /// branch in common ("per child"), or while loading.
    pub base: Option<String>,
    /// Whether the base is fetched first, as it applies: wanted and possible, or while
    /// loading, wanted.
    pub fetch: bool,
    /// The remote fetched before starting from the base; `None` when the base has no remote
    /// counterpart, or while loading.
    pub fetch_remote: Option<String>,
    /// The branch the repository has checked out now; `None` when it is detached, for no
    /// single repository, or while loading.
    pub checked_out: Option<String>,
    /// The worktree the session runs in, for a repository session: in Worktree mode where the
    /// new branch's worktree goes, once it has a name; in Existing worktree mode the worktree
    /// git lists for the picked branch, else where a new one goes for it.
    pub worktree: Option<MachinePath>,
    /// The existing branch picked, `None` when none was.
    pub existing: Option<String>,
    /// The local branches of a repository session's repository to work on: those checked out
    /// in a worktree first, then the rest, each group sorted by name; empty while loading and
    /// for an orchestrator or a plain folder.
    pub existing_options: Vec<ExistingOption>,
    /// The new branch's name, trimmed, when it names a local branch that exists already and
    /// that is the blocker shown, so the box can offer to work on that one instead; `None`
    /// otherwise, also while an earlier blocker is shown.
    pub use_existing: Option<String>,
    /// A line explaining the offered modes or what the mode does, naming the other sessions
    /// that work in the same folder when nothing is changed there.
    pub note: Option<String>,
    /// Why Create cannot be pressed, `None` when it can.
    pub blocker: Option<String>,
}

/// How one child of a proposed split would start in its own repository, as the approval card
/// shows its branch settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChildCheck {
    /// Whether git has not answered about the child's repository yet; every child but a
    /// Checked-out one waits for it.
    pub loading: bool,
    /// The local branches of the child's repository, sorted; empty while loading and for a
    /// Checked-out child.
    pub bases: Vec<String>,
    /// The branch the child's new branch starts from: the one chosen when its repository has
    /// it, else the branch checked out there; `None` while loading and for a Checked-out child.
    pub base: Option<String>,
    /// Whether the base is fetched first: wanted, and the base has a remote counterpart.
    pub fetch: bool,
    /// The remote fetched before starting from the base; `None` when the base has no remote
    /// counterpart.
    pub fetch_remote: Option<String>,
    /// The worktree the child runs in, as [`BranchView::worktree`] has it: in Worktree mode
    /// where the new branch's worktree goes, once it has a name; in Existing worktree mode the
    /// worktree git lists for the picked branch, else where a new one goes for it.
    pub worktree: Option<MachinePath>,
    /// The local branches of the child's repository to work on, as
    /// [`BranchView::existing_options`] lists them; empty while loading and for a Checked-out
    /// child.
    pub existing_options: Vec<ExistingOption>,
    /// The new branch's name, trimmed, when it names a local branch that exists already and
    /// that is the problem shown, so the card can offer to work on that one instead; `None`
    /// otherwise, also while an earlier problem is shown.
    pub use_existing: Option<String>,
    /// What a Checked-out child or an existing branch picked does, as [`BranchView::note`]
    /// says it; when nothing is changed, it names the other children of the split and the
    /// sessions that work in the same folder, the children first. `None` for a new branch.
    pub note: Option<String>,
    /// Why the split cannot be approved with this child, `None` when it can.
    pub problem: Option<String>,
}

/// Where the approval of an orchestrator's proposed split stands, while it is in flight or
/// after it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalView {
    /// The proposal being approved.
    pub proposal: ProposalId,
    /// Whether the git work of the approval is in flight; the card is locked meanwhile.
    pub pending: bool,
    /// Why the last approval failed; the proposal stays undecided then.
    pub error: Option<String>,
}

/// One picker of the new-session sheet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftChoice {
    /// The agent has not reported its options, or failed to start: the value wanted so far,
    /// if any.
    Waiting(Option<ConfigValueId>),
    /// The agent offers this option; the picker's current value is the selection.
    Offered(ChoiceView),
    /// The agent does not offer this option.
    NotOffered,
}

/// How far the warm session of the new-session sheet has started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Warmup {
    /// The agent is starting.
    Loading,
    /// The agent is running and has reported its options.
    Ready,
    /// The agent could not start, for this reason.
    Failed(String),
}

/// Everything the env view shows about the selected session's environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvViewModel {
    /// The same breadcrumb as the session view.
    pub breadcrumb: Vec<String>,
    /// The instruction files that apply to the session as the latest read found them: the
    /// readable ones in injection order, then the skipped ones. Empty until the first read
    /// arrives.
    pub instruction_files: Vec<InstructionFileView>,
    /// Whether the session's instruction files have been read once, so an empty
    /// [`instruction_files`](Self::instruction_files) means that none applies.
    pub instructions_read: bool,
    /// The id of the backend the session runs on.
    pub backend: String,
    /// The command that starts the backend's adapter, `None` when the backend is no longer
    /// configured.
    pub command: Option<String>,
    /// The current model's label, when the backend offers a model option.
    pub model: Option<String>,
    /// The current reasoning effort's label, when the backend offers an effort option.
    pub effort: Option<String>,
    /// The settings an approved proposal keeps pending until the session's turn ends, as one
    /// line: `pending: <backend> · <model> · <effort> · review <mode> · applies when its turn
    /// ends`, with `agent default` for a model or effort left to the agent and the mode as the
    /// tools spell it; `None` without pending settings.
    pub pending: Option<String>,
    /// The folder the agent runs in.
    pub cwd: MachinePath,
    /// The latest context usage as `(used, size)` tokens, if the agent reported any.
    pub usage: Option<(u64, u64)>,
    /// The first prompt the session's orchestrator sent it: the brief it was started with.
    /// `None` for a session no orchestrator prompted.
    pub orchestrator_brief: Option<String>,
    /// When the session was archived, `None` while it is live.
    pub archived: Option<Archived>,
    /// The session's workflow, `None` for a session that reports none.
    pub workflow: Option<WorkflowView>,
    /// Where the session works in git, `None` for a session that does not run in a
    /// repository.
    pub git: Option<GitCardView>,
}

/// What the confirmation of archiving or deleting a session tells about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    /// The session to archive or delete, a top-level one.
    pub id: SessionId,
    /// Its title.
    pub title: String,
    /// The name of its project.
    pub project: String,
    /// Whether it is an orchestrator.
    pub orchestrator: bool,
    /// How many sessions below it go with it.
    pub children: usize,
    /// Where it stands, as the tree shows it: an `Idle` session with a session below it
    /// that is at work shows `Running`.
    pub status: Status,
    /// How many background tasks its agent runs; 0 when none.
    pub background: usize,
    /// Whether it stops work: the session, or a session below it, is running or waiting, or
    /// its background tasks still run.
    pub stops: bool,
    /// What deleting can also remove from git: one line per session of the family that made
    /// a worktree or a branch, in family order, each loading until git answers. Empty for
    /// archiving.
    pub cleanup: Vec<CleanupView>,
}

impl SessionSummary {
    /// The summary with `cleanup` as what deleting can also remove from git.
    pub(crate) fn with_cleanup(self, cleanup: Vec<CleanupView>) -> Self {
        Self { cleanup, ..self }
    }
}

/// One line of the delete sheet: what deleting can also remove for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupView {
    /// The session the line is about.
    pub session: SessionId,
    /// Its title.
    pub title: String,
    /// The name of its repository.
    pub repository: String,
    /// Whether git has not answered yet; nothing is offered meanwhile.
    pub loading: bool,
    /// Why git cannot be asked, while the session's host is not connected: nothing can be
    /// checked then, and what is offered is what git said before.
    pub unavailable: Option<NotConnected>,
    /// Whether the repository has a changing request in flight; nothing can be checked
    /// meanwhile.
    pub busy: bool,
    /// The session's worktree, while git still lists it.
    pub worktree: Option<WorktreeCleanup>,
    /// The session's branch, while it still exists.
    pub branch: Option<BranchCleanup>,
}

/// A worktree the delete sheet offers to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeCleanup {
    /// Where it is, as git lists it.
    pub path: MachinePath,
    /// How many uncommitted or untracked entries it has, `None` when git could not tell.
    pub changes: Option<usize>,
    /// The titles of the sessions outside the deleted family, of any project, archived ones and
    /// those of closed projects included, that work in it or in a folder below it, in the order
    /// they were added: it cannot be removed while there is one.
    pub used_by: Vec<String>,
}

/// A branch the delete sheet offers to delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchCleanup {
    /// The branch name.
    pub name: String,
    /// Whether it is merged into the base the session started from; a failed check counts
    /// as not merged.
    pub merged: bool,
    /// The worktree, other than the session's own, that has it checked out: it cannot be
    /// deleted then.
    pub checked_out: Option<MachinePath>,
    /// Whether the session's own worktree has it checked out: it can be deleted only
    /// together with that worktree.
    pub in_own_worktree: bool,
    /// Whether a worktree whose folder is gone, one git considers prunable, still has it
    /// checked out: git refuses to delete it until `git worktree prune` ran.
    pub prunable: bool,
    /// The titles of the sessions outside the deleted family, of any project, archived ones and
    /// those of closed projects included, that work on it in a repository at the same path, in
    /// the order they were added: it cannot be deleted while there is one.
    pub used_by: Vec<String>,
}

/// One instruction file in the env view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstructionFileView {
    /// The file's location.
    pub path: MachinePath,
    /// Where the file applies.
    pub scope: InstructionScope,
    /// Whether the file was sent to the agent with the session's first prompt.
    pub injected: bool,
    /// Why the file cannot be used, `None` when it was read.
    pub skipped_reason: Option<String>,
}

impl TreeModel {
    /// Builds the tree: the open ones of `projects` in order, each with its sessions newest
    /// first (children nested under their parent) and its repositories other than the
    /// project root itself. A session's context usage comes from its transcript in
    /// `live`, which holds only the transcripts loaded so far.
    pub(crate) fn build(projects: &[Project], sessions: &[Session], live: Live<'_>) -> Self {
        Self {
            projects: projects
                .iter()
                .filter(|project| !project.closed)
                .map(|project| project_node(project, sessions, live))
                .collect(),
            opening: Vec::new(),
        }
    }

    /// The tree with what the app knows beyond the sessions: each project
    /// [`cleaning`](ProjectNode::cleaning) as `cleaning` answers for it, its
    /// [`host`](ProjectNode::host) as `host` tells for its machine, and `opening`, the folders
    /// being opened.
    pub(crate) fn with(
        mut self,
        cleaning: impl Fn(&ProjectId) -> bool,
        host: impl Fn(&Machine) -> Option<HostView>,
        opening: Vec<OpeningNode>,
    ) -> Self {
        for project in &mut self.projects {
            project.cleaning = cleaning(&project.id);
            project.host = host(project.root.machine());
        }
        self.opening = opening;
        self
    }

    /// The live or archived session `session`, at any depth.
    pub fn find_node(&self, session: &SessionId) -> Option<&SessionNode> {
        fn among<'a>(sessions: &'a [SessionNode], session: &SessionId) -> Option<&'a SessionNode> {
            sessions.iter().find_map(|node| {
                if &node.id == session {
                    Some(node)
                } else {
                    among(&node.children, session)
                }
            })
        }
        self.projects.iter().find_map(|project| {
            among(&project.sessions, session).or_else(|| among(&project.archived, session))
        })
    }

    /// Where `session` sits in the tree: its project, whether it is among the archived
    /// sessions, and the sessions it was spawned from, outermost first; `None` when it is gone.
    pub fn ancestors(&self, session: &SessionId) -> Option<Ancestry<'_>> {
        self.projects.iter().find_map(|project| {
            let mut above = Vec::new();
            if sessions_above(&project.sessions, session, &mut above) {
                return Some(Ancestry {
                    project,
                    archived: false,
                    above,
                });
            }
            sessions_above(&project.archived, session, &mut above).then_some(Ancestry {
                project,
                archived: true,
                above,
            })
        })
    }

    /// The project that holds `session`, live or archived, at any depth.
    pub fn project_of(&self, session: &SessionId) -> Option<&ProjectId> {
        self.projects
            .iter()
            .find(|project| self.project_sessions(&project.id).contains(session))
            .map(|project| &project.id)
    }

    /// The top-level session `session`, live or archived, or `None` when it is a child or
    /// gone.
    pub fn top_level(&self, session: &SessionId) -> Option<&SessionId> {
        self.top_level_node(session).map(|top| &top.id)
    }

    /// The top-level session `session` and every session below it, shown or not, in the
    /// tree's order; empty when `session` is a child or gone.
    pub fn family(&self, session: &SessionId) -> Vec<SessionId> {
        let mut ids = Vec::new();
        if let Some(node) = self.top_level_node(session) {
            collect_sessions(std::slice::from_ref(node), Shown::All, &mut ids);
        }
        ids
    }

    /// The node of the top-level session `session`, live or archived.
    fn top_level_node(&self, session: &SessionId) -> Option<&SessionNode> {
        self.projects
            .iter()
            .flat_map(|project| project.sessions.iter().chain(&project.archived))
            .find(|top| &top.id == session)
    }

    /// The sessions of `project`, spawned and archived ones included.
    pub fn project_sessions(&self, project: &ProjectId) -> Vec<SessionId> {
        let mut ids = Vec::new();
        if let Some(project) = self.projects.iter().find(|open| &open.id == project) {
            collect_sessions(&project.sessions, Shown::All, &mut ids);
            collect_sessions(&project.archived, Shown::All, &mut ids);
        }
        ids
    }

    /// The sessions whose rows the tree shows, top to bottom: of every project that is not
    /// folded, its live sessions and, while `archived_open` holds it, its archived ones, each
    /// unless a folded session above it hides it.
    pub fn visible_sessions(&self, archived_open: &HashSet<ProjectId>) -> Vec<SessionId> {
        let mut ids = Vec::new();
        for project in &self.projects {
            if project.fold == Fold::Folded {
                continue;
            }
            collect_sessions(&project.sessions, Shown::Expanded, &mut ids);
            if archived_open.contains(&project.id) {
                collect_sessions(&project.archived, Shown::Expanded, &mut ids);
            }
        }
        ids
    }

    /// How many live sessions of every project, at any depth, show `status`, leaving out
    /// those that wait for their orchestrator: they do not wait for the user.
    pub fn sessions_showing(&self, status: Status) -> usize {
        self.projects
            .iter()
            .map(|project| sessions_showing(&project.sessions, status))
            .sum()
    }

    /// How many live sessions of every project, at any depth, wait for the user at a gate.
    pub fn gates_waiting(&self) -> usize {
        self.projects
            .iter()
            .map(|project| gates_waiting(&project.sessions))
            .sum()
    }

    /// How many live sessions of every project, at any depth, wait for the user only at a
    /// review; none of them is among the [gates waiting](Self::gates_waiting).
    pub fn reviews_waiting(&self) -> usize {
        self.projects
            .iter()
            .map(|project| reviews_waiting(&project.sessions))
            .sum()
    }
}

/// Where a session sits in the tree, as [`TreeModel::ancestors`] finds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ancestry<'a> {
    /// The project that holds the session.
    pub project: &'a ProjectNode,
    /// Whether the session is among the project's archived sessions.
    pub archived: bool,
    /// The sessions the session was spawned from, outermost first.
    pub above: Vec<&'a SessionNode>,
}

/// Looks for `target` among `sessions` and the sessions below them. When it is found,
/// `above` holds the sessions it was spawned from, outermost first, and the result is
/// `true`; else `above` is left as it was.
fn sessions_above<'a>(
    sessions: &'a [SessionNode],
    target: &SessionId,
    above: &mut Vec<&'a SessionNode>,
) -> bool {
    for session in sessions {
        if &session.id == target {
            return true;
        }
        above.push(session);
        if sessions_above(&session.children, target, above) {
            return true;
        }
        above.pop();
    }
    false
}

/// Which children [`collect_sessions`] takes: those of expanded sessions only, or all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    /// The children the tree shows: those of sessions that are expanded.
    Expanded,
    /// Every child, shown or not.
    All,
}

/// Appends `sessions` to `ids` in the tree's order, each followed by the sessions spawned
/// from it when `shown` takes them.
fn collect_sessions(sessions: &[SessionNode], shown: Shown, ids: &mut Vec<SessionId>) {
    for session in sessions {
        ids.push(session.id.clone());
        if shown == Shown::All || session.expanded {
            collect_sessions(&session.children, shown, ids);
        }
    }
}

/// How many of `sessions` and the sessions below them show `status`, leaving out those that
/// wait for their orchestrator.
fn sessions_showing(sessions: &[SessionNode], status: Status) -> usize {
    sessions
        .iter()
        .map(|session| {
            usize::from(session.status == status && !session.delegated)
                + sessions_showing(&session.children, status)
        })
        .sum()
}

/// How many of `sessions` and the sessions below them wait for the user at a gate.
fn gates_waiting(sessions: &[SessionNode]) -> usize {
    sessions
        .iter()
        .map(|session| {
            usize::from(
                session.status == Status::WaitingForYou
                    && session.step.as_ref().is_some_and(|step| step.gate_waiting),
            ) + gates_waiting(&session.children)
        })
        .sum()
}

/// How many of `sessions` and the sessions below them wait for the user only at a review.
fn reviews_waiting(sessions: &[SessionNode]) -> usize {
    sessions
        .iter()
        .map(|session| {
            usize::from(session.status == Status::WaitingForYou && session.awaits_review)
                + reviews_waiting(&session.children)
        })
        .sum()
}

impl<'a> SessionViewModel<'a> {
    /// Whether a turn is in progress, running or waiting for a permission answer, so the
    /// view offers Stop instead of Send and takes no prompt.
    ///
    /// A session that waits for you only for the decision on an approval card is not in a
    /// turn: its transcript has no unanswered permission request, so it takes a prompt.
    pub fn running(&self) -> bool {
        self.status == Status::Running
            || (self.status == Status::WaitingForYou && self.awaiting_permission())
    }

    /// Whether a permission request in the transcript waits for an answer.
    fn awaiting_permission(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry, Entry::Permission { answer: None, .. }))
    }

    /// Builds the view of `session`, which belongs to `project`, from its transcript, the
    /// config options its backend reported and the configured `backends`. It and the sessions
    /// spawned from it take their running background tasks from `live`, and the spawned ones their
    /// context usage from its transcripts, which are only the ones loaded so far.
    pub(crate) fn build(
        project: &Project,
        sessions: &[Session],
        live: Live<'_>,
        session: &Session,
        transcript: &'a Transcript,
        config: &[ConfigOption],
        backends: &[BackendInfo],
    ) -> Self {
        let children = session_nodes(project, sessions, live, Some(&session.id));
        Self {
            id: session.id.clone(),
            breadcrumb: breadcrumb(project, sessions, session),
            status: session.status,
            background: live.background(&session.id),
            attention: children.iter().any(|child| child.attention),
            delegated: live.delegated.contains(&session.id),
            awaits_review: live.reviewing.contains(&session.id),
            orchestrator: session.role.is_orchestrator(),
            children,
            repositories: if session.role.is_orchestrator() {
                orchestrated_repositories(project)
                    .into_iter()
                    .map(repository_node)
                    .collect()
            } else {
                project
                    .repositories
                    .iter()
                    .filter(|repository| !repository.is_root)
                    .map(repository_node)
                    .collect()
            },
            entries: transcript.entries(),
            revision: transcript.revision(),
            usage: transcript.usage(),
            model: choice_view(config, &ConfigCategory::Model),
            effort: choice_view(config, &ConfigCategory::Effort),
            auto_allow: session.auto_allow,
            resumable: false,
            review: session.review,
            backends: backends.to_vec(),
            backend: session.backend.clone(),
            cwd: session.cwd.clone(),
            archived: session.archived,
            child_defaults: session.child_defaults.clone(),
            siblings: sibling_defaults(project, session),
            approval: None,
            workflow: WorkflowView::of(session, sessions, project),
            child_permissions: Vec::new(),
            resolving_permissions: Vec::new(),
            checking_commands: Vec::new(),
            attachment_dir: None,
            away: None,
            loading: false,
            load_failed: false,
        }
    }

    /// The view with `parts`, what the app knows of the session beyond its record and its
    /// transcript.
    pub(crate) fn with(self, parts: SessionViewParts) -> Self {
        let SessionViewParts {
            loading,
            load_failed,
            approval,
            child_permissions,
            resolving_permissions,
            checking_commands,
            resumable,
            attachment_dir,
            away,
        } = parts;
        Self {
            resumable,
            approval,
            child_permissions,
            resolving_permissions,
            checking_commands,
            attachment_dir,
            away,
            loading,
            load_failed,
            ..self
        }
    }
}

impl EnvViewModel {
    /// Builds the env view of `session`, which belongs to `project`, from the instruction
    /// chain the latest read found, `None` before the first read, its transcript, the config
    /// options its backend reported and the configured `backends`.
    pub(crate) fn build(
        project: &Project,
        sessions: &[Session],
        session: &Session,
        chain: Option<InstructionChain>,
        transcript: &Transcript,
        config: &[ConfigOption],
        backends: &[BackendInfo],
    ) -> Self {
        let instructions_read = chain.is_some();
        let chain = chain.unwrap_or_default();
        let read = chain.files.into_iter().map(|file| InstructionFileView {
            path: file.path,
            scope: file.scope,
            injected: session.instructions_injected,
            skipped_reason: None,
        });
        let skipped = chain.skipped.into_iter().map(|file| InstructionFileView {
            path: file.path,
            scope: file.scope,
            injected: false,
            skipped_reason: Some(file.reason),
        });
        Self {
            breadcrumb: breadcrumb(project, sessions, session),
            instruction_files: read.chain(skipped).collect(),
            instructions_read,
            backend: session.backend.to_string(),
            command: backends
                .iter()
                .find(|info| info.id == session.backend)
                .map(|info| info.command.clone()),
            model: choice_view(config, &ConfigCategory::Model).map(|view| view.current_name),
            effort: choice_view(config, &ConfigCategory::Effort).map(|view| view.current_name),
            pending: session
                .pending_settings
                .as_ref()
                .map(|pending| format!("pending: {} · applies when its turn ends", pending.line())),
            cwd: session.cwd.clone(),
            usage: transcript.usage(),
            orchestrator_brief: transcript.entries().iter().find_map(|entry| match entry {
                Entry::OrchestratorPrompt(brief) => Some(brief.clone()),
                _ => None,
            }),
            archived: session.archived,
            workflow: WorkflowView::of(session, sessions, project),
            git: git_card(project, session),
        }
    }

    /// The view with its Git card, when it has one, filled in: `live`, the latest reading of
    /// git, and the paths the tool calls of `transcript` touched outside the session's
    /// boundary, which `boundary` gives. A view without a Git card asks for no boundary.
    pub(crate) fn with_git(
        mut self,
        transcript: &Transcript,
        live: LiveGit,
        boundary: impl FnOnce() -> Boundary,
    ) -> Self {
        if let Some(card) = self.git.as_mut() {
            card.live = live;
            card.outside = outside_paths(transcript, &boundary());
        }
        self
    }
}

/// The Git card of `session`, which belongs to `project`, when it runs in a repository (a
/// project session does when the project folder is one): its saved workspace and the branch
/// drift is measured against. Nothing was read from git yet, and no touched file is counted
/// outside the folder; [`EnvViewModel::with_git`] fills both in.
fn git_card(project: &Project, session: &Session) -> Option<GitCardView> {
    let repository = project.repository_of(&session.scope)?;
    let (expected, expected_seen) = match session.workspace.branch() {
        Some(branch) => (Some(branch.to_owned()), false),
        None => (session.seen_branch.clone(), true),
    };
    Some(GitCardView {
        repository: repository.name.clone(),
        workspace: session.workspace.clone(),
        expected,
        expected_seen,
        live: LiveGit::NotChecked,
        outside: Vec::new(),
    })
}

/// The project's name, the parent session's title when the parent is known, and the title.
fn breadcrumb(project: &Project, sessions: &[Session], session: &Session) -> Vec<String> {
    let parent = session
        .role
        .parent()
        .and_then(|parent| sessions.iter().find(|candidate| &candidate.id == parent));
    std::iter::once(project.name.clone())
        .chain(parent.map(|parent| parent.title.clone()))
        .chain(std::iter::once(session.title.clone()))
        .collect()
}

/// The picker for the first option of `category`, if the backend offers one.
fn choice_view(config: &[ConfigOption], category: &ConfigCategory) -> Option<ChoiceView> {
    let option = config.iter().find(|option| &option.category == category)?;
    Some(option_view(option, option.current.clone()))
}

/// The picker for `option` with `current` as the value in effect.
pub(crate) fn option_view(option: &ConfigOption, current: ConfigValueId) -> ChoiceView {
    let current_name = option
        .choices
        .iter()
        .find(|choice| choice.id == current)
        .map_or_else(|| current.to_string(), |choice| choice.name.clone());
    ChoiceView {
        current,
        current_name,
        choices: option.choices.clone(),
    }
}

fn project_node(project: &Project, sessions: &[Session], live: Live<'_>) -> ProjectNode {
    let (mut archived, sessions): (Vec<SessionNode>, Vec<SessionNode>) =
        session_nodes(project, sessions, live, None)
            .into_iter()
            .partition(|node| node.archived.is_some());
    archived.sort_by_key(|node| Reverse(node.archived.map(|mark| mark.at)));
    ProjectNode {
        id: project.id.clone(),
        name: project.name.clone(),
        root: project.root.clone(),
        instruction_files: project.instruction_files.clone(),
        host: None,
        sessions,
        archived,
        repositories: project
            .repositories
            .iter()
            .filter(|repository| !repository.is_root)
            .map(repository_node)
            .collect(),
        repository_count: project.repositories.len(),
        cleaning: false,
        fold: project.fold,
    }
}

/// The branch defaults of the siblings `session` proposes, for a session that is plain. An
/// existing branch is the proposer's own, so a sibling starts on a new one in the same folder.
fn sibling_defaults(project: &Project, session: &Session) -> Option<SiblingDefaults> {
    if session.tool_role() != ToolRole::Plain {
        return None;
    }
    let repository = match &session.scope {
        Scope::Repository(repository) => Some(repository.clone()),
        Scope::Project => orchestrated_repositories(project)
            .first()
            .map(|repository| repository.id.clone()),
    };
    Some(SiblingDefaults {
        repository,
        choice: BranchChoice {
            mode: session.workspace.mode().remembered(),
            branch: String::new(),
            base: session.workspace.base().map(str::to_owned),
            fetch: session.workspace.fetched().unwrap_or(true),
            existing: None,
        },
        proposer_branch: session.workspace.branch().map(str::to_owned),
    })
}

fn repository_node(repository: &Repository) -> RepositoryNode {
    RepositoryNode {
        id: repository.id.clone(),
        name: repository.name.clone(),
        instruction_files: repository.instruction_files.clone(),
    }
}

/// The sessions of `project` whose parent is `parent`, those needing you first, then the
/// running ones, then the rest, the most recently active first within each group; each with
/// the context usage of its transcript in `live` when it has one there and its running
/// background tasks. A session that shows its background tasks sorts with the running ones.
fn session_nodes(
    project: &Project,
    sessions: &[Session],
    live: Live<'_>,
    parent: Option<&SessionId>,
) -> Vec<SessionNode> {
    // Walking the sessions backwards puts later-created ones first, which the stable sort
    // keeps for equal keys.
    let siblings: Vec<&Session> = sessions
        .iter()
        .rev()
        .filter(|session| session.project == project.id && session.role.parent() == parent)
        .collect();
    let mut nodes: Vec<(u64, SessionNode)> = siblings
        .into_iter()
        .map(|session| {
            let children = session_nodes(project, sessions, live, Some(&session.id));
            let below_is_active = children
                .iter()
                .any(|child| at_work(child.status, child.background));
            let delegated = live.delegated.contains(&session.id);
            let node = SessionNode {
                id: session.id.clone(),
                title: session.title.clone(),
                status: status_over_work(session.status, below_is_active),
                background: live.background(&session.id),
                attention: (session.status == Status::WaitingForYou && !delegated)
                    || matches!(session.status, Status::Interrupted | Status::Failed)
                    || children.iter().any(|child| child.attention),
                delegated,
                scope_label: scope_label(project, &session.scope),
                backend: session.backend.to_string(),
                orchestrator: session.role.is_orchestrator(),
                usage: live
                    .transcripts
                    .transcript(&session.id)
                    .and_then(Transcript::usage),
                first_prompt: session.first_prompt.clone(),
                skill: session.skill.clone(),
                active_at: session.active_at(),
                expanded: session.children == Fold::Open,
                children,
                archived: session.archived,
                unread: session.unread,
                step: session.workflow.as_ref().map(|status| {
                    let cell = workflow::step_cell(status);
                    StepCell {
                        gate_waiting: cell.gate_waiting && !delegated,
                        ..cell
                    }
                }),
                review_waiting: session
                    .review_state
                    .as_ref()
                    .is_some_and(|state| state.open.is_some()),
                awaits_review: live.reviewing.contains(&session.id),
            };
            (session.created_at, node)
        })
        .collect();
    nodes.sort_by_key(|(created_at, node)| {
        (rank(node), Reverse(node.active_at), Reverse(*created_at))
    });
    nodes.into_iter().map(|(_, node)| node).collect()
}

/// Where a session sorts among its siblings: `0` when it or a session below it needs you,
/// `1` while it shows running, shows running background tasks or waits for its orchestrator, `2`
/// otherwise.
fn rank(node: &SessionNode) -> u8 {
    if node.attention {
        0
    } else if node.status == Status::Running
        || node.delegated
        || background_shown(node.status, node.background)
    {
        1
    } else {
        2
    }
}

/// The name of the repository a session works in, empty for a session of the whole project;
/// a repository that is gone falls back to its id.
pub(crate) fn scope_label(project: &Project, scope: &Scope) -> String {
    match scope {
        Scope::Project => String::new(),
        Scope::Repository(id) => project
            .repositories
            .iter()
            .find(|repository| &repository.id == id)
            .map_or_else(|| id.to_string(), |repository| repository.name.clone()),
    }
}

/// What the Review tab shows of the commits and the diff of a review's scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewContent {
    /// Git has not answered yet.
    Loading,
    /// The scope's commits and diff, shared with the app's load, so a view of the tab copies
    /// neither.
    Loaded {
        /// The commits of the scope, oldest first.
        commits: Arc<[CommitInfo]>,
        /// What the scope changed.
        diff: Arc<Diff>,
        /// Per file of the diff, whether it starts folded because it is large.
        collapsed: Vec<bool>,
    },
    /// Git failed; the text says why.
    Failed(String),
}

/// A review of the session listed beside the one shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastReview {
    /// Identifies the review.
    pub id: ReviewId,
    /// Its position among the session's reviews, from 1.
    pub number: u32,
    /// The commit its range starts after.
    pub from: String,
    /// The commit its range ends at.
    pub to: String,
    /// How and by whom it ended; `None` while it is open.
    pub decision: Option<(ReviewDecision, Decider)>,
}

/// The Review tab of the current session: one review, in one scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewView {
    /// The review shown.
    pub review: OpenReview,
    /// Its position among the session's reviews, from 1.
    pub number: u32,
    /// Whether it still waits for the user.
    pub open: bool,
    /// How and by whom it ended; `None` while it is open.
    pub decision: Option<(ReviewDecision, Decider)>,
    /// The part of the work shown.
    pub scope: ReviewScope,
    /// Whether "since the last approval" differs from this round.
    pub offers_since_approval: bool,
    /// The commits and the diff of the scope.
    pub content: ReviewContent,
    /// The session's reviews, newest first; empty while its history loads.
    pub past: Vec<PastReview>,
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use crate::testing::at;
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::LazyLock;

    use super::*;
    use crate::backend::ToolKind;
    use crate::ids::{BackendSessionId, PermissionId, RepositoryId, ToolCallId};
    use crate::record::TranscriptRecord;
    use crate::session::Role;
    use crate::session::Workspace;
    use crate::workflow::{WorkflowEvent, WorkflowStatus};
    use crate::{PlannedTask, SuperpowersV7Event};

    fn project() -> Project {
        Project {
            id: ProjectId::new(),
            root: at("/work"),
            name: "work".into(),
            repositories: Vec::new(),
            instruction_files: Vec::new(),
            closed: false,
            fold: crate::Fold::Open,
        }
    }

    fn session(
        project: &Project,
        created_at: u64,
        status: Status,
        parent: Option<&Session>,
    ) -> Session {
        Session {
            id: SessionId::new(),
            project: project.id.clone(),
            scope: Scope::Project,
            cwd: project.root.clone(),
            title: format!("session {created_at}"),
            backend_session: Some(BackendSessionId::new("b")),
            backend: BackendId::try_from("claude").unwrap(),
            model: None,
            effort: None,
            status,
            role: parent.map_or(Role::Plain, |parent| Role::Child {
                parent: parent.id.clone(),
            }),
            auto_allow: false,
            instructions_injected: false,
            created_at,
            archived: None,
            workspace: Workspace::CheckedOut,
            child_defaults: None,
            first_prompt: String::new(),
            skill: None,
            title_source: crate::TitleSource::Derived,
            last_activity: 0,
            children: crate::Fold::Folded,
            workflow: None,
            question: None,
            wait_reported: None,
            seen_branch: None,
            pending_settings: None,
            review_note: false,
            unread: false,
            shown_waiting: Vec::new(),
            review: crate::ReviewMode::None,
            review_state: None,
            resolved_cwd: None,
            reported: Vec::new(),
            history: None,
        }
    }

    fn repository(name: &str, is_root: bool) -> Repository {
        Repository {
            id: RepositoryId::try_from(name).unwrap(),
            path: at("/work").join(name),
            name: name.into(),
            instruction_files: Vec::new(),
            is_root,
        }
    }

    /// The loaded transcripts.
    impl LoadedTranscripts for HashMap<SessionId, Transcript> {
        fn transcript(&self, session: &SessionId) -> Option<&Transcript> {
            self.get(session)
        }
    }

    /// No session runs background tasks.
    impl BackgroundTasks for HashMap<SessionId, Transcript> {
        fn background(&self, _session: &SessionId) -> usize {
            0
        }
    }

    /// No session waits for its orchestrator.
    static NO_DELEGATED: LazyLock<HashSet<SessionId>> = LazyLock::new(HashSet::new);

    /// `transcripts` as what `App` knows live, with no session running background tasks or waiting
    /// for its orchestrator.
    fn live(transcripts: &HashMap<SessionId, Transcript>) -> Live<'_> {
        Live {
            transcripts,
            background: transcripts,
            delegated: &NO_DELEGATED,
            reviewing: &NO_DELEGATED,
        }
    }

    fn roots(project: &Project, sessions: &[Session]) -> Vec<SessionNode> {
        session_nodes(project, sessions, live(&HashMap::new()), None)
    }

    #[test]
    fn a_tree_node_says_whether_its_session_is_unread() {
        let project = project();
        let read = session(&project, 1, Status::Idle, None);
        let mut unread = session(&project, 2, Status::Idle, None);
        unread.unread = true;
        let mut child = session(&project, 3, Status::Idle, Some(&read));
        child.unread = true;

        let nodes = roots(&project, &[read.clone(), unread.clone(), child.clone()]);

        let node = |id: &SessionId| {
            nodes
                .iter()
                .flat_map(|node| std::iter::once(node).chain(&node.children))
                .find(|node| &node.id == id)
                .unwrap()
                .clone()
        };
        assert!(!node(&read.id).unread);
        assert!(node(&unread.id).unread);
        assert!(node(&child.id).unread);
    }

    fn archived_at(mut session: Session, at: u64) -> Session {
        session.archived = Some(Archived { at });
        session
    }

    fn titles(nodes: &[SessionNode]) -> Vec<&str> {
        nodes.iter().map(|node| node.title.as_str()).collect()
    }

    fn active(mut session: Session, last_activity: u64) -> Session {
        session.last_activity = last_activity;
        session
    }

    #[test]
    fn siblings_order_asks_you_then_running_then_by_activity() {
        let project = project();
        let done = active(session(&project, 1, Status::Idle, None), 50);
        let running = active(session(&project, 2, Status::Running, None), 10);
        let waiting = active(session(&project, 3, Status::WaitingForYou, None), 5);
        let idle = active(session(&project, 4, Status::Idle, None), 80);
        let parent = active(session(&project, 5, Status::Idle, None), 60);
        let below = active(
            session(&project, 6, Status::WaitingForYou, Some(&parent)),
            1,
        );

        let nodes = roots(&project, &[done, running, waiting, idle, parent, below]);

        assert_eq!(
            titles(&nodes),
            [
                "session 5",
                "session 3",
                "session 2",
                "session 4",
                "session 1"
            ]
        );
    }

    #[test]
    fn equal_activity_falls_back_to_the_newer_creation() {
        let project = project();
        let older = active(session(&project, 1, Status::Idle, None), 9);
        let newer = active(session(&project, 2, Status::Idle, None), 9);

        let nodes = roots(&project, &[older, newer]);

        assert_eq!(titles(&nodes), ["session 2", "session 1"]);
    }

    #[test]
    fn a_node_carries_the_prompt_skill_activity_and_fold_of_its_session() {
        let project = project();
        let mut open = active(session(&project, 1, Status::Idle, None), 7);
        open.first_prompt = "do it".into();
        open.skill = Some("/plan".into());
        open.children = crate::Fold::Open;

        let nodes = roots(&project, &[open]);

        assert_eq!(nodes[0].first_prompt, "do it");
        assert_eq!(nodes[0].skill.as_deref(), Some("/plan"));
        assert_eq!(nodes[0].active_at, 7);
        assert!(nodes[0].expanded);
    }

    #[test]
    fn a_project_node_carries_the_projects_fold() {
        let mut folded = project();
        folded.fold = crate::Fold::Folded;

        let tree = TreeModel::build(std::slice::from_ref(&folded), &[], live(&HashMap::new()));

        assert_eq!(tree.projects[0].fold, crate::Fold::Folded);
    }

    #[test]
    fn running_background_tasks_show_only_once_the_turn_is_over() {
        assert!(background_shown(Status::Idle, 1));
        assert!(background_shown(Status::Idle, 2));
        assert!(!background_shown(Status::Idle, 0));
        for status in [
            Status::Running,
            Status::WaitingForYou,
            Status::Interrupted,
            Status::Failed,
        ] {
            assert!(!background_shown(status, 1), "{status:?}");
        }
        assert!(at_work(Status::Idle, 1));
        assert!(at_work(Status::Running, 0));
        assert!(at_work(Status::WaitingForYou, 0));
        assert!(!at_work(Status::Idle, 0));
        assert!(!at_work(Status::Failed, 1));
    }

    #[test]
    fn only_an_idle_status_shows_running_while_work_below_goes_on() {
        assert_eq!(status_over_work(Status::Idle, true), Status::Running);
        assert_eq!(status_over_work(Status::Idle, false), Status::Idle);
        for status in [
            Status::Running,
            Status::WaitingForYou,
            Status::Interrupted,
            Status::Failed,
        ] {
            assert_eq!(status_over_work(status, true), status, "{status:?}");
            assert_eq!(status_over_work(status, false), status, "{status:?}");
        }
    }

    #[test]
    fn archived_sessions_leave_the_live_list_with_their_children() {
        let project = project();
        let unarchived = session(&project, 3, Status::Idle, None);
        let orchestrator = archived_at(session(&project, 2, Status::Idle, None), 10);
        let child = archived_at(session(&project, 1, Status::Idle, Some(&orchestrator)), 10);

        let tree = TreeModel::build(
            std::slice::from_ref(&project),
            &[child, orchestrator, unarchived],
            live(&HashMap::new()),
        );

        let node = &tree.projects[0];
        assert_eq!(titles(&node.sessions), ["session 3"]);
        assert_eq!(node.sessions[0].archived, None);
        assert_eq!(titles(&node.archived), ["session 2"]);
        assert_eq!(node.archived[0].archived, Some(Archived { at: 10 }));
        assert_eq!(titles(&node.archived[0].children), ["session 1"]);
    }

    #[test]
    fn the_archived_list_shows_the_latest_archive_first() {
        let project = project();
        let early = archived_at(session(&project, 3, Status::Idle, None), 10);
        let late = archived_at(session(&project, 1, Status::Idle, None), 20);
        let late_too = archived_at(session(&project, 2, Status::Idle, None), 20);

        let tree = TreeModel::build(
            std::slice::from_ref(&project),
            &[early, late, late_too],
            live(&HashMap::new()),
        );

        assert_eq!(
            titles(&tree.projects[0].archived),
            ["session 2", "session 1", "session 3"]
        );
    }

    #[test]
    fn the_tree_leaves_out_the_root_repository() {
        let mut project = project();
        project.repositories = vec![repository("work", true), repository("api", false)];

        let tree = TreeModel::build(&[project], &[], live(&HashMap::new()));

        let names: Vec<&str> = tree.projects[0]
            .repositories
            .iter()
            .map(|repository| repository.name.as_str())
            .collect();
        assert_eq!(names, ["api"]);
    }

    #[test]
    fn the_repository_count_includes_the_root_repository() {
        let count_of = |repositories: Vec<Repository>| {
            let mut project = project();
            project.repositories = repositories;
            TreeModel::build(&[project], &[], live(&HashMap::new())).projects[0].repository_count
        };

        assert_eq!(count_of(Vec::new()), 0);
        assert_eq!(count_of(vec![repository("work", true)]), 1);
        assert_eq!(
            count_of(vec![repository("api", false), repository("web", false)]),
            2
        );
    }

    #[test]
    fn a_session_node_tells_whether_it_is_an_orchestrator() {
        let project = project();
        let mut orchestrator = session(&project, 2, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        let plain = session(&project, 1, Status::Idle, None);

        let nodes = roots(&project, &[plain, orchestrator]);

        assert!(nodes[0].orchestrator);
        assert!(!nodes[1].orchestrator);
    }

    fn workflow_of(events: &[WorkflowEvent]) -> Option<WorkflowStatus> {
        crate::workflow::rebuild(events.iter().map(|event| (1, event)))
    }

    /// The workflow view of a session standing at `status`.
    fn view_of(status: &WorkflowStatus) -> WorkflowView {
        let mut session = session(&project(), 1, Status::Idle, None);
        session.workflow = Some(status.clone());
        WorkflowView::of(&session, &[], &project()).unwrap()
    }

    fn planned(n: u32, title: &str) -> PlannedTask {
        PlannedTask {
            n,
            title: title.into(),
            files: Vec::new(),
        }
    }

    #[test]
    fn a_session_with_a_workflow_shows_its_step_and_one_without_shows_none() {
        let project = project();
        let mut gated = session(&project, 2, Status::Idle, None);
        gated.workflow = workflow_of(&[WorkflowEvent::from(
            SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            },
        )]);
        let plain = session(&project, 1, Status::Idle, None);

        let nodes = roots(&project, &[gated, plain]);

        assert_eq!(
            nodes[0].step,
            Some(StepCell {
                label: "design · gate".into(),
                gate_waiting: true,
            })
        );
        assert_eq!(nodes[1].step, None);
    }

    #[test]
    fn the_session_and_env_views_carry_the_workflow_with_its_task_titles() {
        let project = project();
        let events = vec![
            WorkflowEvent::from(SuperpowersV7Event::RequestPlanApproval {
                path: "plan.md".into(),
                tasks: vec![planned(1, "A"), planned(2, "B"), planned(3, "C")],
                checkpoints: Vec::new(),
            }),
            WorkflowEvent::from(SuperpowersV7Event::StartTask { n: 2, note: None }),
        ];
        let mut session = session(&project, 1, Status::Idle, None);
        session.workflow = workflow_of(&events);
        let updates: Vec<TranscriptRecord> = events
            .into_iter()
            .map(|event| TranscriptRecord::Workflow { at: 1, event })
            .collect();
        let transcript = Transcript::from_updates(&updates);

        let view = SessionViewModel::build(
            &project,
            &[],
            live(&HashMap::new()),
            &session,
            &transcript,
            &[],
            &[],
        );
        let env = EnvViewModel::build(
            &project,
            &[],
            &session,
            Some(InstructionChain {
                files: Vec::new(),
                skipped: Vec::new(),
            }),
            &transcript,
            &[],
            &[],
        );

        let workflow = view.workflow.unwrap();
        let plan = workflow.document("plan").unwrap();
        let rows = &plan.tasks.as_ref().unwrap().rows;
        let current: Vec<&str> = rows
            .iter()
            .filter(|row| row.current)
            .map(|row| row.title.as_str())
            .collect();
        assert_eq!(current, ["B"]);
        assert_eq!(Some(workflow), env.workflow);
    }

    #[test]
    fn the_workflow_view_carries_display_data_and_the_current_documents_key() {
        let tasks = vec![planned(1, "A")];
        let executing = workflow_of(&[
            WorkflowEvent::from(SuperpowersV7Event::RequestPlanApproval {
                path: "plan.md".into(),
                tasks: tasks.clone(),
                checkpoints: Vec::new(),
            }),
            WorkflowEvent::from(SuperpowersV7Event::StartExecution {
                mode: crate::ExecutionMode::Inline,
            }),
        ])
        .unwrap();
        let view = view_of(&executing);

        let (rail, outline, documents, gate) = crate::workflow::view(&executing);
        assert_eq!(view.rail, rail);
        assert_eq!(view.outline, outline);
        assert_eq!(view.documents, documents);
        assert_eq!(view.gate, gate);
        assert!(view.gate.is_some());
        assert_eq!(view.default_document(), Some("plan"));
        let planning = workflow_of(&[
            WorkflowEvent::from(SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            }),
            WorkflowEvent::from(SuperpowersV7Event::StartWritingPlan),
        ])
        .unwrap();
        assert_eq!(view_of(&planning).default_document(), Some("plan"));
        assert_eq!(view.document("plan"), view.documents.get(1));
        assert_eq!(view.document("design"), view.documents.first());
        assert_eq!(view.document("other"), None);

        let before = workflow_of(&[WorkflowEvent::from(SuperpowersV7Event::StartSession {
            topic: "t".into(),
        })])
        .unwrap();
        let view = view_of(&before);
        assert_eq!(view.default_document(), Some("design"));
        let empty = WorkflowView {
            documents: Vec::new(),
            ..view
        };
        assert_eq!(empty.default_document(), None);
    }

    /// A workflow whose `prd` was reported at `docs/prd.md`.
    fn prd_reported() -> Option<WorkflowStatus> {
        use crate::workflow::bmad_v6_12::{DocKind, Event};
        workflow_of(&[WorkflowEvent::from(Event::RequestDocumentApproval {
            doc: DocKind::Prd,
            path: "docs/prd.md".into(),
        })])
    }

    /// A workflow whose design was reported at `docs/design.md` and whose plan is not
    /// reported yet.
    fn design_reported() -> Option<WorkflowStatus> {
        workflow_of(&[WorkflowEvent::from(
            SuperpowersV7Event::RequestDesignApproval {
                path: "docs/design.md".into(),
            },
        )])
    }

    /// The child of `parent` created at `created_at`, titled `title`, working in `cwd`.
    fn child_in(parent: &Session, created_at: u64, title: &str, cwd: &str) -> Session {
        let mut child = session(&project(), created_at, Status::Idle, Some(parent));
        child.title = title.into();
        child.cwd = at(cwd);
        child
    }

    #[test]
    fn an_orchestrator_lists_its_childrens_documents_after_its_own() {
        let mut orchestrator = session(&project(), 1, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        orchestrator.workflow = design_reported();
        let mut late = child_in(&orchestrator, 5, "Web page", "/work/web-wt");
        late.workflow = design_reported();
        let mut early = archived_at(child_in(&orchestrator, 3, "API", "/work/api-wt"), 9);
        early.workflow = prd_reported();
        let silent = child_in(&orchestrator, 4, "Silent", "/work/silent");
        let mut stranger = session(&project(), 2, Status::Idle, None);
        stranger.workflow = prd_reported();
        let sessions = [
            orchestrator.clone(),
            late.clone(),
            stranger,
            silent,
            early.clone(),
        ];

        let view = WorkflowView::of(&orchestrator, &sessions, &project()).unwrap();

        let own = WorkflowView::of(&orchestrator, &[], &project()).unwrap();
        let keys: Vec<&str> = view.documents.iter().map(|doc| doc.key.as_str()).collect();
        let api = format!("{}/document", early.id);
        let web = format!("{}/design", late.id);
        assert_eq!(keys, ["design", "plan", api.as_str(), web.as_str()]);
        assert_eq!(view.documents[..2], own.documents[..]);
        let labels: Vec<&str> = view.documents[2..]
            .iter()
            .map(|doc| doc.label.as_str())
            .collect();
        assert_eq!(labels, ["API · prd", "Web page · design"]);
        assert_eq!(view.documents[2].reported.as_ref().unwrap().rev, 1);
        assert_eq!(view.documents[2].tasks, None);
        assert_eq!(view.rail, own.rail);
        assert_eq!(view.gate, own.gate);
        assert_eq!(view.outline[..own.outline.len()], own.outline[..]);
        assert_eq!(
            view.outline[own.outline.len()..],
            [
                OutlineBlock {
                    label: "API".into(),
                    mark: BlockMark::None,
                    lines: vec![OutlineLine::Note("prd".into())],
                    doc: Some(api.clone()),
                    current: false,
                },
                OutlineBlock {
                    label: "Web page".into(),
                    mark: BlockMark::None,
                    lines: vec![OutlineLine::Note("design".into())],
                    doc: Some(web.clone()),
                    current: false,
                },
            ]
        );
        assert_eq!(view.default_document(), own.default_document());
        assert_eq!(view.document(&api), view.documents.get(2));
    }

    #[test]
    fn childrens_documents_resolve_against_the_childs_folder() {
        let mut orchestrator = session(&project(), 1, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        orchestrator.workflow = design_reported();
        let mut child = child_in(&orchestrator, 2, "API", "/work/api-wt");
        child.workflow = prd_reported();
        let sessions = [orchestrator.clone(), child.clone()];

        let view = WorkflowView::of(&orchestrator, &sessions, &project()).unwrap();

        let prd = view.document(&format!("{}/document", child.id)).unwrap();
        let path = &prd.reported.as_ref().unwrap().path;
        assert_eq!(path, Path::new("/work/api-wt/docs/prd.md"));
        // Joined to the orchestrator's folder, an absolute path stays as it is.
        assert_eq!(orchestrator.cwd.join(path), at(path));
    }

    #[test]
    fn a_plain_session_lists_only_its_own_documents() {
        let mut parent = session(&project(), 1, Status::Idle, None);
        parent.workflow = design_reported();
        let mut child = child_in(&parent, 2, "API", "/work/api-wt");
        child.workflow = prd_reported();
        let sessions = [parent.clone(), child];

        let view = WorkflowView::of(&parent, &sessions, &project()).unwrap();

        assert_eq!(view, WorkflowView::of(&parent, &[], &project()).unwrap());
        let keys: Vec<&str> = view.documents.iter().map(|doc| doc.key.as_str()).collect();
        assert_eq!(keys, ["design", "plan"]);
    }

    #[test]
    fn the_session_and_env_views_list_an_orchestrators_childrens_documents() {
        let project = project();
        let mut orchestrator = session(&project, 1, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        orchestrator.workflow = design_reported();
        let mut child = child_in(&orchestrator, 2, "API", "/work/api-wt");
        child.workflow = prd_reported();
        let sessions = [orchestrator.clone(), child.clone()];
        let transcript = Transcript::default();

        let view = SessionViewModel::build(
            &project,
            &sessions,
            live(&HashMap::new()),
            &orchestrator,
            &transcript,
            &[],
            &[],
        );
        let env = EnvViewModel::build(
            &project,
            &sessions,
            &orchestrator,
            Some(InstructionChain {
                files: Vec::new(),
                skipped: Vec::new(),
            }),
            &transcript,
            &[],
            &[],
        );

        let expected = WorkflowView::of(&orchestrator, &sessions, &project);
        assert!(
            expected
                .as_ref()
                .unwrap()
                .document(&format!("{}/document", child.id))
                .is_some()
        );
        assert_eq!(view.workflow, expected);
        assert_eq!(env.workflow, expected);
    }

    #[test]
    fn a_session_without_a_workflow_has_no_workflow_view() {
        let project = project();
        let session = session(&project, 1, Status::Idle, None);
        let transcript = Transcript::default();

        let view = SessionViewModel::build(
            &project,
            &[],
            live(&HashMap::new()),
            &session,
            &transcript,
            &[],
            &[],
        );

        assert_eq!(view.workflow, None);
    }

    #[test]
    fn no_task_row_is_current_when_no_task_runs_or_the_plan_lacks_it() {
        let status = |current| {
            workflow_of(&[
                WorkflowEvent::from(SuperpowersV7Event::RequestPlanApproval {
                    path: "plan.md".into(),
                    tasks: vec![planned(1, "A")],
                    checkpoints: Vec::new(),
                }),
                WorkflowEvent::from(SuperpowersV7Event::StartTask {
                    n: current,
                    note: None,
                }),
            ])
            .unwrap()
        };
        let idle =
            workflow_of(&[WorkflowEvent::from(SuperpowersV7Event::StartBrainstorming)]).unwrap();
        let current = |status: &WorkflowStatus| {
            let view = view_of(status);
            view.document("plan")
                .and_then(|plan| plan.tasks.clone())
                .and_then(|tasks| tasks.rows.into_iter().find(|row| row.current))
                .map(|row| row.title)
        };

        assert_eq!(current(&idle), None);
        assert_eq!(current(&status(9)), None);
        assert_eq!(current(&status(1)), Some("A".to_owned()));
    }

    /// A project with the repositories `api` and `web`.
    fn two_repositories() -> Project {
        let mut project = project();
        project.repositories = vec![repository("api", false), repository("web", false)];
        project
    }

    /// An orchestrator executing a plan of tasks 1 to 3, with the tasks in `done` finished.
    fn orchestrating(done: &[u32]) -> Session {
        let mut orchestrator = session(&project(), 1, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        let mut events = vec![
            WorkflowEvent::from(SuperpowersV7Event::RequestPlanApproval {
                path: "plan.md".into(),
                tasks: vec![planned(1, "A"), planned(2, "B"), planned(3, "C")],
                checkpoints: Vec::new(),
            }),
            WorkflowEvent::from(SuperpowersV7Event::StartExecution {
                mode: crate::ExecutionMode::Subagent,
            }),
        ];
        events.extend(
            done.iter()
                .map(|&n| WorkflowEvent::from(SuperpowersV7Event::FinishTask { n, note: None })),
        );
        orchestrator.workflow = workflow_of(&events);
        orchestrator
    }

    /// A child of `parent` created at `created_at` in the repository `repository` (the
    /// project when `None`), executing `current` in `phase` with the tasks in `done` finished.
    fn worker(
        parent: &Session,
        created_at: u64,
        repository: Option<&str>,
        current: u32,
        phase: Option<crate::TddPhase>,
        done: &[u32],
    ) -> Session {
        let mut child = child_in(parent, created_at, &format!("child {created_at}"), "/work");
        if let Some(name) = repository {
            child.scope = Scope::Repository(RepositoryId::try_from(name).unwrap());
        }
        child.workflow = Some(WorkflowStatus {
            applied: 1,
            updated_at: 1,
            gate: None,
            state: crate::ModuleState::SuperpowersV7(crate::SuperpowersV7State {
                step: Some(crate::Step::Execute),
                tasks: Some(crate::TaskProgress {
                    total: 0,
                    done: done.to_vec(),
                    current: Some(current),
                    phase,
                    checkpoints: Vec::new(),
                }),
                ..crate::SuperpowersV7State::default()
            }),
        });
        child
    }

    /// The plan rows of `orchestrator`'s view among `sessions`, as number, worker and whether
    /// each is current and done.
    fn plan_rows(
        orchestrator: &Session,
        sessions: &[Session],
        project: &Project,
    ) -> Vec<(String, Option<String>, bool, bool)> {
        let view = WorkflowView::of(orchestrator, sessions, project).unwrap();
        view.document("plan")
            .unwrap()
            .tasks
            .clone()
            .unwrap()
            .rows
            .into_iter()
            .map(|row| (row.n, row.worker, row.current, row.done))
            .collect()
    }

    /// The rows of a plan of tasks 1 to 3, with `worked` naming the worker of task 2.
    fn rows_with(worked: Option<&str>) -> Vec<(String, Option<String>, bool, bool)> {
        vec![
            ("1".into(), None, false, false),
            (
                "2".into(),
                worked.map(str::to_owned),
                worked.is_some(),
                false,
            ),
            ("3".into(), None, false, false),
        ]
    }

    #[test]
    fn a_childs_current_task_marks_the_orchestrators_plan_row() {
        let project = two_repositories();
        let orchestrator = orchestrating(&[]);
        let child = worker(
            &orchestrator,
            2,
            Some("api"),
            2,
            Some(crate::TddPhase::Green),
            &[],
        );
        let sessions = [orchestrator.clone(), child];

        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(Some("api · tdd green"))
        );
    }

    #[test]
    fn two_children_on_one_task_are_both_named() {
        let project = two_repositories();
        let orchestrator = orchestrating(&[]);
        let web = worker(&orchestrator, 5, Some("web"), 2, None, &[]);
        let api = worker(
            &orchestrator,
            3,
            Some("api"),
            2,
            Some(crate::TddPhase::Green),
            &[],
        );
        let sessions = [orchestrator.clone(), web, api];

        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(Some("api · tdd green, web"))
        );
    }

    #[test]
    fn a_childs_plan_row_on_a_plain_parent_is_left_alone() {
        let project = two_repositories();
        let mut parent = orchestrating(&[]);
        parent.role = Role::Plain;
        let child = worker(&parent, 2, Some("api"), 2, None, &[]);
        let sessions = [parent.clone(), child];

        assert_eq!(plan_rows(&parent, &sessions, &project), rows_with(None));
    }

    #[test]
    fn a_child_whose_task_is_done_marks_no_row() {
        let project = two_repositories();
        let orchestrator = orchestrating(&[]);
        let finished = worker(&orchestrator, 2, Some("api"), 2, None, &[2]);
        let sessions = [orchestrator.clone(), finished];
        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(None)
        );

        let orchestrator = orchestrating(&[2]);
        let child = worker(&orchestrator, 2, Some("api"), 2, None, &[]);
        let sessions = [orchestrator.clone(), child];
        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project)[1],
            ("2".into(), None, false, true)
        );
    }

    #[test]
    fn an_archived_or_finished_child_marks_no_row() {
        let project = two_repositories();
        let orchestrator = orchestrating(&[]);
        let archived = archived_at(worker(&orchestrator, 2, Some("api"), 2, None, &[]), 9);
        let sessions = [orchestrator.clone(), archived];
        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(None)
        );

        let mut finished = worker(&orchestrator, 2, Some("api"), 2, None, &[]);
        if let Some(WorkflowStatus {
            state: crate::ModuleState::SuperpowersV7(state),
            ..
        }) = finished.workflow.as_mut()
        {
            state.outcome = Some(crate::Outcome::Merged);
        }
        let sessions = [orchestrator.clone(), finished];
        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(None)
        );
    }

    #[test]
    fn a_task_outside_the_plan_marks_no_row() {
        let project = two_repositories();
        let orchestrator = orchestrating(&[]);
        let child = worker(&orchestrator, 2, Some("api"), 9, None, &[]);
        let silent = child_in(&orchestrator, 3, "Silent", "/work");
        let sessions = [orchestrator.clone(), child, silent];

        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(None)
        );
    }

    #[test]
    fn a_project_scope_child_names_itself_by_title() {
        let project = two_repositories();
        let orchestrator = orchestrating(&[]);
        let child = worker(&orchestrator, 2, None, 2, Some(crate::TddPhase::Red), &[]);
        let sessions = [orchestrator.clone(), child];

        assert_eq!(
            plan_rows(&orchestrator, &sessions, &project),
            rows_with(Some("child 2 · tdd red"))
        );
    }

    #[test]
    fn a_session_node_carries_the_usage_of_its_loaded_transcript() {
        let project = project();
        let reported = session(&project, 4, Status::Idle, None);
        let child = session(&project, 3, Status::Idle, Some(&reported));
        let silent = session(&project, 2, Status::Idle, None);
        let unloaded = session(&project, 1, Status::Idle, None);
        let usage = |used| Transcript::from_updates(&[TranscriptRecord::Usage { used, size: 200 }]);
        let transcripts = HashMap::from([
            (reported.id.clone(), usage(41)),
            (child.id.clone(), usage(7)),
            (silent.id.clone(), Transcript::default()),
        ]);

        let tree = TreeModel::build(
            std::slice::from_ref(&project),
            &[unloaded, silent, child, reported],
            live(&transcripts),
        );

        let nodes = &tree.projects[0].sessions;
        assert_eq!(nodes[0].usage, Some((41, 200)));
        assert_eq!(nodes[0].children[0].usage, Some((7, 200)));
        assert_eq!(nodes[1].usage, None);
        assert_eq!(nodes[2].usage, None);
    }

    #[test]
    fn the_tree_carries_the_instruction_files() {
        let mut project = project();
        project.instruction_files = vec!["AGENTS.md".into(), "CLAUDE.md".into()];
        let mut api = repository("api", false);
        api.instruction_files = vec!["CLAUDE.md".into()];
        project.repositories = vec![api, repository("web", false)];

        let tree = TreeModel::build(&[project], &[], live(&HashMap::new()));

        let node = &tree.projects[0];
        assert_eq!(node.instruction_files, ["AGENTS.md", "CLAUDE.md"]);
        assert_eq!(node.repositories[0].instruction_files, ["CLAUDE.md"]);
        assert!(node.repositories[1].instruction_files.is_empty());
    }

    #[test]
    fn the_scope_label_names_the_repository_only() {
        let mut project = project();
        project.repositories = vec![repository("api", false)];
        let gone = RepositoryId::try_from("gone").unwrap();

        assert_eq!(scope_label(&project, &Scope::Project), "");
        assert_eq!(
            scope_label(&project, &Scope::Repository(repository("api", false).id)),
            "api"
        );
        assert_eq!(scope_label(&project, &Scope::Repository(gone)), "gone");
    }

    #[test]
    fn a_waiting_descendant_marks_every_ancestor() {
        let project = project();
        let parent = session(&project, 1, Status::Running, None);
        let child = session(&project, 2, Status::Running, Some(&parent));
        let grandchild = session(&project, 3, Status::WaitingForYou, Some(&child));
        let sibling = session(&project, 4, Status::Running, Some(&parent));

        let tree = roots(&project, &[parent, child, grandchild, sibling]);

        let parent = &tree[0];
        // The child that holds the waiting descendant sorts before the sibling.
        let (child, sibling) = (&parent.children[0], &parent.children[1]);
        assert!(parent.attention);
        assert!(child.attention);
        assert!(child.children[0].attention);
        assert!(!sibling.attention);
    }

    #[test]
    fn an_interrupted_child_needs_you_and_marks_its_folded_parent() {
        let project = project();
        let parent = session(&project, 1, Status::Idle, None);
        let done = session(&project, 2, Status::Idle, Some(&parent));
        let interrupted = session(&project, 3, Status::Interrupted, Some(&parent));
        let idle = session(&project, 4, Status::Idle, None);

        let tree = roots(&project, &[parent, done, interrupted, idle]);

        // The parent holding the interrupted child sorts before the idle session.
        assert_eq!(titles(&tree), ["session 1", "session 4"]);
        let parent = &tree[0];
        assert!(parent.attention);
        assert_eq!(parent.status, Status::Idle);
        assert_eq!(titles(&parent.children), ["session 3", "session 2"]);
        assert!(parent.children[0].attention);
        assert!(!parent.children[1].attention);
    }

    #[test]
    fn a_failed_child_needs_you_and_marks_its_folded_parent() {
        let project = project();
        let parent = session(&project, 1, Status::Idle, None);
        let done = session(&project, 2, Status::Idle, Some(&parent));
        let failed = session(&project, 3, Status::Failed, Some(&parent));
        let idle = session(&project, 4, Status::Idle, None);

        let tree = roots(&project, &[parent, done, failed, idle]);

        // The parent holding the failed child sorts before the idle session.
        assert_eq!(titles(&tree), ["session 1", "session 4"]);
        let parent = &tree[0];
        assert!(parent.attention);
        assert_eq!(parent.status, Status::Idle);
        assert_eq!(titles(&parent.children), ["session 3", "session 2"]);
        assert!(parent.children[0].attention);
        assert!(!parent.children[1].attention);
    }

    #[test]
    fn delegated_child_needs_no_attention() {
        let project = project();
        let parent = session(&project, 1, Status::Running, None);
        let mut delegated = session(&project, 2, Status::WaitingForYou, Some(&parent));
        delegated.workflow = workflow_of(&[WorkflowEvent::from(
            SuperpowersV7Event::RequestDesignApproval {
                path: "design.md".into(),
            },
        )]);
        let mut gated = session(&project, 3, Status::WaitingForYou, Some(&parent));
        gated.workflow = delegated.workflow.clone();
        let running = session(&project, 4, Status::Running, Some(&parent));
        let done = session(&project, 5, Status::Idle, Some(&parent));
        let (delegated_id, gated_id) = (delegated.id.clone(), gated.id.clone());
        let sessions = [parent, delegated, gated, running, done];
        let marked = HashSet::from([delegated_id.clone()]);
        let tree = |sessions: &[Session]| {
            session_nodes(
                &project,
                sessions,
                Live {
                    transcripts: &HashMap::<SessionId, Transcript>::new(),
                    background: &HashMap::<SessionId, Transcript>::new(),
                    delegated: &marked,
                    reviewing: &HashSet::new(),
                },
                None,
            )
        };

        let nodes = tree(&sessions);
        let parent = &nodes[0];
        // The one that asks you comes first; the delegated child sorts with the running one.
        assert_eq!(
            titles(&parent.children),
            ["session 3", "session 4", "session 2", "session 5"]
        );
        let (gated, delegated) = (&parent.children[0], &parent.children[2]);
        assert!(delegated.delegated);
        assert!(!delegated.attention);
        assert_eq!(delegated.status, Status::WaitingForYou);
        assert_eq!(
            delegated.step,
            Some(StepCell {
                label: "design · gate".into(),
                gate_waiting: false,
            })
        );
        assert!(!gated.delegated);
        assert!(gated.attention);
        assert!(gated.step.as_ref().unwrap().gate_waiting);
        assert!(parent.attention);

        // Without the child that asks you, nothing above the delegated child needs you.
        let without: Vec<Session> = sessions
            .iter()
            .filter(|session| session.id != gated_id)
            .cloned()
            .collect();
        let nodes = tree(&without);
        assert!(!nodes[0].attention);
        assert_eq!(nodes[0].children[1].id, delegated_id);
    }

    #[test]
    fn an_idle_parent_with_a_child_at_work_shows_running() {
        let project = project();
        let status_of = |parent: Status, child: Status| {
            let parent = session(&project, 1, parent, None);
            let child = session(&project, 2, child, Some(&parent));
            roots(&project, &[parent, child])[0].status
        };

        assert_eq!(status_of(Status::Idle, Status::Running), Status::Running);
        assert_eq!(
            status_of(Status::Idle, Status::WaitingForYou),
            Status::Running
        );
        assert_eq!(status_of(Status::Idle, Status::Idle), Status::Idle);
        assert_eq!(status_of(Status::Failed, Status::Running), Status::Failed);
    }

    #[test]
    fn an_orchestrator_that_never_ran_shows_running_while_its_child_runs() {
        let project = project();
        let mut orchestrator = session(&project, 1, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        let child = session(&project, 2, Status::Running, Some(&orchestrator));

        let tree = roots(&project, &[orchestrator, child]);

        assert!(tree[0].orchestrator);
        assert_eq!(tree[0].status, Status::Running);
    }

    #[test]
    fn the_session_view_names_the_folder_the_agent_runs_in() {
        let project = project();
        let mut session = session(&project, 1, Status::Idle, None);
        session.cwd = at("/work/api");
        let transcript = Transcript::default();

        let view = SessionViewModel::build(
            &project,
            &[],
            live(&HashMap::new()),
            &session,
            &transcript,
            &[],
            &[],
        );

        assert_eq!(view.cwd, at("/work/api"));
    }

    #[test]
    fn the_session_view_lists_the_sessions_spawned_from_it() {
        let project = project();
        let parent = session(&project, 1, Status::Running, None);
        let older = session(&project, 2, Status::Idle, Some(&parent));
        let newer = session(&project, 3, Status::WaitingForYou, Some(&parent));
        let below = session(&project, 4, Status::Running, Some(&older));
        let stranger = session(&project, 5, Status::Running, None);
        let transcripts = HashMap::from([(
            older.id.clone(),
            Transcript::from_updates(&[TranscriptRecord::Usage {
                used: 18,
                size: 200,
            }]),
        )]);
        let sessions = [
            parent.clone(),
            older.clone(),
            newer.clone(),
            below.clone(),
            stranger,
        ];
        let view_of = |session: &Session| {
            let transcript = Transcript::default();
            let view = SessionViewModel::build(
                &project,
                &sessions,
                live(&transcripts),
                session,
                &transcript,
                &[],
                &[],
            );
            (view.children, view.attention)
        };

        let (children, attention) = view_of(&parent);
        let ids: Vec<&SessionId> = children.iter().map(|child| &child.id).collect();
        assert_eq!(ids, [&newer.id, &older.id]);
        assert_eq!(children[0].status, Status::WaitingForYou);
        assert_eq!(children[0].usage, None);
        // The older child is idle, and the session below it still runs.
        assert_eq!(children[1].status, Status::Running);
        assert_eq!(children[1].usage, Some((18, 200)));
        assert_eq!(children[1].children[0].id, below.id);
        assert!(attention);

        let (children, attention) = view_of(&older);
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].id, below.id);
        assert!(!attention);

        let (children, attention) = view_of(&newer);
        assert!(children.is_empty());
        assert!(!attention);
    }

    #[test]
    fn the_env_view_carries_the_usage_and_the_orchestrators_first_prompt() {
        let project = project();
        let session = session(&project, 1, Status::Idle, None);
        let chain = || InstructionChain {
            files: Vec::new(),
            skipped: Vec::new(),
        };
        let env_of = |updates: &[TranscriptRecord]| {
            let transcript = Transcript::from_updates(updates);
            EnvViewModel::build(
                &project,
                &[],
                &session,
                Some(chain()),
                &transcript,
                &[],
                &[],
            )
        };

        let silent = env_of(&[TranscriptRecord::AgentText("hello".into())]);
        let briefed = env_of(&[
            TranscriptRecord::AgentText("hello".into()),
            TranscriptRecord::OrchestratorPrompt("Add the endpoint".into()),
            TranscriptRecord::Usage {
                used: 41,
                size: 200,
            },
            TranscriptRecord::OrchestratorPrompt("Also add tests".into()),
        ]);

        assert_eq!(silent.usage, None);
        assert_eq!(silent.orchestrator_brief, None);
        assert_eq!(briefed.usage, Some((41, 200)));
        assert_eq!(
            briefed.orchestrator_brief.as_deref(),
            Some("Add the endpoint")
        );
    }

    #[test]
    fn a_turn_is_in_progress_while_running_or_waiting() {
        let project = project();
        let request = TranscriptRecord::PermissionRequested {
            id: PermissionId(1),
            tool_call_id: ToolCallId::new("t-1"),
            title: "Read main.rs".into(),
            kind: ToolKind::Read,
            options: Vec::new(),
            name: None,
            locations: Vec::new(),
            partitur_tool: false,
            command: None,
        };
        let answered = TranscriptRecord::PermissionAnswered {
            id: PermissionId(1),
            option: None,
        };
        let empty = Transcript::default();
        let asking = Transcript::from_updates(std::slice::from_ref(&request));
        let settled = Transcript::from_updates(&[request, answered]);
        let running_of = |status: Status, transcript: &Transcript| {
            let session = session(&project, 1, status, None);
            SessionViewModel::build(
                &project,
                &[],
                live(&HashMap::new()),
                &session,
                transcript,
                &[],
                &[],
            )
            .running()
        };

        assert!(running_of(Status::Running, &empty));
        assert!(running_of(Status::WaitingForYou, &asking));
        assert!(!running_of(Status::WaitingForYou, &settled));
        assert!(!running_of(Status::WaitingForYou, &empty));
        assert!(!running_of(Status::Idle, &asking));
        assert!(!running_of(Status::Idle, &empty));
        assert!(!running_of(Status::Failed, &empty));
    }

    /// The view of `session` in a project with the repositories `api` and `web` below its root.
    fn view_siblings(session: &Session, sessions: &[Session]) -> Option<SiblingDefaults> {
        let mut project = project();
        project.repositories = vec![repository("api", false), repository("web", false)];
        let transcript = Transcript::default();
        SessionViewModel::build(
            &project,
            sessions,
            live(&HashMap::new()),
            session,
            &transcript,
            &[],
            &[],
        )
        .siblings
    }

    fn api_session() -> Session {
        let mut session = session(&project(), 1, Status::Idle, None);
        session.scope = Scope::Repository(RepositoryId::try_from("api").unwrap());
        session
    }

    #[test]
    fn sibling_defaults_follow_the_proposers_workspace() {
        let mut proposer = api_session();
        proposer.workspace = Workspace::Worktree {
            branch: "feature-x".into(),
            base: "main".into(),
            fetched: false,
            path: at("/work/api-wt"),
        };

        let defaults = view_siblings(&proposer, &[]).unwrap();

        assert_eq!(
            defaults.choice,
            BranchChoice {
                mode: BranchMode::Worktree,
                branch: String::new(),
                base: Some("main".into()),
                fetch: false,
                existing: None,
            }
        );
        assert_eq!(defaults.proposer_branch.as_deref(), Some("feature-x"));
        assert_eq!(
            defaults.repository,
            Some(RepositoryId::try_from("api").unwrap())
        );
    }

    #[test]
    fn a_proposer_on_an_existing_branch_gives_a_new_branch_in_the_same_folder() {
        let mut proposer = api_session();
        proposer.workspace = Workspace::ExistingWorktree {
            branch: "feat/y".into(),
            path: at("/work/api-y"),
        };
        let defaults = view_siblings(&proposer, &[]).unwrap();
        assert_eq!(defaults.choice.mode, BranchMode::Worktree);
        assert_eq!(defaults.choice.existing, None);
        assert_eq!(defaults.proposer_branch.as_deref(), Some("feat/y"));

        proposer.workspace = Workspace::ExistingBranch {
            branch: "feat/y".into(),
        };
        let defaults = view_siblings(&proposer, &[]).unwrap();
        assert_eq!(defaults.choice.mode, BranchMode::NewBranch);
        assert_eq!(defaults.choice.existing, None);
        assert_eq!(defaults.proposer_branch.as_deref(), Some("feat/y"));
    }

    #[test]
    fn a_new_branch_proposer_gives_a_new_branch_choice() {
        let mut proposer = api_session();
        proposer.workspace = Workspace::NewBranch {
            branch: "feature-x".into(),
            base: "develop".into(),
            fetched: true,
        };

        let defaults = view_siblings(&proposer, &[]).unwrap();

        assert_eq!(defaults.choice.mode, BranchMode::NewBranch);
        assert_eq!(defaults.choice.base.as_deref(), Some("develop"));
        assert!(defaults.choice.fetch);
    }

    #[test]
    fn a_checked_out_proposer_gives_checked_out_without_base() {
        let defaults = view_siblings(&api_session(), &[]).unwrap();

        assert_eq!(defaults.choice, BranchChoice::default());
        assert_eq!(defaults.proposer_branch, None);
    }

    #[test]
    fn a_project_scoped_proposer_defaults_to_the_first_repository() {
        let proposer = session(&project(), 1, Status::Idle, None);

        let defaults = view_siblings(&proposer, &[]).unwrap();

        assert_eq!(
            defaults.repository,
            Some(RepositoryId::try_from("api").unwrap())
        );
    }

    #[test]
    fn only_plain_sessions_get_sibling_defaults() {
        let mut orchestrator = session(&project(), 1, Status::Idle, None);
        orchestrator.role = Role::Orchestrator;
        let child = child_in(&orchestrator, 2, "API", "/work/api-wt");
        let sessions = [orchestrator.clone(), child.clone()];

        assert_eq!(view_siblings(&orchestrator, &sessions), None);
        assert_eq!(view_siblings(&child, &sessions), None);
    }

    /// A top-level or spawned node at `status` with `children` below it, shown when `expanded`.
    fn node(status: Status, expanded: bool, children: Vec<SessionNode>) -> SessionNode {
        SessionNode {
            id: SessionId::new(),
            title: String::new(),
            status,
            background: 0,
            attention: false,
            delegated: false,
            scope_label: String::new(),
            backend: "claude".into(),
            orchestrator: false,
            usage: None,
            first_prompt: String::new(),
            skill: None,
            active_at: 0,
            expanded,
            children,
            archived: None,
            step: None,
            review_waiting: false,
            awaits_review: false,
            unread: false,
        }
    }

    /// A node at `status` whose workflow step does (`gate`) or does not wait at a gate.
    fn stepped(status: Status, gate: bool, children: Vec<SessionNode>) -> SessionNode {
        SessionNode {
            step: Some(StepCell {
                label: "plan".into(),
                gate_waiting: gate,
            }),
            ..node(status, true, children)
        }
    }

    /// An open project node holding the live `sessions` and the `archived` ones.
    fn project_node(sessions: Vec<SessionNode>, archived: Vec<SessionNode>) -> ProjectNode {
        ProjectNode {
            id: ProjectId::new(),
            name: "work".into(),
            root: at("/work"),
            instruction_files: Vec::new(),
            host: None,
            sessions,
            archived,
            repositories: Vec::new(),
            repository_count: 0,
            cleaning: false,
            fold: Fold::Open,
        }
    }

    /// A tree of two projects. The first holds a live, expanded top-level session with an
    /// expanded child, which holds a grandchild, and a folded top-level session with a child;
    /// its archived list holds one session with a child. The second holds one live session.
    struct Walks {
        tree: TreeModel,
        top: SessionId,
        child: SessionId,
        grandchild: SessionId,
        folded: SessionId,
        hidden: SessionId,
        archived: SessionId,
        archived_child: SessionId,
        other: SessionId,
    }

    fn walks() -> Walks {
        let grandchild = node(Status::Idle, false, Vec::new());
        let child = node(Status::Idle, true, vec![grandchild.clone()]);
        let top = node(Status::Idle, true, vec![child.clone()]);
        let hidden = node(Status::Idle, false, Vec::new());
        let folded = node(Status::Idle, false, vec![hidden.clone()]);
        let archived_child = node(Status::Idle, false, Vec::new());
        let archived = node(Status::Idle, true, vec![archived_child.clone()]);
        let other = node(Status::Idle, false, Vec::new());
        Walks {
            top: top.id.clone(),
            child: child.id.clone(),
            grandchild: grandchild.id.clone(),
            folded: folded.id.clone(),
            hidden: hidden.id.clone(),
            archived: archived.id.clone(),
            archived_child: archived_child.id.clone(),
            other: other.id.clone(),
            tree: TreeModel {
                opening: Vec::new(),
                projects: vec![
                    project_node(vec![top, folded], vec![archived]),
                    project_node(vec![other], Vec::new()),
                ],
            },
        }
    }

    #[test]
    fn find_node_finds_a_live_or_archived_session_at_any_depth() {
        let walks = walks();
        let found = |session: &SessionId| walks.tree.find_node(session).map(|node| &node.id);

        assert_eq!(found(&walks.top), Some(&walks.top));
        assert_eq!(found(&walks.grandchild), Some(&walks.grandchild));
        assert_eq!(found(&walks.hidden), Some(&walks.hidden));
        assert_eq!(found(&walks.archived_child), Some(&walks.archived_child));
        assert_eq!(found(&walks.other), Some(&walks.other));
        assert_eq!(found(&SessionId::new()), None);
    }

    /// What [`TreeModel::ancestors`] finds for `session` in `walks`: the index of its project,
    /// whether it is archived, and the sessions above it.
    fn ancestry(walks: &Walks, session: &SessionId) -> Option<(usize, bool, Vec<SessionId>)> {
        walks.tree.ancestors(session).map(|found| {
            let project = walks
                .tree
                .projects
                .iter()
                .position(|project| project.id == found.project.id)
                .unwrap();
            let above = found.above.iter().map(|node| node.id.clone()).collect();
            (project, found.archived, above)
        })
    }

    #[test]
    fn ancestors_names_the_project_and_the_sessions_above_outermost_first() {
        let walks = walks();

        assert_eq!(ancestry(&walks, &walks.top), Some((0, false, Vec::new())));
        assert_eq!(
            ancestry(&walks, &walks.grandchild),
            Some((0, false, vec![walks.top.clone(), walks.child.clone()]))
        );
        // A session under a folded parent is found too; the walk through the subtree before
        // it leaves nothing behind.
        assert_eq!(
            ancestry(&walks, &walks.hidden),
            Some((0, false, vec![walks.folded.clone()]))
        );
        assert_eq!(
            ancestry(&walks, &walks.archived),
            Some((0, true, Vec::new()))
        );
        assert_eq!(
            ancestry(&walks, &walks.archived_child),
            Some((0, true, vec![walks.archived.clone()]))
        );
        assert_eq!(ancestry(&walks, &walks.other), Some((1, false, Vec::new())));
        assert_eq!(ancestry(&walks, &SessionId::new()), None);
    }

    #[test]
    fn project_of_names_the_project_holding_a_session_at_any_depth() {
        let walks = walks();
        let first = &walks.tree.projects[0].id;
        let second = &walks.tree.projects[1].id;

        assert_eq!(walks.tree.project_of(&walks.grandchild), Some(first));
        assert_eq!(walks.tree.project_of(&walks.hidden), Some(first));
        assert_eq!(walks.tree.project_of(&walks.archived_child), Some(first));
        assert_eq!(walks.tree.project_of(&walks.other), Some(second));
        assert_eq!(walks.tree.project_of(&SessionId::new()), None);
    }

    #[test]
    fn top_level_finds_only_live_or_archived_top_level_sessions() {
        let walks = walks();

        assert_eq!(walks.tree.top_level(&walks.top), Some(&walks.top));
        assert_eq!(walks.tree.top_level(&walks.archived), Some(&walks.archived));
        assert_eq!(walks.tree.top_level(&walks.other), Some(&walks.other));
        assert_eq!(walks.tree.top_level(&walks.child), None);
        assert_eq!(walks.tree.top_level(&walks.archived_child), None);
        assert_eq!(walks.tree.top_level(&SessionId::new()), None);
    }

    #[test]
    fn family_holds_a_top_level_session_and_every_session_below_it() {
        let walks = walks();

        assert_eq!(
            walks.tree.family(&walks.top),
            [
                walks.top.clone(),
                walks.child.clone(),
                walks.grandchild.clone()
            ]
        );
        // Folded children belong to the family too.
        assert_eq!(
            walks.tree.family(&walks.folded),
            [walks.folded.clone(), walks.hidden.clone()]
        );
        assert_eq!(
            walks.tree.family(&walks.archived),
            [walks.archived.clone(), walks.archived_child.clone()]
        );
        assert!(walks.tree.family(&walks.child).is_empty());
        assert!(walks.tree.family(&SessionId::new()).is_empty());
    }

    #[test]
    fn project_sessions_lists_every_session_of_one_project_in_tree_order() {
        let walks = walks();

        assert_eq!(
            walks.tree.project_sessions(&walks.tree.projects[0].id),
            [
                walks.top.clone(),
                walks.child.clone(),
                walks.grandchild.clone(),
                walks.folded.clone(),
                walks.hidden.clone(),
                walks.archived.clone(),
                walks.archived_child.clone(),
            ]
        );
        assert_eq!(
            walks.tree.project_sessions(&walks.tree.projects[1].id),
            std::slice::from_ref(&walks.other)
        );
        assert!(walks.tree.project_sessions(&ProjectId::new()).is_empty());
    }

    #[test]
    fn visible_sessions_skip_folded_rows_and_closed_archives() {
        let mut walks = walks();

        assert_eq!(
            walks.tree.visible_sessions(&HashSet::new()),
            [
                walks.top.clone(),
                walks.child.clone(),
                walks.grandchild.clone(),
                walks.folded.clone(),
                walks.other.clone(),
            ]
        );

        let open = HashSet::from([walks.tree.projects[0].id.clone()]);
        assert_eq!(
            walks.tree.visible_sessions(&open),
            [
                walks.top.clone(),
                walks.child.clone(),
                walks.grandchild.clone(),
                walks.folded.clone(),
                walks.archived.clone(),
                walks.archived_child.clone(),
                walks.other.clone(),
            ]
        );

        walks.tree.projects[0].fold = Fold::Folded;
        assert_eq!(walks.tree.visible_sessions(&open), [walks.other.clone()]);
    }

    #[test]
    fn sessions_showing_counts_live_sessions_at_every_depth_but_delegated_ones() {
        let delegated = SessionNode {
            delegated: true,
            ..node(Status::WaitingForYou, false, Vec::new())
        };
        let child = node(Status::WaitingForYou, false, vec![delegated]);
        let tree = TreeModel {
            opening: Vec::new(),
            projects: vec![
                project_node(
                    vec![node(Status::WaitingForYou, true, vec![child])],
                    vec![node(Status::WaitingForYou, false, Vec::new())],
                ),
                project_node(
                    vec![
                        node(Status::WaitingForYou, false, Vec::new()),
                        node(Status::Running, false, Vec::new()),
                    ],
                    Vec::new(),
                ),
            ],
        };

        assert_eq!(tree.sessions_showing(Status::WaitingForYou), 3);
        assert_eq!(tree.sessions_showing(Status::Running), 1);
        assert_eq!(tree.sessions_showing(Status::Idle), 0);
    }

    #[test]
    fn gates_waiting_counts_live_sessions_waiting_for_you_at_a_gate() {
        let tree = TreeModel {
            opening: Vec::new(),
            projects: vec![
                project_node(
                    vec![stepped(
                        Status::WaitingForYou,
                        true,
                        vec![
                            stepped(Status::WaitingForYou, true, Vec::new()),
                            // At a gate, but not waiting for you: not counted.
                            stepped(Status::Running, true, Vec::new()),
                            // Waiting for you, but not at a gate: not counted.
                            stepped(Status::WaitingForYou, false, Vec::new()),
                            node(Status::WaitingForYou, false, Vec::new()),
                        ],
                    )],
                    vec![stepped(Status::WaitingForYou, true, Vec::new())],
                ),
                project_node(
                    vec![stepped(Status::WaitingForYou, true, Vec::new())],
                    Vec::new(),
                ),
            ],
        };

        assert_eq!(tree.gates_waiting(), 3);
        assert_eq!(
            TreeModel {
                opening: Vec::new(),
                projects: Vec::new()
            }
            .gates_waiting(),
            0
        );
    }

    #[test]
    fn reviews_waiting_counts_sessions_waiting_only_at_a_review() {
        let review = |status, only| SessionNode {
            review_waiting: true,
            awaits_review: only,
            ..node(status, false, Vec::new())
        };
        let tree = TreeModel {
            opening: Vec::new(),
            projects: vec![project_node(
                vec![SessionNode {
                    children: vec![
                        review(Status::WaitingForYou, true),
                        // A review beside another wait: asks you, not counted.
                        review(Status::WaitingForYou, false),
                        // A review, but not waiting for you: not counted.
                        review(Status::Running, true),
                    ],
                    ..review(Status::WaitingForYou, true)
                }],
                Vec::new(),
            )],
        };

        assert_eq!(tree.reviews_waiting(), 2);
        assert_eq!(tree.gates_waiting(), 0);
    }

    #[test]
    fn the_tree_takes_what_the_app_knows_of_each_project_and_the_folders_being_opened() {
        let (cleaning, quiet) = (project(), project());
        let host = HostView {
            host: crate::testing::host("host"),
            state: crate::host::HostState::Connecting,
        };
        let remote = Project {
            root: crate::testing::at_host("host", "/w"),
            ..project()
        };
        let opening = vec![OpeningNode {
            name: "new".into(),
            folder: at("/new"),
        }];

        let tree = TreeModel::build(
            &[cleaning.clone(), quiet.clone(), remote.clone()],
            &[],
            live(&HashMap::new()),
        )
        .with(
            |project| project == &cleaning.id,
            |machine| (machine == remote.root.machine()).then(|| host.clone()),
            opening.clone(),
        );

        let known: Vec<_> = tree
            .projects
            .iter()
            .map(|node| (node.id.clone(), node.cleaning, node.host.clone()))
            .collect();
        assert_eq!(
            known,
            [
                (cleaning.id, true, None),
                (quiet.id, false, None),
                (remote.id, false, Some(host)),
            ]
        );
        assert_eq!(tree.opening, opening);
    }

    #[test]
    fn the_session_view_takes_every_part_the_app_knows() {
        let project = project();
        let session = session(&project, 1, Status::Idle, None);
        let transcript = Transcript::default();
        let child = SessionId::new();
        let permission = ChildPermission {
            child: child.clone(),
            repository: "api".into(),
            permission: PermissionId(3),
            title: "edit".into(),
            options: Vec::new(),
        };
        let approval = ApprovalView {
            proposal: ProposalId::new(),
            pending: true,
            error: None,
        };
        let away = HostView {
            host: crate::testing::host("host"),
            state: crate::host::HostState::Connecting,
        };

        let view = SessionViewModel::build(
            &project,
            &[],
            live(&HashMap::new()),
            &session,
            &transcript,
            &[],
            &[],
        )
        .with(SessionViewParts {
            loading: true,
            load_failed: true,
            approval: Some(approval.clone()),
            child_permissions: vec![permission.clone()],
            resolving_permissions: vec![PermissionId(4)],
            checking_commands: vec![PermissionId(5)],
            resumable: true,
            attachment_dir: Some(PathBuf::from("/store/att")),
            away: Some(away.clone()),
        });

        assert!(view.loading);
        assert!(view.load_failed);
        assert_eq!(view.approval, Some(approval));
        assert_eq!(view.child_permissions, [permission]);
        assert_eq!(view.resolving_permissions, [PermissionId(4)]);
        assert_eq!(view.checking_commands, [PermissionId(5)]);
        assert!(view.resumable);
        assert_eq!(view.attachment_dir, Some(PathBuf::from("/store/att")));
        assert_eq!(view.away, Some(away));
    }

    #[test]
    fn the_session_view_without_parts_shows_none_of_them() {
        let project = project();
        let session = session(&project, 1, Status::Idle, None);
        let transcript = Transcript::default();

        let view = SessionViewModel::build(
            &project,
            &[],
            live(&HashMap::new()),
            &session,
            &transcript,
            &[],
            &[],
        )
        .with(SessionViewParts {
            loading: false,
            load_failed: false,
            approval: None,
            child_permissions: Vec::new(),
            resolving_permissions: Vec::new(),
            checking_commands: Vec::new(),
            resumable: false,
            attachment_dir: None,
            away: None,
        });

        assert!(!view.loading && !view.load_failed && !view.resumable);
        assert_eq!(view.approval, None);
        assert!(view.child_permissions.is_empty() && view.resolving_permissions.is_empty());
        assert!(view.checking_commands.is_empty());
        assert_eq!(view.attachment_dir, None);
    }

    /// A transcript whose tool call touched `/elsewhere/a.rs` and `/store/att/b.png`.
    fn touching_outside() -> Transcript {
        let mut transcript = Transcript::default();
        for (n, path) in ["/elsewhere/a.rs", "/store/att/b.png"].iter().enumerate() {
            transcript.apply(&TranscriptRecord::ToolCall {
                id: ToolCallId::new(format!("call-{n}")),
                title: "edit".into(),
                kind: ToolKind::Edit,
                status: crate::backend::ToolStatus::Completed,
                content: Vec::new(),
                locations: vec![PathBuf::from(path)],
                raw_input: None,
                call_result: None,
                widget: None,
            });
        }
        transcript
    }

    #[test]
    fn the_git_card_takes_the_live_reading_and_the_files_outside_its_boundary() {
        let mut project = project();
        project.repositories.push(repository("api", true));
        let session = session(&project, 1, Status::Idle, None);
        let transcript = touching_outside();
        let boundary = Boundary {
            inside: vec![at("/work")],
            ignored: vec![at("/store/att")],
            home: None,
        };

        let env = EnvViewModel::build(&project, &[], &session, None, &transcript, &[], &[])
            .with_git(&transcript, LiveGit::Checking, || boundary);

        let card = env.git.unwrap();
        assert_eq!(card.live, LiveGit::Checking);
        assert_eq!(card.outside, [at("/elsewhere/a.rs")]);
    }

    #[test]
    fn without_a_git_card_the_boundary_is_not_asked_for() {
        let project = project();
        let session = session(&project, 1, Status::Idle, None);
        let transcript = touching_outside();
        let asked = std::cell::Cell::new(false);

        let env = EnvViewModel::build(&project, &[], &session, None, &transcript, &[], &[])
            .with_git(&transcript, LiveGit::Checking, || {
                asked.set(true);
                Boundary::default()
            });

        assert_eq!(env.git, None);
        assert!(!asked.get());
    }

    #[test]
    fn a_summary_takes_the_cleanup_lines_and_keeps_the_rest() {
        let summary = SessionSummary {
            id: SessionId::new(),
            title: "top".into(),
            project: "work".into(),
            orchestrator: true,
            children: 2,
            status: Status::Running,
            background: 1,
            stops: true,
            cleanup: Vec::new(),
        };
        let line = CleanupView {
            session: SessionId::new(),
            title: "child".into(),
            repository: "api".into(),
            loading: true,
            unavailable: None,
            busy: false,
            worktree: None,
            branch: None,
        };

        let with = summary.clone().with_cleanup(vec![line.clone()]);

        assert_eq!(
            with,
            SessionSummary {
                cleanup: vec![line],
                ..summary
            }
        );
    }
}
