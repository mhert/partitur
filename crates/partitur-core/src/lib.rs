//! Domain types and ports shared by Partitur's UI, its adapters and its binary, with no I/O of
//! its own.

mod age;
mod app;
mod archive;
mod attachments;
mod backend;
mod blocks;
mod child_settings;
mod clock;
mod command_check;
pub mod config_file;
mod configure_draft;
mod context;
mod drawing;
mod file_opener;
pub mod files;
mod git;
mod git_card;
mod history_marks;
mod host;
mod host_links;
mod html_offer;
mod ids;
pub mod import;
mod instructions;
mod jump;
mod link_opener;
mod link_target;
mod linkify;
mod listeners;
mod machine_path;
mod net_address;
mod notifications;
mod notifier;
mod notify_event;
mod orchestrator;
mod peers;
mod project;
mod project_settings_file;
mod prompt_draft;
mod proposal_settings;
mod question;
mod record;
mod rejection;
mod review;
mod search;
mod session;
mod settings;
mod split_draft;
mod store;
mod system_text;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod text;
mod tool_call;
mod tool_notes;
pub mod tools;
mod transcript;
mod updates;
mod view_model;
mod worktree_path;

pub use age::age_label;
pub use app::settings_dialog::{
    BackendDraft, BackendPart, BackendRow, Draft, EditTarget, Fallback, FallbackFrom, HostDraft,
    HostPart, ModelBlock, ModelRow, NotifyChoice, Pairing, ProjectPage, SettingField,
    SettingsDialog, SettingsGroup, Shift,
};
pub use app::{
    App, AppError, Approval, ChildChoice, Cleanup, Created, FilesAnswers, NO_CHILD_LEFT,
    NotifierOutcome, Prepared, RESUME_PROMPT, REVIEW_APPROVED, REVIEW_CHANGES_PREFIX,
    SettingsChoice,
};
pub use archive::{Archived, day_month};
pub use attachments::{AttachmentError, Attachments, NoAttachments, PastedImage, image_mime};
pub use backend::{
    AgentUpdate, ApprovedChild, Backend, BackendError, BackendEvent, ChildOutcome, ChildState,
    ChildWait, ConfigCategory, ConfigChoice, ConfigOption, Decision, GateDecision,
    OrchestratorTool, PermissionKind, PermissionOption, PromptContent, ProposedChild,
    SentAttachment, SessionFailure, SessionSetup, StopReason, TitleProposal, ToolContent, ToolKind,
    ToolStatus, TurnOrigin, Widget, WidgetSlot,
};
pub use child_settings::{ChildSettings, ConfigOutcome, ConfiguredChild, ProposedSettings};
pub use clock::Clock;
pub use command_check::{
    AllowedCommands, CheckFacts, CheckModel, CheckOutcome, CheckReason, CommandVerdict,
    check_prompt, passes, read_answer,
};
pub use config_file::{
    AppliedConfig, BackendEntry, ConfigEdit, ConfigEvent, ConfigFile, ConfigFileError,
    ConfigProblem, ConfigRequestId, ConfigSnapshot, ConfigValues, Fingerprint, HostConfig,
    HostEntry, NoConfigFile, ProblemAt, Thinking, WriteRefusal,
};
pub use configure_draft::ConfigureDraft;
pub use drawing::{
    Drawing, DrawingKind, EMPTY, KEPT, KeptImage, MAX_DRAWING_BYTES, PAGE_POLICY, SHOWN, ShownMark,
    TOO_LARGE, ToShow,
};
pub use file_opener::{FileOpener, FileOpenerError};
pub use files::{
    FOLDERS_LIMIT, Files, FilesAnswer, FilesError, FilesEvent, FilesQuery, FilesRequestId,
    FolderListing, PictureBytes, ProjectListing, ResolvedPath, Subfolder, Subfolders,
};
pub use git::{
    CommitInfo, Diff, DiffLine, EMPTY_TREE, FileDiff, FileStatus, Git, GitAnswer, GitError,
    GitEvent, GitQuery, GitStep, Head, Hunk, LineKind, LocalBranch, RepoInfo, WorktreeInfo,
    is_valid_branch_name,
};
pub use git_card::{GitCardView, LiveGit, head_label};
pub use history_marks::HistoryMarks;
pub use host::{HostEvent, HostFacts, HostState, HostView, NotConnected};
pub use host_links::{HostLinks, HostTarget, NoHostLinks, TypedCode};
pub use html_offer::HtmlOffer;
pub use ids::{
    BackendId, BackendInfo, BackendSessionId, ConfigId, ConfigValueId, GitRequestId, HostId,
    HostLinkId, InvalidBackendId, InvalidHostId, InvalidRepositoryId, PermissionId,
    PermissionOptionId, ProjectId, ProposalId, QuestionId, RepositoryId, RequestId, ReviewId,
    SessionId, ToolCallId,
};
pub use instructions::{InstructionFile, InstructionScope, SkippedInstruction};
pub use jump::{JumpEntry, JumpModel, SearchModel, search_scopes, searches_content};
pub use link_opener::{LinkOpener, LinkOpenerError};
pub use link_target::{FileTarget, LinkTarget, classify, file_uri_path};
pub use linkify::linkify;
pub use listeners::Listening;
pub use machine_path::{Machine, MachinePath, WrongMachine, stored as stored_path, typed_folder};
pub use net_address::{DEFAULT_PORT, InvalidAddress, NetAddress};
pub use notifications::FocusRule;
pub use notifier::{NoNotifier, Notice, NoticeKey, Notifier, NotifierEvent};
pub use notify_event::{NotifyEvent, NotifyEventError, NotifyEvents};
pub use orchestrator::{PROPOSAL_RECORDED, TOOL_SERVER};
pub use partitur_workflow as workflow;
pub use peers::SiblingDefaults;
pub use project::{Project, Repository, discover_project};
pub use project_settings_file::{
    LayerValues, NoProjectSettingsFile, ProjectEdit, ProjectKey, ProjectProblem, ProjectProblemAt,
    ProjectSettingsEvent, ProjectSettingsFile, ProjectSnapshot, ProjectValues,
};
pub use prompt_draft::PromptDraft;
pub use proposal_settings::{
    Inherited, Picked, ProposalOptions, ProposalRules, RulesError, StartSettings, Suggested,
    suggested_branch,
};
pub use question::{Question, QuestionOption, QuestionOutcome};
pub use record::TranscriptRecord;
pub use rejection::{PermissionAnswer, Rejection};
pub use review::{OpenReview, ReviewDecision, ReviewMode, ReviewScope, ReviewState};
pub use search::{
    HitRank, MatchTier, NoSearch, Search, SearchEvent, SearchHit, SearchRequestId, SearchScope,
};
pub use semver::Version;
pub use session::{
    BranchChoice, BranchKind, BranchMode, Fold, Folder, Role, Scope, Session, Status, TitleSource,
    WaitMark, Workspace,
};
pub use settings::{
    GlobalSettings, Level, ProjectSettings, RepositorySettings, SettingError, SettingsLayer,
};
pub use split_draft::{Blocker, SplitDraft};
pub use store::{LoadId, Store, StoreCommand, StoreError, StoreEvent, StoreQueue};
pub use system_text::system_text;
pub use tool_call::{
    PartiturTool, PeerTool, SessionTool, ToolAnswer, ToolCall, ToolEndpoint, ToolEndpoints,
    ToolReply, ToolRole,
};
pub use tool_notes::ToolNotes;
pub use tools::{Access, Guidance, ToolName, ToolSpec, tool_guide};
pub use transcript::{Entry, ReviewEvent, Transcript};
pub use updates::{NoUpdates, Release, UpdateNotice, Updates, UpdatesEvent};
pub use view_model::{
    Ancestry, ApprovalView, BranchCleanup, BranchView, ChildCheck, ChildPermission, ChoiceView,
    CleanupView, DraftChoice, DraftView, EnvViewModel, ExistingOption, InstructionFileView,
    OpeningNode, PastReview, ProjectNode, RepositoryNode, ReviewContent, ReviewView, ScopeChoice,
    SessionNode, SessionSummary, SessionViewModel, StepCell, TreeModel, Warmup, WorkflowView,
    WorktreeCleanup, background_shown, status_over_work,
};
pub use workflow::display::{
    AtWork, BlockMark, DocRef, GateView, OutlineBlock, OutlineLine, PhasePill, RailRight, RailStep,
    RailView, ReportedDoc, StepState, TaskList, TaskRowView, Tone, WorkflowRow,
};
pub use workflow::superpowers_v7::{
    Document, Event as SuperpowersV7Event, ExecutionMode, Outcome, PlannedTask,
    State as SuperpowersV7State, Step, TaskProgress, TddPhase,
};
pub use workflow::{
    Decider, GateChange, GateCloser, GateKind, GateTexts, ModuleEvent, ModuleId, ModuleState,
    OpenGate, WorkflowEvent, WorkflowModule, WorkflowStatus, WorkflowTool,
};
pub use worktree_path::{DEFAULT_WORKTREE_PATH, PatternError, PatternValues, WorktreePattern};
