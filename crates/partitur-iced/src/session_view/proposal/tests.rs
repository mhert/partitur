#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use partitur_core::testing::at;
use partitur_core::testing::on_disk;
use std::path::PathBuf;

use crate::test_support::simulator;
use futures::channel::mpsc;
use iced::event;
use iced::keyboard::key;
use iced::widget::Id;
use partitur_core::testing::{
    Call, GitOp, MemoryGit, MemoryStore, RecordingBackend, repo_info, single_claude,
};
use partitur_core::{
    App, BackendEvent, BackendSessionId, BranchKind, BranchMode, Created, Decision, Folder,
    GlobalSettings, Head, ProposalId, ProposedChild, RepositoryId, ReviewMode, Scope, SessionId,
    SessionNode, TranscriptRecord, WorktreeInfo,
};
use tempfile::TempDir;

use super::*;
use crate::app::{BareKey, Message, State, Tab, boot, update, view};
use crate::jump::JumpMessage;
use crate::projects_view::ProjectsMessage;
use crate::session_view::SessionMessage;
use crate::test_support::{feed, settle_git, shown};

/// A state whose current session is the orchestrator of a project with the repositories
/// `api`, `docs` and `web`, plus the backend and the git that recorded the calls, the
/// session's id and the project's folder. Git knows each repository with `main` checked
/// out, a branch `dev` besides and `origin/main` on the remote.
struct Fixture {
    state: State,
    backend: RecordingBackend,
    git: MemoryGit,
    files: partitur_core::testing::MemoryFiles,
    /// The store the app saves to, for loading it again.
    memory: MemoryStore,
    /// The app's clock.
    clock: partitur_core::testing::FixedClock,
    session: SessionId,
    root: PathBuf,
    _dir: TempDir,
}

fn repository(id: &str) -> RepositoryId {
    RepositoryId::try_from(id).unwrap()
}

/// The orchestrator started without the new-session sheet, so it keeps no branch
/// settings for its children.
fn fixture() -> Fixture {
    fixture_with(None)
}

/// The orchestrator; with `defaults`, created through the new-session sheet in that mode
/// with that branch name, which its children start from.
fn fixture_with(defaults: Option<(BranchMode, &str)>) -> Fixture {
    fixture_reviewed(defaults, ReviewMode::None)
}

/// [`fixture_with`] where, when `defaults` are given, the orchestrator's sheet picked
/// `review` for its children.
fn fixture_reviewed(defaults: Option<(BranchMode, &str)>, review: ReviewMode) -> Fixture {
    let (backends, default) = single_claude();
    fixture_full(defaults, review, backends, default, None)
}

/// The orchestrator, started without the sheet on `claude`, with `claude` and `copilot`
/// configured; with `models`, the project's `models` setting lists them.
fn two_backend_fixture(models: Option<&[&str]>) -> Fixture {
    let backends = vec![
        crate::test_support::backend("claude", "claude-agent-acp"),
        crate::test_support::backend("copilot", "copilot --acp"),
    ];
    let default = backends[0].id.clone();
    let settings = models.map(|models| {
        let mut settings = partitur_core::ProjectSettings::default();
        let models: Vec<String> = models.iter().map(|&model| model.to_owned()).collect();
        settings
            .project
            .set_list(partitur_core::Level::Project, "models", &models)
            .unwrap();
        settings
    });
    fixture_full(None, ReviewMode::None, backends, default, settings)
}

/// [`fixture_reviewed`] on `backends`, of which `default` is the default, in a project whose
/// settings are `settings` where given.
fn fixture_full(
    defaults: Option<(BranchMode, &str)>,
    review: ReviewMode,
    backends: Vec<partitur_core::BackendInfo>,
    default: partitur_core::BackendId,
    settings: Option<partitur_core::ProjectSettings>,
) -> Fixture {
    let dir = TempDir::new().unwrap();
    let root = partitur_process::canonical(dir.path()).unwrap();
    let git = MemoryGit::new();
    for name in ["api", "docs", "web"] {
        let path = root.join(name);
        std::fs::create_dir_all(path.join(".git")).unwrap();
        git.add_repository(
            path.clone(),
            repo_info(&path, "main", &["dev", "main"], &["origin/main"]),
        );
    }
    let backend = RecordingBackend::new();
    let memory = MemoryStore::new();
    if let Some(settings) = settings {
        memory.set_default_settings(settings);
    }
    let files = partitur_core::testing::MemoryFiles::on_disk().with_settings_from(memory.clone());
    let clock = partitur_core::testing::FixedClock::default();
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(memory.clone()),
        Box::new(memory.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(clock.clone()),
    )
    .unwrap();
    let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
    let project = partitur_core::testing::open_project(&mut state.app, &files, dir.path()).unwrap();
    if defaults.is_some() {
        state.app.prepare_session(project, Scope::Project).unwrap();
    } else {
        state.app.new_session(project, Scope::Project).unwrap();
    }
    let (request, session) = backend
        .calls()
        .first()
        .and_then(Call::as_new_session)
        .map(|(request, session, _)| (request, session.clone()))
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: session.clone(),
        backend_session: BackendSessionId::new("b-1"),
        config: Vec::new(),
    };
    apply(&mut state, [Message::Backend(created)]);
    let session = match defaults {
        None => session,
        Some((mode, branch)) => {
            let _task = settle_git(&mut state, &git);
            state.app.draft_mode(mode).unwrap();
            state.app.draft_branch(branch.into()).unwrap();
            state.app.draft_review(review).unwrap();
            let Created::Session(created) = state.app.create_from_draft().unwrap() else {
                panic!("an orchestrator makes no branch of its own");
            };
            created
        }
    };
    state.tab = Tab::Session;
    assert!(state.app.session_view().unwrap().orchestrator);
    assert_eq!(state.error, None);
    Fixture {
        state,
        backend,
        git,
        files,
        memory,
        clock,
        session,
        root,
        _dir: dir,
    }
}

/// An orchestrator whose children start in Worktree mode on the branch `feat/x`.
fn worktree_fixture() -> Fixture {
    fixture_with(Some((BranchMode::Worktree, "feat/x")))
}

impl Fixture {
    /// The orchestrator proposes an `api` child and a `web` child; returns the proposal.
    fn propose(&mut self) -> ProposalId {
        let id = ProposalId::new();
        let proposed = TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![
                ProposedChild {
                    suggested: partitur_core::Suggested::default(),
                    repository: repository("api"),
                    prompt: "Add the endpoint".into(),
                    title: "API endpoint".into(),
                    title_source: partitur_core::TitleSource::Given,
                    base: None,
                },
                ProposedChild {
                    suggested: partitur_core::Suggested::default(),
                    repository: repository("web"),
                    prompt: "Show the endpoint's data".into(),
                    title: "Web page".into(),
                    title_source: partitur_core::TitleSource::Given,
                    base: None,
                },
            ],
        };
        feed(&mut self.state, &self.session, proposed);
        id
    }

    fn draft(&self, id: &ProposalId) -> Option<&ProposalDraft> {
        self.state
            .session
            .proposals
            .get(&(self.session.clone(), id.clone()))
    }

    fn new_sessions(&self) -> usize {
        self.backend
            .calls()
            .iter()
            .filter(|call| matches!(call, Call::NewSession { .. }))
            .count()
    }

    /// The titles of the orchestrator's children in the tree, sorted.
    fn child_titles(&self) -> Vec<String> {
        let mut titles: Vec<String> = self.children().into_iter().map(|node| node.title).collect();
        titles.sort_unstable();
        titles
    }

    /// Whether the orchestrator's child titled `title` grants permission requests without
    /// asking.
    fn child_auto_allows(&mut self, title: &str) -> bool {
        let child = self
            .children()
            .into_iter()
            .find(|node| node.title == title)
            .unwrap();
        self.auto_allows(&child.id)
    }

    /// The orchestrator's children in the tree.
    fn children(&self) -> Vec<SessionNode> {
        let tree = self.state.app.tree();
        let project = tree.projects.first().unwrap();
        let orchestrator = project
            .sessions
            .iter()
            .find(|node| node.id == self.session)
            .unwrap();
        orchestrator.children.clone()
    }

    /// Whether the session `id` grants permission requests without asking.
    fn auto_allows(&mut self, id: &SessionId) -> bool {
        self.state.app.select_session(id.clone()).unwrap();
        let auto_allow = self.state.app.session_view().unwrap().auto_allow;
        self.state.app.select_session(self.session.clone()).unwrap();
        auto_allow
    }

    /// Clicks the widget `target` and applies the messages the click sends, which it
    /// returns.
    fn click(&mut self, target: impl Into<Id>) -> Vec<Message> {
        let mut ui = simulator(view(&self.state));
        ui.click(target.into()).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut self.state, messages.clone());
        messages
    }

    /// Clicks the text `label` and applies the messages the click sends, which it
    /// returns.
    fn click_text(&mut self, label: &str) -> Vec<Message> {
        let mut ui = simulator(view(&self.state));
        ui.click(label).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut self.state, messages.clone());
        messages
    }

    /// The branch settings the orchestrator keeps for its children.
    fn defaults(&self) -> BranchChoice {
        self.state
            .app
            .session_view()
            .unwrap()
            .child_defaults
            .unwrap()
    }

    /// Lets git answer everything it was asked, and what those answers ask in turn.
    fn settle(&mut self) {
        let _task = settle_git(&mut self.state, &self.git);
        // An approval waits for the folders it asked about as well, and then runs its git work.
        if self.files.waiting() > 0 {
            crate::test_support::settle_files(&mut self.state, &self.files);
            let _task = settle_git(&mut self.state, &self.git);
        }
    }

    /// How many texts on screen read `label`.
    fn count(&self, label: &str) -> usize {
        shown(&mut simulator(view(&self.state)), label)
    }

    /// How many values of the open forms of the proposal `id` are marked `from
    /// orchestrator`, leaving out the backend, model, effort and review.
    fn branch_marks(&self, id: &ProposalId) -> usize {
        let mut ui = simulator(view(&self.state));
        let settings = (0..3)
            .flat_map(|index| {
                ["backend", "model", "effort", "review"]
                    .map(|setting| format!("from-{setting}-{index}"))
            })
            .filter(|name| ui.find(widget(id, name)).is_ok())
            .count();
        shown(&mut ui, FROM_ORCHESTRATOR) - settings
    }

    /// What the card checked about the child at `index`.
    fn check(&self, id: &ProposalId, index: usize) -> ChildCheck {
        self.draft(id).unwrap().split.checks.as_ref().unwrap()[index].clone()
    }

    /// What git was asked so far: the calls it answered and the requests waiting.
    fn git_asked(&self) -> (usize, usize) {
        (self.git.calls().len(), self.git.waiting())
    }

    /// Which of the forms of the children at the positions 0, 1 and 2 are on screen,
    /// told by their title fields.
    fn forms(&self, id: &ProposalId) -> [bool; 3] {
        let mut ui = simulator(view(&self.state));
        [0, 1, 2].map(|index| ui.find(widget(id, &format!("title-{index}"))).is_ok())
    }
}

/// Feeds every message through `update`, dropping the tasks: the simulator cannot run them.
fn apply(state: &mut State, messages: impl IntoIterator<Item = Message>) {
    for message in messages {
        let _task = update(state, message);
    }
}

fn proposal(id: &ProposalId, message: ProposalMessage) -> Message {
    Message::Session(SessionMessage::Proposal(id.clone(), message))
}

fn widget(id: &ProposalId, name: &str) -> Id {
    Id::from(format!("proposal-{id}-{name}"))
}

#[test]
fn a_pending_proposal_gets_a_draft_and_lists_its_children_and_the_skipped_repository() {
    let mut fixture = fixture();
    let id = fixture.propose();

    let draft = fixture.draft(&id).unwrap();
    let repositories: Vec<_> = draft.split.children.iter().map(|c| &c.repository).collect();
    assert_eq!(repositories, [&repository("api"), &repository("web")]);
    assert_eq!(draft.split.children[0].title, "API endpoint");
    assert_eq!(draft.split.children[0].prompt.trim(), "Add the endpoint");
    assert!(!draft.split.children[0].auto_allow);
    assert_eq!(draft.split.note, "");
    assert_eq!(draft.editing, Editing::Nothing);

    let mut ui = simulator(view(&fixture.state));
    ui.find("Proposed split").unwrap();
    ui.find("2 child sessions · 1 repo untouched").unwrap();
    ui.find(HINT).unwrap();
    assert_eq!(HINT, "click a row to edit its brief");
    for column in ["Repo", "Brief", "Starts"] {
        ui.find(column).unwrap();
    }
    // The children's rows, each with its repository, its title over its prompt.
    ui.find(widget(&id, "row-0")).unwrap();
    ui.find(widget(&id, "row-1")).unwrap();
    ui.find("api").unwrap();
    ui.find("web").unwrap();
    ui.find("API endpoint").unwrap();
    ui.find("Add the endpoint").unwrap();
    ui.find("Show the endpoint's data").unwrap();
    assert_eq!(shown(&mut ui, "starts now"), 2);
    // The repository without a child.
    ui.find(widget(&id, "skipped-docs")).unwrap();
    ui.find("docs").unwrap();
    assert_eq!(shown(&mut ui, "—"), 1);
    assert_eq!(shown(&mut ui, "skipped"), 1);
    ui.find("Approve split").unwrap();
    ui.find("Edit split").unwrap();
    ui.find("Reject").unwrap();
    // The key on the approve button, and the one that sends the prompt.
    assert_eq!(shown(&mut ui, "Enter"), 2);
    ui.find(widget(&id, "note")).unwrap();
    ui.find(REJECTION_NOTE).unwrap();
    assert_eq!(REJECTION_NOTE, "rejection note (optional)");
    // No form is open, and the picker belongs to editing the whole split.
    drop(ui);
    assert_eq!(fixture.forms(&id), [false, false, false]);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(widget(&id, "add")).is_err());
    assert!(ui.find("Done editing").is_err());
}

#[test]
fn the_header_counts_the_children_and_the_untouched_repositories() {
    assert_eq!(summary(1, 0), "1 child session");
    assert_eq!(summary(2, 0), "2 child sessions");
    assert_eq!(summary(1, 1), "1 child session · 1 repo untouched");
    assert_eq!(summary(0, 3), "0 child sessions · 3 repos untouched");
}

#[test]
fn a_click_on_a_childs_row_turns_it_into_its_form_one_row_at_a_time() {
    let mut fixture = fixture();
    let id = fixture.propose();

    let messages = fixture.click(widget(&id, "row-1"));
    assert_eq!(messages, [proposal(&id, ProposalMessage::OpenRow(1))]);
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::Row(1));
    assert_eq!(fixture.forms(&id), [false, true, false]);
    let mut ui = simulator(view(&fixture.state));
    for part in ["title-1", "prompt-1", "auto-1", "remove-1", "done-1"] {
        ui.find(widget(&id, part)).unwrap();
    }
    ui.find("remove").unwrap();
    // The form stands for the row, the other child keeps its row.
    assert!(ui.find(widget(&id, "row-1")).is_err());
    assert_eq!(shown(&mut ui, "starts now"), 1);
    drop(ui);

    let messages = fixture.click(widget(&id, "row-0"));
    assert_eq!(messages, [proposal(&id, ProposalMessage::OpenRow(0))]);
    assert_eq!(fixture.forms(&id), [true, false, false]);

    let messages = fixture.click_text("done");
    assert_eq!(messages, [proposal(&id, ProposalMessage::CloseRow)]);
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::Nothing);
    assert_eq!(fixture.forms(&id), [false, false, false]);

    // A row that does not exist opens nothing.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::OpenRow(2))],
    );
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::Nothing);
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_click_on_a_skipped_row_adds_a_child_and_opens_its_form() {
    let mut fixture = fixture();
    let id = fixture.propose();

    let messages = fixture.click(widget(&id, "skipped-docs"));

    assert_eq!(
        messages,
        [proposal(&id, ProposalMessage::Add(repository("docs")))]
    );
    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children.len(), 3);
    assert_eq!(draft.split.children[2].repository, repository("docs"));
    assert_eq!(draft.split.children[2].title, "");
    assert_eq!(draft.split.children[2].prompt.trim(), "");
    assert_eq!(draft.editing, Editing::Row(2));
    assert_eq!(fixture.forms(&id), [false, false, true]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("3 child sessions").unwrap();
    assert!(ui.find("skipped").is_err());
    drop(ui);

    // Left as it is, the new child's row says that its prompt is missing.
    fixture.click_text("done");
    let mut ui = simulator(view(&fixture.state));
    ui.find(NO_BRIEF).unwrap();
    assert_eq!(NO_BRIEF, "no brief yet");
}

#[test]
fn edit_split_opens_every_form_and_the_picker_until_it_is_pressed_again() {
    let mut fixture = fixture();
    let id = fixture.propose();
    fixture.click(widget(&id, "row-1"));

    let messages = fixture.click_text("Edit split");
    assert_eq!(messages, [proposal(&id, ProposalMessage::ToggleEditAll)]);
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::All);
    assert_eq!(fixture.forms(&id), [true, true, false]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Done editing").unwrap();
    assert!(ui.find("Edit split").is_err());
    // Leaving one form makes no sense while all are open.
    assert!(ui.find("done").is_err());
    assert_eq!(shown(&mut ui, "remove"), 2);
    // A pick list exposes neither its placeholder nor its menu entries to selectors, so
    // the picker is found by its id and its entries are checked directly.
    ui.find(widget(&id, "add")).unwrap();
    assert_eq!(ADD_CHILD, "add child");
    let model = fixture.state.app.session_view().unwrap();
    let names: Vec<String> = add_choices(&model)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(names, ["api", "docs", "web"]);
    drop((ui, model));

    // A child added now is one more open form, and one closed alone changes nothing.
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Add(repository("web"))),
            proposal(&id, ProposalMessage::CloseRow),
        ],
    );
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::All);
    assert_eq!(fixture.forms(&id), [true, true, true]);
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Remove(2))],
    );
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::All);

    let messages = fixture.click_text("Done editing");
    assert_eq!(messages, [proposal(&id, ProposalMessage::ToggleEditAll)]);
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::Nothing);
    assert_eq!(fixture.forms(&id), [false, false, false]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Edit split").unwrap();
    assert!(ui.find(widget(&id, "add")).is_err());
    assert_eq!(fixture.state.error, None);
}

#[test]
fn removing_and_adding_children_edits_the_draft() {
    let mut fixture = fixture();
    let id = fixture.propose();
    fixture.click(widget(&id, "row-0"));

    let messages = fixture.click(widget(&id, "remove-0"));
    assert_eq!(messages, [proposal(&id, ProposalMessage::Remove(0))]);
    // The form that was open belonged to the removed child.
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::Nothing);
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Add(repository("web"))),
            // A child that does not exist is not removed.
            proposal(&id, ProposalMessage::Remove(2)),
        ],
    );

    let draft = fixture.draft(&id).unwrap();
    let repositories: Vec<_> = draft.split.children.iter().map(|c| &c.repository).collect();
    assert_eq!(repositories, [&repository("web"), &repository("web")]);
    assert_eq!(draft.split.children[0].title, "Web page");
    assert_eq!(draft.split.children[1].title, "");
    assert_eq!(draft.split.children[1].prompt.trim(), "");
    assert_eq!(draft.editing, Editing::Row(1));
    let mut ui = simulator(view(&fixture.state));
    ui.find("2 child sessions · 2 repos untouched").unwrap();
    assert!(ui.find("API endpoint").is_err());
    assert_eq!(shown(&mut ui, "skipped"), 2);
    assert_eq!(fixture.state.error, None);
}

#[test]
fn approving_sends_the_draft_to_the_app() {
    let mut fixture = fixture();
    let id = fixture.propose();
    let before = fixture.new_sessions();
    fixture.click(widget(&id, "row-1"));

    let messages = fixture.click(widget(&id, "auto-1"));
    assert_eq!(
        messages,
        [proposal(&id, ProposalMessage::SetAutoAllow(1, true))]
    );
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::EditTitle(0, "  Endpoint v2 ".into())),
            proposal(&id, ProposalMessage::EditNote("ship it".into())),
        ],
    );
    let messages = fixture.click_text("Approve split");
    assert_eq!(messages, [proposal(&id, ProposalMessage::Approve)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.new_sessions(), before + 2);
    assert_eq!(fixture.child_titles(), ["Endpoint v2", "Web page"]);
    assert!(!fixture.child_auto_allows("Endpoint v2"));
    assert!(fixture.child_auto_allows("Web page"));
    assert!(fixture.draft(&id).is_none());
    let mut ui = simulator(view(&fixture.state));
    ui.find("You approved the split. Started").unwrap();
    assert!(ui.find("Approve split").is_err());
    assert!(ui.find("Proposed split").is_err());
}

#[test]
fn approving_without_edits_uses_the_proposal_and_the_orchestrators_toggle() {
    let mut fixture = fixture();
    apply(
        &mut fixture.state,
        [Message::Session(SessionMessage::SetAutoAllow(true))],
    );
    let id = fixture.propose();
    assert!(fixture.draft(&id).unwrap().split.children[1].auto_allow);

    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Approve)],
    );

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.child_titles(), ["API endpoint", "Web page"]);
    assert!(fixture.child_auto_allows("API endpoint"));
    assert!(fixture.child_auto_allows("Web page"));
    assert!(fixture.draft(&id).is_none());
}

#[test]
fn rejecting_with_a_note_records_it() {
    let mut fixture = fixture();
    let id = fixture.propose();
    let before = fixture.new_sessions();
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::EditNote("not now".into()))],
    );

    let messages = fixture.click_text("Reject");
    assert_eq!(messages, [proposal(&id, ProposalMessage::Reject)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).is_none());
    let mut ui = simulator(view(&fixture.state));
    ui.find("You rejected the split.").unwrap();
    ui.find("not now").unwrap();
    assert!(ui.find("Reject").is_err());
}

#[test]
fn an_approve_the_app_refuses_shows_the_error_and_keeps_the_draft() {
    let mut fixture = fixture();
    let id = fixture.propose();
    let before = fixture.new_sessions();
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Remove(0)),
            proposal(&id, ProposalMessage::Remove(0)),
        ],
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("0 child sessions · 3 repos untouched").unwrap();
    drop(ui);
    assert_eq!(
        fixture.click_text("Approve split"),
        [],
        "Approve is disabled"
    );
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Approve)],
    );

    let error = fixture.state.error.clone().unwrap();
    assert!(
        error.starts_with("cannot start these children: "),
        "{error}"
    );
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).unwrap().split.children.is_empty());
    let mut ui = simulator(view(&fixture.state));
    ui.find("Reject").unwrap();
}

#[test]
fn enter_approves_the_newest_undecided_proposal_on_the_session_tab() {
    let mut fixture = fixture();
    let older = fixture.propose();
    let newer = fixture.propose();
    let before = fixture.new_sessions();

    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.new_sessions(), before + 2);
    assert!(fixture.draft(&newer).is_none());
    assert!(fixture.draft(&older).is_some());

    // The next Enter decides the proposal that is the newest undecided one now.
    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
    assert_eq!(fixture.new_sessions(), before + 4);
    assert!(fixture.draft(&older).is_none());

    // With nothing left to decide, Enter does nothing.
    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
    assert_eq!(fixture.new_sessions(), before + 4);
    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.state.tab, Tab::Session);
}

#[test]
fn enter_approves_nothing_on_another_tab_or_under_the_search_panel() {
    let mut fixture = fixture();
    let id = fixture.propose();
    let before = fixture.new_sessions();

    for tab in [Tab::Projects, Tab::Env] {
        fixture.state.tab = tab;
        apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
        assert_eq!(fixture.new_sessions(), before, "{tab:?}");
        assert!(fixture.draft(&id).is_some(), "{tab:?}");
        fixture.state.tab = Tab::Session;
    }

    // The panel takes Enter for its highlighted session.
    apply(
        &mut fixture.state,
        [
            Message::Jump(JumpMessage::Open),
            Message::Key(BareKey::Enter),
        ],
    );
    assert_eq!(fixture.state.jump, None);
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).is_some());
    assert_eq!(fixture.state.error, None);
}

#[test]
fn enter_approves_no_split_without_children() {
    let mut fixture = fixture();
    let id = fixture.propose();
    let before = fixture.new_sessions();
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Remove(0)),
            proposal(&id, ProposalMessage::Remove(0)),
            Message::Key(BareKey::Enter),
        ],
    );

    // Like the disabled button, the key does not even ask the app.
    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).is_some());
}

#[test]
fn the_cards_fields_keep_enter_to_themselves() {
    let mut fixture = fixture();
    let id = fixture.propose();
    fixture.click(widget(&id, "row-0"));

    // A key a field takes never reaches the window, where Enter approves the split.
    let mut ui = simulator(view(&fixture.state));
    assert_eq!(ui.tap_key(key::Named::Enter), event::Status::Ignored);
    for field in ["title-0", "prompt-0", "note"] {
        ui.click(widget(&id, field)).unwrap();
        assert_eq!(
            ui.tap_key(key::Named::Enter),
            event::Status::Captured,
            "{field}"
        );
    }
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(!messages.contains(&proposal(&id, ProposalMessage::Approve)));
    apply(&mut fixture.state, messages);

    // The title and the note are as they were; the prompt got its line break.
    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children[0].title, "API endpoint");
    assert_eq!(draft.split.note, "");
    assert_eq!(draft.split.children.len(), 2);
}

#[test]
fn a_proposal_without_a_draft_is_shown_read_only() {
    let mut fixture = fixture();
    let id = fixture.propose();
    fixture.state.session.proposals.clear();

    let mut ui = simulator(view(&fixture.state));
    ui.find("Proposed split").unwrap();
    ui.find("2 child sessions · 1 repo untouched").unwrap();
    ui.find("API endpoint").unwrap();
    ui.find("Show the endpoint's data").unwrap();
    ui.find("skipped").unwrap();
    assert!(ui.find(HINT).is_err());
    assert!(ui.find("Approve split").is_err());
    assert!(ui.find(widget(&id, "row-0")).is_err());
    // A click on a row sends nothing.
    ui.click("API endpoint").unwrap();
    ui.click("skipped").unwrap();
    assert_eq!(ui.into_messages().count(), 0);
}

#[test]
fn closing_the_project_drops_its_drafts() {
    let mut fixture = fixture();
    let id = fixture.propose();
    assert!(fixture.draft(&id).is_some());
    let project = fixture.state.app.tree().projects[0].id.clone();

    apply(
        &mut fixture.state,
        [Message::Projects(ProjectsMessage::Close(project))],
    );

    assert_eq!(fixture.state.error, None);
    assert!(fixture.state.session.proposals.is_empty());
}

#[test]
fn enter_does_nothing_on_an_archived_orchestrator() {
    let mut fixture = fixture();
    let id = fixture.propose();
    let before = fixture.new_sessions();
    let orchestrator = fixture.state.app.current_session().unwrap();
    fixture.state.app.archive(orchestrator).unwrap();

    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).is_some());
}

#[test]
fn every_child_starts_from_the_orchestrators_branch_choice() {
    let mut fixture = worktree_fixture();
    let defaults = fixture.defaults();
    assert_eq!(defaults.mode, BranchMode::Worktree);
    assert_eq!(defaults.branch, "feat/x");

    let id = fixture.propose();

    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children[0].branch, defaults);
    assert_eq!(draft.split.children[1].branch, defaults);
    let branches: Vec<BranchChoice> = draft
        .split
        .choices()
        .into_iter()
        .map(|choice| choice.branch)
        .collect();
    assert_eq!(branches, [defaults.clone(), defaults]);

    // An orchestrator that keeps no settings for its children starts them checked out.
    let mut plain = fixture_with(None);
    let id = plain.propose();
    assert_eq!(
        plain.draft(&id).unwrap().split.children[0].branch,
        BranchChoice::default()
    );
}

#[test]
fn a_value_that_still_equals_the_orchestrators_is_marked() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    // The folder, the branch kind, the branch name, the base and the fetch checkbox.
    assert_eq!(fixture.branch_marks(&id), 5);
    let mut ui = simulator(view(&fixture.state));
    for part in [
        "folder-0-main",
        "folder-0-worktree",
        "kind-0-as-is",
        "kind-0-existing",
        "kind-0-new",
        "branch-0",
        "base-0",
        "fetch-0",
    ] {
        ui.find(widget(&id, part)).unwrap();
    }
    let worktree = fixture.check(&id, 0).worktree.unwrap();
    let written = home_path::abbreviated(&worktree, home_path::home().as_ref());
    assert_eq!(shown(&mut ui, &written), 1);
    assert_eq!(shown(&mut ui, "Fetch origin and start from origin/main"), 1);
    drop(ui);

    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::EditBranch(0, "feat/y".into()),
        )],
    );
    assert_eq!(fixture.branch_marks(&id), 4);
    assert_eq!(
        fixture.draft(&id).unwrap().split.children[0].branch.branch,
        "feat/y"
    );
    // The check follows the edit.
    assert!(
        fixture
            .check(&id, 0)
            .worktree
            .is_some_and(|worktree| on_disk(&worktree).ends_with("api-wt/feat/y"))
    );

    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::SetFetch(0, false)),
            proposal(&id, ProposalMessage::SetBase(0, "dev".into())),
        ],
    );
    assert_eq!(fixture.branch_marks(&id), 2);
    assert_eq!(fixture.check(&id, 0).base.as_deref(), Some("dev"));
    assert!(!fixture.check(&id, 0).fetch);

    // The main checkout as it is needs no name, base or fetch.
    let messages = fixture.click(widget(&id, "folder-0-main"));
    assert_eq!(
        messages,
        [proposal(
            &id,
            ProposalMessage::SetFolder(0, Folder::MainCheckout)
        )]
    );
    assert_eq!(fixture.branch_marks(&id), 1);
    let messages = fixture.click(widget(&id, "kind-0-as-is"));
    assert_eq!(
        messages,
        [proposal(&id, ProposalMessage::SetKind(0, BranchKind::AsIs))]
    );
    assert_eq!(fixture.branch_marks(&id), 0);
    assert_eq!(fixture.count("works in api as it is now"), 1);
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(widget(&id, "branch-0")).is_err());
    assert!(ui.find(widget(&id, "base-0")).is_err());
    assert_eq!(fixture.state.error, None);
}

#[test]
fn a_child_added_from_a_skipped_row_starts_from_the_orchestrator_too() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    let defaults = fixture.defaults();

    fixture.click(widget(&id, "skipped-docs"));
    assert_eq!(
        fixture.draft(&id).unwrap().split.children[2].branch,
        defaults
    );

    // So does one added from the picker of `Edit split`.
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::ToggleEditAll),
            proposal(&id, ProposalMessage::Add(repository("web"))),
        ],
    );
    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children[3].branch, defaults);
    assert_eq!(draft.split.checks.as_ref().unwrap().len(), 4);
}

#[test]
fn a_row_with_a_problem_says_why_and_approve_is_disabled() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    assert_eq!(fixture.check(&id, 0).problem, None);

    // A second child in `api` wants the same branch there.
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Add(repository("api"))),
            proposal(&id, ProposalMessage::CloseRow),
        ],
    );
    let problem = fixture.check(&id, 2).problem.unwrap();
    assert!(problem.contains("feat/x"), "{problem}");
    assert!(fixture.count(&problem) >= 1);
    // Each row names its mode and branch.
    assert_eq!(fixture.count("Worktree"), 3);
    assert_eq!(fixture.count("feat/x"), 3);

    let asked = fixture.git_asked();
    let before = fixture.new_sessions();
    assert_eq!(fixture.click_text("Approve split"), []);
    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
    assert_eq!(fixture.git_asked(), asked);
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).is_some());
    assert_eq!(fixture.state.error, None);

    // Without the clash the split can be approved again.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Remove(2))],
    );
    assert_eq!(fixture.count(&problem), 0);
    assert_eq!(fixture.click_text("Approve split").len(), 1);
}

#[test]
fn a_worktree_folder_that_exists_shows_once_the_files_port_says_so() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    let folder = fixture.check(&id, 0).worktree.unwrap();
    std::fs::create_dir_all(on_disk(&folder)).unwrap();
    // A change to the card asks about the folder again.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Add(repository("docs")))],
    );
    assert_eq!(fixture.check(&id, 0).problem, None);

    crate::test_support::settle_files(&mut fixture.state, &fixture.files);

    let problem = format!("{} already exists", folder.display());
    assert_eq!(fixture.check(&id, 0).problem, Some(problem.clone()));
    assert!(fixture.count(&problem) >= 1);
}

#[test]
fn a_blocked_split_says_next_to_approve_which_child_blocks_it() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    assert_eq!(fixture.count("Cannot approve"), 0);

    // A bad branch name in `web` blocks the split, and the line names `web`.
    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::EditBranch(1, "bad name".into()),
        )],
    );
    let problem = fixture.check(&id, 1).problem.unwrap();
    let alone = format!("Cannot approve: web: {problem}");
    assert_eq!(fixture.count(&alone), 1);

    // A second `api` child that wants `feat/x` there too comes after it.
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Add(repository("api"))),
            proposal(&id, ProposalMessage::CloseRow),
        ],
    );
    assert!(fixture.check(&id, 2).problem.is_some());
    assert_eq!(fixture.count(&alone), 0);
    assert_eq!(fixture.count(&format!("{alone} (and 1 more)")), 1);

    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Remove(2)),
            proposal(&id, ProposalMessage::EditBranch(1, "feat/x".into())),
        ],
    );
    assert_eq!(fixture.count("Cannot approve"), 0);
}

#[test]
fn approving_sends_each_childs_branch_choice() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    let defaults = fixture.defaults();
    fixture.click(widget(&id, "row-1"));
    let messages = fixture.click(widget(&id, "folder-1-main"));
    assert_eq!(
        messages,
        [proposal(
            &id,
            ProposalMessage::SetFolder(1, Folder::MainCheckout)
        )]
    );
    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::EditBranch(1, "feat/web".into()),
        )],
    );
    let worktree = fixture.check(&id, 0).worktree.unwrap();
    let branches: Vec<BranchChoice> = fixture
        .draft(&id)
        .unwrap()
        .split
        .choices()
        .into_iter()
        .map(|choice| choice.branch)
        .collect();
    assert_eq!(
        branches,
        [
            defaults.clone(),
            BranchChoice {
                mode: BranchMode::NewBranch,
                branch: "feat/web".into(),
                ..defaults
            }
        ]
    );
    let before = fixture.backend.calls().len();

    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
    fixture.settle();

    assert_eq!(fixture.state.error, None);
    let cwds: Vec<MachinePath> = fixture.backend.calls()[before..]
        .iter()
        .filter_map(Call::as_new_session)
        .map(|(_, _, cwd)| cwd.to_owned())
        .collect();
    assert_eq!(cwds, [worktree, at(fixture.root.join("web"))]);
    let model = fixture.state.app.session_view().unwrap();
    let approved = model
        .entries
        .iter()
        .find_map(|entry| match entry {
            Entry::Proposal {
                decision: Some(Decision::Approved(approved)),
                ..
            } => Some(approved.clone()),
            _ => None,
        })
        .unwrap();
    let made: Vec<(BranchMode, Option<String>)> = approved
        .into_iter()
        .map(|child| (child.mode, child.branch))
        .collect();
    assert_eq!(
        made,
        [
            (BranchMode::Worktree, Some("feat/x".into())),
            (BranchMode::NewBranch, Some("feat/web".into()))
        ]
    );
}

#[test]
fn the_branch_field_keeps_enter_to_itself() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    let mut ui = simulator(view(&fixture.state));
    for field in ["title-0", "prompt-0", "branch-0", "note"] {
        ui.click(widget(&id, field)).unwrap();
        assert_eq!(
            ui.tap_key(key::Named::Enter),
            event::Status::Captured,
            "{field}"
        );
    }
    let messages: Vec<Message> = ui.into_messages().collect();
    assert!(!messages.contains(&proposal(&id, ProposalMessage::Approve)));
    apply(&mut fixture.state, messages);

    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children[0].branch.branch, "feat/x");
    assert_eq!(fixture.state.error, None);
}

#[test]
fn the_card_says_loading_until_the_branches_arrive() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();

    // Both children make a branch, so both wait for their repositories.
    assert_eq!(fixture.count("loading…"), 2);
    assert!(fixture.check(&id, 0).loading);
    assert_eq!(fixture.click_text("Approve split"), []);
    let before = fixture.new_sessions();
    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
    assert_eq!(fixture.new_sessions(), before);
    assert!(fixture.draft(&id).is_some());
    assert_eq!(fixture.state.error, None);
    // An open form says it in its base and fetch rows, and its model, whose list a
    // background agent fetches, says it too.
    fixture.click(widget(&id, "row-0"));
    assert_eq!(fixture.count("loading…"), 4);

    fixture.settle();

    assert_eq!(fixture.count("loading…"), 1);
    assert!(!fixture.check(&id, 0).loading);
    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
}

#[test]
fn unreadable_repositories_settle_until_the_user_edits_the_card() {
    let mut fixture = worktree_fixture();
    for _ in 0..10 {
        for name in ["api", "web"] {
            fixture
                .git
                .fail_next(GitOp::Inspect, fixture.root.join(name));
        }
    }
    let before = fixture.git.calls().len();
    let first = fixture.propose();
    let second = fixture.propose();

    fixture.settle();

    // Each card read both repositories once, and shows why it failed.
    assert_eq!(fixture.git.calls().len() - before, 4);
    assert!(fixture.check(&first, 0).problem.is_some());
    assert!(fixture.check(&second, 1).problem.is_some());
    apply(
        &mut fixture.state,
        [proposal(
            &first,
            ProposalMessage::EditBranch(0, "feat/y".into()),
        )],
    );
    assert!(fixture.check(&first, 0).loading);
    assert_eq!(fixture.git.calls().len() - before, 6);
}

#[test]
fn approving_shows_approving_and_locks_the_card() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.count("approving…"), 1);
    assert_eq!(fixture.count("Approve split"), 0);
    // Only the composer still offers Enter.
    assert_eq!(fixture.count("Enter"), 1);

    let asked = fixture.git_asked();
    assert_eq!(fixture.click_text("approving…"), []);
    assert_eq!(fixture.click_text("Reject"), []);
    assert_eq!(fixture.click_text("Edit split"), []);
    assert_eq!(fixture.click(widget(&id, "done-0")), []);
    assert_eq!(fixture.click(widget(&id, "row-1")), []);
    assert_eq!(fixture.click(widget(&id, "skipped-docs")), []);
    assert_eq!(fixture.click(widget(&id, "remove-0")), []);
    assert_eq!(fixture.click(widget(&id, "folder-0-main")), []);
    assert_eq!(fixture.click(widget(&id, "kind-0-existing")), []);
    let mut ui = simulator(view(&fixture.state));
    ui.click(widget(&id, "branch-0")).unwrap();
    ui.typewrite("y");
    ui.click(widget(&id, "note")).unwrap();
    ui.typewrite("n");
    assert_eq!(ui.into_messages().count(), 0);
    apply(&mut fixture.state, [Message::Key(BareKey::Enter)]);
    // A message sent anyway changes nothing.
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::EditBranch(0, "feat/z".into())),
            proposal(&id, ProposalMessage::Remove(1)),
        ],
    );
    assert_eq!(fixture.git_asked(), asked);
    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children.len(), 2);
    assert_eq!(draft.split.children[0].branch.branch, "feat/x");
    assert_eq!(fixture.state.error, None);

    // The rest of the window works as usual.
    apply(&mut fixture.state, [Message::SelectTab(Tab::Projects)]);
    assert_eq!(fixture.state.tab, Tab::Projects);
    apply(&mut fixture.state, [Message::SelectTab(Tab::Session)]);

    // Once the fresh reading is in, the approval's own repositories are busy with it,
    // which the card does not count against it.
    for event in fixture.git.answer() {
        apply(&mut fixture.state, [Message::Git(event)]);
    }
    // Neither the open form nor the other row says so.
    for (index, busy) in [
        (0, "api is busy with another branch change"),
        (1, "web is busy with another branch change"),
    ] {
        assert_eq!(fixture.check(&id, index).problem.as_deref(), Some(busy));
        assert_eq!(fixture.count(busy), 0, "{busy}");
    }
    // Nor does the line by the buttons.
    assert_eq!(
        fixture.count("Cannot approve: api: api is busy with another branch change (and 1 more)"),
        0
    );
    assert_eq!(fixture.count("approving…"), 1);

    fixture.settle();

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.child_titles(), ["API endpoint", "Web page"]);
    let mut ui = simulator(view(&fixture.state));
    ui.find("You approved the split. Started").unwrap();
    assert!(ui.find("approving…").is_err());
    assert!(ui.find("Proposed split").is_err());
    // The decided proposal needs its draft no more.
    assert!(fixture.draft(&id).is_none());
}

#[test]
fn a_failed_approval_keeps_the_card_with_the_error() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    // The worktree in `api` is made, the one in `web` fails, so the first is undone.
    fixture
        .git
        .fail_next(GitOp::AddWorktree, fixture.root.join("web"));
    let before = fixture.new_sessions();

    fixture.click_text("Approve split");
    fixture.settle();

    let error = fixture
        .state
        .app
        .session_view()
        .unwrap()
        .approval
        .unwrap()
        .error
        .unwrap();
    assert_eq!(fixture.count(&error), 1);
    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.new_sessions(), before);
    assert_eq!(fixture.draft(&id).unwrap().split.children.len(), 2);
    // The card checked the repositories again once the undo was done.
    assert!(!fixture.check(&id, 0).loading);
    assert_eq!(fixture.check(&id, 0).problem, None);
    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
    assert_eq!(fixture.count("approving…"), 1);
}

#[test]
fn the_base_and_fetch_are_marked_as_they_apply() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));
    assert_eq!(fixture.branch_marks(&id), 5);

    // `dev` has no remote counterpart, so the fetch the child still wants does not apply.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::SetBase(0, "dev".into()))],
    );

    assert!(fixture.draft(&id).unwrap().split.children[0].branch.fetch);
    assert!(!fixture.check(&id, 0).fetch);
    assert_eq!(fixture.branch_marks(&id), 3);
}

#[test]
fn archiving_the_session_in_a_childs_checkout_clears_its_problem() {
    let mut fixture = worktree_fixture();
    let project = fixture.state.app.tree().projects[0].id.clone();
    let web = fixture
        .state
        .app
        .new_session(project, Scope::Repository(repository("web")))
        .unwrap();
    fixture
        .state
        .app
        .select_session(fixture.session.clone())
        .unwrap();
    let id = fixture.propose();
    fixture.settle();
    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::SetFolder(1, Folder::MainCheckout),
        )],
    );
    let problem = fixture.check(&id, 1).problem.unwrap();
    assert!(problem.starts_with("web is in use by"), "{problem}");
    assert_eq!(fixture.count(&problem), 1);
    assert_eq!(fixture.click_text("Approve split"), []);

    apply(
        &mut fixture.state,
        [
            Message::Projects(ProjectsMessage::Archive(web)),
            Message::Confirm(crate::confirm_sheet::ConfirmMessage::Confirm),
        ],
    );

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.check(&id, 1).problem, None);
    assert_eq!(fixture.count(&problem), 0);
    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
}

#[test]
fn a_session_made_in_a_childs_checkout_shows_on_the_card() {
    use crate::new_session_sheet::NewSessionMessage;

    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::SetFolder(1, Folder::MainCheckout),
        )],
    );
    assert_eq!(fixture.check(&id, 1).problem, None);
    let project = fixture.state.app.tree().projects[0].id.clone();

    // A Checked-out session in `web`, made in the new-session sheet.
    apply(
        &mut fixture.state,
        [Message::Projects(ProjectsMessage::NewSession(
            project,
            Scope::Repository(repository("web")),
        ))],
    );
    let (request, session) = fixture
        .backend
        .calls()
        .iter()
        .filter_map(Call::as_new_session)
        .map(|(request, session, _)| (request, session.clone()))
        .next_back()
        .unwrap();
    let warm = BackendEvent::SessionCreated {
        request,
        session,
        backend_session: BackendSessionId::new("b-web"),
        config: Vec::new(),
    };
    apply(&mut fixture.state, [Message::Backend(warm)]);
    fixture.settle();
    apply(
        &mut fixture.state,
        [
            Message::NewSession(NewSessionMessage::Folder(Folder::MainCheckout)),
            Message::NewSession(NewSessionMessage::Kind(BranchKind::AsIs)),
            Message::NewSession(NewSessionMessage::Create),
        ],
    );
    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.state.app.draft(), None);

    let problem = fixture.check(&id, 1).problem.unwrap();
    assert!(problem.starts_with("web is in use by"), "{problem}");
    // Back on the orchestrator, the card says so.
    apply(
        &mut fixture.state,
        [
            Message::SelectSession(fixture.session.clone()),
            Message::SelectTab(Tab::Session),
        ],
    );
    assert_eq!(fixture.count(&problem), 1);
    assert_eq!(fixture.click_text("Approve split"), []);
}

impl Fixture {
    /// Types `typed` into the existing-branch picker of the child at `index` and presses
    /// Enter; applies the messages that sends, which it returns.
    fn type_existing(&mut self, id: &ProposalId, index: usize, typed: &str) -> Vec<Message> {
        let mut ui = simulator(view(&self.state));
        ui.click(widget(id, &format!("existing-{index}"))).unwrap();
        let _ = ui.typewrite(typed);
        let enter = ui.tap_key(key::Named::Enter);
        let messages: Vec<Message> = ui.into_messages().collect();
        // Enter picks the branch and stays in the picker instead of approving the split.
        if !messages.is_empty() {
            assert_eq!(enter, event::Status::Captured);
        }
        apply(&mut self.state, messages.clone());
        messages
    }
}

#[test]
fn a_child_switches_to_an_existing_branch() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    let messages = fixture.click(widget(&id, "kind-0-existing"));

    assert_eq!(
        messages,
        [proposal(
            &id,
            ProposalMessage::SetKind(0, BranchKind::Existing)
        )]
    );
    assert_eq!(
        fixture.check(&id, 0).problem.as_deref(),
        Some("pick a branch")
    );
    let mut ui = simulator(view(&fixture.state));
    ui.find(widget(&id, "existing-0")).unwrap();
    // A new branch's name, base and fetch are not asked for.
    for absent in ["branch-0", "base-0", "fetch-0"] {
        assert!(ui.find(widget(&id, absent)).is_err(), "{absent}");
    }
    drop(ui);

    let messages = fixture.type_existing(&id, 0, "dev");

    assert_eq!(
        messages,
        [proposal(&id, ProposalMessage::SetExisting(0, "dev".into()))]
    );
    let branch = &fixture.draft(&id).unwrap().split.children[0].branch;
    assert_eq!(branch.mode, BranchMode::ExistingWorktree);
    assert_eq!(branch.existing.as_deref(), Some("dev"));
    let check = fixture.check(&id, 0);
    assert_eq!(check.problem, None);
    assert_eq!(check.note.as_deref(), Some("adds a worktree for it"));
    assert_eq!(fixture.count("adds a worktree for it"), 1);
    // Only the folder still equals the orchestrator's; the branch picked is never marked.
    assert_eq!(fixture.branch_marks(&id), 1);
    let worktree = check.worktree.unwrap();
    assert!(
        on_disk(&worktree).ends_with("api-wt/dev"),
        "{}",
        worktree.display()
    );
    let written = home_path::abbreviated(&worktree, home_path::home().as_ref());
    assert_eq!(fixture.count(&written), 1);

    // The row names the existing branch.
    fixture.click(widget(&id, "done-0"));
    assert_eq!(fixture.count("Existing worktree"), 1);
    assert_eq!(fixture.count("dev"), 1);
    assert_eq!(fixture.count("adds a worktree for it"), 1);

    // In the main checkout the child switches it to the branch.
    fixture.click(widget(&id, "row-0"));
    assert_eq!(
        fixture.click(widget(&id, "folder-0-main")),
        [proposal(
            &id,
            ProposalMessage::SetFolder(0, Folder::MainCheckout)
        )]
    );
    assert_eq!(
        fixture.check(&id, 0).note.as_deref(),
        Some("switches api itself to dev")
    );
    assert_eq!(fixture.branch_marks(&id), 0);
    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
}

#[test]
fn use_existing_on_a_child_row() {
    let mut fixture = fixture_with(Some((BranchMode::Worktree, "dev")));
    let id = fixture.propose();
    fixture.settle();
    let problem = "branch dev already exists in api";
    assert_eq!(fixture.check(&id, 0).problem.as_deref(), Some(problem));
    assert_eq!(fixture.check(&id, 0).use_existing.as_deref(), Some("dev"));
    // Each row offers it beside its problem, and a click on it opens no form.
    assert_eq!(fixture.count("use existing"), 2);
    assert_eq!(
        fixture.click(widget(&id, "use-existing-1")),
        [proposal(&id, ProposalMessage::UseExisting(1))]
    );
    assert_eq!(fixture.draft(&id).unwrap().editing, Editing::Nothing);
    assert_eq!(fixture.check(&id, 1).problem, None);

    fixture.click(widget(&id, "row-0"));
    // The folder, the branch kind, the name, the base and the fetch checkbox.
    assert_eq!(fixture.branch_marks(&id), 5);
    assert_eq!(fixture.count(problem), 1);
    assert_eq!(fixture.count("use existing"), 1);

    let messages = fixture.click(widget(&id, "use-existing-0"));

    assert_eq!(messages, [proposal(&id, ProposalMessage::UseExisting(0))]);
    let branch = &fixture.draft(&id).unwrap().split.children[0].branch;
    assert_eq!(branch.mode, BranchMode::ExistingWorktree);
    assert_eq!(branch.existing.as_deref(), Some("dev"));
    assert_eq!(fixture.check(&id, 0).problem, None);
    assert_eq!(fixture.count(problem), 0);
    assert_eq!(fixture.count("use existing"), 0);
    assert_eq!(fixture.count("Cannot approve"), 0);
    // The kind's mark is gone with the edit; the folder's stays.
    assert_eq!(fixture.branch_marks(&id), 1);
    let mut ui = simulator(view(&fixture.state));
    ui.find(widget(&id, "existing-0")).unwrap();
    drop(ui);

    // Without a name that exists, the message changes nothing.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::UseExisting(0))],
    );
    assert_eq!(
        fixture.draft(&id).unwrap().split.children[0].branch.mode,
        BranchMode::ExistingWorktree
    );
    assert_eq!(fixture.state.error, None);
}

#[test]
fn two_children_share_a_worktree_and_say_so() {
    let mut fixture = worktree_fixture();
    let api = fixture.root.join("api");
    let tree = fixture.root.join("api-dev");
    std::fs::create_dir_all(&tree).unwrap();
    let mut info = repo_info(&api, "main", &["dev", "main"], &["origin/main"]);
    info.worktrees.push(WorktreeInfo {
        path: at(tree.clone()),
        head: Head::Branch("dev".into()),
        prunable: false,
    });
    fixture.git.add_repository(api, info);
    let id = fixture.propose();
    fixture.settle();

    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::Add(repository("api"))),
            proposal(&id, ProposalMessage::EditTitle(2, "Second".into())),
            proposal(&id, ProposalMessage::SetKind(0, BranchKind::Existing)),
            proposal(&id, ProposalMessage::SetExisting(0, "dev".into())),
            proposal(&id, ProposalMessage::SetKind(2, BranchKind::Existing)),
        ],
    );
    let messages = fixture.type_existing(&id, 2, "dev");
    assert_eq!(
        messages,
        [proposal(&id, ProposalMessage::SetExisting(2, "dev".into()))]
    );
    fixture.click(widget(&id, "done-2"));
    fixture.settle();

    let first = "uses its existing worktree · also used by \"Second\"";
    let second = "uses its existing worktree · also used by \"API endpoint\"";
    assert_eq!(fixture.check(&id, 0).note.as_deref(), Some(first));
    assert_eq!(fixture.check(&id, 2).note.as_deref(), Some(second));
    assert_eq!(fixture.check(&id, 0).problem, None);
    assert_eq!(fixture.check(&id, 2).problem, None);
    assert_eq!(fixture.check(&id, 0).worktree.as_ref(), Some(&at(&tree)));
    // Each row notes the other.
    assert_eq!(fixture.count(first), 1);
    assert_eq!(fixture.count(second), 1);
    assert_eq!(fixture.count("Cannot approve"), 0);
    assert_eq!(
        fixture.click_text("Approve split"),
        [proposal(&id, ProposalMessage::Approve)]
    );
}

#[test]
fn the_card_locks_the_picker_while_approving() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::SetKind(0, BranchKind::Existing)),
            proposal(&id, ProposalMessage::SetExisting(0, "dev".into())),
        ],
    );
    // A combo box draws its selection itself, so it is read from what the picker gets.
    let pick = &fixture.draft(&id).unwrap().picks[0];
    let label = pick.label_of(Some("dev")).map(ToString::to_string);
    assert_eq!(label.as_deref(), Some("dev"));
    assert_eq!(fixture.count("dev"), 0);

    // The worktree for `dev` is git work, so the approval waits for it.
    fixture.click_text("Approve split");
    assert_eq!(fixture.count("approving…"), 1);

    let asked = fixture.git_asked();
    assert_eq!(fixture.type_existing(&id, 0, "main"), []);
    assert_eq!(fixture.click(widget(&id, "kind-0-new")), []);
    assert_eq!(fixture.click(widget(&id, "folder-0-main")), []);
    // The picker is a frame with the branch picked.
    assert_eq!(fixture.count("dev"), 1);
    assert_eq!(fixture.count("find a branch"), 0);
    // A message sent anyway changes nothing.
    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::SetExisting(0, "main".into())),
            proposal(&id, ProposalMessage::SetFolder(0, Folder::MainCheckout)),
            proposal(&id, ProposalMessage::SetKind(0, BranchKind::New)),
            proposal(&id, ProposalMessage::UseExisting(0)),
        ],
    );
    assert_eq!(fixture.git_asked(), asked);
    let branch = &fixture.draft(&id).unwrap().split.children[0].branch;
    assert_eq!(branch.mode, BranchMode::ExistingWorktree);
    assert_eq!(branch.existing.as_deref(), Some("dev"));

    fixture.settle();
    assert_eq!(fixture.state.error, None);
    assert!(fixture.draft(&id).is_none());
}

#[test]
fn a_kind_a_folder_does_not_offer_changes_nothing() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));
    let asked = fixture.git_asked();

    // As is cannot be picked in a worktree.
    assert_eq!(fixture.click(widget(&id, "kind-0-as-is")), []);
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::SetKind(0, BranchKind::AsIs))],
    );

    assert_eq!(fixture.git_asked(), asked);
    assert_eq!(
        fixture.draft(&id).unwrap().split.children[0].branch.mode,
        BranchMode::Worktree
    );
}

/// A state whose current session is a plain session in the repository `api` of a
/// project with `api` and `web`, working in a worktree of its branch `feature-x` made
/// from `main`. Git knows each repository with `main` checked out and the branches `dev`
/// and `release` besides.
fn sibling_fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let root = partitur_process::canonical(dir.path()).unwrap();
    let git = MemoryGit::new();
    for name in ["api", "web"] {
        let path = root.join(name);
        std::fs::create_dir_all(path.join(".git")).unwrap();
        git.add_repository(
            path.clone(),
            repo_info(&path, "main", &["dev", "main", "release"], &["origin/main"]),
        );
    }
    let backend = RecordingBackend::new();
    let (backends, default) = single_claude();
    let memory = MemoryStore::new();
    let files = partitur_core::testing::MemoryFiles::on_disk().with_settings_from(memory.clone());
    let clock = partitur_core::testing::FixedClock::default();
    let app = App::load(
        Box::new(backend.clone()),
        Box::new(memory.clone()),
        Box::new(memory.clone()),
        Box::new(git.clone()),
        Box::new(files.clone()),
        backends,
        default,
        GlobalSettings::default(),
        Box::new(clock.clone()),
    )
    .unwrap();
    let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
    let project = partitur_core::testing::open_project(&mut state.app, &files, dir.path()).unwrap();
    state
        .app
        .prepare_session(project, Scope::Repository(repository("api")))
        .unwrap();
    attach_last(&mut state, &backend, "b-warm");
    let _task = settle_git(&mut state, &git);
    state.app.draft_mode(BranchMode::Worktree).unwrap();
    state.app.draft_branch("feature-x".into()).unwrap();
    assert!(matches!(
        state.app.create_from_draft().unwrap(),
        Created::Pending
    ));
    crate::test_support::settle_files(&mut state, &files);
    let _task = settle_git(&mut state, &git);
    attach_last(&mut state, &backend, "b-proposer");
    state.tab = Tab::Session;
    let model = state.app.session_view().unwrap();
    let session = model.id.clone();
    let siblings = model.siblings.clone().unwrap();
    assert_eq!(siblings.proposer_branch.as_deref(), Some("feature-x"));
    assert_eq!(siblings.choice.base.as_deref(), Some("main"));
    drop(model);
    assert_eq!(state.error, None);
    Fixture {
        state,
        backend,
        git,
        files,
        memory,
        clock,
        session,
        root,
        _dir: dir,
    }
}

/// Answers the newest session the backend was asked for with `backend_session`.
fn attach_last(state: &mut State, backend: &RecordingBackend, backend_session: &str) {
    let (request, session) = backend
        .calls()
        .iter()
        .filter_map(Call::as_new_session)
        .map(|(request, session, _)| (request, session.clone()))
        .next_back()
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session,
        backend_session: BackendSessionId::new(backend_session),
        config: Vec::new(),
    };
    apply(state, [Message::Backend(created)]);
}

impl Fixture {
    /// The plain session proposes a sibling in its own repository, from `base` when
    /// given; returns the proposal, once git has answered.
    fn propose_sibling(&mut self, base: Option<&str>) -> ProposalId {
        let tool = partitur_core::PeerTool::ProposeSession {
            suggested: partitur_core::Suggested::default(),
            repository: None,
            title: "Follow up".into(),
            prompt: "Do the rest".into(),
            base: base.map(str::to_owned),
        };
        crate::test_support::deliver_tool(&mut self.state, self.session.clone(), tool);
        self.settle();
        let model = self.state.app.session_view().unwrap();
        model
            .entries
            .iter()
            .rev()
            .find_map(|entry| match entry {
                Entry::Proposal { id, .. } => Some(id.clone()),
                _ => None,
            })
            .unwrap()
    }
}

#[test]
fn a_sibling_proposal_shows_a_one_row_proposed_session_card() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);

    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children.len(), 1);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Proposed session").unwrap();
    ui.find(SIBLING_SUMMARY).unwrap();
    ui.find(widget(&id, "row-0")).unwrap();
    ui.find("Follow up").unwrap();
    ui.find("Do the rest").unwrap();
    for absent in ["Proposed split", "skipped", "Edit split", "Approve split"] {
        assert_eq!(shown(&mut ui, absent), 0, "{absent}");
    }
    ui.find("Approve").unwrap();
    ui.find("Reject").unwrap();
    assert!(ui.find(widget(&id, "skipped-web")).is_err());
    drop(ui);

    // Without the sheet's way to edit everything, no picker adds a row.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::ToggleEditAll)],
    );
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(widget(&id, "add")).is_err());
}

#[test]
fn a_sibling_row_has_no_remove_button_and_no_from_orchestrator_markers() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);

    fixture.click(widget(&id, "row-0"));

    assert_eq!(fixture.forms(&id), [true, false, false]);
    let mut ui = simulator(view(&fixture.state));
    ui.find(widget(&id, "title-0")).unwrap();
    ui.find(widget(&id, "done-0")).unwrap();
    assert!(ui.find(widget(&id, "remove-0")).is_err());
    assert_eq!(shown(&mut ui, "remove"), 0);
    assert_eq!(shown(&mut ui, FROM_ORCHESTRATOR), 0);
}

#[test]
fn a_sibling_form_starts_from_the_proposers_settings() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);

    let draft = fixture.draft(&id).unwrap();
    let branch = &draft.split.children[0].branch;
    assert_eq!(branch.mode, BranchMode::Worktree);
    assert_eq!(branch.base.as_deref(), Some("main"));
    assert_eq!(branch.branch, "");
    assert_eq!(fixture.check(&id, 0).base.as_deref(), Some("main"));
    assert_eq!(
        fixture.check(&id, 0).problem.as_deref(),
        Some("enter a branch name")
    );
    assert_eq!(fixture.click_text("Approve"), []);
    let before = fixture.new_sessions();
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Approve)],
    );
    assert_eq!(fixture.new_sessions(), before);

    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::EditBranch(0, "follow-up".into()),
        )],
    );
    assert_eq!(fixture.check(&id, 0).problem, None);
    assert_eq!(
        fixture.click_text("Approve"),
        [proposal(&id, ProposalMessage::Approve)]
    );
}

#[test]
fn the_base_picker_marks_the_proposers_branch() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);
    let check = fixture.check(&id, 0);
    assert!(check.bases.contains(&"feature-x".to_owned()));

    let model = fixture.state.app.session_view().unwrap();
    let draft = fixture.draft(&id).unwrap();
    let proposer = proposer_branch(&model, &draft.split.children[0].repository);
    assert_eq!(proposer, Some("feature-x"));
    assert_eq!(proposer_branch(&model, &repository("web")), None);
    let offered: Vec<String> = crate::branch_controls::base_options(&check.bases, proposer)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert!(offered.contains(&"feature-x  (proposer's branch)".to_owned()));
    assert!(offered.contains(&"main".to_owned()));
    drop(model);

    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::SetBase(0, "feature-x".into())),
            proposal(&id, ProposalMessage::EditBranch(0, "follow-up".into())),
        ],
    );
    let choices = fixture.draft(&id).unwrap().split.choices();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].branch.base.as_deref(), Some("feature-x"));
    assert_eq!(fixture.check(&id, 0).base.as_deref(), Some("feature-x"));
}

#[test]
fn a_split_marks_no_proposers_branch() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose();
    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(proposer_branch(&model, &repository("api")), None);
    drop(model);
    let offered: Vec<String> = crate::branch_controls::base_options(&["main".to_owned()], None)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(offered, ["main"]);
    assert!(fixture.draft(&id).is_some());
}

#[test]
fn an_agents_base_seeds_the_form() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(Some("release"));

    let draft = fixture.draft(&id).unwrap();
    assert_eq!(
        draft.split.children[0].branch.base.as_deref(),
        Some("release")
    );
    assert_eq!(fixture.check(&id, 0).base.as_deref(), Some("release"));
}

#[test]
fn approving_a_sibling_starts_it_and_shows_the_decided_card() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);
    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::EditBranch(0, "follow-up".into()),
        )],
    );
    let before: Vec<SessionId> = top_level(&fixture);

    fixture.click_text("Approve");
    fixture.settle();

    assert_eq!(fixture.state.error, None);
    assert!(fixture.draft(&id).is_none());
    let started: Vec<SessionId> = top_level(&fixture)
        .into_iter()
        .filter(|session| !before.contains(session))
        .collect();
    assert_eq!(started.len(), 1);
    let mut ui = simulator(view(&fixture.state));
    ui.find("Proposed session").unwrap();
    ui.find("Follow up").unwrap();
    ui.find(DECIDED_SIBLING_SUMMARY).unwrap();
    ui.find(OPEN_HINT).unwrap();
    ui.find(STARTED).unwrap();
    ui.find("Worktree").unwrap();
    ui.find("follow-up").unwrap();
    assert_eq!(shown(&mut ui, "You approved the split. Started"), 0);
    assert!(ui.find("Approve").is_err());
    drop(ui);
    assert_eq!(
        fixture.click(widget(&id, "row-0")),
        [Message::SelectSession(started[0].clone())]
    );
}

#[test]
fn a_superseded_split_says_so_and_offers_no_decision() {
    let mut fixture = fixture();
    let id = fixture.propose();

    feed(
        &mut fixture.state,
        &fixture.session,
        TranscriptRecord::ProposalDecided {
            id,
            decision: Decision::Superseded,
        },
    );

    let mut ui = simulator(view(&fixture.state));
    ui.find("The split was superseded before you decided.")
        .unwrap();
    assert!(ui.find("Approve").is_err());
    assert!(ui.find("Reject").is_err());
}

#[test]
fn a_rejected_sibling_keeps_the_rejection_line() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);

    fixture.click_text("Reject");

    assert!(fixture.draft(&id).is_none());
    let mut ui = simulator(view(&fixture.state));
    ui.find("You rejected the session.").unwrap();
    assert!(ui.find("You rejected the split.").is_err());
    assert!(ui.find("Proposed session").is_err());
}

#[test]
fn a_sibling_proposal_without_a_draft_is_one_read_only_row() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);
    fixture.state.session.proposals.clear();

    let mut ui = simulator(view(&fixture.state));
    ui.find("Proposed session").unwrap();
    ui.find("Follow up").unwrap();
    assert_eq!(shown(&mut ui, "skipped"), 0);
    assert!(ui.find("Reject").is_err());
    assert!(ui.find(widget(&id, "row-0")).is_err());
}

/// The ids of the project's top-level sessions in the tree.
fn top_level(fixture: &Fixture) -> Vec<SessionId> {
    let tree = fixture.state.app.tree();
    tree.projects
        .first()
        .unwrap()
        .sessions
        .iter()
        .map(|node| node.id.clone())
        .collect()
}

#[test]
fn the_proposed_session_card_offers_the_same_controls() {
    let mut fixture = sibling_fixture();
    let id = fixture.propose_sibling(None);
    fixture.click(widget(&id, "row-0"));
    let mut ui = simulator(view(&fixture.state));
    for part in [
        "folder-0-main",
        "folder-0-worktree",
        "kind-0-as-is",
        "kind-0-existing",
        "kind-0-new",
    ] {
        ui.find(widget(&id, part)).unwrap();
    }
    drop(ui);

    apply(
        &mut fixture.state,
        [proposal(
            &id,
            ProposalMessage::EditBranch(0, "release".into()),
        )],
    );
    assert_eq!(fixture.count("branch release already exists in api"), 1);
    assert_eq!(
        fixture.click(widget(&id, "use-existing-0")),
        [proposal(&id, ProposalMessage::UseExisting(0))]
    );
    let branch = &fixture.draft(&id).unwrap().split.children[0].branch;
    assert_eq!(branch.mode, BranchMode::ExistingWorktree);
    assert_eq!(branch.existing.as_deref(), Some("release"));
    assert_eq!(fixture.count("adds a worktree for it"), 1);
    assert_eq!(fixture.count(FROM_ORCHESTRATOR), 0);

    assert_eq!(
        fixture.type_existing(&id, 0, "dev"),
        [proposal(&id, ProposalMessage::SetExisting(0, "dev".into()))]
    );
    assert_eq!(
        fixture.draft(&id).unwrap().split.children[0]
            .branch
            .existing
            .as_deref(),
        Some("dev")
    );
    assert_eq!(fixture.check(&id, 0).problem, None);
    assert_eq!(
        fixture.click_text("Approve"),
        [proposal(&id, ProposalMessage::Approve)]
    );
}

#[test]
fn the_children_start_in_the_orchestrators_review_mode_and_say_so() {
    let mut fixture = fixture_reviewed(Some((BranchMode::CheckedOut, "")), ReviewMode::AtEnd);
    assert_eq!(
        fixture.state.app.session_view().unwrap().review,
        ReviewMode::AtEnd
    );
    let id = fixture.propose();

    let draft = fixture.draft(&id).unwrap();
    assert_eq!(
        draft
            .split
            .children
            .iter()
            .map(|child| child.review)
            .collect::<Vec<_>>(),
        [ReviewMode::AtEnd, ReviewMode::AtEnd]
    );
    {
        let mut ui = simulator(view(&fixture.state));
        assert_eq!(shown(&mut ui, "review: at the end"), 2);
    }

    // A child added on the card starts in that mode too.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Add(repository("docs")))],
    );
    assert_eq!(
        fixture.draft(&id).unwrap().split.children[2].review,
        ReviewMode::AtEnd
    );
}

#[test]
fn a_child_without_review_says_nothing_about_it() {
    let mut fixture = fixture();
    fixture.propose();

    let mut ui = simulator(view(&fixture.state));

    assert_eq!(shown(&mut ui, "review: none"), 0);
}

/// The choices `ids`, each named as its id.
fn choices(ids: &[&str]) -> Vec<partitur_core::ConfigChoice> {
    ids.iter()
        .map(|&id| partitur_core::ConfigChoice {
            id: partitur_core::ConfigValueId::new(id),
            name: id.to_owned(),
        })
        .collect()
}

/// The model option of an agent that runs `current` and offers `models`.
fn model_option(current: &str, models: &[&str]) -> partitur_core::ConfigOption {
    partitur_core::ConfigOption {
        id: partitur_core::ConfigId::new("model"),
        name: "Model".into(),
        category: partitur_core::ConfigCategory::Model,
        current: partitur_core::ConfigValueId::new(current),
        choices: choices(models),
    }
}

/// The value `id`, as a child holds its model or effort.
#[allow(clippy::unnecessary_wraps)]
fn value(id: &str) -> Option<partitur_core::ConfigValueId> {
    Some(partitur_core::ConfigValueId::new(id))
}

impl Fixture {
    /// The orchestrator's agent reports that it runs `current` and offers `models`, which
    /// Partitur remembers for its backend.
    fn report_models(&mut self, current: &str, models: &[&str]) {
        self.report(vec![model_option(current, models)]);
    }

    /// The orchestrator's agent reports `options`.
    fn report(&mut self, options: Vec<partitur_core::ConfigOption>) {
        let update = BackendEvent::Update {
            session: self.session.clone(),
            update: partitur_core::AgentUpdate::ConfigOptions(options),
        };
        apply(&mut self.state, [Message::Backend(update)]);
    }

    /// The orchestrator proposes one `api` child that suggests `suggested`; returns the
    /// proposal.
    fn propose_suggesting(&mut self, suggested: partitur_core::Suggested) -> ProposalId {
        let id = ProposalId::new();
        let proposed = TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![ProposedChild {
                suggested,
                repository: repository("api"),
                prompt: "Add the endpoint".into(),
                title: "API endpoint".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        };
        feed(&mut self.state, &self.session, proposed);
        id
    }

    /// Opens the menu of the pick list `target`, which has `entries`, and picks the entry at
    /// `position`, counted from 0; applies the messages that sends, which it returns.
    fn pick(&mut self, target: Id, entries: usize, position: usize) -> Vec<Message> {
        let mut ui = simulator(view(&self.state));
        // A pick list keeps its text from selectors, so the menu is opened and the entry is
        // picked where it shows, one picker height per entry: below the picker in the upper
        // half of the window, above it in the lower half.
        // The card scrolls with the transcript, so the picker is where it shows.
        let picker = ui.find(target).unwrap().visible_bounds().unwrap();
        ui.point_at(picker.center());
        let _ = ui.simulate(iced_test::simulator::click());
        #[allow(clippy::cast_precision_loss)]
        let (entries, position) = (entries as f32, position as f32);
        let top = if picker.center().y < 768.0 / 2.0 {
            picker.y + picker.height
        } else {
            picker.y - picker.height * entries
        };
        let y = top + picker.height * (position + 0.5);
        let entry = iced::Point::new(picker.x + 12.0, y);
        ui.point_at(entry);
        let moved = iced::Event::Mouse(iced::mouse::Event::CursorMoved { position: entry });
        let _ = ui.simulate(std::iter::once(moved).chain(iced_test::simulator::click()));
        let messages: Vec<Message> = ui.into_messages().collect();
        apply(&mut self.state, messages.clone());
        messages
    }
}

#[test]
fn a_proposed_sessions_form_offers_the_cached_models() {
    let mut fixture = fixture();
    fixture.report_models("opus", &["opus", "sonnet"]);
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    // `agent default`, `opus`, `sonnet`.
    let messages = fixture.pick(widget(&id, "model-0"), 3, 2);

    let sonnet = partitur_core::ConfigValueId::new("sonnet");
    assert_eq!(
        messages,
        [
            Message::Picker(true),
            proposal(&id, ProposalMessage::SetModel(0, Some(sonnet.clone())))
        ]
    );
    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children[0].model, Some(sonnet.clone()));

    // Approving starts the child on that model, set once its agent answers.
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Approve)],
    );
    fixture.settle();
    assert_eq!(fixture.state.error, None);
    // The `api` child.
    let child = fixture
        .children()
        .into_iter()
        .find(|node| node.title == "API endpoint")
        .unwrap()
        .id;
    let (request, child) = fixture
        .backend
        .calls()
        .iter()
        .filter_map(Call::as_new_session)
        .map(|(request, session, _)| (request, session.clone()))
        .find(|(_, session)| *session == child)
        .unwrap();
    let created = BackendEvent::SessionCreated {
        request,
        session: child.clone(),
        backend_session: BackendSessionId::new("b-child"),
        config: vec![model_option("opus", &["opus", "sonnet"])],
    };
    apply(&mut fixture.state, [Message::Backend(created)]);
    assert!(fixture.backend.calls().contains(&Call::SetConfig {
        session: child,
        option: partitur_core::ConfigId::new("model"),
        value: sonnet,
    }));
}

#[test]
fn a_childs_backend_can_be_changed_on_the_split_card() {
    let mut fixture = two_backend_fixture(None);
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    let messages = fixture.pick(widget(&id, "backend-0"), 2, 1);

    let copilot = crate::test_support::backend_id("copilot");
    assert_eq!(
        messages,
        [
            Message::Picker(true),
            proposal(&id, ProposalMessage::SetBackend(0, copilot.clone()))
        ]
    );
    let child = &fixture.draft(&id).unwrap().split.children[0];
    assert_eq!(child.backend, copilot);
    assert_eq!(child.model, None);
    let mut ui = simulator(view(&fixture.state));
    ui.find(widget(&id, "model-0")).unwrap();
    // The model, and the effort that follows it.
    assert_eq!(shown(&mut ui, "agent default"), 2);
    // A background agent on copilot fetches its models.
    ui.find("loading…").unwrap();
}

#[test]
fn the_card_notes_a_suggestion_it_cannot_use() {
    let mut fixture = fixture();
    let id = fixture.propose_suggesting(partitur_core::Suggested {
        model: Some("opus-9".into()),
        ..partitur_core::Suggested::default()
    });
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    assert_eq!(fixture.count("asked for model \"opus-9\""), 1);
}

#[test]
fn a_restricted_project_offers_only_allowed_models() {
    let mut fixture = two_backend_fixture(Some(&["claude/sonnet"]));
    let id = fixture.propose();
    fixture.settle();

    let draft = fixture.draft(&id).unwrap();
    assert_eq!(draft.split.children[0].model, value("sonnet"));
    let options = draft.settings[0].options.as_ref().unwrap();
    let offered: Vec<String> = settings::model_entries(options)
        .unwrap()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(offered, ["sonnet"]);
    fixture.click(widget(&id, "row-0"));
    let mut ui = simulator(view(&fixture.state));
    ui.find(widget(&id, "model-0")).unwrap();
    // Only the effort, whose efforts a background agent fetches, reads `agent default`.
    assert_eq!(shown(&mut ui, "agent default"), 1);
    ui.find("loading…").unwrap();
}

#[test]
fn the_split_card_marks_settings_from_the_orchestrator() {
    let mut fixture = two_backend_fixture(None);
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));
    {
        let mut ui = simulator(view(&fixture.state));
        for setting in ["backend", "model", "effort", "review"] {
            ui.find(widget(&id, &format!("from-{setting}-0"))).unwrap();
        }
    }

    fixture.pick(widget(&id, "backend-0"), 2, 1);

    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(widget(&id, "from-backend-0")).is_err());
    ui.find(widget(&id, "from-review-0")).unwrap();
}

impl Fixture {
    /// The same store loaded again, as after a restart, with the orchestrator selected on
    /// the Session tab: its agent is not attached, so it offers no model or effort picker.
    fn reloaded(self) -> Fixture {
        let Fixture {
            backend,
            git,
            files,
            memory,
            clock,
            session,
            root,
            _dir: dir,
            state,
        } = self;
        let backends = state.app.session_view().unwrap().backends.clone();
        drop(state);
        let default = backends[0].id.clone();
        let mut app = App::load(
            Box::new(backend.clone()),
            Box::new(memory.clone()),
            Box::new(memory.clone()),
            Box::new(git.clone()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(clock.clone()),
        )
        .unwrap();
        app.select_session(session.clone()).unwrap();
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        crate::test_support::settle_store(&mut state, &memory);
        state.tab = Tab::Session;
        crate::session_view::sync_markdown(&mut state);
        let mut fixture = Fixture {
            state,
            backend,
            git,
            files,
            memory,
            clock,
            session,
            root,
            _dir: dir,
        };
        fixture.settle();
        fixture
    }
}

#[test]
fn picking_a_childs_settings_reads_no_repository_again() {
    let mut fixture = worktree_fixture();
    fixture
        .git
        .fail_next(GitOp::Inspect, fixture.root.join("api"));
    let id = fixture.propose();
    fixture.settle();
    assert!(fixture.check(&id, 0).problem.is_some());
    let asked = fixture.git_asked();
    let claude = crate::test_support::backend_id("claude");

    apply(
        &mut fixture.state,
        [
            proposal(&id, ProposalMessage::SetBackend(0, claude.clone())),
            proposal(&id, ProposalMessage::SetModel(0, value("opus"))),
            proposal(&id, ProposalMessage::SetEffort(0, value("high"))),
            proposal(&id, ProposalMessage::SetReview(0, ReviewMode::AtEnd)),
        ],
    );

    // A failed reading is read again only when the branch settings change.
    assert_eq!(fixture.git_asked(), asked);
    assert!(fixture.check(&id, 0).problem.is_some());
    let child = &fixture.draft(&id).unwrap().split.children[0];
    assert_eq!(child.backend, claude);
    assert_eq!(child.model, value("opus"));
    assert_eq!(child.effort, value("high"));
    assert_eq!(child.review, ReviewMode::AtEnd);
}

#[test]
fn a_reloaded_orchestrator_compares_its_children_with_its_recorded_settings() {
    let mut fixture = fixture();
    let effort = partitur_core::ConfigOption {
        id: partitur_core::ConfigId::new("effort"),
        name: "Effort".into(),
        category: partitur_core::ConfigCategory::Effort,
        current: partitur_core::ConfigValueId::new("high"),
        choices: choices(&["low", "high"]),
    };
    fixture.report(vec![model_option("opus", &["opus", "sonnet"]), effort]);
    let id = fixture.propose();

    let mut fixture = fixture.reloaded();

    let model = fixture.state.app.session_view().unwrap();
    assert_eq!(
        (model.model.is_none(), model.effort.is_none()),
        (true, true)
    );
    drop(model);
    let child = &fixture.draft(&id).unwrap().split.children[0];
    assert_eq!(
        (child.model.clone(), child.effort.clone()),
        (value("opus"), value("high"))
    );
    assert_eq!(fixture.count("claude · opus"), 0);
    fixture.click(widget(&id, "row-0"));
    let mut ui = simulator(view(&fixture.state));
    for setting in ["backend", "model", "effort", "review"] {
        ui.find(widget(&id, &format!("from-{setting}-0"))).unwrap();
    }
}

#[test]
fn a_childs_row_names_a_backend_and_model_that_are_not_the_orchestrators() {
    let mut fixture = two_backend_fixture(None);
    let id = fixture.propose();
    fixture.settle();
    assert_eq!(fixture.count("copilot · agent default"), 0);

    let copilot = crate::test_support::backend_id("copilot");
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::SetBackend(0, copilot))],
    );

    assert_eq!(fixture.count("copilot · agent default"), 1);
}

#[test]
fn the_effort_and_review_are_picked_on_the_form() {
    let mut fixture = fixture();
    let effort = partitur_core::ConfigOption {
        id: partitur_core::ConfigId::new("effort"),
        name: "Effort".into(),
        category: partitur_core::ConfigCategory::Effort,
        current: partitur_core::ConfigValueId::new("low"),
        choices: choices(&["low", "high"]),
    };
    fixture.report(vec![model_option("opus", &["opus", "sonnet"]), effort]);
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));

    // `agent default`, `low`, `high`.
    let messages = fixture.pick(widget(&id, "effort-0"), 3, 2);
    assert_eq!(
        messages,
        [
            Message::Picker(true),
            proposal(&id, ProposalMessage::SetEffort(0, value("high")))
        ]
    );
    let messages = fixture.click(widget(&id, "review-0-end"));
    assert_eq!(
        messages,
        [proposal(
            &id,
            ProposalMessage::SetReview(0, ReviewMode::AtEnd)
        )]
    );

    let child = &fixture.draft(&id).unwrap().split.children[0];
    assert_eq!(child.effort, value("high"));
    assert_eq!(child.review, ReviewMode::AtEnd);
    // Neither is the orchestrator's any more.
    let mut ui = simulator(view(&fixture.state));
    assert!(ui.find(widget(&id, "from-effort-0")).is_err());
    assert!(ui.find(widget(&id, "from-review-0")).is_err());
    ui.find(widget(&id, "from-model-0")).unwrap();
}

#[test]
fn a_suggestion_is_taken_once_an_agent_reports_it() {
    let mut fixture = fixture();
    let id = fixture.propose_suggesting(partitur_core::Suggested {
        model: Some("sonnet".into()),
        ..partitur_core::Suggested::default()
    });
    fixture.settle();
    fixture.click(widget(&id, "row-0"));
    assert_eq!(fixture.count("asked for model \"sonnet\""), 1);
    let mut ui = simulator(view(&fixture.state));
    // The model is fetched; the effort of the agent's default model is the agent's default.
    assert_eq!(shown(&mut ui, "loading…"), 1);
    assert_eq!(shown(&mut ui, "agent default"), 2);
    drop(ui);

    fixture.report_models("opus", &["opus", "sonnet"]);

    let child = &fixture.draft(&id).unwrap().split.children[0];
    assert_eq!(child.model, value("sonnet"));
    assert_eq!(fixture.count("asked for model \"sonnet\""), 0);
    let mut ui = simulator(view(&fixture.state));
    // The model is picked now, and its efforts are being fetched.
    ui.find(widget(&id, "model-0")).unwrap();
    assert_eq!(shown(&mut ui, "loading…"), 1);
    assert_eq!(shown(&mut ui, "agent default"), 1);
}

#[test]
fn the_settings_cannot_be_picked_while_approving() {
    let mut fixture = worktree_fixture();
    fixture.report_models("opus", &["opus", "sonnet"]);
    let id = fixture.propose();
    fixture.settle();
    fixture.click(widget(&id, "row-0"));
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Approve)],
    );
    assert!(approving(&fixture.state.app.session_view().unwrap(), &id));

    for picker in ["backend-0", "model-0", "effort-0", "review-0-end"] {
        assert_eq!(fixture.click(widget(&id, picker)), [], "{picker}");
    }
}

impl Fixture {
    /// The last background agent asked for on `backend`: before any approval, every new
    /// session but the orchestrator's.
    fn probe_on(&self, backend: &str) -> (partitur_core::RequestId, SessionId) {
        let backend = crate::test_support::backend_id(backend);
        self.backend
            .calls()
            .iter()
            .rev()
            .find_map(|call| match call {
                Call::NewSession {
                    request,
                    session,
                    backend: on,
                    ..
                } if *on == backend && *session != self.session => {
                    Some((*request, session.clone()))
                }
                _ => None,
            })
            .unwrap()
    }

    /// Whether the session `session` was closed.
    fn closed(&self, session: &SessionId) -> bool {
        self.backend.calls().contains(&Call::CloseSession {
            session: session.clone(),
        })
    }

    /// The orchestrator proposes one `api` child on a backend without a remembered model list,
    /// and its row's form is opened; returns the proposal.
    fn propose_unlisted(&mut self) -> ProposalId {
        let id = self.propose_suggesting(partitur_core::Suggested::default());
        self.settle();
        self.click(widget(&id, "row-0"));
        id
    }
}

#[test]
fn a_row_without_a_list_shows_loading() {
    let mut fixture = fixture();
    fixture.propose_unlisted();

    assert_eq!(fixture.count("loading…"), 1);
    assert_eq!(
        fixture.count("models unknown — start a session on claude to list them"),
        0
    );
}

#[test]
fn the_probes_answer_fills_the_pickers() {
    let mut fixture = fixture();
    let id = fixture.propose_unlisted();
    let (request, probe) = fixture.probe_on("claude");

    let created = BackendEvent::SessionCreated {
        request,
        session: probe,
        backend_session: BackendSessionId::new("b-probe"),
        config: vec![model_option("opus", &["opus", "sonnet"])],
    };
    apply(&mut fixture.state, [Message::Backend(created)]);

    assert_eq!(fixture.state.error, None);
    // `agent default`, `opus`, `sonnet`.
    let messages = fixture.pick(widget(&id, "model-0"), 3, 2);
    assert_eq!(
        messages,
        [
            Message::Picker(true),
            proposal(&id, ProposalMessage::SetModel(0, value("sonnet")))
        ]
    );
}

#[test]
fn switching_a_rows_backend_closes_the_old_probe() {
    let mut fixture = two_backend_fixture(None);
    let id = fixture.propose_unlisted();
    let (_, claude) = fixture.probe_on("claude");

    let copilot = crate::test_support::backend_id("copilot");
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::SetBackend(0, copilot))],
    );

    assert!(fixture.closed(&claude));
    let (_, other) = fixture.probe_on("copilot");
    assert!(!fixture.closed(&other));
    assert_eq!(fixture.count("loading…"), 1);
}

#[test]
fn deciding_the_card_closes_its_probe() {
    let mut fixture = fixture();
    let id = fixture.propose_unlisted();
    let (_, probe) = fixture.probe_on("claude");
    assert!(!fixture.closed(&probe));

    apply(&mut fixture.state, [proposal(&id, ProposalMessage::Reject)]);

    assert!(fixture.closed(&probe));
}

#[test]
fn a_failed_probe_falls_back_to_the_hint() {
    let mut fixture = fixture();
    fixture.propose_unlisted();
    let (request, probe) = fixture.probe_on("claude");

    let failed = BackendEvent::RequestFailed {
        request,
        session: probe,
        error: partitur_core::SessionFailure::RequestFailed("no agent".into()),
    };
    apply(&mut fixture.state, [Message::Backend(failed)]);

    assert_eq!(fixture.state.error, None);
    assert_eq!(fixture.count("loading…"), 0);
    assert_eq!(
        fixture.count("models unknown — start a session on claude to list them"),
        1
    );
}

#[test]
fn a_draft_dropped_by_a_finished_approval_closes_its_probe() {
    let mut fixture = worktree_fixture();
    let id = fixture.propose_unlisted();
    let (_, probe) = fixture.probe_on("claude");
    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::Approve)],
    );
    assert!(fixture.draft(&id).is_some());
    assert!(!fixture.closed(&probe));

    // Git makes the children's branches, and the card's draft goes with the decision.
    fixture.settle();

    assert!(fixture.draft(&id).is_none());
    assert!(fixture.closed(&probe));
}

#[test]
fn showing_another_session_keeps_the_probe() {
    let mut fixture = fixture();
    fixture.propose_unlisted();
    let (_, probe) = fixture.probe_on("claude");
    let project = fixture.state.app.tree().projects[0].id.clone();
    let web = fixture
        .state
        .app
        .new_session(project, Scope::Repository(repository("web")))
        .unwrap();
    let before = fixture.new_sessions();

    apply(&mut fixture.state, [Message::SelectSession(web)]);
    apply(
        &mut fixture.state,
        [Message::SelectSession(fixture.session.clone())],
    );

    assert!(!fixture.closed(&probe));
    assert_eq!(fixture.new_sessions(), before);
    assert_eq!(fixture.count("loading…"), 1);
}

impl Fixture {
    /// Answers the create of the probe on `claude` with an agent that runs `current` of
    /// `models` and offers no effort; returns the probe.
    fn probe_answers(&mut self, current: &str, models: &[&str]) -> SessionId {
        let (request, probe) = self.probe_on("claude");
        let created = BackendEvent::SessionCreated {
            request,
            session: probe.clone(),
            backend_session: BackendSessionId::new("b-probe"),
            config: vec![model_option(current, models)],
        };
        apply(&mut self.state, [Message::Backend(created)]);
        probe
    }

    /// Whether the last call the backend received switched `session` to the model `model`.
    fn last_switched(&self, session: &SessionId, model: &str) -> bool {
        self.backend.calls().last()
            == Some(&Call::SetConfig {
                session: session.clone(),
                option: partitur_core::ConfigId::new("model"),
                value: partitur_core::ConfigValueId::new(model),
            })
    }
}

#[test]
fn picking_a_model_asks_the_probe_for_its_efforts() {
    let mut fixture = fixture();
    let id = fixture.propose_unlisted();
    let probe = fixture.probe_answers("opus", &["opus", "sonnet"]);

    apply(
        &mut fixture.state,
        [proposal(&id, ProposalMessage::SetModel(0, value("sonnet")))],
    );

    assert!(
        fixture.last_switched(&probe, "sonnet"),
        "{:?}",
        fixture.backend.calls()
    );
}

#[test]
fn a_settled_suggestion_asks_for_its_efforts() {
    let mut fixture = fixture();
    let id = fixture.propose_suggesting(partitur_core::Suggested {
        model: Some("sonnet".into()),
        ..partitur_core::Suggested::default()
    });
    fixture.settle();

    let probe = fixture.probe_answers("opus", &["opus", "sonnet"]);

    assert_eq!(
        fixture.draft(&id).unwrap().split.children[0].model,
        value("sonnet")
    );
    assert!(
        fixture.last_switched(&probe, "sonnet"),
        "{:?}",
        fixture.backend.calls()
    );
}

impl Fixture {
    /// The folder of the last session started on any backend.
    fn last_folder(&self) -> MachinePath {
        self.backend
            .calls()
            .iter()
            .rev()
            .find_map(|call| match call {
                Call::NewSession { cwd, .. } => Some(cwd.clone()),
                _ => None,
            })
            .unwrap()
    }
}

/// The folder the probe starts in when the orchestrator's card has an `api` row and a second
/// orchestrator's card a `web` row, both on `claude`, once the model lists they started from
/// expired; with the second orchestrator shown when `second`, else the first.
fn probe_folder_showing(second: bool) -> MachinePath {
    let mut fixture = fixture();
    let effort = partitur_core::ConfigOption {
        id: partitur_core::ConfigId::new("effort"),
        name: "Effort".into(),
        category: partitur_core::ConfigCategory::Effort,
        current: partitur_core::ConfigValueId::new("low"),
        choices: choices(&["low"]),
    };
    fixture.report(vec![model_option("opus", &["opus"]), effort]);
    fixture.propose_suggesting(partitur_core::Suggested::default());
    fixture.settle();
    let project = fixture.state.app.tree().projects[0].id.clone();
    let other = fixture
        .state
        .app
        .new_session(project, Scope::Project)
        .unwrap();
    apply(&mut fixture.state, [Message::SelectSession(other.clone())]);
    let proposed = TranscriptRecord::ChildrenProposed {
        id: ProposalId::new(),
        children: vec![ProposedChild {
            suggested: partitur_core::Suggested::default(),
            repository: repository("web"),
            prompt: "Show the endpoint's data".into(),
            title: "Web page".into(),
            title_source: partitur_core::TitleSource::Given,
            base: None,
        }],
    };
    feed(&mut fixture.state, &other, proposed);
    fixture.settle();
    assert_eq!(fixture.state.session.proposals.len(), 2);
    let before = fixture.new_sessions();

    fixture.clock.advance(24 * 60 * 60 + 1);
    let shown = if second {
        other
    } else {
        fixture.session.clone()
    };
    apply(&mut fixture.state, [Message::SelectSession(shown)]);

    assert_eq!(fixture.new_sessions(), before + 1);
    fixture.last_folder()
}

#[test]
fn the_shown_sessions_cards_pick_the_probes_folder() {
    // Each fixture holds its drafts in a map of its own, so several cover their orders.
    for _ in 0..4 {
        assert!(on_disk(&probe_folder_showing(false)).ends_with("api"));
        assert!(on_disk(&probe_folder_showing(true)).ends_with("web"));
    }
}
