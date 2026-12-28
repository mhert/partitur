//! [`App`], the core's single entry point for the UI.
//!
//! The app is a synchronous struct behind its ports: a [`Backend`] that runs the agents, a
//! [`Store`] it loads the saved state from at start, a [`StoreQueue`] every later write goes
//! through without waiting, a [`Git`] port that asks and changes the project's repositories,
//! and a [`Files`] port every later read of the file system goes through, such as the scan of
//! a folder opened as a project. The UI calls its methods, feeds it the backend's
//! [`BackendEvent`]s, the git port's [`GitEvent`](crate::GitEvent)s, the store queue's
//! [`StoreEvent`]s and the files port's [`FilesEvent`](crate::files::FilesEvent)s, and renders
//! the view-models it returns. A write the store fails is kept in memory all the same; its
//! failure is reported when its event arrives.
//!
//! A session is titled `untitled` until the agent titles it. The prompt of its first turn,
//! typed by the user or given by its orchestrator, is kept whole together with the skill it
//! starts with, and does not change the title; a later prompt never replaces it.
//!
//! Each session's unsent prompt is kept here too, saved when the UI asks and when the app is
//! dropped (`prompt_drafts`).
//!
//! A child's permission request stays the user's to answer, never its orchestrator's. It
//! waits in the child's own session and, until it is settled, in its orchestrator's too.
//!
//! # How the app is built
//!
//! 1. `App` routes. It owns the ports and the components. A public method hands its input to
//!    the component it belongs to, performs the effects that come back, and passes outcomes on
//!    to the components they concern. It decides nothing that depends on domain state.
//! 2. A component owns its state. It is a struct in its own module under `app/`. Its fields
//!    are private to that module, and all the rules about that state are its methods. A
//!    component may be spread over a module and its child modules, which then share its
//!    fields.
//! 3. A component sees no port, no clock and no randomness. It is never handed a `Backend`,
//!    `Git`, `Files`, `StoreQueue`, `Store`, `ConfigFile`, `ProjectSettingsFile`, `Updates`,
//!    `Notifier`, `ToolNotes` or `Clock`. The current time arrives as a value: only the router
//!    reads the clock (a public method may read it more than once), and a component, a query or
//!    a pure function is handed a reading and never reads it. A new id, random or counted, comes
//!    from `Ids`.
//! 4. A component returns effects. What should happen outside the component (a git request, a
//!    store write, a backend command, a notification) is returned as a value of the
//!    component's own effect type. Only the router calls a port. An effect says everything the
//!    router needs to perform it; the router adds no value of its own, such as which focus rule
//!    a notice gets or which key it is withdrawn under. The effects one call returns do not
//!    depend on each other: none of them is wrong to perform because another was refused.
//! 5. Effects are local. Each component has its own small effect type; no effect type is
//!    shared by all components. A plain request to one port, such as `FilesAsk` (a request id
//!    with its queries), is a value several components may return: it has no variants, so it
//!    cannot grow into a shared effect type.
//! 6. A component never changes another. It may be handed a shared reference to another
//!    component and call its read-only methods. It never gets a mutable reference to one, and
//!    it never performs another component's effects. When its result matters elsewhere, it
//!    returns an outcome and the router passes it on. An outcome may ride in the effect list
//!    when its order relative to the port calls matters, as `ConfigEffect::Apply` does.
//! 7. A component owns its pending requests. It records what it is waiting for under the
//!    request id. The router keeps only which component an id belongs to, and routes the
//!    answer back.
//! 8. `impl App` lives only in router modules: `app.rs` and the files under `app/route/`. A
//!    component module does not name `App`.
//! 9. A rule that owns no state is a query. What is derived from several components without
//!    changing any of them (the tree, a view model, which session the scheduler starts next)
//!    is a pure function in its own module under `app/`, or a method of a query struct there
//!    that holds shared references to the components it reads, such as `Standing` (where a
//!    session stands), `NoticeQuery` (where a session stands for its notice), `ToolQuery` and
//!    `ProposalQuery`. It returns a value, changes nothing and returns no effects; when its
//!    answer leads to a change, the router hands that answer to the component that owns the
//!    state. A rule over a stored session that no component holds yet is such a pure function
//!    too: `at_load` tells what a session becomes when the app loads it, and the router reads
//!    its records from the store only when `at_load` asks, and records the notice it answers.
//!    `AtLoad::apply` applies the answer to the stored record before the session enters
//!    `Sessions`; a function of one record changes that record and nothing else.
//!    `family` holds pure functions over a session and the session list: whether an action
//!    may be done to a family, which of its members are at work, told the background tasks by
//!    a closure, and which sessions closing a project stops. `turns` tells the status of a
//!    turn the agent starts, what the record its agent ends it with leaves (`ended_as`), what
//!    becomes of the waiting requests at the end of a turn (`requests_at_end`) and what the end
//!    leaves (`turn_end`); `permissions` tells whose paths wait for the files port
//!    (`path_check`) and what the last answered request and a closed connection leave
//!    (`after_last_answer`, `after_close`), two rules.
//!    `prompting` tells whether the instructions are still due, whether the queued prompts are
//!    held back and what becomes of a prompt at the start of a turn, and builds what goes to an
//!    agent and the transcript: the content of a prompt (`compose_prompt`), the setup a backend
//!    session is opened with (`setup_of`), why a session takes no user prompt
//!    (`prompt_refusal`), the records and the first prompt of a turn, and the notices of a
//!    closed connection and of a skipped instruction file. How a user's prompt closes an open
//!    review is `reviews::decision_of_prompt`, the answer to a confirmed report is
//!    `reported::answer`, and the notice of a switched backend is `configure::switch_notice_for`,
//!    for a session that switches as for a child without an agent that moves. `choices` tells
//!    what reapplying a session's recorded model and effort sends and records, which effort a
//!    settled model change leaves and whether a refused change settles it.
//!    `peers::approved_as` tells how the sessions of an approved proposal start, as children
//!    or as siblings: their parent, first prompt and skill, and the prompt that wakes the
//!    proposer; `configure::child_choices` tells what each runs on. `peers::check_rows` tells
//!    how many rows the approval may have, and `Ran::follow_up` what follows its git work.
//!    `Generated::child_result` is what a child's report tells its parent, and `workflow`
//!    tells whether a session's workflow view is stale and what it and the status become
//!    (`is_stale`, `Refresh`). A new session's role is `orchestrator::role_of`, its folder
//!    `Workspace::folder` and its record `Session::new`.
//!    `ProposalQuery` also tells why a suggestion of a proposal is refused, for one suggestion
//!    (`refused_suggestion`) and as the first refusal among the children of a call
//!    (`refused_children`), and `proposal_options::tool_notes` the note of each session's
//!    proposal tools, which needs no time.
//!    The views are composed by their own modules: `TreeModel::with`, `SessionViewModel::with`
//!    and `EnvViewModel::with_git` add what the app knows beside the records to what `build`
//!    made, the router reading the port values they take first (`Store::attachment_dir`; for
//!    the Git card's `Boundary::of` lazily, only when there is a card); `Transcripts::shown` is
//!    the transcript a view shows and `family::summary` builds the `SessionSummary` the
//!    archive and delete confirmations show.
//!    The rules taken out of the route files last live with what they read. The Git card's session
//!    is `env_cards::target`, and `EnvCards::rechecks_after_turn` tells whether a turn's end reads
//!    it again; `prompting::awaits_context` tells whether a prompt waits for the context;
//!    `workspaces::removal_report` is what a removal that ran or was refused reports.
//!    `reviews::start_commit_notice` is the notice of an unread start commit, `reviews::find_in` a
//!    session with its review, `reviews::approvable` the review approvable now and
//!    `ReviewTab::shown_for` the load shown for a session. `ToolQuery::waits_for` is the transcript
//!    a call waits for, `tools::blank_prompt_refusal` why a blank `send_to_child` is refused,
//!    `tools::child_works` whether a child works and `ProposalQuery::refused_settings` why the
//!    settings of `configure_children` are refused. `Sessions::is_current` tells whether a
//!    session is the selected one and `Sessions::pending_settings` the settings waiting to apply;
//!    `Settings::global_link_opener` is the link opener. `configure::switches` tells whether a
//!    backend switch is refused or changes anything, `configure::check_approval` checks approved
//!    settings rows, `configure::moved_without_agent` and `configure::new_review` are what a move
//!    without an agent and a new review mode record, `ModelEffort::effort_after` what becomes of a
//!    new effort, `configure::IN_TURN_OUTCOME` what applying settings in a turn is called and
//!    `configure::unchanged_outcome` what an approved row that changes nothing is called.
//!    `undecided::settings_proposal` and `undecided::is_pending_in` look up an undecided proposal.
//!    `undecided::is_proposed_in` looks up an undecided proposal of children alone.
//!    `turns::UNSENT_STOP` is what a stop before the prompts went out leaves, `turns::failed_turn`
//!    what a turn failed by a closed connection or an uncreated backend session leaves,
//!    `turns::sends_deferred_after_wake` whether a deferred prompt follows a wake and
//!    `turns::GENERATED_ORIGIN` who a generated turn counts as started by.
//!    `Standing::status_after_decision`, `Standing::status_after_dismissed_question` and
//!    `Standing::status_after_superseded_review` tell the status a session takes once a
//!    decision, a dismissed question or a superseded review leaves it, if it changes.
//!    `transcripts::joined` is what a load builds the transcript from, `transcripts::tool_calls`
//!    what is answered of what waited for a transcript that will not come, and
//!    `probes::reported_options` the options an event reports.
//!    `titles::child_renamed` tells which child a `rename_session` call renames.
//!    `permissions::lapsed` is the record of a lapsed request, `peers::proposed_session` the child
//!    `propose_session` proposes and `Seed::of` what seeds the new-session sheet. On `Session`,
//!    `start_afresh`, `set_title` and `set_model_effort` are what a fresh agent, a title and a
//!    model with its effort record, `ReviewState::close_in` closes a review in a session's
//!    state and `Closing::by_orchestrator` is how an orchestrator's prompt closes a gate.
//!    The router keeps no text of its own: `NEW_SESSION_TITLE` and `RESUMED_NOTICE` live in
//!    `session`, `UNREAD_HISTORY` in `history_marks`, `BEING_APPROVED` in `splits` and
//!    `RESUME_PROMPT` in `prompting`.
//!
//! Every field of `App` is a port, a component or `Ids`. `tool_notes` is a port: a map shared
//! with the tool server's thread, which reads it, and that the app only writes into, whole,
//! when it is handed over, a session is created, the new-session sheet warms a session up, a
//! project is added, or the global settings or a project's settings change. The drawing a
//! tool call asked to show is the component `Drawings`; whether every session has its search
//! file is state of `Transcripts`.
//!
//! The projects, the sessions of every project, the sessions deleted in this process and the
//! current session are one component, `Sessions`, a repository. It keeps the projects and the
//! sessions in the order they were added, each with an index by id, and hands neither out to be
//! changed: a project changes only inside `update_project`, a session only inside `update`, each
//! taking a closure. It never saves by itself; the router saves the project list, or a project's
//! session list, where a change needs it. Other components are handed it only as `&Sessions`.
//!
//! # When a port refuses
//!
//! A port may refuse an effect at once, and the component has returned by then. The router
//! hands the failure back to the component that returned the effect, through a method for that
//! purpose, and performs what that returns; the component treats it as it treats a failure that
//! arrives later as an event.
//!
//! - The effects one call returns are performed in order, all of them, whatever any port
//!   answers. The router never drops the rest of a batch.
//! - A step that depends on an acceptance is a second call. The component returns the first
//!   request alone and remembers what it meant to do next. The router performs it and reports
//!   back with `accepted(&effect)` or `refused(&effect)`, which return further effects that the
//!   router performs the same way. The next request, and its id, exist only once `accepted` has
//!   returned them. A component whose effects never chain has no `accepted`.
//! - Where the public method returns an error on refusal, the router returns the port's error,
//!   mapped as before, after it has performed what `refused` returned. Of several refusals in
//!   one batch the first is returned.
//! - A refusal the component has no use for is dropped in the router, and the component has no
//!   arm for it. Closing a probe session is the example.
//! - An event of the wrong kind for a request the router knows (a failure where an answer was
//!   due) never happens while the port keeps its contract, and changes nothing it could change.
//!   The Env card, the undo and the removal forget the request; the other components ignore the
//!   event and keep waiting for an answer that will not come.
//! - A component draws an id in the call that returns the effect carrying it, never earlier.
//!
//! The files port never refuses at once (`Files::query` returns nothing and answers every
//! request with an event), so a component that only asks the files port has no `accepted` or
//! `refused`. The first use of both is the git side.
//!
//! A value that is read from a port in the middle of a handler, such as `Store::attachment_dir`,
//! is fetched by the router and passed in.
//!
//! # Request ids
//!
//! Every request id comes from one allocator, `Ids`, which `App` owns and hands to components by
//! `&mut`. It keeps one sequence per kind of id and also hands out new session ids
//! (`Ids::session`), project ids (`Ids::project`), proposal ids (`Ids::proposal`), question ids
//! (`Ids::question`) and review ids (`Ids::review`), which are random; that keeps randomness out of
//! the components and lets a direct test see which ids a component took. `Ids` records the owner of
//! each files request id it draws and gives it back once, when the answer arrives, so the router
//! hands the answer to that owner alone (rule 7). A git request id has an owner too: `Hold` for a
//! hold of the queue, and a component's own owner for every request that component asked, which
//! takes the answer itself: `Reports` of `WorkspaceReports`, `StartCommit` and `ReviewRequest` of
//! `ReviewFlow`, `ReviewLoad` of `ReviewTab`, `DraftInspect`, `DraftCheck` and `DraftCreate` of
//! `Draft`, `SplitInspect`, `ApprovalCheck` and `Approve` of `Splits`, `Undo`, `CleanupCheck`,
//! `RemoveCheck` and `Remove` of `Workspaces`, which also owns the files requests of `Cleanup`, and
//! `EnvCheck` of `EnvCards`. The entry leaves in one of two ways: `apply_git_event` takes it when
//! the answer arrives, or the router forgets it for a request the port refused and for a hold when
//! it is released. An answer for an id without an entry is dropped.
//!
//! # What the test checks
//!
//! `tests/architecture.rs` scans source text; it checks names, not what code does.
//!
//! - It reads every source file under `app/` that is not under `app/route/` (the router) and
//!   not named `tests.rs` or `test_support.rs`, the whole file, an inline test module of it
//!   included. It fails one that names, as a whole identifier, `App`, a port trait, `Clock`,
//!   `ToolNotes` or a concrete port type of the crate (`NoUpdates` and its like), or
//!   `files_owner`, `git_owner` or `forget_git` (the methods that take a request's owner out of
//!   `Ids`), or that contains one of these paths: `Instant::now`, `SystemTime::now`,
//!   `Uuid::new_v4`, `rand::`, `.send(` (a component may hold an `Arc<dyn ToolReply>` but never
//!   calls it), and `new` or `default` of `ProjectId`, `ProposalId`, `QuestionId`, `ReviewId`
//!   and `SessionId`, the ids made from a UUID (their `Default` draws one too). A comment line
//!   (one that starts with `//`) is not read. `ids.rs` alone may name `SessionId::new`,
//!   `ProjectId::new`, `ProposalId::new`, `QuestionId::new`, `ReviewId::new` and those three
//!   methods, and nothing else of the list.
//! - It reads `session.rs`, `view_model.rs`, `git_card.rs`, `review.rs` and `orchestrator.rs`,
//!   outside `app/`, which hold rules moved out of the router, the same way, but only the code
//!   before the first `#[cfg(test)]` line, which starts their test module. `project.rs` is not
//!   read: `discover_project` makes the id of the project it finds.
//! - It reads every source file of the crate that is not named `tests.rs` or `test_support.rs`
//!   and is not `app.rs` or under `app/route/`, and fails one with a line, after the attributes
//!   written on it, that starts with `impl` and names `App`.
//!
//! That is the naming half of rules 3 and 8 and the half of rule 3 on randomness and the clock.
//! The scan has limits it keeps: a name brought in under another one (`use X as Y`) is not
//! found, an `impl` header split over two lines is not found, a file named `tests.rs` or
//! `test_support.rs` is never read wherever it lies, and a trailing or block comment is read as
//! code. Tests of the scan feed it source texts and show each failure. That the router only
//! routes (rule 1, and a router function holding no rule inline) is not checked by the scan, nor
//! are the other rules: they are kept by review and by the shape of the signatures. The table
//! of rule 7 that tells which component an id belongs to is built for the files requests and
//! for the git requests; every request at the git port belongs to a component, and a hold
//! belongs to the queue.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use thiserror::Error;

use self::family::{FamilyAction, check_family, closing_stops, members_at_work, restores_anything};
use self::prompt_drafts::PromptDrafts;
use self::workflow::Closing;
use crate::archive::Archived;
use crate::backend::{
    AgentUpdate, ApprovedChild, Backend, BackendError, BackendEvent, ChildOutcome, ConfigCategory,
    ConfigChoice, ConfigOption, Decision, PermissionOption, PromptContent, ProposedChild,
    SentAttachment, ToolKind, TurnOrigin,
};
use crate::child_settings::ProposedSettings;
use crate::clock::Clock;
use crate::config_file::{ConfigFile, NoConfigFile};
use crate::drawing::ToShow;
use crate::file_opener::FileOpener;
use crate::files::{Files, FilesError, ProjectListing};
use crate::git::{Git, GitError};
use crate::git_card::Boundary;
use crate::history_marks::{HistoryMarks, UNREAD_HISTORY};
use crate::host::NotConnected;
use crate::host_links::{HostLinks, NoHostLinks};
use crate::ids::{
    BackendId, BackendInfo, ConfigId, ConfigValueId, HostId, PermissionId, PermissionOptionId,
    ProjectId, ProposalId, RepositoryId, RequestId, SessionId,
};
use crate::instructions::SkippedInstruction;
use crate::link_opener::LinkOpener;
use crate::machine_path::{Machine, MachinePath};
use crate::notifier::{NoNotifier, Notifier};
use crate::orchestrator::{PathDecision, role_of};
use crate::project::Project;
use crate::project_settings_file::{NoProjectSettingsFile, ProjectSettingsFile};
use crate::question::QuestionOutcome;
use crate::record::TranscriptRecord;
use crate::rejection::{PermissionAnswer, Rejection};
use crate::review::{OpenReview, ReviewDecision, ReviewState};
use crate::session::{
    NEW_SESSION_TITLE, RESUMED_NOTICE, ReportedWorkspace, Scope, Session, SessionChoices,
    SessionStart, Status, TitleSource, Workspace,
};
use crate::settings::{GlobalSettings, ProjectSettings};
use crate::store::{Store, StoreCommand, StoreError, StoreEvent, StoreQueue};
use crate::tool_call::{ToolCall, ToolReply};
use crate::tool_notes::ToolNotes;
use crate::transcript::Transcript;
use crate::updates::{NoUpdates, Updates};
use crate::view_model::{
    ChildPermission, EnvViewModel, Live, SessionSummary, SessionViewModel, SessionViewParts,
    TreeModel,
};
use crate::workflow::{Decider, GateCloser};

mod agents;
mod at_load;
mod checkers;
mod choices;
mod configure;
mod contexts;
mod draft;
mod drawings;
mod env_cards;
mod family;
mod files_ask;
mod folders;
mod generated;
mod git_ask;
mod git_queue;
mod host_states;
mod ids;
mod lookups;
mod notice_standing;
mod notices;
mod notifications;
mod opening;
mod peers;
mod permissions;
mod probes;
mod prompt_drafts;
mod prompting;
pub(crate) mod proposal_options;
mod reported;
mod requests;
mod review_flow;
mod review_tab;
mod reviews;
mod route;
mod sessions;
mod settings;
mod settings_cards;
pub(crate) mod settings_dialog;
mod settings_view;
mod shown_images;
mod splits;
mod standing;
#[cfg(test)]
pub(crate) mod test_support;
mod titles;
mod tools;
mod transcripts;
mod turns;
mod undecided;
mod updates;
mod workflow;
mod workspace;
mod workspaces;

use choices::{EffortStep, Reapply, current_value, reapplying, refusal_settles_effort};
use configure::{HandPick, child_choices, picked_by_hand, switched_to, switches};
pub use configure::{NO_CHILD_LEFT, SettingsChoice};
pub use draft::Created;
use draft::{Draft, Launch, LaunchStart, WarmSession};
use generated::Generated;
pub use lookups::FilesAnswers;
use notice_standing::NoticeQuery;
pub use notices::NotifierOutcome;
use notices::SessionNotices;
use peers::{Approved, StartSkill, approved_as};
use permissions::{
    AfterClose, CommandStep, PermissionCall, Permissions, Verdict, after_close, after_last_answer,
    allowing_option, command_step, drop_lasting_grants, own_tool, path_check, verdict,
};
use probes::{reported_options, reporting_backend};
pub use prompting::RESUME_PROMPT;
use prompting::{
    Composed, InstructionParts, PromptStart, closed_notice, compose_prompt, first_prompt,
    held_back, needs_instructions, prompt_refusal, prompt_sent, prompt_start, record_first_prompt,
    recorded_prompt, setup_of, skipped_notice, user_records,
};
use requests::{Opening, Request, Requests, opening};
pub use reviews::{REVIEW_APPROVED, REVIEW_CHANGES_PREFIX};
use splits::Approving;
pub use splits::{Approval, ChildChoice};
use standing::Standing;
use turns::{
    EndWithoutAgent, RequestsAtEnd, TurnFailure, UNSENT_STOP, ended_as, failed_turn,
    requests_at_end, sends_deferred_after_wake, started_status, turn_end,
};
use updates::UpdateCheck;
use workspace::{Planned, planned_workspace, unmade};
pub use workspaces::Cleanup;

/// Why an [`App`] operation failed.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum AppError {
    /// Persisting or loading data failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The backend could not queue a command.
    #[error(transparent)]
    Backend(#[from] BackendError),
    /// A project folder could not be scanned.
    #[error(transparent)]
    Files(#[from] FilesError),
    /// No open project has this id.
    #[error("unknown project {0}")]
    UnknownProject(ProjectId),
    /// No session has this id.
    #[error("unknown session {0}")]
    UnknownSession(SessionId),
    /// The project has no repository with this id.
    #[error("unknown repository {0}")]
    UnknownRepository(RepositoryId),
    /// The operation needs a selected session and none is selected.
    #[error("no session is selected")]
    NoCurrentSession,
    /// The session's backend offers no configuration option of this category.
    #[error("the session offers no {0:?} option")]
    NoSuchConfig(ConfigCategory),
    /// The current session is still running a turn or waiting for a permission answer, so
    /// it takes no prompt until the turn ends or is stopped.
    #[error("a turn is still running; stop it or wait for it to end")]
    TurnInProgress,
    /// No backend is configured, or the default names none of the configured ones.
    #[error("no configured backend matches the default backend")]
    NoBackends,
    /// No configured backend has this id: the session's backend was removed from the
    /// configuration, or a switch named a backend that is not configured.
    #[error("backend {0} is no longer configured; pick another backend for this session")]
    UnknownBackend(BackendId),
    /// The project's machine is a host that is not connected, so no agent can be started or
    /// prompted there.
    #[error(transparent)]
    NotConnected(#[from] NotConnected),
    /// Nothing says how to open the files of a session on this host: neither its repository, nor
    /// its project, nor the host's own entry names a command.
    #[error("set a file opener for {0} in the settings, under Hosts, to open its files")]
    NoFileOpener(HostId),
    /// A file of this computer was to be attached to a session on a host, whose agent cannot read
    /// it there.
    #[error("{file} is on this computer; copy it to {host} and name its path")]
    FileNotOnHost {
        /// The file's name.
        file: String,
        /// The host the session is on.
        host: HostId,
    },
    /// The session's loaded transcript has no undecided proposal with this id: it was
    /// decided already, or never made.
    #[error("no undecided proposal {0}")]
    UnknownProposal(ProposalId),
    /// The children chosen on an approval card cannot be started: there is none, one names
    /// a repository the project lacks, or one has a blank prompt.
    #[error("cannot start these children: {0}")]
    InvalidChildren(String),
    /// The session is archived: it takes no prompt and decides no proposal until it is
    /// restored, and archiving it again changes nothing.
    #[error("session {0} is archived; restore it first")]
    Archived(SessionId),
    /// The session has no design, plan or checkpoint waiting for the user's approval.
    #[error("session {0} has no gate waiting for approval")]
    NoGate(SessionId),
    /// The session has no question waiting for the user's answer.
    #[error("session {0} has no question waiting for an answer")]
    NoQuestion(SessionId),
    /// The session has no review waiting for the user's decision.
    #[error("session {0} has no review waiting for a decision")]
    NoReview(SessionId),
    /// The session is the child of an orchestrator, which archives and restores together
    /// with its children.
    #[error("archive the orchestrator: a child session archives with it")]
    ArchiveChild(SessionId),
    /// The session is the child of an orchestrator, which is deleted together with its
    /// children.
    #[error("delete the orchestrator: a child session is deleted with it")]
    DeleteChild(SessionId),
    /// The operation needs a session being prepared in the new-session sheet, and none is.
    #[error("no new session is being prepared")]
    NoDraft,
    /// The agent of the session being prepared could not start, so the session cannot be
    /// created on it.
    #[error("the agent did not start; pick another backend or cancel")]
    DraftFailed,
    /// The git port could not queue a request.
    #[error(transparent)]
    Git(#[from] GitError),
    /// The branch settings picked in the new-session sheet cannot be used.
    #[error("cannot use these branch settings: {0}")]
    Workspace(String),
    /// The project's `backends` or `models` setting cannot be used: it names a backend that is
    /// not configured or not allowed, or a model entry without its backend. The text is the
    /// reason alone.
    #[error("{0}")]
    ProjectRules(String),
    /// What a create made could not be undone, so a worktree or branch it made may be left
    /// in the repository.
    #[error("could not undo the branch work in {repository}: {error}")]
    Undo {
        /// The repository's name.
        repository: String,
        /// Why the undo could not be queued or failed.
        error: GitError,
    },
    /// A worktree or branch checked for removal when its session was deleted could not be
    /// removed.
    #[error("could not remove the worktree or branch in {repository}: {error}")]
    Cleanup {
        /// The repository's name.
        repository: String,
        /// Why the removal could not be queued or failed.
        error: GitError,
    },
    /// A worktree or branch checked for removal when its session was deleted was kept,
    /// because the repository could not be read again or it no longer is what the delete
    /// sheet showed.
    #[error("kept the worktree or branch in {repository}: {reason}")]
    CleanupKept {
        /// The repository's name.
        repository: String,
        /// What changed, one reason per kept worktree or branch.
        reason: String,
    },
}

/// One attachment of a prompt that was read and copied in the background: the content the
/// agent is sent and the record the transcript keeps of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prepared {
    /// What the agent is sent.
    pub content: PromptContent,
    /// What the transcript shows of it afterwards.
    pub sent: SentAttachment,
}

/// A prompt waiting for its session's backend session to be created or loaded.
#[derive(Debug)]
struct QueuedPrompt {
    /// The user's text, without instructions.
    text: String,
    /// The attachments, already converted.
    attachments: Vec<PromptContent>,
}

/// The state of the application and the operations the UI performs on it.
///
/// Owns its [`Backend`], [`Store`], [`StoreQueue`], [`Git`] and [`Files`] port. Backend
/// outcomes reach it through [`apply_event`](Self::apply_event), git outcomes through
/// [`apply_git_event`](Self::apply_git_event), the store queue's through
/// [`apply_store_event`](Self::apply_store_event) and the files port's through
/// [`apply_files_event`](Self::apply_files_event).
pub struct App {
    /// Every write after start-up, and loads that must see them. Declared first, so it is
    /// dropped first: a queue that finishes its queued writes when dropped has done so before
    /// the backend shuts down.
    queue: Box<dyn StoreQueue>,
    backend: Box<dyn Backend>,
    /// What start-up loads; after that only the path of a session's attachments folder,
    /// which names a folder without touching the disk.
    store: Box<dyn Store>,
    git: Box<dyn Git>,
    /// Every read of the file system after start-up.
    files: Box<dyn Files>,
    /// The folders being opened as projects, in the order they were picked.
    openings: opening::Openings,
    /// Whether the folders new worktrees would go to exist.
    folders: folders::Folders,
    /// What the user interface asked of `files`.
    lookups: lookups::Lookups,
    /// The time, for every stamp the app writes.
    clock: Box<dyn Clock>,
    /// The note of each session's proposal tools, shared with the tool server's thread, which
    /// reads it; the app only writes into it. A port, like the store queue.
    tool_notes: ToolNotes,
    /// The readings of start commits and the `request_review` calls waiting for git.
    review_flow: review_flow::ReviewFlow,
    /// The `report_workspace` calls waiting for git, by the request that serves each.
    workspace_reports: reported::WorkspaceReports,
    /// The load of the Review tab's commits and diff, the latest one only.
    review_tab: review_tab::ReviewTab,
    /// The git requests in flight and holds, with the repositories each keeps busy.
    git_queue: git_queue::GitQueue,
    /// The projects, open and closed, in the order they were first opened, the sessions of
    /// every project, in the order they were created, the selected one and the ones deleted in
    /// this process. A closed project's sessions stay here, so events that arrive after closing
    /// it still apply. Components get it only as `&Sessions`; it never saves by itself.
    sessions: sessions::Sessions,
    /// The state of each session's turn: who started it, taken when it ends; whether the
    /// latest one was stopped or ended as cancelled, until a turn ends otherwise. While it
    /// is, three things send no deferred prompt: the drain when that turn ends, the settling
    /// of a permission request that outlasted it (`settle_permission`) and the loss of the
    /// agent when no turn is open (`close_session`). Everything else that sends one still
    /// does, for example the user answering or cancelling a question, a review release, a
    /// decided proposal, reviving the family (`deliver_waiting`) and the loss of the agent in
    /// an open turn. The state also keeps the prompts Partitur deferred for the session, one
    /// of which goes out each time its turn ends; and the line of settings that applied when a
    /// turn of it ended, taken by the next child result or `child waits` of the session that
    /// goes out to its orchestrator.
    turns: turns::Turns,
    /// The link to each session's agent: its options, whether it is attached, the prompts
    /// waiting for it, a pending model change, its unanswered option changes and its
    /// background tasks.
    agents: agents::Agents,
    /// The transcripts loaded so far, the loads on their way and what waits for them, and
    /// whether every session has its search file.
    transcripts: transcripts::Transcripts,
    /// The latest context of each session that arrived, and the latest read of it on its way.
    contexts: contexts::Contexts,
    /// Each session's proposals of children and of settings that the user has not decided yet.
    undecided: undecided::Undecided,
    /// The global settings, what each machine offers (its configured backends with the one new
    /// sessions run on, its home folder and its temporary folders), and every project's
    /// `settings.toml`.
    settings: settings::Settings,
    /// Backend requests that have not been answered yet.
    requests: Requests,
    /// The permission requests waiting for an answer: those Partitur answers itself, those
    /// waiting for the user, those whose paths are being resolved or whose command is being
    /// checked, and the status a session returns to once they are answered.
    permissions: Permissions,
    /// The approval cards of undecided proposals: what git answered about their children's
    /// repositories, the rows checked last, and the approval in flight or why the last one
    /// failed.
    splits: splits::Splits,
    /// The session being prepared in the new-session sheet, outside `sessions` and the store
    /// until it is created.
    draft: Draft,
    /// The undos at git, the delete sheets and the removals after a delete.
    workspaces: workspaces::Workspaces,
    /// The background sessions that find the models and efforts proposal cards need, by
    /// backend, outside `sessions` and the store, and the models and efforts the agents
    /// reported while they ran.
    probes: probes::Probes,
    /// The hidden sessions that judge the commands orchestrators' allowlists did not pass, by
    /// orchestrator, outside `sessions` and the store.
    checkers: checkers::Checkers,
    /// The rows each undecided settings proposal's card shows, by proposal, as its card last
    /// reported them, whose model lists the probes fetch.
    settings_cards: settings_cards::SettingsCards,
    /// Whether the UI shows the Env tab, and the Git card of each session read since.
    env_cards: env_cards::EnvCards,
    /// Where every request id comes from.
    ids: ids::Ids,
    /// The drawing or picture the last tool call of the selected session asked to show, until
    /// the UI takes it.
    drawings: drawings::Drawings,
    /// The `show_image` calls waiting for the copy of their picture.
    shown_images: shown_images::ShownImages,
    /// The port every desktop notification goes to.
    notifier: Box<dyn Notifier>,
    /// The hub that decides which notices reach the notifier and when.
    notifications: notifications::Notifications,
    /// The reason and notice each session last showed, which the next update is compared with
    /// to see what to post, replace or withdraw.
    notices: SessionNotices,
    /// The check for a newer release of Partitur, off until [`App::set_updates`].
    updates: UpdateCheck,
    /// Where checks for a newer release go; [`NoUpdates`] until [`App::set_updates`].
    updates_port: Box<dyn Updates>,
    /// The hosts the configuration names, and the state of the connection to each.
    host_states: host_states::HostStates,
    /// Where hosts are connected; [`NoHostLinks`] until [`set_hosts`](Self::set_hosts).
    host_links: Box<dyn HostLinks>,
    /// Every session's unsent prompt, and which of them are unsaved.
    prompt_drafts: PromptDrafts,
    /// Where `config.toml` is read and written; [`NoConfigFile`] until
    /// [`set_config_file`](Self::set_config_file).
    config: Box<dyn ConfigFile>,
    /// Where each project's `settings.toml` is read and written; [`NoProjectSettingsFile`]
    /// until [`set_project_settings_file`](Self::set_project_settings_file).
    project_files: Box<dyn ProjectSettingsFile>,
    /// The settings dialog while it shows or its writes are still out, and the error bar text
    /// of a configuration that could not be read.
    settings_editor: settings_dialog::SettingsEditor,
}

impl Drop for App {
    /// Queues every unsaved draft before the fields drop, so the queue, dropped first among
    /// them, still carries it out.
    fn drop(&mut self) {
        self.save_prompt_drafts();
    }
}

impl App {
    /// Restores the projects and sessions the store holds, closed projects included; only
    /// open ones appear in the [`tree`](Self::tree).
    ///
    /// `backends` are the configured backends and `default` the one new sessions run on. A
    /// stored session saved before sessions named their backend is given `default`. The folders
    /// of a stored session are put on the machine its project is on, connected or not. `git` is
    /// the port every git request goes through, `files` the port every later read of the file
    /// system goes through, and `global` the settings from `config.toml` that every project's
    /// settings layer over.
    ///
    /// A session cannot be running after a restart. One stored as running, or as waiting on a
    /// permission request, was in a turn when Partitur closed, and that turn never ended: it
    /// becomes [`Interrupted`](Status::Interrupted) and its transcript gets a notice saying so.
    /// One that was interrupted before stays so. Any other session whose stored workflow view
    /// has a gate open, or that has a question open, still waits for the user and starts
    /// [`WaitingForYou`](Status::WaitingForYou); what is stored with the session decides this,
    /// without reading its history. Every other session starts
    /// [`Idle`](Status::Idle). A project whose sessions changed this way has its session list
    /// saved once, so a later restart neither migrates nor notes them again. The backend is
    /// not asked to resume anything yet.
    ///
    /// The children that wait for their orchestrator are reported to it only by
    /// [`report_waiting_at_start`](Self::report_waiting_at_start), which the UI calls once
    /// the app is loaded.
    ///
    /// `clock` is where the app takes every time it stamps from.
    ///
    /// Each loaded session's saved [`PromptDraft`] is read too; one that cannot be read is
    /// left out, so that session starts with an empty prompt.
    ///
    /// Everything above is read and written through `store` before this returns. Then the
    /// settings still pending for a session, whose turn ended when Partitur closed, are
    /// [applied onto its record](Self::apply_pending_at_load) without starting an agent, but
    /// for a new backend on a host, which waits until that is connected; the session list is
    /// saved through `queue`. Every write after that goes through `queue`
    /// and does not wait for the store: its failure arrives later through
    /// [`apply_store_event`](Self::apply_store_event).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoBackends`] when `backends` is empty or does not contain
    /// `default`, and [`AppError::Store`] when the projects or their sessions cannot be
    /// loaded, an interrupted session's notice cannot be saved, or a changed session list
    /// cannot be saved.
    #[expect(
        clippy::too_many_arguments,
        reason = "each port of the app is handed over on its own"
    )]
    pub fn load(
        backend: Box<dyn Backend>,
        store: Box<dyn Store>,
        queue: Box<dyn StoreQueue>,
        git: Box<dyn Git>,
        files: Box<dyn Files>,
        backends: Vec<BackendInfo>,
        default: BackendId,
        global: GlobalSettings,
        clock: Box<dyn Clock>,
    ) -> Result<Self, AppError> {
        if !settings::lists_backend(&backends, &default) {
            return Err(AppError::NoBackends);
        }
        let projects = store.load_projects()?;
        let mut sessions = sessions::Sessions::default();
        let mut interrupted = HashSet::new();
        for project in &projects {
            let mut loaded: Vec<_> = store
                .load_sessions(project.id.clone())?
                .into_iter()
                .map(|session| session.placed_on(project.root.machine()))
                .collect();
            let mut changed = false;
            for session in &mut loaded {
                let start = at_load::start(session, &default, || {
                    store.load_records(session.project.clone(), session.id.clone())
                })?;
                if let Some(notice) = start.notice() {
                    store.append_record(session.project.clone(), session.id.clone(), notice)?;
                    interrupted.insert(session.id.clone());
                }
                changed |= start.apply(session);
            }
            if changed {
                store.save_sessions(project.id.clone(), &loaded)?;
            }
            sessions.load(loaded);
        }
        let mut settings = settings::Settings::new(global, backends, default);
        for project in &projects {
            settings.set_project(project.id.clone(), read_settings(&*store, &project.id));
        }
        sessions.load_projects(projects);
        let updates = UpdateCheck::new(store.load_dismissed_update().ok().flatten());
        let prompt_drafts = PromptDrafts::new(route::saved_drafts(store.as_ref(), sessions.all()));
        Ok(Self {
            queue,
            backend,
            store,
            git,
            files,
            openings: opening::Openings::default(),
            folders: folders::Folders::default(),
            lookups: lookups::Lookups::default(),
            clock,
            tool_notes: ToolNotes::default(),
            review_flow: review_flow::ReviewFlow::default(),
            workspace_reports: reported::WorkspaceReports::default(),
            review_tab: review_tab::ReviewTab::default(),
            git_queue: git_queue::GitQueue::default(),
            sessions,
            turns: turns::Turns::default(),
            agents: agents::Agents::default(),
            settings,
            requests: Requests::default(),
            permissions: Permissions::default(),
            transcripts: transcripts::Transcripts::default(),
            contexts: contexts::Contexts::default(),
            undecided: undecided::Undecided::default(),
            splits: splits::Splits::default(),
            draft: Draft::default(),
            workspaces: workspaces::Workspaces::default(),
            probes: probes::Probes::new(),
            checkers: checkers::Checkers::default(),
            settings_cards: settings_cards::SettingsCards::default(),
            env_cards: env_cards::EnvCards::default(),
            ids: ids::Ids::new(),
            drawings: drawings::Drawings::default(),
            shown_images: shown_images::ShownImages::default(),
            notifier: Box::new(NoNotifier),
            notifications: notifications::Notifications::new(),
            notices: SessionNotices::new(interrupted),
            updates,
            updates_port: Box::new(NoUpdates),
            host_states: host_states::HostStates::default(),
            host_links: Box::new(NoHostLinks),
            prompt_drafts,
            config: Box::new(NoConfigFile),
            project_files: Box::new(NoProjectSettingsFile),
            settings_editor: settings_dialog::SettingsEditor::new(),
        }
        .apply_pending_at_load())
    }

    /// Applies what the store queue reported. A failed write becomes the
    /// [`AppError::Store`] a failed save has always been, for the UI to show; what it would
    /// have saved stays as it is in memory. A history with skipped lines becomes one too. A load
    /// answers the `read_session` call it was made for, or brings in the session's transcript,
    /// and what waited for it runs then.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Store`] for a [`StoreEvent::Failed`], for a
    /// [`StoreEvent::HistoryDamaged`] and for a transcript that could not be loaded, and the
    /// first error of what waited for a loaded transcript.
    pub fn apply_store_event(&mut self, event: StoreEvent) -> Result<(), AppError> {
        match event {
            StoreEvent::Failed { error, .. } => Err(AppError::Store(owned(error))),
            StoreEvent::HistoryDamaged { path, skipped, .. } => {
                Err(AppError::Store(StoreEvent::damaged_history(path, skipped)))
            }
            StoreEvent::SearchIndexed => {
                self.transcripts.indexed();
                Ok(())
            }
            StoreEvent::Loaded {
                request,
                session,
                records,
            } => match self.transcripts.answered(request, &session) {
                transcripts::Answered::Read(read) => {
                    self.answer_read(&session, read, records);
                    Ok(())
                }
                transcripts::Answered::Transcript(arrived) => {
                    self.transcript_loaded(&session, arrived, records)
                }
                transcripts::Answered::Stale => Ok(()),
            },
        }
    }

    /// Whether every session has its search file: `false` until a
    /// [`StoreEvent::SearchIndexed`] was applied.
    pub fn search_indexed(&self) -> bool {
        self.transcripts.search_indexed()
    }

    /// The backends configured on this computer, in the order [`load`](Self::load) received
    /// them (sorted by id, as the binary passes them). [`backends_of`](Self::backends_of) gives
    /// those of a project.
    pub fn backends(&self) -> &[BackendInfo] {
        self.settings.backends(&Machine::Local)
    }

    /// The backend new sessions of a project on this computer run on.
    pub fn default_backend(&self) -> &BackendId {
        self.settings.local_default()
    }

    /// Closes a project: stops its sessions' turns, takes it out of the tree, deselects its
    /// session and saves the project list.
    ///
    /// Each session that is running or waiting, or whose background tasks still run, is
    /// stopped like [`cancel`](Self::cancel) stops the current one; a session the backend no
    /// longer knows has no turn to stop.
    /// The project counts as closed while its turns are stopped, so a child result they
    /// report waits in its orchestrator's queue instead of starting a turn. The project and
    /// its sessions stay saved, and opening the folder again restores them; closing deletes
    /// nothing. The checkers of its orchestrators are closed, and the requests that waited for
    /// their verdicts are asked of the user.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] when no open project has this id and
    /// [`AppError::Backend`] when a turn cannot be stopped (the project stays open then).
    pub fn close_project(&mut self, project: ProjectId) -> Result<(), AppError> {
        if self.sessions.open_project(&project).is_none() {
            return Err(AppError::UnknownProject(project));
        }
        let turns = closing_stops(&self.sessions, &project, |member| {
            self.background_of(member)
        });
        self.mark_closed(&project, true);
        for session in turns {
            match self.stop_turn(session) {
                Ok(()) | Err(AppError::Backend(BackendError::UnknownSession(_))) => {}
                Err(error) => {
                    self.mark_closed(&project, false);
                    return Err(error);
                }
            }
        }
        self.sessions
            .deselect_in(&project)
            .map_err(AppError::UnknownSession)?;
        self.save_projects();
        self.drop_project_page(&project);
        self.close_checkers_of(&project)?;
        self.sync_probes();
        Ok(())
    }

    /// Archives `session` together with every session below it: they leave the live tree,
    /// keep their transcripts and statuses, and take no turn until they are restored.
    ///
    /// Each of them that is running or waiting, or whose background tasks still run, is stopped
    /// like [`cancel`](Self::cancel) stops the current session, and the turn's end settles its
    /// status as usual; a session the backend no longer knows has no turn to stop. The family
    /// counts as archived while
    /// its turns are stopped, so a child result they report waits in its orchestrator's
    /// queue instead of starting a turn. All of them carry the same archive time. The
    /// current session stays selected.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::ArchiveChild`]
    /// when it is the child of an orchestrator, [`AppError::Archived`] when it is archived already
    /// (nothing changes in these cases) and [`AppError::Backend`] when a turn cannot be stopped
    /// (the family stays live then, and a result held for it meanwhile goes out).
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the public signature takes the id the UI hands over by value"
    )]
    pub fn archive(&mut self, session: SessionId) -> Result<(), AppError> {
        let archived = self.session(&session)?;
        check_family(archived, FamilyAction::Archive)?;
        let project = archived.project.clone();
        let family = self.family(&session);
        let turns = members_at_work(&self.sessions, &family, |member| self.background_of(member));
        self.mark_archived(
            &family,
            Some(Archived {
                at: self.clock.now(),
            }),
        );
        for turn in turns {
            match self.stop_turn(turn) {
                Ok(()) | Err(AppError::Backend(BackendError::UnknownSession(_))) => {}
                Err(error) => {
                    // The stop's error is the one to report; reviving can only fail on the
                    // same store or backend, which the next change runs into again.
                    let _also_failed = self.revive(&project, &family);
                    return Err(error);
                }
            }
        }
        self.save_sessions(&project);
        Ok(())
    }

    /// Takes `family` of `project` live again after archiving it failed half-way: the
    /// sessions stopped so far may have saved the archive mark, so the list is saved again,
    /// and a result a stopped child reported while its orchestrator counted as archived goes
    /// out.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when a held prompt cannot be sent.
    fn revive(&mut self, project: &ProjectId, family: &[SessionId]) -> Result<(), AppError> {
        self.mark_archived(family, None);
        self.save_sessions(project);
        self.deliver_waiting(family)
    }

    /// Sends the oldest prompt Partitur deferred for each session of `family` that is not in
    /// a turn; one still in a turn sends its deferred prompts when that turn ends.
    fn deliver_waiting(&mut self, family: &[SessionId]) -> Result<(), AppError> {
        for member in family {
            self.deliver_next_outside_turn(member)?;
        }
        Ok(())
    }

    /// Restores the archived `session` together with every session below it: they return
    /// to the live tree with the statuses they had, and the prompts Partitur deferred for
    /// them while they were archived go out, oldest first, unless their project is closed; a
    /// session whose stopped turn has not ended yet sends them when it ends. A restored
    /// orchestrator then hears of the children that wait for a decision, which they held for
    /// the user while it was archived, as
    /// [`report_waiting_children`](Self::report_waiting_children) describes. Restoring a live
    /// session changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::ArchiveChild`]
    /// when it is the child of an orchestrator (nothing changes in these cases),
    /// [`AppError::Backend`] when the backend cannot queue a deferred prompt or a waiting child's
    /// report and [`AppError::Store`] when a waiting child's transcript cannot be loaded.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the public signature takes the id the UI hands over by value"
    )]
    pub fn restore(&mut self, session: SessionId) -> Result<(), AppError> {
        let restored = self.session(&session)?;
        check_family(restored, FamilyAction::Restore)?;
        if !restores_anything(restored) {
            return Ok(());
        }
        let project = restored.project.clone();
        let family = self.family(&session);
        self.mark_archived(&family, None);
        self.save_sessions(&project);
        if self.env_cards.rechecks_on_restore(&self.sessions, &family) {
            self.check_env_git();
        }
        self.deliver_waiting(&family)?;
        self.report_waiting_children(&session)
    }

    /// Deletes `session` together with every session below it, live or archived, for good:
    /// they leave the tree and the store, their transcripts included, and their backend
    /// sessions are closed, which ends any turn they are in. While their host is not connected
    /// they have none, so nothing is closed then, and nothing of `cleanup` is removed.
    ///
    /// The project's session list is saved without the family first. Then every member's
    /// backend session is closed and its transcript deleted; a failure there does not stop
    /// the others. Everything Partitur held for the family goes with it: waiting prompts,
    /// permission requests, undecided proposals and the prompts deferred for it, among them
    /// the results its children reported. A deleted current session is deselected. Whatever
    /// the backend still reports for a deleted session is ignored, and a tool call it makes
    /// is answered with `the session was deleted`.
    ///
    /// Once the family is gone, what the user checked in `cleanup` is removed from git in the
    /// background, by force (`git worktree remove --force`, `git branch -D`): only boxes of a
    /// line the latest [`delete_summary`](Self::delete_summary) offered, once git answered
    /// it and while its repository is not busy, so a line still loading or busy removes
    /// nothing (what is checked on a busy line is reported as kept), and neither do
    /// unchecked boxes. A branch checked out elsewhere is never deleted,
    /// and a Worktree session's branch only together with its worktree, unless git no
    /// longer lists that worktree. Each repository with something to remove is read again
    /// first and stays busy from now on until its removal has run, as one request holding
    /// every checked step of the family there in order, each worktree before its branch. A
    /// worktree or branch that no longer is what the sheet showed is kept: a worktree git no
    /// longer lists, that has something else checked out than the sheet showed or another
    /// count of uncommitted files than the sheet showed, a branch whose worktree is kept,
    /// that is gone or checked out elsewhere, and one the sheet showed merged that now is
    /// not. Two limits remain: a branch the sheet showed as not merged is deleted even when
    /// more commits arrived on it since, as git is not asked for its tip, and the agent of a
    /// running session may still write into its worktree between the fresh reading and the
    /// removal, since closing its backend session is only queued. The project's
    /// [`cleaning`](crate::ProjectNode::cleaning) is set until every removal has answered.
    /// Kept items and failed removals are reported by
    /// [`apply_git_event`](Self::apply_git_event).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::DeleteChild`] when it is the child of an orchestrator (nothing changes in
    /// these cases), and after the family is gone the first [`AppError::Backend`] error of
    /// closing a backend session, [`AppError::CleanupKept`] when a checked line's repository
    /// is busy or a checked worktree or branch is in use by another session by then, or
    /// [`AppError::Cleanup`] when the git port cannot queue a removal's reading.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "the public signature takes the id the UI hands over by value"
    )]
    pub fn delete(&mut self, session: SessionId, cleanup: &[Cleanup]) -> Result<(), AppError> {
        let deleted = self.session(&session)?;
        check_family(deleted, FamilyAction::Delete)?;
        let project = deleted.project.clone();
        let family = self.family(&session);
        self.queue.send(StoreCommand::SaveSessions {
            project: project.clone(),
            sessions: self.sessions.of_without(&project, &family),
        });
        let connected = self.check_connected(&session).is_ok();
        let cleanup = if connected { cleanup } else { &[] };
        let confirmed = self.workspaces.confirm(&session, cleanup);
        self.forget(&family);
        let mut first_error = None;
        for member in family {
            if connected && let Err(failure) = self.backend.close_session(member.clone()) {
                first_error.get_or_insert(AppError::from(failure));
            }
            self.queue.send(StoreCommand::Delete {
                project: project.clone(),
                session: member,
            });
        }
        for failure in self.remove_checked(&project, confirmed) {
            first_error.get_or_insert(failure);
        }
        first_error.map_or(Ok(()), Err)
    }

    /// Drops `family` from memory and remembers it as deleted. A prompt generated from a
    /// member always waits for another member: a child's result for its parent, an
    /// orchestrator's prompt for its child.
    fn forget(&mut self, family: &[SessionId]) {
        self.sessions.forget(family);
        self.forget_splits(family);
        self.workspaces.forget(family);
        self.env_cards.forget(family);
        for session in family {
            self.forget_session(session);
            self.forget_prompt_draft(session);
        }
    }

    /// Drops the state of `session`'s turn (who started it, whether the latest one was
    /// stopped or ended as cancelled, the prompts Partitur deferred for it and the line of
    /// applied settings), the link to its agent (its options, whether it is attached, the
    /// prompts waiting for it, a pending model change, its unanswered option changes and its
    /// background tasks), its transcript with its load and what waited for it, its context and
    /// the read of it on its way, its undecided proposals of children and of settings, its
    /// permission requests with the status it returns to once they are answered, its
    /// unanswered backend requests and the cards of its settings proposals, and closes its
    /// checker. The `read_session` calls waiting for a load of the session stay: they are
    /// refused when their load arrives.
    ///
    /// The tool calls that waited for its transcript are answered that the session was deleted.
    fn forget_session(&mut self, session: &SessionId) {
        self.turns.forget(session);
        self.agents.forget(session);
        for call in transcripts::tool_calls(self.transcripts.forget(session)) {
            call.reply.send(Err(tools::DELETED_SESSION.to_owned()));
        }
        self.contexts.forget(session);
        self.undecided.forget(session);
        self.permissions.forget(session);
        self.requests.forget(session);
        self.settings_cards.forget(session);
        self.close_checker(session);
    }

    /// Sends the prompts the user sent to `session` while its transcript loaded or its
    /// context was read, once its agent [takes them](agents::Agents::takes_prompts): it is
    /// attached and no model change waits for the agent's answer.
    ///
    /// # Errors
    ///
    /// As [`send_queued`](Self::send_queued).
    fn send_after_load(&mut self, session: &SessionId) -> Result<(), AppError> {
        if self.agents.takes_prompts(session) {
            return self.send_queued(session);
        }
        Ok(())
    }

    /// Whether prompts wait for `session`'s agent to take them: for the session to be attached
    /// or for the agent to answer a model change.
    fn has_queued(&self, session: &SessionId) -> bool {
        self.agents.has_queued(session)
    }

    /// What the archive confirmation shows for `session`: its title and project, whether it
    /// is an orchestrator, how many sessions below it archive with it, where it stands and
    /// whether archiving stops a turn.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::ArchiveChild`] when it is the child of an orchestrator and
    /// [`AppError::Archived`] when it is archived already, as [`archive`](Self::archive)
    /// does.
    pub fn archive_summary(&self, session: &SessionId) -> Result<SessionSummary, AppError> {
        let summarized = self.session(session)?;
        check_family(summarized, FamilyAction::Archive)?;
        self.summary(summarized)
    }

    /// What the delete confirmation shows for `session`, live or archived: the same as
    /// [`archive_summary`](Self::archive_summary) tells, with whether deleting stops a turn,
    /// and what deleting can also remove from git.
    ///
    /// The [`cleanup`](SessionSummary::cleanup) lines are one per session of the family that
    /// made a worktree or a branch, in family order, all loading at first; a session that
    /// made neither has none. One read-only git request asks, in the background, for each line's
    /// repository, its worktree's uncommitted files and whether its branch is merged into the
    /// base it started from; [`cleanup`](Self::cleanup) has the lines as far as git has
    /// answered, through [`apply_git_event`](Self::apply_git_event). A repository git cannot
    /// read offers nothing, and so does every line when the request cannot be queued. Each
    /// call reads again, and an answer for an earlier call is ignored.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::DeleteChild`] when it is the child of an orchestrator, as
    /// [`delete`](Self::delete) does.
    pub fn delete_summary(&mut self, session: &SessionId) -> Result<SessionSummary, AppError> {
        let summarized = self.session(session)?;
        check_family(summarized, FamilyAction::Delete)?;
        let summary = self.summary(summarized)?;
        self.read_cleanup(session);
        Ok(summary.with_cleanup(self.cleanup(session)))
    }

    /// The summary of the top-level session `summarized` and the sessions below it, as
    /// [`family::summary`] composes it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] when its project does not exist.
    fn summary(&self, summarized: &Session) -> Result<SessionSummary, AppError> {
        let project = self.project(&summarized.project)?;
        Ok(family::summary(
            &self.sessions,
            summarized,
            project,
            |member| self.background_of(member),
        ))
    }

    /// What this process knows of its sessions beyond what is stored, for the view-models,
    /// with the sessions that [wait for their orchestrator](Self::waits_for_orchestrator) in
    /// `delegated` and those that [wait only at a review](Self::awaits_review) in `reviewing`.
    fn live_view<'a>(
        &'a self,
        delegated: &'a HashSet<SessionId>,
        reviewing: &'a HashSet<SessionId>,
    ) -> Live<'a> {
        Live {
            transcripts: &self.transcripts,
            background: &self.agents,
            delegated,
            reviewing,
        }
    }

    /// How many background tasks `session`'s agent runs.
    fn background_of(&self, session: &SessionId) -> usize {
        self.agents.background(session)
    }

    /// Records that `session`'s agent runs `count` background tasks.
    fn set_background(&mut self, session: &SessionId, count: usize) {
        self.agents.background_reported(session, count);
    }

    /// `session` and every session below it, `session` first.
    fn family(&self, session: &SessionId) -> Vec<SessionId> {
        self.sessions.family(session)
    }

    /// Sets the archive mark of every session in `family` in memory; the caller saves.
    fn mark_archived(&mut self, family: &[SessionId], mark: Option<Archived>) {
        self.sessions.archive(family, mark);
    }

    /// [`Standing::is_archived`](crate::app::Standing::is_archived).
    fn is_archived(&self, session: &SessionId) -> Result<bool, AppError> {
        self.standing().is_archived(session)
    }

    /// Marks the project closed or open in memory; the caller saves the project list.
    fn mark_closed(&mut self, project: &ProjectId, closed: bool) {
        self.sessions
            .update_project(project, |marked| marked.closed = closed);
    }

    /// Creates a session in `project`, asks the backend to start it and selects it.
    ///
    /// The session runs on the default backend of the machine the project is on, in the project
    /// root or in the repository's folder, starts
    /// [`Idle`](Status::Idle) and is titled "untitled". It has no backend id until the
    /// backend answers with [`BackendEvent::SessionCreated`]. A project session in a project
    /// with at least two repositories besides its root is an orchestrator.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NotConnected`] while the project's machine is a host that is not
    /// connected, [`AppError::UnknownProject`] or [`AppError::UnknownRepository`] when `project`
    /// or the scope's repository does not exist, [`AppError::Backend`] when the backend cannot
    /// queue the command (no session is created then).
    pub fn new_session(&mut self, project: ProjectId, scope: Scope) -> Result<SessionId, AppError> {
        let machine = self.sessions.machine_of(&project);
        let choices = SessionChoices::opened_on(self.settings.facts(machine)?.default.clone());
        let id = self.create_session(
            project,
            scope,
            None,
            NEW_SESSION_TITLE.into(),
            choices,
            Workspace::CheckedOut,
        )?;
        self.sessions.select(Some(id.clone()));
        Ok(id)
    }

    /// Creates a session in `project` with `parent`, `title` and `choices`, running on the
    /// configured backend `choices.backend` of the project's connected machine and working in
    /// `workspace` (in a worktree's folder for a worktree), and asks the backend to start it,
    /// as [`new_session`](Self::new_session) describes, without selecting it.
    ///
    /// # Errors
    ///
    /// As [`new_session`](Self::new_session), without [`AppError::NotConnected`], which the
    /// caller checks as it asks for the default backend.
    fn create_session(
        &mut self,
        project: ProjectId,
        scope: Scope,
        parent: Option<SessionId>,
        title: String,
        choices: SessionChoices,
        workspace: Workspace,
    ) -> Result<SessionId, AppError> {
        let cwd = workspace.folder(|| self.working_directory(&project, &scope))?;
        let role = role_of(self.project(&project)?, &scope, parent);
        let session = Session::new(SessionStart {
            id: self.ids.session(),
            project,
            scope,
            cwd,
            title,
            role,
            choices,
            workspace,
            created_at: self.clock.now(),
        });
        let request = self.next_request();
        self.backend.new_session(
            request,
            session.id.clone(),
            &session.backend,
            &session.cwd,
            setup_of(&session, self.sessions.parent_title(&session)),
        )?;
        let id = session.id.clone();
        let project = session.project.clone();
        self.requests.sent(request, id.clone(), Request::Create);
        self.transcripts.start_empty(&id);
        self.sessions.add(session);
        self.save_sessions(&project);
        self.refresh_tool_notes();
        Ok(id)
    }

    /// Makes `session` the current session. The first time it is selected its transcript is
    /// loaded in the background: its [view](Self::session_view) shows it
    /// [loading](SessionViewModel::loading) until the load arrives through
    /// [`apply_store_event`](Self::apply_store_event). Selecting it again meanwhile queues no
    /// second load. A load that fails is reported then, and the view says
    /// [the history could not be read](SessionViewModel::load_failed) until something needs
    /// the transcript again; selecting the session is one such thing, and queues a new load.
    /// Selecting it withdraws its desktop notification and those of its children's permission
    /// requests, and counts what it notified for as seen. Selecting it counts its agent
    /// messages as read. The newest thing its agent showed while another session was selected
    /// is queued for [`take_shown`](Self::take_shown) then, or once the transcript is loaded.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists; the current session is
    /// unchanged then.
    pub fn select_session(&mut self, session: SessionId) -> Result<(), AppError> {
        self.start_load(&session)?;
        if self.sessions.read(&session) {
            let project = self.session(&session)?.project.clone();
            self.save_sessions(&project);
        }
        self.notices_opened(&session);
        self.sessions.select(Some(session));
        self.sync_probes();
        self.show_what_waits();
        Ok(())
    }

    /// Builds the session's transcript from `updates`, its stored records. The history
    /// is the record; the view stored with the session is only a cache of it, so a view that
    /// has applied fewer workflow events than the history holds is rebuilt from it and saved.
    /// A permission request it holds that Partitur is not waiting on was left unanswered by a
    /// quit, so it is settled as cancelled in the transcript and the store: the agent that
    /// asked is gone, and an open request would keep the session in a turn it is not in. Its
    /// undecided proposals join the ones the user has not decided, so a proposal made before
    /// a restart still holds its orchestrator.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists; the transcript stays
    /// unloaded then.
    fn load_transcript(
        &mut self,
        id: &SessionId,
        updates: &[TranscriptRecord],
    ) -> Result<(), AppError> {
        let project = self.session(id)?.project.clone();
        self.heal_marks(&project, id, updates);
        let mut transcript = Transcript::from_updates(updates);
        self.refresh_workflow(id, &transcript, updates)?;
        for permission in self.permissions.stale_in(id, &transcript) {
            let lapsed = permissions::lapsed(permission);
            self.append(&project, id.clone(), lapsed.clone());
            transcript.apply(&lapsed);
        }
        for (proposal, children) in transcript.pending_proposals() {
            self.undecided
                .proposed(id, proposal.clone(), children.to_vec());
        }
        for (proposal, children) in transcript.pending_settings_proposals() {
            self.undecided
                .settings_proposed(id, proposal.clone(), children.to_vec());
        }
        self.transcripts.loaded(id, transcript);
        self.notices_loaded(id);
        Ok(())
    }

    /// Sets the session's [history marks](HistoryMarks) to those of `updates`, its whole
    /// history as just loaded, and saves the session list when they differed: marks the
    /// history outgrew, after a crash between a record and the save of the list, a record
    /// the store failed to write or a version that kept no marks, are healed so.
    fn heal_marks(&mut self, project: &ProjectId, id: &SessionId, updates: &[TranscriptRecord]) {
        if self.sessions.heal_marks(id, HistoryMarks::of(updates)) {
            self.save_sessions(project);
        }
    }

    /// What the last tool call asked to show, taken once: `show_svg` or `show_html` from the
    /// selected session queues its drawing, `show_image` its picture once the copy is kept, and
    /// a newer one replaces one nobody took yet. The UI calls this after
    /// [`call_tool`](Self::call_tool) and [`apply_files_event`](Self::apply_files_event) to open
    /// its viewer.
    pub fn take_shown(&mut self) -> Option<ToShow> {
        self.drawings.take()
    }

    /// The selected session, if any.
    pub fn current_session(&self) -> Option<SessionId> {
        self.sessions.current().cloned()
    }

    /// The sessions that are not archived, of every project, in the order the app holds
    /// them. Cheaper than [`tree`](Self::tree) for telling whether sessions came or went.
    pub fn live_sessions(&self) -> Vec<SessionId> {
        self.sessions.live().cloned().collect()
    }

    /// Builds the navigation tree: open projects in the order they were opened, each with
    /// its sessions newest first (children nested under their parent) and its repositories
    /// as discovered. Sessions created within the same second count the later one as newer.
    /// A session's context usage is known once its transcript is loaded: after it was
    /// created or selected in this run. A session that
    /// [waits for its orchestrator](Self::waits_for_orchestrator) is marked
    /// [`delegated`](crate::SessionNode::delegated). The folders being
    /// [opened](Self::open_project) follow as [`opening`](TreeModel::opening).
    pub fn tree(&self) -> TreeModel {
        let (delegated, reviewing) = (self.delegated(), self.reviewing());
        TreeModel::build(
            self.sessions.projects(),
            self.sessions.all(),
            self.live_view(&delegated, &reviewing),
        )
        .with(
            |project| self.workspaces.cleaning(project),
            |machine| self.host_states.on(machine),
            self.openings.nodes(),
        )
    }

    /// Sends a prompt to the current session.
    ///
    /// Blank text does nothing. The first prompt is kept whole,
    /// with the skill it starts with, and leaves the title alone. The prompt that goes to the
    /// backend carries the session's instruction chain as long as the session
    /// has not received it, and an orchestrator's also carries its project block between the
    /// instructions and the text; each instruction file that cannot be read is reported in a
    /// notice. The transcript records the text as typed.
    ///
    /// A session whose backend session is not attached yet (still being created, never
    /// created, or restored from the store) queues the prompt and asks the backend to create
    /// or load it; the prompt goes out once that succeeds. Either way the session becomes
    /// [`Running`](Status::Running).
    ///
    /// A prompt to a session that waits at a gate closes the gate, as decided by the user's
    /// prompt rather than approved; the agent reads the prompt for what to change. The gate
    /// closes only once the backend has taken the command, so a prompt that cannot be queued
    /// leaves it open.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoCurrentSession`] when no session is selected, [`AppError::Archived`]
    /// when the session is archived, [`AppError::NotConnected`] while the session's machine is a
    /// host that is not connected, [`AppError::UnknownBackend`] when the session's backend is no
    /// longer configured, [`AppError::TurnInProgress`] when the session is
    /// [`Running`](Status::Running) or a permission request of its turn waits for an answer (an
    /// orchestrator that waits for you only for the decision on its proposal takes the prompt) and
    /// [`AppError::Backend`] when the backend cannot queue the command (nothing changes in these
    /// cases, and an open gate stays open).
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use partitur_core::testing::{
    ///     Call, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, apply_files, open_project,
    ///     single_claude,
    /// };
    /// use partitur_core::{
    ///     App, BackendEvent, BackendSessionId, GlobalSettings, PromptContent, Scope,
    /// };
    ///
    /// let backend = RecordingBackend::new();
    /// let (backends, default) = single_claude();
    /// let (store, git) = (MemoryStore::new(), Box::new(MemoryGit::new()));
    /// let files = MemoryFiles::new();
    /// files.add_folder("/work/shop");
    /// let global = GlobalSettings::default();
    /// let mut app = App::load(
    ///     Box::new(backend.clone()),
    ///     Box::new(store.clone()),
    ///     Box::new(store),
    ///     git,
    ///     Box::new(files.clone()),
    ///     backends,
    ///     default,
    ///     global,
    ///     Box::new(partitur_core::testing::FixedClock::default()),
    /// )?;
    /// let project = open_project(&mut app, &files, "/work/shop")?;
    /// let session = app.new_session(project, Scope::Project)?;
    /// let calls = backend.calls();
    /// let (request, _, _) = calls.first().and_then(Call::as_new_session).ok_or("no create")?;
    ///
    /// // The backend has not created the session yet, so the prompt waits for it, and for
    /// // the project's instruction files, which the files port reads meanwhile.
    /// app.submit_prompt("Fix the build")?;
    /// app.apply_event(BackendEvent::SessionCreated {
    ///     request,
    ///     session: session.clone(),
    ///     backend_session: BackendSessionId::new("b-1"),
    ///     config: Vec::new(),
    /// })?;
    /// assert!(apply_files(&mut app, &files).is_empty());
    ///
    /// let prompt = Call::Prompt {
    ///     session,
    ///     content: vec![PromptContent::Text("Fix the build".into())],
    /// };
    /// assert_eq!(backend.calls().last(), Some(&prompt));
    /// let view = app.session_view().ok_or("no session")?;
    /// assert_eq!(view.breadcrumb.last().map(String::as_str), Some("untitled"));
    /// assert!(view.running());
    /// # Ok(())
    /// # }
    /// ```
    pub fn submit_prompt(&mut self, text: &str) -> Result<(), AppError> {
        let id = self
            .sessions
            .current()
            .cloned()
            .ok_or(AppError::NoCurrentSession)?;
        self.check_promptable(&id)?;
        if text.trim().is_empty() {
            return Ok(());
        }
        self.start_user_turn(&id, text, Vec::new(), &[])
    }

    /// Submits a prompt to `session`, whichever session is selected, with attachments that
    /// were already read and copied in the background.
    ///
    /// It does what [`submit_prompt`](Self::submit_prompt) does, with the contents of
    /// `prepared` sent after the text in order. The transcript records the text and then, when
    /// `prepared` is not empty, what was sent. A prompt with neither text nor attachments is
    /// ignored.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`submit_prompt`](Self::submit_prompt), including
    /// [`AppError::TurnInProgress`] while the session is in a turn, and
    /// [`AppError::FileNotOnHost`] when the session is on a host and one of `prepared` is not
    /// sent as a picture, so its agent could not read it.
    pub fn submit_prepared(
        &mut self,
        session: &SessionId,
        text: &str,
        prepared: Vec<Prepared>,
    ) -> Result<(), AppError> {
        self.check_promptable(session)?;
        self.check_prepared(session, &prepared)?;
        if text.trim().is_empty() && prepared.is_empty() {
            return Ok(());
        }
        let (contents, sent): (Vec<_>, Vec<_>) = prepared
            .into_iter()
            .map(|prepared| (prepared.content, prepared.sent))
            .unzip();
        self.start_user_turn(session, text, contents, &sent)
    }

    /// Starts a turn the user began with `text` and `attachments`, records what was sent as
    /// attachments when `sent` is not empty and closes the session's open question with the
    /// text. An open review closes too, as [`reviews::decision_of_prompt`] says for the text.
    fn start_user_turn(
        &mut self,
        id: &SessionId,
        text: &str,
        attachments: Vec<PromptContent>,
        sent: &[SentAttachment],
    ) -> Result<(), AppError> {
        let decision = reviews::decision_of_prompt(text);
        self.start_user_turn_closing(id, text, attachments, sent, decision)
    }

    /// [`start_user_turn`](Self::start_user_turn) with the session's open review closed as
    /// `decision` by the user, once the backend has taken the command; the review's close is
    /// recorded before the [records of the user turn](user_records).
    fn start_user_turn_closing(
        &mut self,
        id: &SessionId,
        text: &str,
        attachments: Vec<PromptContent>,
        sent: &[SentAttachment],
        decision: ReviewDecision,
    ) -> Result<(), AppError> {
        self.start_turn(
            id,
            &user_records(text, sent),
            text.to_owned(),
            attachments,
            TurnOrigin::User,
            Some(Closing::by_user(GateCloser::Prompt, decision)),
        )?;
        self.close_question(
            id,
            QuestionOutcome::Answered(text.to_owned()),
            Decider::User,
        )
    }

    /// The folder where the attachments sent in `session` are kept, which nothing has created
    /// until the first one is written.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::Store`] when the store cannot name the folder.
    pub fn attachment_dir(&self, session: &SessionId) -> Result<PathBuf, AppError> {
        let project = self.session(session)?.project.clone();
        Ok(self.store.attachment_dir(project, session.clone())?)
    }

    /// Whether the session takes a user prompt now, as [`prompt_refusal`] tells.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and the refusal
    /// [`prompt_refusal`] answers otherwise.
    fn check_promptable(&self, id: &SessionId) -> Result<(), AppError> {
        let session = self.session(id)?;
        let refusal = prompt_refusal(
            session,
            self.agents.is_attached(id),
            || self.settings.connected(self.machine_of(id)),
            |backend| self.is_configured(id, backend),
            || self.in_turn(id),
        );
        refusal.map_or(Ok(()), Err)
    }

    /// Starts a turn of the session with `text` and `attachments`, started by `origin`, and
    /// records `records` in its transcript, in order and before any notice the turn adds.
    ///
    /// With `closing` set, the session's open gate is closed by the user that way, and its open
    /// review as `closing` says, recorded before `records` and only after the backend has
    /// taken the command, so a command that cannot be queued leaves both open. When the user
    /// closes them, the session's undecided proposals are
    /// [superseded](Self::supersede_proposals) as well.
    ///
    /// The prompt goes to the attached backend session (with the instructions and an
    /// orchestrator's project block as [`submit_prompt`](Self::submit_prompt) describes), or waits
    /// for the backend session to be created or loaded, and while a model change waits for the
    /// agent's answer, for the new model's options or the refusal. A prompt that carries the
    /// instructions also waits for the session's files, which it asks the files port for, so
    /// it takes them as they are now. Each instruction file that cannot be read is reported in
    /// a notice, and the session becomes [`Running`](Status::Running).
    ///
    /// The session's first turn, whatever starts it, keeps its prompt whole as the session's
    /// first prompt, together with the skill it starts with ([`record_first_prompt`]): the
    /// prompt as `records` keep it ([`recorded_prompt`]), which for a wake and for a proposed
    /// session's first prompt is `text` without the tags it is sent in, else `text`. A child's
    /// result and a title proposal, whose records hold no text, would be kept as they are sent,
    /// but neither starts a session's first turn: a session has a child only after a turn in
    /// which it proposed one. A turn is the first
    /// while the session has no first prompt and its transcript holds nothing but notices
    /// ([`first_prompt`]). A session whose transcript already has a conversation (one saved
    /// before first prompts were kept, or whose first prompt was attachments only) keeps an
    /// empty first prompt rather than take a prompt from the middle of it.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and [`AppError::Backend`]
    /// when the backend cannot queue the command (nothing changes then).
    fn start_turn(
        &mut self,
        id: &SessionId,
        records: &[TranscriptRecord],
        text: String,
        attachments: Vec<PromptContent>,
        origin: TurnOrigin,
        closing: Option<Closing>,
    ) -> Result<(), AppError> {
        let kept = recorded_prompt(records).unwrap_or(&text);
        let first = first_prompt(self.session(id)?, kept, || self.has_history(id))?;
        let prompt = QueuedPrompt { text, attachments };
        if needs_instructions(self.session(id)?) {
            self.read_context(id)?;
        }
        let start = prompt_start(
            self.is_attached(id)?,
            self.agents.takes_prompts(id),
            || self.loading(id),
            || self.awaits_context(id),
        );
        let skipped = match start {
            PromptStart::Send => self.send_prompt(id, prompt)?,
            PromptStart::Queue { ask_for_session } => {
                if ask_for_session {
                    self.request_backend_session(id.clone())?;
                }
                self.agents.queue(id, prompt);
                Vec::new()
            }
        };
        if let Some(closing) = closing {
            self.close_gate(id, closing.by, closing.decider)?;
            if let Some(decision) = closing.review {
                self.close_review(id, decision, closing.decider)?;
            }
            if closing.supersedes() {
                self.supersede_proposals(id)?;
            }
        }
        self.turns.started(id, origin);
        // A request still waiting here, such as one whose paths are being checked, belongs to
        // the turn now.
        self.permissions.turn_started(id);
        for record in records {
            self.apply_update(id, record)?;
        }
        self.report_skipped(id, skipped)?;
        self.set_status(id.clone(), Status::Running)?;
        let Some(text) = first else {
            return Ok(());
        };
        self.change_session(id.clone(), |session| record_first_prompt(session, text))
    }

    /// Stops the current session's turn.
    ///
    /// A running turn's waiting permission requests are cancelled first (an agent blocked on
    /// one would never end the turn), then the backend cancels the turn and the session stays
    /// [`Running`](Status::Running) until the turn's end arrives. A prompt that has not gone
    /// out yet, waiting for its backend session or held while a model change is on its way, is
    /// dropped instead and the session becomes [`Idle`](Status::Idle).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NoCurrentSession`] when no session is selected and [`AppError::Backend`]
    /// when the backend cannot queue the command.
    pub fn cancel(&mut self) -> Result<(), AppError> {
        let id = self
            .sessions
            .current()
            .cloned()
            .ok_or(AppError::NoCurrentSession)?;
        self.stop_turn(id)
    }

    /// Stops the turn of every child session of `session` that is in a turn, each as
    /// [`cancel`](Self::cancel) stops the current session's: a running child is cancelled, a
    /// child that waits for the answer to a permission request has the request cancelled
    /// first and then its turn, and a child whose prompt has not gone out yet drops it. A
    /// child that is idle or failed is left alone, and so are the sessions below the
    /// children and `session` itself. Each stopped child reports its turn to `session` as
    /// cancelled.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists (nothing changes then) and
    /// [`AppError::Backend`] when the backend cannot queue a command. A failure ends the call
    /// there: the children stopped before it stay stopped, the others keep running.
    pub fn stop_children(&mut self, session: &SessionId) -> Result<(), AppError> {
        self.session(session)?;
        let children: Vec<SessionId> = self
            .sessions
            .children(session)
            .map(|child| child.id.clone())
            .collect();
        for child in children {
            if self.in_turn(&child)? {
                self.stop_turn(child)?;
            }
        }
        Ok(())
    }

    /// Stops the session's turn as [`cancel`](Self::cancel) describes. A child whose prompt
    /// is dropped before it went out reports its turn to its parent as cancelled; prompts
    /// Partitur deferred for the session stay queued. Until a turn ends otherwise, the drain
    /// when the stopped turn ends, the settling of a permission request that comes later and
    /// the loss of the agent when no turn is open send none of them; other ways to send a
    /// deferred prompt, such as the user answering a question, reviving the family or the
    /// orchestrator's next `send_to_child`, still do.
    fn stop_turn(&mut self, id: SessionId) -> Result<(), AppError> {
        self.turns.stopped(&id);
        if !self.agents.take_queued(&id).is_empty() {
            let EndWithoutAgent {
                status,
                outcome,
                drain,
            } = UNSENT_STOP;
            self.set_status(id.clone(), status)?;
            return self.settle_turn(&id, outcome, drain);
        }
        for (permission, _) in self.permissions.of(&id) {
            self.settle_permission(id.clone(), permission, PermissionAnswer::Cancelled)?;
        }
        self.backend.cancel(id)?;
        Ok(())
    }

    /// Answers a permission request with `option`, or cancels it with `None`.
    ///
    /// The answer goes into the transcript, and once none of its requests is waiting the
    /// session takes the status it had without them: it runs again when they came inside a
    /// running turn. Requests that outlasted their turn's end, or arrived outside a turn,
    /// return it to the status it had then, as
    /// [`restored_status`](Self::restored_status) reads it now, its
    /// [pending settings apply](Self::apply_pending), and the oldest prompt
    /// Partitur deferred for it goes out, unless its latest turn ended as cancelled: a
    /// stopped session stays quiet until the user prompts it. A request that is not waiting
    /// (already answered, settled by the end of its turn, or unknown) is ignored, and so is
    /// any answer but a rejection or a cancel to a request whose paths are still being
    /// resolved: nothing is granted before Partitur has decided the request.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when the backend cannot queue the answer (the request keeps
    /// waiting) or the deferred prompt.
    pub fn answer_permission(
        &mut self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), AppError> {
        if let Some(session) = self.settle_permission(session, permission, option.into())? {
            self.deliver_next(&session)?;
        }
        Ok(())
    }

    /// Answers a permission request as [`answer_permission`](Self::answer_permission) does when
    /// Partitur itself rejects the call, with its rejecting `option` if it offers one, and gives
    /// the agent the `rejection` to read. The transcript records the answer as it records the
    /// user's.
    ///
    /// # Errors
    ///
    /// As [`answer_permission`](Self::answer_permission).
    pub(in crate::app) fn reject_permission(
        &mut self,
        session: SessionId,
        permission: PermissionId,
        option: Option<PermissionOptionId>,
        rejection: Rejection,
    ) -> Result<(), AppError> {
        let answer = PermissionAnswer::Rejected { option, rejection };
        if let Some(session) = self.settle_permission(session, permission, answer)? {
            self.deliver_next(&session)?;
        }
        Ok(())
    }

    /// Settles a permission request with `answer`, as
    /// [`answer_permission`](Self::answer_permission) and
    /// [`reject_permission`](Self::reject_permission) do, but sends no deferred prompt; returns the
    /// session when the answer returned it to the status it had outside a turn and its latest turn
    /// did not end as cancelled, so its next deferred prompt may go out.
    fn settle_permission(
        &mut self,
        session: SessionId,
        permission: PermissionId,
        answer: PermissionAnswer,
    ) -> Result<Option<SessionId>, AppError> {
        let option = answer.option().cloned();
        if !self
            .permissions
            .may_answer(&session, permission, option.as_ref())
        {
            return Ok(None);
        }
        self.backend
            .respond_permission(session.clone(), permission, answer)?;
        self.permissions.answered(&session, permission);
        self.checkers.withdraw(&session, permission);
        let answered = TranscriptRecord::PermissionAnswered {
            id: permission,
            option,
        };
        self.apply_update(&session, &answered)?;
        if self.permissions.any_of(&session) {
            return Ok(None);
        }
        let restored = self.restored_status(&session)?;
        let after = after_last_answer(restored, self.turns.was_stopped(&session));
        self.set_status(session.clone(), after.status)?;
        if after.apply_pending {
            // The turn these requests outlasted is over now: its pending settings apply
            // before the next deferred prompt goes out.
            self.apply_pending(&session)?;
        }
        Ok(after.deliver.then_some(session))
    }

    /// Takes the status the session returns to once none of its permission requests waits,
    /// `None` when they belong to a running turn, before anything is asked of the session. A
    /// remembered status is [read again](crate::app::Standing::reread) as the end of a turn
    /// reads it, so a proposal, gate or question opened or closed while the requests waited
    /// counts.
    fn restored_status(&mut self, session: &SessionId) -> Result<Option<Status>, AppError> {
        let Some(remembered) = self.permissions.returned(session) else {
            return Ok(None);
        };
        self.standing().reread(session, remembered).map(Some)
    }

    /// [`Standing::waits_for_you`](crate::app::Standing::waits_for_you).
    fn waits_for_you(&self, session: &SessionId) -> Result<bool, AppError> {
        self.standing().waits_for_you(session)
    }

    /// The permission requests of the direct children of `orchestrator` that wait for the
    /// user, oldest first by the order they arrived in, each with the child's repository, the
    /// request's title and its options. Answering one with
    /// [`answer_permission`](Self::answer_permission) for the child, here or in the child's
    /// own session, takes it off the list; so does a cancelled or failed end of the child's
    /// turn.
    pub fn child_permissions(&self, orchestrator: &SessionId) -> Vec<ChildPermission> {
        self.permissions.of_children(&self.sessions, orchestrator)
    }

    /// Grants the session's permission requests without asking while `enabled`.
    ///
    /// Enabling it also answers the requests already waiting, by the same rule as new ones:
    /// the first "allow once" option, else the first "allow always" one; a request offering
    /// neither keeps waiting, and so does an orchestrator's command the allowlist did not
    /// pass.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and [`AppError::Backend`]
    /// when an answer cannot be queued.
    pub fn set_auto_allow(&mut self, session: SessionId, enabled: bool) -> Result<(), AppError> {
        if enabled {
            for (permission, options) in self.permissions.grantable_of(&session) {
                if let Some(option) = allowing_option(&options) {
                    self.answer_permission(session.clone(), permission, Some(option))?;
                }
            }
        }
        self.change_session(session, |changed| changed.auto_allow = enabled)
    }

    /// The command a link clicked in the session's transcript is opened with.
    ///
    /// The project's settings are the ones the app holds now: read when the project was loaded
    /// or opened, replaced by every write of the settings dialog and by a valid file the
    /// dialog reads, so an edit there applies to the next link clicked. A hand edit applies
    /// once the dialog next reads the file and it is valid, or at the next start. A repository
    /// session takes `link_opener` from its repository, then the project, then the global
    /// settings; a project session skips the repository.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::Store`] when the project's settings cannot be read or are invalid.
    pub fn link_opener(&self, session: &SessionId) -> Result<LinkOpener, AppError> {
        let session = self.session(session)?;
        let settings = self.project_settings(&session.project)?;
        let repository = session.scope.repository();
        Ok(settings.link_opener(self.settings.global(), repository))
    }

    /// The command a file or folder clicked in the session's transcript is opened with.
    ///
    /// Resolved like [`App::link_opener`], from `file_opener`: the session's repository, then
    /// the project, then the global settings. For a session on a host the host's own entry in the
    /// configuration takes the place of the global settings, whose command and default open files
    /// of this computer.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::Store`] when
    /// the project's settings cannot be read or are invalid and [`AppError::NoFileOpener`] when
    /// nothing names a command for a session on a host.
    pub fn file_opener(&self, id: &SessionId) -> Result<FileOpener, AppError> {
        let session = self.session(id)?;
        let settings = self.project_settings(&session.project)?;
        let repository = session.scope.repository();
        let Machine::Host(host) = self.machine_of(id) else {
            return Ok(settings.file_opener(self.settings.global(), repository));
        };
        settings
            .own_file_opener(repository)
            .or_else(|| self.host_states.file_opener(host))
            .cloned()
            .ok_or_else(|| AppError::NoFileOpener(host.clone()))
    }

    /// The settings the app holds for `project`: read when it was loaded or opened, then
    /// replaced by every file the settings dialog writes, valid or not, and by every valid
    /// file it reads.
    ///
    /// # Errors
    ///
    /// Returns [`StoreError::Unavailable`] with the reason the file could not be read or was
    /// invalid, and the same when the project's settings were never read.
    pub(crate) fn project_settings(
        &self,
        project: &ProjectId,
    ) -> Result<&ProjectSettings, StoreError> {
        self.settings
            .usable_project(project)
            .map_err(StoreError::Unavailable)
    }

    /// Switches the session to the model `value`. Settings an approved proposal keeps
    /// pending for the session on the backend it runs take `value` as their model too, so the
    /// end of its turn does not undo the user's newer choice.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::NoSuchConfig`]
    /// when its backend offers no model option and [`AppError::Backend`] when the backend cannot
    /// queue the command.
    pub fn set_model(&mut self, session: SessionId, value: ConfigValueId) -> Result<(), AppError> {
        self.pick_by_hand(session, HandPick::Model, value)
    }

    /// Switches the session to the reasoning effort `value`. Settings an approved proposal
    /// keeps pending for the session on the backend it runs take `value` as their effort too,
    /// so the end of its turn does not undo the user's newer choice.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::NoSuchConfig`]
    /// when its backend offers no effort option and [`AppError::Backend`] when the backend cannot
    /// queue the command.
    pub fn set_effort(&mut self, session: SessionId, value: ConfigValueId) -> Result<(), AppError> {
        self.pick_by_hand(session, HandPick::Effort, value)
    }

    /// Sends `value`, picked by hand as the session's model or effort as `pick` says, to its
    /// agent, then records it as [`picked_by_hand`] says.
    ///
    /// # Errors
    ///
    /// As [`set_model`](Self::set_model) and [`set_effort`](Self::set_effort).
    fn pick_by_hand(
        &mut self,
        session: SessionId,
        pick: HandPick,
        value: ConfigValueId,
    ) -> Result<(), AppError> {
        self.set_config(&session, pick.category(), &value)?;
        self.change_session(session, |changed| picked_by_hand(changed, pick, value))
    }

    /// Moves the session to the configured backend `backend`.
    ///
    /// The session is detached from its current agent: a create or load still on its way is
    /// forgotten (its answer is ignored when it arrives), waiting permission requests lapse
    /// as cancelled without telling the backend, the backend session id is dropped and the
    /// instructions count as not sent. The old backend's config options and the model and
    /// effort chosen from them are forgotten, since their ids mean nothing to another backend.
    /// The session becomes [`Idle`](Status::Idle) and, when its transcript has entries, a
    /// notice says the new agent remembers none of them. Once that is saved, a backend session
    /// is requested from `backend` right away, so the new agent's options (and with them the
    /// model and effort pickers) arrive before the first prompt; the session stays
    /// [`Idle`](Status::Idle) while the create is pending. The first prompt to the new agent
    /// carries the instructions again. Settings an approved proposal keeps pending for the
    /// session take the new backend too, with the agent's default model and effort, so the
    /// end of its turn does not undo the user's newer choice. Switching to the backend the
    /// session already runs on changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::NotConnected`] while the session's machine is a host that is not
    /// connected, [`AppError::UnknownBackend`] when `backend` is not configured on that machine,
    /// [`AppError::UnknownSession`] when no such session exists, [`AppError::TurnInProgress`] when
    /// the session is [`Running`](Status::Running) or a permission request of its turn waits for an
    /// answer (an orchestrator that waits for you only for the decision on its proposal can
    /// switch), [`AppError::Store`] when the session's transcript cannot be read (nothing changes
    /// in these cases), and [`AppError::Backend`] when the backend cannot queue the create. The
    /// switch has been made and saved by then; the next prompt asks for the backend session again.
    ///
    /// # Examples
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use partitur_core::testing::{
    ///     Call, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, open_project,
    /// };
    /// use partitur_core::{App, BackendId, BackendInfo, GlobalSettings, Scope};
    ///
    /// let (claude, work) = (BackendId::try_from("claude")?, BackendId::try_from("work")?);
    /// let backends = [&claude, &work]
    ///     .map(|id| BackendInfo {
    ///         id: id.clone(),
    ///         name: id.to_string(),
    ///         command: "claude-agent-acp".into(),
    ///     })
    ///     .to_vec();
    /// let backend = RecordingBackend::new();
    /// let (store, git) = (MemoryStore::new(), Box::new(MemoryGit::new()));
    /// let files = MemoryFiles::new();
    /// files.add_folder("/work/shop");
    /// let global = GlobalSettings::default();
    /// let mut app = App::load(
    ///     Box::new(backend.clone()),
    ///     Box::new(store.clone()),
    ///     Box::new(store),
    ///     git,
    ///     Box::new(files.clone()),
    ///     backends,
    ///     claude,
    ///     global,
    ///     Box::new(partitur_core::testing::FixedClock::default()),
    /// )?;
    /// let project = open_project(&mut app, &files, "/work/shop")?;
    /// let session = app.new_session(project, Scope::Project)?;
    ///
    /// app.switch_backend(session, work.clone())?;
    ///
    /// // The new agent is started at once; nothing was said yet, so there is no notice.
    /// assert!(matches!(
    ///     backend.calls().last(),
    ///     Some(Call::NewSession { backend, .. }) if *backend == work
    /// ));
    /// let view = app.session_view().ok_or("no session")?;
    /// assert_eq!(view.backend, work);
    /// assert!(view.entries.is_empty());
    /// assert!(!view.running());
    /// # Ok(())
    /// # }
    /// ```
    pub fn switch_backend(
        &mut self,
        session: SessionId,
        backend: BackendId,
    ) -> Result<(), AppError> {
        self.check_connected(&session)?;
        let changes = switches(
            &backend,
            |wanted| self.is_configured(&session, wanted),
            || self.in_turn(&session),
            || self.session(&session),
        )?;
        if !changes {
            return Ok(());
        }
        let notice = configure::switch_notice_for(&backend, self.has_entries(&session)?);
        self.agents.backend_switched(&session);
        self.requests.forget(&session);
        self.lapse_permissions(&session)?;
        if let Some(notice) = notice {
            self.apply_update(&session, &TranscriptRecord::Notice(notice))?;
        }
        self.change_session(session.clone(), |switched| switched_to(switched, backend))?;
        self.set_status(session.clone(), Status::Idle)?;
        self.request_backend_session(session)
    }

    /// The view of the selected session, or `None` when no session is selected or its
    /// transcript was never asked for. It carries the
    /// [permission requests of the session's children](Self::child_permissions) that wait for
    /// the user. While the transcript loads, the view has no entries and is
    /// [loading](SessionViewModel::loading); after a load that failed it has none and says
    /// so with [`load_failed`](SessionViewModel::load_failed).
    pub fn session_view(&self) -> Option<SessionViewModel<'_>> {
        let session = self.session(self.sessions.current()?).ok()?;
        let project = self.project(&session.project).ok()?;
        let transcript = self.transcripts.shown(&session.id)?;
        let (delegated, reviewing) = (self.delegated(), self.reviewing());
        let view = SessionViewModel::build(
            project,
            self.sessions.all(),
            self.live_view(&delegated, &reviewing),
            session,
            transcript,
            self.config_of(&session.id),
            self.settings.backends(project.root.machine()),
        );
        Some(
            view.with(SessionViewParts {
                loading: self.loading(&session.id),
                load_failed: self.load_failed_for(&session.id),
                approval: self.approval_view(&session.id),
                child_permissions: self.child_permissions(&session.id),
                resolving_permissions: self.permissions.resolving_of(&session.id),
                checking_commands: self.permissions.checking_of(&session.id),
                resumable: self.resumable(&session.id),
                attachment_dir: self
                    .store
                    .attachment_dir(session.project.clone(), session.id.clone())
                    .ok(),
                away: self.away_host(),
            }),
        )
    }

    /// The environment of the selected session, or `None` when no session is selected or its
    /// transcript was never asked for. While the transcript loads, or when its load failed,
    /// what the view takes from it is empty.
    ///
    /// The instruction files are those of the session's latest context, which is read when
    /// the Env tab is shown; until it first arrives the view lists none and says they were
    /// not read yet.
    pub fn env_view(&self) -> Option<EnvViewModel> {
        let session = self.session(self.sessions.current()?).ok()?;
        let project = self.project(&session.project).ok()?;
        let transcript = self.transcripts.shown(&session.id)?;
        let model = EnvViewModel::build(
            project,
            self.sessions.all(),
            session,
            self.context_of(&session.id)
                .map(|context| context.chain.clone()),
            transcript,
            self.config_of(&session.id),
            self.settings.backends(project.root.machine()),
        );
        Some(model.with_git(transcript, self.env_live(&session.id), || {
            let machine = project.root.machine();
            Boundary::of(
                session,
                self.settings.home(machine),
                self.settings.temp_dirs(machine),
                self.store
                    .attachment_dir(session.project.clone(), session.id.clone())
                    .ok(),
            )
        }))
    }

    /// Saves `top` as the folder git resolved the folder of `session` to, when it differs from
    /// the one saved. It is the session's `resolved_cwd`: another spelling of its folder for the
    /// files the Env tab's Git card counts as outside it, kept also while the session is
    /// archived or after a restart, so no path is resolved on the caller's thread. A session
    /// that is gone saves nothing.
    fn keep_folder(&mut self, session: &SessionId, top: MachinePath) {
        let resolved = self
            .sessions
            .update(session, |found| sessions::resolve_into(found, top));
        if let Some((project, true)) = resolved {
            self.save_sessions(&project);
        }
    }

    /// Saves `name` as the first branch seen of `session`, when it works in the repository as
    /// it was checked out and has none yet. It is the session's `seen_branch`, the branch later
    /// readings of the Env tab's Git card are compared with. A session that is gone saves
    /// nothing.
    fn remember_branch(&mut self, session: &SessionId, name: String) {
        let remembered = self
            .sessions
            .update(session, |found| sessions::remember_into(found, name));
        if let Some((project, true)) = remembered {
            self.save_sessions(&project);
        }
    }

    /// Records `start`, the commit its session started from, as the session's start commit
    /// and starts its review state there. A session deleted meanwhile changes nothing.
    ///
    /// # Errors
    ///
    /// Returns the error of recording it.
    fn record_start_commit(&mut self, start: review_flow::StartCommit) -> Result<(), AppError> {
        let review_flow::StartCommit { session, sha } = start;
        if self.session(&session).is_err() {
            return Ok(());
        }
        self.apply_update(
            &session,
            &TranscriptRecord::StartCommit { sha: sha.clone() },
        )?;
        self.change_session(session, |started| {
            ReviewState::start_once(&mut started.review_state, sha);
        })
    }

    /// Opens the review `opening` of `session`, which `to` requested, and answers the call:
    /// an open review is closed as superseded by the user first, and the time is read.
    ///
    /// # Errors
    ///
    /// Returns the error that kept the review from being recorded; the call is answered with
    /// its text.
    fn open_review(
        &mut self,
        session: &SessionId,
        opening: review_flow::Opening,
        to: &Arc<dyn ToolReply>,
    ) -> Result<(), AppError> {
        match self.record_review(session, opening) {
            Ok(()) => {
                to.send(Ok(review_flow::REQUESTED.to_owned()));
                Ok(())
            }
            Err(error) => {
                to.send(Err(error.to_string()));
                Err(error)
            }
        }
    }

    /// Closes an open review of `session` as superseded by the user, and records `opening` as
    /// the review it waits for, requested now.
    ///
    /// # Errors
    ///
    /// Returns the error of recording it.
    fn record_review(
        &mut self,
        session: &SessionId,
        opening: review_flow::Opening,
    ) -> Result<(), AppError> {
        self.close_review(session, ReviewDecision::Superseded, Decider::User)?;
        let review = OpenReview {
            id: opening.id,
            from: opening.from,
            to: opening.to,
            summary: opening.summary,
            requested_at: self.clock.now(),
            rewritten: opening.rewritten,
        };
        let record = TranscriptRecord::ReviewRequested {
            review: review.clone(),
        };
        self.apply_update(session, &record)?;
        let round_start = opening.round_start;
        self.change_session(session.clone(), |reviewed| {
            ReviewState::open_in(&mut reviewed.review_state, round_start, review);
        })
    }

    /// Approves the review `session` waits for: the session is prompted with
    /// [`REVIEW_APPROVED`](reviews::REVIEW_APPROVED) as the user's message, as
    /// [`submit_prompt`](Self::submit_prompt) would send it, and the review closes as approved
    /// by the user once the backend has taken the command, which moves both starts to the
    /// review's end. The prompt closes an open gate and answers an open question as any user
    /// prompt does.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists, [`AppError::Archived`]
    /// when it is archived, [`AppError::NotConnected`] while its machine is a host that is not
    /// connected, [`AppError::UnknownBackend`] when its backend is no longer
    /// configured, [`AppError::TurnInProgress`] when it is in a turn, [`AppError::NoReview`] when
    /// no review is open and [`AppError::Backend`] when the backend cannot queue the command
    /// (nothing changes in these cases, and the review stays open).
    pub fn approve_review(&mut self, session: SessionId) -> Result<(), AppError> {
        self.check_promptable(&session)?;
        if self.review_open(&session).is_none() {
            return Err(AppError::NoReview(session));
        }
        self.start_user_turn_closing(
            &session,
            reviews::REVIEW_APPROVED,
            Vec::new(),
            &[],
            ReviewDecision::Approved,
        )
    }

    /// Whether the review of its commits is all `session` waits for you for: it waits for you
    /// with a review open, and no gate, question, undecided proposal or permission request of
    /// it waits as well. `false` for a session that does not exist.
    #[must_use]
    pub fn awaits_review(&self, session: &SessionId) -> bool {
        self.standing().awaits_review(session)
    }

    /// [`Standing::reviewing`](crate::app::Standing::reviewing).
    fn reviewing(&self) -> HashSet<SessionId> {
        self.standing().reviewing()
    }

    /// Closes the open review of `session`, if it has one, as `decision` by `decider`: records
    /// it and moves the starts of its state. A session with no open review keeps all as it is.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    fn close_review(
        &mut self,
        session: &SessionId,
        decision: ReviewDecision,
        decider: Decider,
    ) -> Result<(), AppError> {
        self.session(session)?;
        let Some(id) = self.review_open(session).map(|open| open.id.clone()) else {
            return Ok(());
        };
        let record = TranscriptRecord::ReviewClosed {
            id,
            decision,
            decider,
        };
        self.apply_update(session, &record)?;
        self.change_session(session.clone(), |reviewed| {
            ReviewState::close_in(&mut reviewed.review_state, decision);
        })
    }

    /// Keeps `report`, which git confirmed, on `session` with the time, saves the session
    /// list, and answers through `to` whether it was recorded or kept already. A session
    /// deleted meanwhile is told so, and nothing is kept.
    fn record_reported(
        &mut self,
        session: &SessionId,
        report: reported::Confirmed,
        to: &Arc<dyn ToolReply>,
    ) {
        let at = self.clock.now();
        let recorded = self.sessions.update(session, |reporter| {
            reporter.add_reported(ReportedWorkspace {
                repository: report.repository,
                branch: report.branch,
                worktree: report.worktree,
                at,
            })
        });
        let Some((project, added)) = recorded else {
            to.send(Err(tools::DELETED_SESSION.to_owned()));
            return;
        };
        self.save_sessions(&project);
        to.send(Ok(reported::answer(added).to_owned()));
    }

    /// Saves the session `launch` hands out, selects it and starts it, returning its id and
    /// the outcome of starting it: a session whose workspace is a worktree starts afresh there
    /// under a new id, as [`start_fresh`](Self::start_fresh) does, and any other session
    /// adopts the warm session, as [`Launch::start`] tells.
    ///
    /// Any session whose workspace is a worktree, made for it or not, runs in that worktree:
    /// the warm session, which started in the repository, is closed and a fresh session starts
    /// in the worktree. Every other session adopts the warm session.
    fn launch(&mut self, launch: Launch) -> (SessionId, Result<(), AppError>) {
        let (session, warm, start) = launch.start(|| self.ids.session());
        // The save itself is queued and cannot fail here.
        let id = self.save_session(session);
        self.sessions.select(Some(id.clone()));
        // Queued before the agent starts, so git reads the head before any turn can commit.
        let queued = self.queue_start_commit(&id);
        let started = match start {
            LaunchStart::Fresh => self.start_fresh(warm, id.clone()),
            LaunchStart::Adopt => self.adopt(warm),
        };
        (id, started.and(queued))
    }

    /// Starts the created session `id` afresh in its folder and selects it, closing `warm`,
    /// the warm session of the sheet, as [`discard_draft`](Self::discard_draft) does.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when the warm session cannot be closed or the fresh one
    /// cannot be requested; the session exists all the same.
    fn start_fresh(&mut self, warm: WarmSession, id: SessionId) -> Result<(), AppError> {
        self.folders.hide(&folders::Owner::Draft);
        self.forget(std::slice::from_ref(&warm.id));
        let closed = self.backend.close_session(warm.id);
        self.transcripts.start_empty(&id);
        self.sessions.select(Some(id.clone()));
        let requested = self.request_backend_session(id);
        closed.map_err(AppError::from).and(requested)
    }

    /// Adds `session` to the session list and queues its save, returning its id.
    fn save_session(&mut self, session: Session) -> SessionId {
        let (id, project) = (session.id.clone(), session.project.clone());
        self.sessions.add(session);
        self.save_sessions(&project);
        self.refresh_tool_notes();
        id
    }

    /// Takes over `warm`, the warm session of the created session, as
    /// [`create_from_draft`](Self::create_from_draft) describes.
    ///
    /// Create adopts the warm session as the real one under the same id: it is saved,
    /// selected and, once the agent has answered, attached with its options and the updates
    /// it reported so far (a title among them names the session, as an agent's title does).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when a choice cannot be sent.
    fn adopt(&mut self, warm: WarmSession) -> Result<(), AppError> {
        self.folders.hide(&folders::Owner::Draft);
        let id = warm.id;
        self.transcripts.start_empty(&id);
        let Some(agent) = warm.agent else {
            self.requests.sent(warm.request, id, Request::Create);
            return Ok(());
        };
        let change = agent.model_change();
        let draft::Agent { config, switching } = agent;
        self.store_config(&id, config);
        if let Some((model, running)) = change {
            self.agents.change_on_its_way(&id, model, running);
        }
        self.agents.attached(&id);
        for update in warm.held {
            match update {
                TranscriptRecord::Title(title) => self.apply_agent_title(&id, title)?,
                update => self.apply_update(&id, &update)?,
            }
        }
        self.reapply_choices(&id, switching.is_some())
    }

    /// Applies something the backend reported.
    ///
    /// [`BackendEvent::SessionCreated`] and [`BackendEvent::SessionLoaded`] store the
    /// session's config options (the former also its backend id), settle the request and
    /// send the prompts that were waiting for the session.
    ///
    /// [`BackendEvent::RequestFailed`] for a load starts a fresh backend session instead:
    /// the agent forgets the earlier turns, so the instructions are sent again and a notice
    /// says so; the waiting prompts go to the fresh session. A failed create marks the
    /// session [`Failed`](Status::Failed), drops its waiting prompts and tells the user why in
    /// a notice. So does a load that failed because the session's host is not connected: the
    /// agent has forgotten nothing, and the next prompt loads the same backend session again.
    ///
    /// Any of these three for a request that is no longer pending (the session was switched
    /// to another backend meanwhile) is ignored.
    ///
    /// [`BackendEvent::SessionClosed`] detaches the session: its waiting permission requests
    /// lapse as cancelled, a notice says why, a running or waiting session becomes
    /// [`Failed`](Status::Failed), and the next prompt loads the stored backend session again.
    ///
    /// [`BackendEvent::Update`] goes into the store and then the session's transcript, except
    /// [`AgentUpdate::RunningBackground`], which only sets the session's running background
    /// tasks in memory (they end with the agent's process, so they are never stored). In an
    /// orchestrator session a permission request for one of Partitur's own tools, or to read
    /// only files inside the worktrees of its children (links resolved), is allowed when it
    /// offers an allowing option, and one that would edit, delete, move or execute is
    /// rejected (cancelled when it offers no rejection) with a notice saying so, except an
    /// edit only inside its free folders. A read or an edit naming paths is decided once
    /// the files port has resolved them, and waits until then without being granted
    /// (see [`apply_files_event`](Self::apply_files_event)); every other one is decided at
    /// once. Any other permission request
    /// makes the session [`WaitingForYou`](Status::WaitingForYou), or
    /// with auto-allow is answered at once with the first "allow once" option (else the first
    /// "allow always" one); the end of a turn makes it [`Idle`](Status::Idle), a failure
    /// [`Failed`](Status::Failed), and the end settles its waiting permission requests as
    /// [`end_turn`](Self::end_turn) describes. New config
    /// options replace the session's and set its model and effort to their current values.
    /// A config change the agent rejected, when it is the latest pick for its option, puts that
    /// option back to the value the agent reported last and records it, leaving other changes
    /// on their way alone, so prompts held for a model change go out on the model the agent
    /// still runs; the transcript shows every rejection as a notice.
    /// A turn the agent starts without a prompt makes the session
    /// [`Running`](Status::Running) and is recorded in the transcript; the same signal while
    /// the session is already in a turn is ignored, since that turn is already running. While
    /// only requests that outlasted a turn, or came after it, wait, it starts a turn they then
    /// belong to: the session waits for you until they are answered, and then runs on.
    ///
    /// An update or a close for a session that is not attached comes from a connection the
    /// session no longer uses (it switched backends, or its connection already closed) and
    /// is ignored.
    ///
    /// [`BackendEvent::ToolReported`] is a tool its agent was answered for already. It is
    /// handled as [`call_tool`](Self::call_tool) handles a call, but nobody gets the answer: a
    /// refusal is only logged.
    ///
    /// Any event for a session deleted, or a warm session discarded or a probe closed or
    /// forgotten, in this process is ignored. An event of a background agent that fetches
    /// model lists (a probe) goes to the probe alone and never fails. An event of a hidden
    /// session that judges an orchestrator's commands (a checker) goes to the checkers alone,
    /// and one of a checker closed or dropped is ignored. An event for the warm
    /// session of the [session being prepared](Self::prepare_session) updates the draft
    /// instead: the answer to its create makes it ready, and sets the wanted model on it where
    /// the agent lists that model but runs another, or makes it failed; a close fails it, new
    /// config options replace its options once it is ready, a rejected change to the latest
    /// model picked puts back the model the agent runs, and any other update and the rejection
    /// are held until the session is created.
    ///
    /// An orchestrator whose turn ends while one of its proposals is undecided waits for you
    /// instead of being idle.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the event names a session that does not exist and
    /// [`AppError::Backend`] when a follow-up command cannot be queued.
    pub fn apply_event(&mut self, event: BackendEvent) -> Result<(), AppError> {
        let outcome = self.take_event(event);
        self.sync_probes();
        outcome
    }

    /// Applies `event` as [`apply_event`](Self::apply_event) describes, before the probes
    /// are synced with what it changed.
    ///
    /// # Errors
    ///
    /// As [`apply_event`](Self::apply_event).
    fn take_event(&mut self, event: BackendEvent) -> Result<(), AppError> {
        if self.sessions.is_deleted(event_session(&event)) {
            return Ok(());
        }
        self.remember_reported_options(&event);
        if self.is_probe(event_session(&event)) {
            return self.probe_event(event);
        }
        if self.is_draft(event_session(&event)) {
            return self.draft_event(event);
        }
        if self.checkers.is_checker(event_session(&event)) {
            return self.checker_event(event);
        }
        match event {
            BackendEvent::SessionCreated {
                request,
                session,
                backend_session,
                config,
            } => {
                if self.settle(request, &session)?.is_none() {
                    return Ok(());
                }
                self.change_session(session.clone(), |created| {
                    created.backend_session = Some(backend_session);
                })?;
                self.attach(&session, config)
            }
            BackendEvent::SessionLoaded {
                request,
                session,
                config,
            } => match self.settle(request, &session)? {
                Some(_) => self.attach(&session, config),
                None => Ok(()),
            },
            BackendEvent::Update { session, update } => {
                if !self.is_attached(&session)? {
                    return Ok(());
                }
                if self.standing().ignores(&session, &update)? {
                    return Ok(());
                }
                if let AgentUpdate::Title(title) = update {
                    return self.apply_agent_title(&session, title);
                }
                if let AgentUpdate::RunningBackground(count) = update {
                    self.set_background(&session, count);
                    return Ok(());
                }
                let mut update = update;
                drop_lasting_grants(&mut update, self.session(&session)?.role.is_orchestrator());
                let record = TranscriptRecord::from(update);
                self.apply_update(&session, &record)?;
                self.react(&session, record)
            }
            BackendEvent::SessionClosed { session, error } => {
                if !self.is_attached(&session)? {
                    return Ok(());
                }
                self.close_session(&session, &error.to_string())
            }
            BackendEvent::RequestFailed {
                request,
                session,
                error,
            } => match self.settle(request, &session)? {
                Some(Request::Load) => self.load_refused(&session, error.to_string()),
                Some(Request::Create) => self.fail_session(&session, error.to_string()),
                None => Ok(()),
            },
            BackendEvent::ToolReported { session, tool } => self.tool_reported(session, tool),
        }
    }

    /// Handles a session's tool call and answers it through the call's reply.
    ///
    /// Any session may report its workflow; the report is recorded and answered with the text
    /// that tells the agent whether to stop. The tools below are an orchestrator's.
    /// `propose_children` records the proposal and `send_to_child` prompts the child (or queues the
    /// prompt while the child is busy) and records the prompt in the orchestrator's transcript;
    /// `list_children` lists the orchestrator's children, `cancel_child` stops a child's current
    /// turn and `get_child_result` returns a child's last final message with its status; a call
    /// that is not valid is answered with the reason and changes nothing. A call from a session
    /// deleted in this process is answered with `the session was deleted`, one from the warm
    /// session of the [session being prepared](Self::prepare_session) with `unknown session`. A
    /// call whose handling fails is answered with the failure's text before the failure is
    /// returned. Whether the caller still waits is checked when the call is taken up; a call nobody
    /// waits for any more changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::Backend`] when a prompt cannot be queued.
    pub fn call_tool(&mut self, call: ToolCall) -> Result<(), AppError> {
        self.tool_call_received(call)
    }

    /// Folds an open project in the tree, or opens a folded one, and saves the project list.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownProject`] when no such project exists.
    pub fn toggle_project(&mut self, project: ProjectId) -> Result<(), AppError> {
        if self
            .sessions
            .update_project(&project, |found| found.fold = found.fold.toggled())
            .is_none()
        {
            return Err(AppError::UnknownProject(project));
        }
        self.save_projects();
        Ok(())
    }

    /// Shows the children below a session in the tree, or hides them, and saves the session
    /// list. The session's last activity is left alone.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    pub fn toggle_children(&mut self, session: SessionId) -> Result<(), AppError> {
        self.change_session(session, |toggled| {
            toggled.children = toggled.children.toggled();
        })
    }

    /// Gives the session the title the user typed, ignoring surrounding whitespace, so an
    /// agent's title never replaces it. A blank title changes nothing.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    pub fn rename_session(&mut self, session: SessionId, title: &str) -> Result<(), AppError> {
        self.session(&session)?;
        let title = title.trim();
        if title.is_empty() {
            return Ok(());
        }
        self.change_session(session, |renamed| {
            renamed.set_title(title.to_owned(), TitleSource::Given);
        })
    }

    fn project(&self, id: &ProjectId) -> Result<&Project, AppError> {
        self.sessions
            .project(id)
            .ok_or_else(|| AppError::UnknownProject(id.clone()))
    }

    fn session(&self, id: &SessionId) -> Result<&Session, AppError> {
        self.sessions
            .get(id)
            .ok_or_else(|| AppError::UnknownSession(id.clone()))
    }

    /// Applies `change` to the session and saves its project's session list.
    fn change_session(
        &mut self,
        id: SessionId,
        change: impl FnOnce(&mut Session),
    ) -> Result<(), AppError> {
        let Some((project, ())) = self.sessions.update(&id, change) else {
            return Err(AppError::UnknownSession(id));
        };
        self.save_sessions(&project);
        Ok(())
    }

    /// Sets the session's status and stamps its last activity with the current time.
    fn set_status(&mut self, id: SessionId, status: Status) -> Result<(), AppError> {
        let now = self.clock.now();
        self.change_session(id, |session| {
            session.status = status;
            session.last_activity = now;
        })
    }

    /// Names the session `title` when its title is [derived](TitleSource::Derived). The title
    /// is not part of the transcript, so it is only saved with the session list.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    fn apply_agent_title(&mut self, session: &SessionId, title: String) -> Result<(), AppError> {
        if !titles::takes_agent_title(self.session(session)?) {
            return Ok(());
        }
        self.change_session(session.clone(), |named| named.title = title)
    }

    /// Whether the session is attached: its backend session was created or loaded by this
    /// process, and it has neither closed nor switched backends since.
    fn is_attached(&self, id: &SessionId) -> Result<bool, AppError> {
        self.session(id)?;
        Ok(self.agents.is_attached(id))
    }

    /// Whether the session's transcript has at least one entry, by the session's
    /// [history marks](HistoryMarks::has_entries); no history is read.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] for an unknown session and [`AppError::Store`]
    /// when its history could not be read when it was loaded.
    fn has_entries(&self, id: &SessionId) -> Result<bool, AppError> {
        Ok(self.marks(id)?.has_entries)
    }

    /// Whether the session's transcript holds anything besides notices: a prompt, an answer
    /// or another sign of a conversation, by the session's
    /// [history marks](HistoryMarks::has_history); no history is read.
    ///
    /// # Errors
    ///
    /// As [`has_entries`](Self::has_entries).
    fn has_history(&self, id: &SessionId) -> Result<bool, AppError> {
        Ok(self.marks(id)?.has_history)
    }

    /// The marks of the session's history.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] for an unknown session and [`AppError::Store`]
    /// when the store could not read its history to fill them in when it loaded the session.
    fn marks(&self, id: &SessionId) -> Result<&HistoryMarks, AppError> {
        self.session(id)?
            .history
            .as_ref()
            .ok_or_else(|| AppError::Store(StoreError::Unavailable(UNREAD_HISTORY.into())))
    }

    /// Whether `backend` is one of the backends configured on the machine `session` runs on.
    fn is_configured(&self, session: &SessionId, backend: &BackendId) -> bool {
        self.settings.has_backend(self.machine_of(session), backend)
    }

    fn config_of(&self, session: &SessionId) -> &[ConfigOption] {
        self.agents.options(session)
    }

    /// [`Project::folder_of`] of `project`.
    fn working_directory(
        &self,
        project: &ProjectId,
        scope: &Scope,
    ) -> Result<MachinePath, AppError> {
        self.project(project)?
            .folder_of(scope)
            .map_err(AppError::UnknownRepository)
    }

    fn next_request(&mut self) -> RequestId {
        self.ids.request()
    }

    /// Asks the session's backend to load its stored backend session, or to create one when
    /// it has none, unless a request for the session is already pending. The request is
    /// recorded as pending under `id`.
    fn request_backend_session(&mut self, id: SessionId) -> Result<(), AppError> {
        if self.requests.any_for(&id) {
            return Ok(());
        }
        let request = self.next_request();
        let session = self.session(&id)?;
        let setup = setup_of(session, self.sessions.parent_title(session));
        let opening = opening(session);
        match opening {
            Opening::Load(backend_session) => self.backend.load_session(
                request,
                id.clone(),
                &session.backend,
                backend_session,
                &session.cwd,
                setup,
            )?,
            Opening::Create => {
                self.backend.new_session(
                    request,
                    id.clone(),
                    &session.backend,
                    &session.cwd,
                    setup,
                )?;
            }
        }
        let kind = opening.request();
        self.requests.sent(request, id, kind);
        Ok(())
    }

    /// Takes the answered `request` off the pending ones and returns what it asked for, or
    /// `None` when it is no longer pending.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when `session` does not exist.
    fn settle(
        &mut self,
        request: RequestId,
        session: &SessionId,
    ) -> Result<Option<Request>, AppError> {
        self.session(session)?;
        Ok(self.requests.answered(request))
    }

    /// Completes a successful create or load: the session is attached, its context is read
    /// unless a read is on its way, its config options are stored, the model and effort it
    /// recorded are re-applied as [`reapply_choices`](Self::reapply_choices) describes, and its
    /// waiting prompts are sent, unless a model change went out: then they wait for the
    /// options of the new model, and unless they wait for the context.
    fn attach(&mut self, session: &SessionId, config: Vec<ConfigOption>) -> Result<(), AppError> {
        self.store_config(session, config);
        self.agents.attached(session);
        self.ensure_context_read(session)?;
        self.reapply_choices(session, false)?;
        if self.agents.takes_prompts(session) {
            self.send_queued(session)?;
        }
        self.change_session(session.clone(), |_| {})
    }

    /// Sends the prompts waiting for the session, in order, unless its transcript is loading
    /// or the first of them carries the instructions and the session's context is not read:
    /// they wait for the load or the read then.
    fn send_queued(&mut self, session: &SessionId) -> Result<(), AppError> {
        if held_back(self.loading(session), || self.awaits_context(session)) {
            return Ok(());
        }
        for prompt in self.agents.take_queued(session) {
            let skipped = self.send_prompt(session, prompt)?;
            self.report_skipped(session, skipped)?;
        }
        Ok(())
    }

    /// Sends the session's recorded model and effort to the backend where its config options
    /// list the value among their choices and report another current value. A recorded value
    /// the option does not list is replaced by the option's current value in memory, without
    /// telling the backend; the caller saves. A category the backend does not offer is left
    /// alone.
    ///
    /// The agent lists only the efforts of its current model. So while a model change is on
    /// its way, because `switching` says one is or because this sends one, the options still
    /// list the old model's efforts: the recorded effort is kept as it is and applied when
    /// the options for the new model arrive, as [`replace_config`](Self::replace_config)
    /// describes. [`reapplying`] decides all of it; this sends what it says, the model first,
    /// and marks whether the effort waits.
    fn reapply_choices(&mut self, session: &SessionId, switching: bool) -> Result<(), AppError> {
        let recorded = self.session(session)?;
        let choices = reapplying(
            self.config_of(session),
            recorded.model.clone(),
            recorded.effort.clone(),
            switching,
        );
        let model = self.reapplied(session, ConfigCategory::Model, choices.model)?;
        let effort = match choices.effort {
            EffortStep::Waits(effort) => {
                self.agents.effort_waits(session);
                effort
            }
            EffortStep::Settled(effort) => {
                self.agents.effort_settled(session);
                self.reapplied(session, ConfigCategory::Effort, effort)?
            }
        };
        self.sessions
            .update(session, |reapplied| {
                reapplied.set_model_effort(model, effort);
            })
            .ok_or_else(|| AppError::UnknownSession(session.clone()))?;
        Ok(())
    }

    /// Performs `reapply` for the session's option of `category`, as [`choices::reapply`] or
    /// [`choices::settled_effort`] decided it: the value is sent to the backend when it says
    /// so. Returns the value the session records from now on.
    fn reapplied(
        &mut self,
        session: &SessionId,
        category: ConfigCategory,
        reapply: Reapply,
    ) -> Result<Option<ConfigValueId>, AppError> {
        match reapply {
            Reapply::Record(value) => Ok(value),
            Reapply::Send(value) => {
                self.set_config(session, category, &value)?;
                Ok(Some(value))
            }
        }
    }

    /// Replaces a stored backend session that did not load, for `error`, with a fresh one,
    /// unless it did not load because its machine is a host that is not connected: then the
    /// agent still has it, so it is kept for the next prompt, and the session
    /// [fails](Self::fail_session).
    ///
    /// The app may not have heard yet that the connection was lost. The backend port has, and
    /// refuses the fresh session as [`BackendError::NotConnected`].
    fn load_refused(&mut self, id: &SessionId, error: String) -> Result<(), AppError> {
        if self.check_connected(id).is_err() {
            return self.fail_session(id, error);
        }
        let session = self.session(id)?;
        let (kept, instructed) = (
            session.backend_session.clone(),
            session.instructions_injected,
        );
        self.change_session(id.clone(), Session::start_afresh)?;
        match self.request_backend_session(id.clone()) {
            Err(AppError::Backend(BackendError::NotConnected(_))) => {
                self.change_session(id.clone(), |session| {
                    session.backend_session = kept;
                    session.instructions_injected = instructed;
                })?;
                self.fail_session(id, error)
            }
            requested => {
                requested?;
                self.apply_update(id, &TranscriptRecord::Notice(RESUMED_NOTICE.into()))
            }
        }
    }

    /// Forgets a backend session that ended outside a turn. Its waiting permission requests
    /// lapse as cancelled (the agent can no longer receive answers), a notice says why, and a
    /// session in an open turn fails. One whose turn had ended, or that was outside a turn,
    /// while requests waited takes the status it would have taken once they were answered,
    /// and its next deferred prompt goes out unless its latest turn was stopped, as after
    /// [`answer_permission`](Self::answer_permission).
    /// The stored backend id is kept, so the next prompt loads it again.
    ///
    /// A turn cut short this way ends like a failed one: a child reports the notice to its
    /// parent as the failure, and the next prompt Partitur deferred for the session goes out,
    /// which loads the backend session again.
    fn close_session(&mut self, id: &SessionId, error: &str) -> Result<(), AppError> {
        let turn_open = self.turn_open(id)?;
        let restored = self.restored_status(id)?;
        self.agents.closed(id);
        self.lapse_permissions(id)?;
        let notice = closed_notice(error);
        self.apply_update(id, &TranscriptRecord::Notice(notice.clone()))?;
        match after_close(turn_open, restored, self.turns.was_stopped(id)) {
            AfterClose::Unchanged => Ok(()),
            AfterClose::Restored { status, deliver } => {
                self.set_status(id.clone(), status)?;
                // The turn the requests outlasted is over: its pending settings apply onto
                // the record before the next deferred prompt goes out.
                self.apply_pending(id)?;
                if !deliver {
                    return Ok(());
                }
                self.deliver_next(id)
            }
            AfterClose::TurnFails => {
                let EndWithoutAgent {
                    status,
                    outcome,
                    drain,
                } = failed_turn(TurnFailure::ConnectionClosed, notice);
                self.set_status(id.clone(), status)?;
                self.settle_turn(id, outcome, drain)
            }
        }
    }

    /// Fails a session whose backend session could not be created, or could not be loaded
    /// because its host is not connected: its waiting prompts are dropped, its waiting
    /// permission requests lapse and a notice says why. A child in an open turn reports `error`
    /// to its parent as the failure; one whose turn had already ended reported then. Prompts
    /// Partitur deferred for the session stay queued, since a session that cannot be opened
    /// would only fail them again.
    fn fail_session(&mut self, id: &SessionId, error: String) -> Result<(), AppError> {
        let turn_open = self.turn_open(id)?;
        self.agents.failed(id);
        self.lapse_permissions(id)?;
        let EndWithoutAgent {
            status,
            outcome,
            drain,
        } = failed_turn(TurnFailure::NotCreated, error.clone());
        self.set_status(id.clone(), status)?;
        self.apply_update(id, &TranscriptRecord::Notice(error))?;
        if !turn_open {
            return self.apply_pending(id);
        }
        self.settle_turn(id, outcome, drain)
    }

    /// The rules about where a session stands, over the components they read.
    fn standing(&self) -> Standing<'_> {
        Standing::new(
            &self.sessions,
            &self.permissions,
            &self.undecided,
            &self.turns,
        )
    }

    /// The rules about where a session stands for its notice, over the components they read.
    fn notice_query(&self) -> NoticeQuery<'_> {
        NoticeQuery::new(
            &self.sessions,
            &self.settings,
            &self.permissions,
            &self.undecided,
            &self.turns,
        )
    }

    /// [`Standing::in_turn`](crate::app::Standing::in_turn).
    fn in_turn(&self, id: &SessionId) -> Result<bool, AppError> {
        self.standing().in_turn(id)
    }

    /// [`Standing::turn_open`](crate::app::Standing::turn_open).
    fn turn_open(&self, id: &SessionId) -> Result<bool, AppError> {
        self.standing().turn_open(id)
    }

    /// Sends `prompt` to the session's attached backend session as [`compose_prompt`] composes
    /// it, from the session's project and its latest context when the
    /// instructions are due, and marks the [prompt as sent](prompt_sent). Returns the
    /// instruction files that had to be skipped; the caller saves the session.
    fn send_prompt(
        &mut self,
        id: &SessionId,
        prompt: QueuedPrompt,
    ) -> Result<Vec<SkippedInstruction>, AppError> {
        let session = self.session(id)?;
        let Composed { content, skipped } = compose_prompt(session, prompt, || {
            Ok(InstructionParts {
                project: self.project(&session.project)?,
                context: self.context_of(id),
            })
        })?;
        self.backend.prompt(id.clone(), content)?;
        self.sessions
            .update(id, prompt_sent)
            .ok_or_else(|| AppError::UnknownSession(id.clone()))?;
        Ok(skipped)
    }

    /// Records a [notice](skipped_notice) for each instruction file in `skipped`, in order.
    fn report_skipped(
        &mut self,
        session: &SessionId,
        skipped: Vec<SkippedInstruction>,
    ) -> Result<(), AppError> {
        for file in skipped {
            let notice = skipped_notice(&file);
            self.apply_update(session, &TranscriptRecord::Notice(notice))?;
        }
        Ok(())
    }

    /// Updates the session's status and config after `update` was applied.
    fn react(&mut self, session: &SessionId, update: TranscriptRecord) -> Result<(), AppError> {
        if let Some((status, outcome)) = ended_as(&update) {
            return self.end_turn(session, status, outcome);
        }
        match update {
            TranscriptRecord::PermissionRequested {
                id,
                title,
                kind,
                options,
                partitur_tool,
                locations,
                command,
                ..
            } => self.permission_requested(
                session,
                id,
                PermissionCall {
                    title,
                    kind,
                    partitur_tool,
                    locations,
                    command,
                },
                options,
            ),
            TranscriptRecord::TurnStarted => {
                self.turns.started(session, TurnOrigin::Agent);
                self.permissions.turn_started(session);
                let status = started_status(self.permissions.any_of(session));
                self.set_status(session.clone(), status)
            }
            TranscriptRecord::ConfigOptions(options) => self.replace_config(session, options),
            TranscriptRecord::ConfigRejected { option, value, .. } => {
                self.config_rejected(session, &option, &value)
            }
            _ => Ok(()),
        }
    }

    /// Records the request `permission` for `call`, offering `options`. A request that arrives
    /// outside a turn (a subagent's, after its parent's turn ended) remembers the session's
    /// status, unless an earlier request or the turn's end already did: the session goes back
    /// to it once its requests are answered. A Partitur tool is answered at once with the
    /// option [`own_tool`] finds. An orchestrator's read or edit naming paths waits for the
    /// files port to resolve them first, as [`resolve_paths`](Self::resolve_paths) describes.
    /// An orchestrator's command that is no Partitur tool and that [`command_step`] does not
    /// pass waits for a checker's verdict when a model judges commands, as
    /// [`check_command`](Self::check_command) describes, and is asked of the user at once
    /// otherwise, with auto-allow on too; auto-allow turned on later leaves it waiting. Every
    /// other request is decided by [`permission_decided`](Self::permission_decided).
    fn permission_requested(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: PermissionCall,
        options: Vec<PermissionOption>,
    ) -> Result<(), AppError> {
        if !self.in_turn(session)? {
            let status = self.session(session)?.status;
            self.permissions.outside_turn(session, status);
        }
        if let Some(option) = own_tool(&call, &options) {
            self.permissions.held(session, permission, options);
            return self.answer_permission(session.clone(), permission, Some(option));
        }
        let found = self.session(session)?;
        let orchestrator = found.role.is_orchestrator();
        if let Some(check) = path_check(found, &call, &self.sessions.child_worktrees(session)) {
            self.resolve_paths(session, permission, call, options, check);
            return Ok(());
        }
        if orchestrator && call.kind == ToolKind::Execute && !call.partitur_tool {
            let project = &found.project;
            let allowed = self.settings.allowed_commands(project);
            let model = self.settings.command_check_model(project);
            match command_step(&call, &allowed, model) {
                CommandStep::Passes => {}
                CommandStep::Check { command, model } => {
                    return self.check_command(session, permission, call, options, command, &model);
                }
                CommandStep::Ask => return self.ask_of_user(session, permission, call, options),
            }
        }
        let decision = PathDecision::default();
        self.permission_decided(session, permission, &call, options, orchestrator, decision)
    }

    /// Answers the request `permission` for `call`, offering `options`, once what the call
    /// may do is known as `decision`, as [`verdict`] decides: an `orchestrator`'s read inside
    /// its children's worktrees is allowed, and its edit, delete or move is denied
    /// unless it edits only in its free folders; otherwise it is allowed when the session
    /// grants without asking, and waits for the user when not. A denial tells the agent that a
    /// rule rejected the call, and is answered before its notice is recorded.
    fn permission_decided(
        &mut self,
        session: &SessionId,
        permission: PermissionId,
        call: &PermissionCall,
        options: Vec<PermissionOption>,
        orchestrator: bool,
        decision: PathDecision,
    ) -> Result<(), AppError> {
        let auto_allow = self.session(session)?.auto_allow;
        match verdict(call, &options, orchestrator, decision, auto_allow) {
            Verdict::Allow(option) => {
                self.permissions.held(session, permission, options);
                self.answer_permission(session.clone(), permission, Some(option))
            }
            Verdict::Deny { option, notice } => {
                self.permissions.held(session, permission, options);
                let rejection = Rejection::by_rule();
                self.reject_permission(session.clone(), permission, option, rejection)?;
                self.apply_update(session, &TranscriptRecord::Notice(notice))
            }
            Verdict::Ask => {
                self.permissions
                    .asked(session, permission, options, call.title.clone());
                self.set_status(session.clone(), Status::WaitingForYou)
            }
        }
    }

    /// Ends the session's turn with `status`: a child reports `outcome` to its parent, and
    /// the next prompt Partitur deferred for the session goes out. A cancelled turn reports
    /// too but sends nothing: a stopped session stays quiet until the user or its
    /// orchestrator prompts it, and
    /// its queue moves on when a later turn ends otherwise. A session that would be
    /// [`Idle`](Status::Idle) with an undecided proposal is
    /// [`WaitingForYou`](Status::WaitingForYou) instead: it waits for the decision, but its
    /// turn is over, so it takes a user prompt and its next deferred prompt goes out as
    /// after any other turn; the turn that starts ends in
    /// [`WaitingForYou`](Status::WaitingForYou) again while the proposal is undecided. A
    /// session that would be [`Idle`](Status::Idle) with a gate or a question open waits
    /// for you the same way, until the user approves the gate, answers the question or
    /// prompts it. A turn the agent started on its own ends the same way and reports to the
    /// parent as started by the agent.
    ///
    /// Its unanswered permission requests outlast a turn that ended normally, since the agent
    /// (or a subagent of it) still waits for the answers: the session then waits for you,
    /// sends no deferred prompt yet, and once they are answered takes the status the end gave
    /// it and sends the next one, as [`answer_permission`](Self::answer_permission)
    /// describes. A cancelled turn cancels them with the agent, and a failed one lapses
    /// them, since the agent can no longer receive answers; a cancel the backend refuses
    /// lapses as well. After a cancelled turn, settling a request that comes later sends no
    /// deferred prompt either.
    ///
    /// `status` is [`Idle`](Status::Idle) or [`Failed`](Status::Failed). It is
    /// [read again](crate::app::Standing::reread) first, which makes an `Idle` wait for you as
    /// above and leaves a `Failed` as it is; what the end leaves then is
    /// [`turn_end`]'s.
    fn end_turn(
        &mut self,
        session: &SessionId,
        status: Status,
        outcome: ChildOutcome,
    ) -> Result<(), AppError> {
        let status = self.standing().reread(session, status)?;
        match requests_at_end(&outcome) {
            RequestsAtEnd::CancelWithAgent => {
                for (permission, _) in self.permissions.of(session) {
                    // A cancel the backend refuses lapses below with the requests it leaves.
                    let _ = self.settle_permission(
                        session.clone(),
                        permission,
                        PermissionAnswer::Cancelled,
                    );
                }
                self.lapse_permissions(session)?;
            }
            RequestsAtEnd::Keep => {}
            RequestsAtEnd::Lapse => self.lapse_permissions(session)?,
        }
        let end = turn_end(status, &outcome, self.permissions.any_of(session));
        if let Some(returned) = end.outlast {
            self.permissions.outlast(session, returned);
        }
        self.set_status(session.clone(), end.shown)?;
        if end.stopped {
            self.turns.stopped(session);
        } else {
            self.turns.ended_otherwise(session);
        }
        self.settle_turn(session, outcome, end.drain)
    }

    /// Settles the session's waiting permission requests as cancelled, in the transcript and
    /// the store, without telling the backend: the agent can no longer receive the answers.
    /// The status the session would have returned to once they were answered is forgotten;
    /// the caller sets the one it takes.
    fn lapse_permissions(&mut self, session: &SessionId) -> Result<(), AppError> {
        self.permissions.turn_started(session);
        for (permission, _) in self.permissions.of(session) {
            self.permissions.answered(session, permission);
            self.checkers.withdraw(session, permission);
            let lapsed = permissions::lapsed(permission);
            self.apply_update(session, &lapsed)?;
        }
        Ok(())
    }

    /// Takes `options` as the session's config options, and their current model and effort
    /// as the ones the session records. The first options after a model change that
    /// [`reapply_choices`](Self::reapply_choices) left pending list the new model's efforts:
    /// the recorded effort is re-applied against them instead. The prompts waiting for the
    /// session, which an attached session holds only until then, are sent.
    fn replace_config(
        &mut self,
        session: &SessionId,
        options: Vec<ConfigOption>,
    ) -> Result<(), AppError> {
        let model = current_value(&options, &ConfigCategory::Model);
        let effort = current_value(&options, &ConfigCategory::Effort);
        self.store_config(session, options);
        let effort = self.settled_effort(session, effort)?;
        self.change_session(session.clone(), |changed| {
            changed.set_model_effort(model, effort);
        })?;
        self.send_queued(session)
    }

    /// The effort the session records now that the agent settled its model, whose options
    /// list `current` as the effort in effect, as [`choices::settled_effort`] decides: after a
    /// model change that [`reapply_choices`](Self::reapply_choices) left pending, the recorded
    /// effort is re-applied against the options and kept where they list it; otherwise, and
    /// when the model offers no effort, `current`. The pending mark is cleared.
    fn settled_effort(
        &mut self,
        session: &SessionId,
        current: Option<ConfigValueId>,
    ) -> Result<Option<ConfigValueId>, AppError> {
        let pending = self.agents.effort_settled(session);
        let effort = choices::settled_effort(pending, current, self.config_of(session), || {
            Ok(self.session(session)?.effort.clone())
        })?;
        self.reapplied(session, ConfigCategory::Effort, effort)
    }

    /// Undoes the change of the session's option `option` to `value`, which the agent
    /// refused, when `value` is still the latest one picked for the option; a rejection of an
    /// earlier pick leaves the later one on its way. The option goes back to the value the
    /// agent reported last, and only that option: other changes on their way are still
    /// unanswered. The session records the model and effort the options then hold. A model
    /// the agent refused also ends the wait of a pending model change: the effort is settled
    /// as [`settled_effort`](Self::settled_effort) describes. The prompts waiting for the
    /// session go out unless a model change is still pending.
    fn config_rejected(
        &mut self,
        session: &SessionId,
        option: &ConfigId,
        value: &ConfigValueId,
    ) -> Result<(), AppError> {
        let Some(category) = self.agents.rejected(session, option, value) else {
            return Ok(());
        };
        let options = self.config_of(session);
        let model = current_value(options, &ConfigCategory::Model);
        let mut effort = current_value(options, &ConfigCategory::Effort);
        if refusal_settles_effort(&category) {
            effort = self.settled_effort(session, effort)?;
        }
        self.change_session(session.clone(), |changed| {
            changed.set_model_effort(model, effort);
        })?;
        if !self.agents.takes_prompts(session) {
            return Ok(());
        }
        self.send_queued(session)
    }

    /// Stores `options`, a full report from the agent, as the session's config options. The
    /// values kept for its unanswered changes are dropped: the report says what the agent
    /// runs now.
    fn store_config(&mut self, session: &SessionId, options: Vec<ConfigOption>) {
        self.agents.options_reported(session, options);
    }

    /// Asks the backend to set the session's option of `category` to `value` and records the
    /// value as the option's current one; the value the agent reported last is kept until it
    /// answers.
    fn set_config(
        &mut self,
        session: &SessionId,
        category: ConfigCategory,
        value: &ConfigValueId,
    ) -> Result<(), AppError> {
        self.session(session)?;
        let Some(option) = self
            .agents
            .option_of(session, &category)
            .map(|option| option.id.clone())
        else {
            return Err(AppError::NoSuchConfig(category));
        };
        self.backend.set_config(session.clone(), &option, value)?;
        self.agents.changed(session, &option, value);
        Ok(())
    }

    /// Records `record` in the history of `session` as Partitur itself does, for the tests of
    /// other crates that set up a transcript holding what no backend reports, such as the
    /// user's prompts or an orchestrator's proposal.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] for a session the app does not know.
    #[cfg(any(test, feature = "testing"))]
    pub fn record(
        &mut self,
        session: &SessionId,
        record: &TranscriptRecord,
    ) -> Result<(), AppError> {
        self.apply_update(session, record)
    }

    /// Queues `record` for the history of `session` and applies it to the session's
    /// transcript when that is loaded, without waiting for the store; an unloaded transcript
    /// picks it up from the store when it is loaded, and one that is loading keeps it aside
    /// for after the load, which does not see it. A record the store then fails to write
    /// stays in the transcript, and the failure arrives as a [`StoreEvent::Failed`]. A tool call
    /// may be the report of a drawing that waits, which opens then
    /// ([`show_what_waits`](Self::show_what_waits)).
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists.
    fn apply_update(
        &mut self,
        session: &SessionId,
        record: &TranscriptRecord,
    ) -> Result<(), AppError> {
        let project = self.session(session)?.project.clone();
        self.append(&project, session.clone(), record.clone());
        self.transcripts.record(session, record);
        if matches!(
            record,
            TranscriptRecord::ToolCall { .. } | TranscriptRecord::ToolCallUpdate { .. }
        ) {
            self.show_what_waits();
        }
        Ok(())
    }

    /// Queues `record` for the history of `session`, a session of `project`, and applies it
    /// to the session's [history marks](HistoryMarks) and its unread flag. When either
    /// changes, the session list is saved once after the record, so the stored marks say what
    /// the history holds.
    fn append(&mut self, project: &ProjectId, session: SessionId, record: TranscriptRecord) {
        let changed = self.sessions.recorded(&session, &record);
        self.queue.send(StoreCommand::Append {
            project: project.clone(),
            session,
            record,
        });
        if changed {
            self.save_sessions(project);
        }
    }

    /// Rescans the known `project` with `listing`, opens it again and queues the save of the
    /// project list.
    fn reopen_project(&mut self, project: &ProjectId, listing: &ProjectListing) {
        if self.sessions.reopen(project, listing) {
            self.save_projects();
        }
    }

    /// Adds the new `project` with its `settings`, or why they cannot be used, queues the save
    /// of the project list, and writes the notes of the proposal tools anew.
    fn add_project(&mut self, project: Project, settings: Result<ProjectSettings, String>) {
        self.settings.set_project(project.id.clone(), settings);
        self.sessions.add_project(project);
        self.save_projects();
        self.refresh_tool_notes();
    }

    /// Keeps the new `settings` of `project`, or why they cannot be used, and writes the notes
    /// of the proposal tools anew.
    fn project_settings_changed(
        &mut self,
        project: ProjectId,
        settings: Result<ProjectSettings, String>,
    ) {
        self.settings.set_project(project, settings);
        self.refresh_tool_notes();
    }

    /// Queues the save of the project list.
    fn save_projects(&self) {
        self.queue.send(StoreCommand::SaveProjects(
            self.sessions.projects().to_vec(),
        ));
    }

    /// Queues the save of the sessions of `project`.
    fn save_sessions(&self, project: &ProjectId) {
        let sessions: Vec<Session> = self.sessions.of(project).cloned().collect();
        self.queue.send(StoreCommand::SaveSessions {
            project: project.clone(),
            sessions,
        });
    }
}

/// `error` as the app's own: an event the UI cloned shares its error, whose text is what the
/// user sees.
fn owned(error: Arc<StoreError>) -> StoreError {
    Arc::try_unwrap(error).unwrap_or_else(|shared| StoreError::Unavailable(shared.to_string()))
}

impl App {
    /// Shares `notes` with the app, which writes the note of every session's proposal tools
    /// there from now on, starting at once.
    pub fn set_tool_notes(&mut self, notes: ToolNotes) {
        self.tool_notes = notes;
        self.refresh_tool_notes();
    }

    /// Writes the note of every session's proposal tools anew, the new-session sheet's warm
    /// session included, as [`proposal_options::tool_notes`] tells.
    fn refresh_tool_notes(&self) {
        let notes =
            proposal_options::tool_notes(&self.sessions, &self.settings, self.draft_session());
        self.tool_notes.replace(notes);
    }

    /// [`refused_children`](proposal_options::ProposalQuery::refused_children) of the query,
    /// which reads the clock once `proposer` is found.
    fn refused_children(
        &self,
        proposer: &SessionId,
        children: &[ProposedChild],
    ) -> Result<Option<String>, AppError> {
        self.session(proposer)?;
        self.proposal_query().refused_children(proposer, children)
    }

    /// The models `backend` of `machine` reported while an agent of it ran, as long as that was
    /// less than a day ago; `None` when none did, and the proposal's card then offers none.
    #[must_use]
    pub fn cached_models(&self, machine: &Machine, backend: &BackendId) -> Option<&[ConfigChoice]> {
        self.probes
            .cached_models(machine, backend, self.clock.now())
    }

    /// The efforts `model` of `backend` of `machine` reported, as long as that was less than a
    /// day ago.
    #[must_use]
    pub fn cached_efforts(
        &self,
        machine: &Machine,
        backend: &BackendId,
        model: &ConfigValueId,
    ) -> Option<&[ConfigChoice]> {
        self.probes
            .cached_efforts(machine, backend, model, self.clock.now())
    }

    /// Adds the options a live `event` reports to the cache of the backend its session runs on,
    /// on the machine of its project, the warm session of the new-session sheet and the probes
    /// included. Replayed history does not come through here, so an old report never refreshes
    /// the cache.
    fn remember_reported_options(&mut self, event: &BackendEvent) {
        let Some(options) = reported_options(event) else {
            return;
        };
        let session = event_session(event);
        let Some((machine, backend)) = reporting_backend(
            || self.probe_backend_of(session).cloned(),
            || {
                let backend = self.draft_backend_of(session)?.clone();
                let machine = self.sessions.machine_of(self.draft.project()?);
                Some((machine.clone(), backend))
            },
            || {
                let backend = self.session(session).ok()?.backend.clone();
                Some((self.machine_of(session).clone(), backend))
            },
        ) else {
            return;
        };
        let now = self.clock.now();
        self.probes.remember(&machine, &backend, options, now);
    }
}

impl App {
    /// Fails unless the session is live and its loaded transcript has the undecided proposal
    /// `proposal`, of a split or of settings.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists,
    /// [`AppError::Archived`] when it is archived and [`AppError::UnknownProposal`] when the
    /// proposal is not undecided there.
    fn check_undecided(&self, session: &SessionId, proposal: &ProposalId) -> Result<(), AppError> {
        if self.is_archived(session)? {
            return Err(AppError::Archived(session.clone()));
        }
        if undecided::is_pending_in(self.transcript(session), proposal) {
            Ok(())
        } else {
            Err(AppError::UnknownProposal(proposal.clone()))
        }
    }

    /// Fails unless the session exists and its loaded transcript has the undecided proposal
    /// `proposal`.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and
    /// [`AppError::UnknownProposal`] when the proposal is not undecided there.
    fn check_proposed(&self, session: &SessionId, proposal: &ProposalId) -> Result<(), AppError> {
        self.session(session)?;
        if undecided::is_proposed_in(self.transcript(session), proposal) {
            Ok(())
        } else {
            Err(AppError::UnknownProposal(proposal.clone()))
        }
    }

    /// Starts the children of `approving` with their workspaces, records the decision and wakes the
    /// orchestrator, as [`approve_proposal`](Self::approve_proposal) describes; returns the
    /// children's sessions in order. A session that is no orchestrator proposed one sibling, and is
    /// woken with the `session started` prompt instead. When a child cannot be started, what git
    /// made for the children not created yet is undone.
    ///
    /// The children start only once all of the approval's git work succeeded, or at once when
    /// no child needs any.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the orchestrator does not exist,
    /// [`AppError::NotConnected`] while its machine is a host that is not connected (no child is
    /// started then) and [`AppError::Backend`] when the backend cannot queue a command.
    fn start_children(&mut self, approving: Approving) -> Result<Vec<SessionId>, AppError> {
        let Approving {
            session,
            proposal,
            children,
            titles,
            plans,
        } = approving;
        let mut created = 0;
        let outcome = self.start_each(&session, &children, &titles, &plans, &mut created);
        let (start, approved) = match outcome {
            Ok(outcome) => outcome,
            Err(error) => {
                // The failure that is returned matters more than whether its undo queued.
                drop(self.undo_split(&unmade(plans, created)));
                return Err(error);
            }
        };
        let sessions = approved.iter().map(|child| child.session.clone()).collect();
        let wake = start.wake(&approved);
        self.decide(session, proposal, Decision::Approved(approved), wake)?;
        Ok(sessions)
    }

    /// Creates and prompts each of `children` as a child of `session`, titled from `titles`
    /// and working in the workspace its plan in `plans` makes; `created` counts the sessions
    /// created so far. Each child's proposed prompt starts its first turn, so it becomes the
    /// child's first prompt. When `session` is no orchestrator, each is a top-level session
    /// instead, whose first prompt is the proposed one after the note that names `session`.
    /// Returns how they started, as [`approved_as`] tells, and the started children in order.
    ///
    /// # Errors
    ///
    /// As [`start_children`](Self::start_children).
    fn start_each(
        &mut self,
        session: &SessionId,
        children: &[ChildChoice],
        titles: &[TitleSource],
        plans: &[Option<Planned>],
        created: &mut usize,
    ) -> Result<(Approved, Vec<ApprovedChild>), AppError> {
        let project = self.session(session)?.project.clone();
        // Git may have worked for a while: the host may be lost since the approval.
        let default = self
            .settings
            .facts(self.machine_of(session))?
            .default
            .clone();
        let start = approved_as(self.session(session)?);
        let mut approved = Vec::new();
        for ((child, title_source), planned) in children.iter().zip(titles).zip(plans) {
            let workspace = planned_workspace(planned.as_ref());
            let choices = child_choices(
                child,
                *title_source,
                self.is_configured(session, &child.backend),
                &default,
            );
            let id = self.create_session(
                project.clone(),
                Scope::Repository(child.repository.clone()),
                start.parent(session),
                child.title.clone(),
                choices,
                workspace.clone(),
            )?;
            *created += 1;
            // Queued before the first prompt, so git reads the head before any turn can
            // commit. A refusal is noted in the child's transcript and must not stop the
            // split, whose other children still start.
            drop(self.queue_start_commit(&id));
            let cwd = self.session(&id)?.cwd.clone();
            self.start_generated(&id, &start.first_prompt(&child.prompt))?;
            if let StartSkill::Set(skill) = start.skill(&child.prompt) {
                self.change_session(id.clone(), |started| started.skill = skill)?;
            }
            approved.push(ApprovedChild {
                session: id,
                repository: child.repository.clone(),
                prompt: child.prompt.clone(),
                title: child.title.clone(),
                auto_allow: child.auto_allow,
                mode: workspace.mode(),
                branch: workspace.branch().map(str::to_owned),
                cwd: cwd.as_path().to_path_buf(),
            });
        }
        Ok((start, approved))
    }

    /// Records `decision` on the orchestrator `session`'s proposal `proposal` and wakes it
    /// with `wake`. An orchestrator that waited only for its proposals, not at a gate, a
    /// question, a review or a permission request, becomes [`Idle`](Status::Idle) first
    /// ([`Standing::status_after_decision`]), so the wake goes out now; when older generated
    /// prompts wait for an orchestrator that is free, the oldest goes out instead and the wake
    /// queues behind them. The proposal's card is forgotten, and the hold it kept is released.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when no such session exists and [`AppError::Backend`]
    /// when the backend cannot queue the prompt.
    fn decide(
        &mut self,
        session: SessionId,
        proposal: ProposalId,
        decision: Decision,
        wake: String,
    ) -> Result<(), AppError> {
        let decided = TranscriptRecord::ProposalDecided {
            id: proposal.clone(),
            decision,
        };
        self.apply_update(&session, &decided)?;
        if let Some(hold) = self.splits.forget(&proposal) {
            self.release(hold);
        }
        self.settings_cards.decided(&proposal);
        self.folders
            .hide(&folders::Owner::Proposal(proposal.clone()));
        self.sync_probes();
        let ids = (session, proposal);
        self.undecided.decided(&ids.0, &ids.1);
        let (session, _) = ids;
        if let Some(status) = self.standing().status_after_decision(&session)? {
            self.set_status(session.clone(), status)?;
        }
        let sent = self.deliver(&session, Generated::Wake(wake))?;
        if sends_deferred_after_wake(sent, || self.in_turn(&session))? {
            self.deliver_next(&session)?;
        }
        Ok(())
    }

    /// Closes the undecided proposals of `session` as [superseded](Decision::Superseded), in the
    /// order [`Undecided::proposals_in_order`](undecided::Undecided::proposals_in_order) gives,
    /// without waking it: a prompt of the user or a newer proposal replaced them. A proposal
    /// whose approval is in flight is left to finish. The card of each is forgotten, and the
    /// hold it kept is released.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    fn supersede_proposals(&mut self, session: &SessionId) -> Result<(), AppError> {
        let undecided = self
            .undecided
            .proposals_in_order(session, self.transcript(session));
        for proposal in self.splits.not_approving(undecided) {
            let superseded = TranscriptRecord::ProposalDecided {
                id: proposal.clone(),
                decision: Decision::Superseded,
            };
            self.apply_update(session, &superseded)?;
            if let Some(hold) = self.splits.forget(&proposal) {
                self.release(hold);
            }
            self.folders
                .hide(&folders::Owner::Proposal(proposal.clone()));
            self.sync_probes();
            self.undecided.superseded(session, &proposal);
        }
        Ok(())
    }

    /// Records the proposal of the checked `children` in `session`'s transcript and among the
    /// undecided proposals; it supersedes the session's older undecided ones. It stays there
    /// until the user approves or rejects it, and the decision wakes the proposer; a prompt
    /// of the user, or a newer proposal of the same session, supersedes it instead, without
    /// waking the proposer.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    fn record_proposal(
        &mut self,
        session: &SessionId,
        children: Vec<ProposedChild>,
    ) -> Result<(), AppError> {
        self.supersede_proposals(session)?;
        let id = self.ids.proposal();
        let proposal = TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: children.clone(),
        };
        self.apply_update(session, &proposal)?;
        self.undecided.proposed(session, id, children);
        Ok(())
    }

    /// Records the proposal of the checked new settings of `children` in `session`'s
    /// transcript and among the undecided proposals.
    ///
    /// # Errors
    ///
    /// Returns [`AppError::UnknownSession`] when the session does not exist.
    fn record_settings_proposal(
        &mut self,
        session: &SessionId,
        children: Vec<ProposedSettings>,
    ) -> Result<ProposalId, AppError> {
        let id = self.ids.proposal();
        let proposal = TranscriptRecord::SettingsProposed {
            id: id.clone(),
            children: children.clone(),
        };
        self.apply_update(session, &proposal)?;
        self.undecided
            .settings_proposed(session, id.clone(), children);
        Ok(id)
    }
}

/// The session `event` names.
fn event_session(event: &BackendEvent) -> &SessionId {
    match event {
        BackendEvent::SessionCreated { session, .. }
        | BackendEvent::SessionLoaded { session, .. }
        | BackendEvent::Update { session, .. }
        | BackendEvent::SessionClosed { session, .. }
        | BackendEvent::RequestFailed { session, .. }
        | BackendEvent::ToolReported { session, .. } => session,
    }
}

#[cfg(test)]
mod tests;

/// Reads the settings of `project` for [`App`] to keep: the file, or why it cannot be used.
fn read_settings(store: &dyn Store, project: &ProjectId) -> Result<ProjectSettings, String> {
    store
        .load_settings(project.clone())
        .map_err(|error| error.to_string())
}
