#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::path::{Path, PathBuf};

use super::*;
use crate::app::ids::Ids;
use crate::app::test_support::{backend_id, backends_a_and_b, effort, model, stored_on, value};
use crate::app::workspace::RepoState;
use crate::backend::SessionFailure;
use crate::git::{Head, LocalBranch, RepoInfo, WorktreeInfo};
use crate::ids::RepositoryId;
use crate::settings::{GlobalSettings, ProjectSettings};
use crate::view_model::{BranchView, ChoiceView};

fn api() -> Repository {
    Repository {
        id: RepositoryId::try_from("api").unwrap(),
        path: PathBuf::from("/p/api"),
        name: "api".into(),
        instruction_files: Vec::new(),
        is_root: false,
    }
}

fn project() -> Project {
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/p"),
        name: "p".into(),
        repositories: vec![api()],
        instruction_files: Vec::new(),
        closed: false,
        fold: crate::Fold::Open,
    }
}

/// `api` with `main` checked out and the branches `main` and `x`.
fn info() -> RepoInfo {
    RepoInfo {
        worktrees: vec![WorktreeInfo {
            path: PathBuf::from("/p/api"),
            head: Head::Branch("main".into()),
            prunable: false,
        }],
        branches: ["main", "x"]
            .into_iter()
            .map(|name| LocalBranch {
                name: name.into(),
                upstream_remote: None,
            })
            .collect(),
        remote_branches: Vec::new(),
    }
}

/// Never: no repository is busy, no folder exists.
fn never(_: &Path) -> bool {
    false
}

/// Always: every repository is busy, every folder exists.
fn always(_: &Path) -> bool {
    true
}

/// What the box reads: no sessions, `global`, and `busy` and `exists` as given.
fn context<'a>(
    global: &'a GlobalSettings,
    busy: &'a dyn Fn(&Path) -> bool,
    exists: &'a dyn Fn(&Path) -> bool,
) -> Context<'a> {
    Context {
        sessions: &[],
        global,
        busy,
        exists,
    }
}

/// `place` refreshed against no sessions, nothing busy and no folders.
fn refreshed(mut place: Place) -> Place {
    let global = GlobalSettings::default();
    let _shown = place.refresh(&context(&global, &never, &never));
    place
}

/// The place of a project session in `project`, whose folder is no repository to the box.
fn folder_place(project: &Project) -> Place {
    refreshed(Place::new(
        project.clone(),
        project.root.clone(),
        false,
        Target::Folder,
        BranchChoice::default(),
        Ok(ProjectSettings::default()),
    ))
}

/// The place of a session of `api` whose reading is in `state`, starting from `choice`.
fn api_place_in(
    project: &Project,
    state: RepoState,
    choice: BranchChoice,
    orchestrator: bool,
) -> Place {
    let target = Target::Repository {
        repository: api(),
        state,
    };
    refreshed(Place::new(
        project.clone(),
        api().path,
        orchestrator,
        target,
        choice,
        Ok(ProjectSettings::default()),
    ))
}

/// The place of a session of `api`, read already, starting from `choice`.
fn api_place(project: &Project, choice: BranchChoice, orchestrator: bool) -> Place {
    api_place_in(project, RepoState::Ready(info()), choice, orchestrator)
}

fn claude() -> BackendId {
    backend_id("claude")
}

/// The seed of a project without sessions, on `claude`.
fn empty_seed(default: &BackendId) -> Seed<'_> {
    Seed {
        default_backend: default,
        newest: None,
        newest_configured: false,
    }
}

/// A sheet opened on the folder of `project` without a seed, and the warm session it asks for.
fn opened(project: &Project, ids: &mut Ids) -> (Draft, Warm) {
    let mut draft = Draft::default();
    let default = claude();
    let warm = draft.open(
        project.id.clone(),
        Scope::Project,
        folder_place(project),
        &empty_seed(&default),
        ids,
    );
    (draft, warm)
}

fn sheet(draft: &Draft) -> &Sheet {
    draft.sheet.as_ref().unwrap()
}

fn sheet_mut(draft: &mut Draft) -> &mut Sheet {
    draft.sheet.as_mut().unwrap()
}

/// The agent's answer to `warm` with `config`.
fn created(warm: &Warm, config: Vec<ConfigOption>) -> BackendEvent {
    BackendEvent::SessionCreated {
        request: warm.request,
        session: warm.session.clone(),
        backend_session: BackendSessionId::new("warm"),
        config,
    }
}

/// An update of `warm`.
fn update(warm: &Warm, update: AgentUpdate) -> BackendEvent {
    BackendEvent::Update {
        session: warm.session.clone(),
        update,
    }
}

/// The agent's rejection of the model `value`.
fn rejected(warm: &Warm, value_id: &str) -> BackendEvent {
    update(
        warm,
        AgentUpdate::ConfigRejected {
            option: ConfigId::new("model"),
            value: value(value_id),
            error: "no".into(),
        },
    )
}

/// A sheet on the folder of `project` whose agent answered running `fast` among `fast`,
/// `opus` and `sonnet`.
fn ready(project: &Project, ids: &mut Ids) -> (Draft, Warm) {
    let (mut draft, warm) = opened(project, ids);
    let config = vec![model("fast", &["fast", "opus", "sonnet"])];
    assert_eq!(draft.event(created(&warm, config)), None);
    (draft, warm)
}

/// Sets `model` the way the router does once the backend took it.
fn pick(draft: &mut Draft, model_id: &str) {
    let set = draft.model_change(value(model_id)).unwrap();
    draft.model_changed(&set);
}

fn view(draft: &Draft, project: &Project) -> DraftView {
    draft.view(project, &backends_a_and_b()).unwrap()
}

/// The picker of `option` showing `current`.
fn offered(option: &ConfigOption, current: &str) -> DraftChoice {
    DraftChoice::Offered(ChoiceView {
        current: value(current),
        current_name: current.into(),
        choices: option.choices.clone(),
    })
}

// Seeding.

#[test]
fn a_project_without_sessions_starts_on_the_default_backend() {
    let project = project();
    let (draft, warm) = opened(&project, &mut Ids::new());

    let settings = &sheet(&draft).settings;
    assert_eq!(settings.backend, claude());
    assert_eq!(warm.backend, claude());
    assert_eq!(settings.model, None);
    assert_eq!(settings.effort, None);
    assert!(!settings.auto_allow);
    assert_eq!(settings.review, ReviewMode::None);
}

#[test]
fn the_newest_session_seeds_backend_model_effort_auto_allow_and_review() {
    let project = project();
    let mut newest = stored_on(&project, "b", 2);
    newest.model = Some(value("opus"));
    newest.effort = Some(value("high"));
    newest.auto_allow = true;
    newest.review = ReviewMode::EachUnit;
    let default = claude();
    let seed = Seed {
        default_backend: &default,
        newest: Some(&newest),
        newest_configured: true,
    };
    let mut draft = Draft::default();

    let warm = draft.open(
        project.id.clone(),
        Scope::Project,
        folder_place(&project),
        &seed,
        &mut Ids::new(),
    );

    let settings = &sheet(&draft).settings;
    assert_eq!(settings.backend, backend_id("b"));
    assert_eq!(warm.backend, backend_id("b"));
    assert_eq!(settings.model, Some(value("opus")));
    assert_eq!(settings.effort, Some(value("high")));
    assert!(settings.auto_allow);
    assert_eq!(settings.review, ReviewMode::EachUnit);
}

#[test]
fn a_seed_whose_backend_is_gone_gives_only_auto_allow_and_review() {
    let project = project();
    let mut newest = stored_on(&project, "gone", 2);
    newest.model = Some(value("opus"));
    newest.effort = Some(value("high"));
    newest.auto_allow = true;
    newest.review = ReviewMode::AtEnd;
    let default = claude();
    let seed = Seed {
        default_backend: &default,
        newest: Some(&newest),
        newest_configured: false,
    };
    let mut draft = Draft::default();

    let warm = draft.open(
        project.id.clone(),
        Scope::Project,
        folder_place(&project),
        &seed,
        &mut Ids::new(),
    );

    let settings = &sheet(&draft).settings;
    assert_eq!(settings.backend, claude());
    assert_eq!(warm.backend, claude());
    assert_eq!(settings.model, None);
    assert_eq!(settings.effort, None);
    assert!(settings.auto_allow);
    assert_eq!(settings.review, ReviewMode::AtEnd);
}

#[test]
fn the_newest_session_seeds_the_branch_mode_and_fetch() {
    let project = project();
    assert_eq!(
        seed_branch(None),
        BranchChoice {
            mode: BranchMode::CheckedOut,
            fetch: true,
            ..BranchChoice::default()
        }
    );

    let mut plain = stored_on(&project, "claude", 1);
    plain.workspace = Workspace::ExistingBranch { branch: "x".into() };
    let seeded = seed_branch(Some(&plain));
    assert_eq!(seeded.mode, BranchMode::NewBranch);
    assert!(seeded.fetch);
    plain.workspace = Workspace::Worktree {
        branch: "x".into(),
        base: "main".into(),
        fetched: false,
        path: PathBuf::from("/wt/x"),
    };
    let seeded = seed_branch(Some(&plain));
    assert_eq!(seeded.mode, BranchMode::Worktree);
    assert!(!seeded.fetch);
    // The name and the existing branch always start empty.
    assert_eq!(seeded.branch, BranchChoice::default().branch);
    assert_eq!(seeded.existing, None);

    let mut orchestrator = stored_on(&project, "claude", 1);
    orchestrator.child_defaults = Some(BranchChoice {
        mode: BranchMode::ExistingWorktree,
        fetch: false,
        ..BranchChoice::default()
    });
    let seeded = seed_branch(Some(&orchestrator));
    assert_eq!(seeded.mode, BranchMode::Worktree);
    assert!(!seeded.fetch);
}

#[test]
fn of_sessions_created_in_the_same_second_the_later_is_newest() {
    let project = project();
    let other = Project {
        id: ProjectId::new(),
        ..project.clone()
    };
    let first = stored_on(&project, "claude", 1);
    let second = stored_on(&project, "claude", 1);
    let older = stored_on(&project, "claude", 0);
    let elsewhere = stored_on(&other, "claude", 9);
    let sessions = vec![first, second.clone(), older, elsewhere];

    assert_eq!(newest(&sessions, &project.id).unwrap().id, second.id);
    assert_eq!(newest(&[], &project.id), None);
}

// The warm session.

#[test]
fn opening_asks_for_a_warm_session_under_fresh_ids() {
    let project = project();
    let mut ids = Ids::new();
    let (draft, warm) = opened(&project, &mut ids);

    assert_eq!(warm.request, RequestId(1));
    assert_eq!(draft.warm(), Some((&warm.session, &project.id)));
    assert!(draft.is_warm(&warm.session));
    assert_eq!(draft.backend_of(&warm.session), Some(&claude()));
    assert_eq!(draft.project(), Some(&project.id));
    assert_eq!(warm.cwd, project.root);
    assert_eq!(warm.role, ToolRole::Plain);
    assert_eq!(view(&draft, &project).warmup, Warmup::Loading);

    let mut orchestrating = Draft::default();
    let default = claude();
    let again = orchestrating.open(
        project.id.clone(),
        Scope::Project,
        api_place(&project, BranchChoice::default(), true),
        &empty_seed(&default),
        &mut ids,
    );
    assert_eq!(again.request, RequestId(2));
    assert_ne!(again.session, warm.session);
    assert_eq!(again.role, ToolRole::Orchestrator);
    assert_eq!(again.cwd, api().path);
}

#[test]
fn a_refused_warm_up_shows_the_failure() {
    let project = project();
    let mut ids = Ids::new();
    let (mut draft, old) = opened(&project, &mut ids);
    let (mut current, warm) = opened(&project, &mut ids);
    // A refusal for another warm session changes nothing.
    current.warm_refused(&old, "not this one");
    assert_eq!(view(&current, &project).warmup, Warmup::Loading);

    draft.warm_refused(&old, "no agent");
    current.warm_refused(&warm, "no agent");

    assert_eq!(
        view(&draft, &project).warmup,
        Warmup::Failed("no agent".into())
    );
    assert_eq!(
        view(&current, &project).warmup,
        Warmup::Failed("no agent".into())
    );
}

#[test]
fn the_agents_answer_makes_the_pickers_ready() {
    let project = project();
    let (mut draft, warm) = opened(&project, &mut Ids::new());
    let models = model("fast", &["fast", "opus"]);
    let efforts = effort("low", &["low", "high"]);

    let set = draft.event(created(&warm, vec![models.clone(), efforts.clone()]));

    assert_eq!(set, None);
    let shown = view(&draft, &project);
    assert_eq!(shown.warmup, Warmup::Ready);
    assert_eq!(shown.model, offered(&models, "fast"));
    assert_eq!(shown.effort, offered(&efforts, "low"));
}

#[test]
fn an_answer_on_another_model_asks_for_the_wanted_one_where_listed() {
    let project = project();
    let mut ids = Ids::new();
    let (mut draft, warm) = opened(&project, &mut ids);
    sheet_mut(&mut draft).settings.model = Some(value("opus"));

    let set = draft.event(created(&warm, vec![model("fast", &["fast", "opus"])]));
    assert_eq!(set, Some(value("opus")));

    let (mut unlisted, warm) = opened(&project, &mut ids);
    sheet_mut(&mut unlisted).settings.model = Some(value("opus"));
    let set = unlisted.event(created(&warm, vec![model("fast", &["fast"])]));
    assert_eq!(set, None);
}

#[test]
fn a_failed_request_and_a_closed_session_fail_the_warm_up() {
    let project = project();
    let mut ids = Ids::new();
    let (mut draft, warm) = opened(&project, &mut ids);
    let other = BackendEvent::RequestFailed {
        request: RequestId(99),
        session: warm.session.clone(),
        error: SessionFailure::RequestFailed("other".into()),
    };
    assert_eq!(draft.event(other), None);
    assert_eq!(view(&draft, &project).warmup, Warmup::Loading);

    let failed = BackendEvent::RequestFailed {
        request: warm.request,
        session: warm.session.clone(),
        error: SessionFailure::RequestFailed("broken".into()),
    };
    assert_eq!(draft.event(failed), None);
    assert_eq!(
        view(&draft, &project).warmup,
        Warmup::Failed("broken".into())
    );

    let (mut closed, warm) = ready(&project, &mut ids);
    let event = BackendEvent::SessionClosed {
        session: warm.session.clone(),
        error: SessionFailure::AgentExited,
    };
    assert_eq!(closed.event(event), None);
    assert_eq!(
        view(&closed, &project).warmup,
        Warmup::Failed("connection to the agent closed: the agent exited".into())
    );
}

#[test]
fn updates_are_held_for_the_created_session() {
    let project = project();
    let (mut draft, warm) = ready(&project, &mut Ids::new());
    let options = vec![model("opus", &["fast", "opus"])];

    draft.event(update(&warm, AgentUpdate::Notice("hello".into())));
    draft.event(update(&warm, AgentUpdate::ConfigOptions(options.clone())));
    draft.event(rejected(&warm, "sonnet"));

    let held = &sheet(&draft).held;
    assert_eq!(held.len(), 2);
    assert_eq!(held[0], TranscriptRecord::Notice("hello".into()));
    assert!(matches!(held[1], TranscriptRecord::ConfigRejected { .. }));
    // The options replace the agent's.
    assert_eq!(view(&draft, &project).model, offered(&options[0], "opus"));
}

#[test]
fn a_rejected_model_goes_back_to_the_one_running() {
    let project = project();
    let (mut draft, warm) = ready(&project, &mut Ids::new());
    let models = model("fast", &["fast", "opus", "sonnet"]);
    pick(&mut draft, "opus");
    pick(&mut draft, "sonnet");

    // The rejection of an earlier pick leaves the latest one on its way.
    draft.event(rejected(&warm, "opus"));
    assert_eq!(view(&draft, &project).model, offered(&models, "sonnet"));
    assert_eq!(sheet(&draft).settings.model, Some(value("sonnet")));

    draft.event(rejected(&warm, "sonnet"));
    assert_eq!(view(&draft, &project).model, offered(&models, "fast"));
    assert_eq!(sheet(&draft).settings.model, Some(value("fast")));
}

// Changes.

#[test]
fn nothing_is_editable_without_a_sheet() {
    let mut draft = Draft::default();
    let no_draft = |result: Result<(), AppError>| matches!(result, Err(AppError::NoDraft));

    assert!(no_draft(draft.editable()));
    assert!(matches!(
        draft.backend_change(&claude(), true),
        Err(AppError::NoDraft)
    ));
    assert!(matches!(
        draft.scope_change(&Scope::Project, false),
        Err(AppError::NoDraft)
    ));
    assert!(matches!(
        draft.model_change(value("opus")),
        Err(AppError::NoDraft)
    ));
    assert!(no_draft(draft.set_effort(value("high"))));
    assert!(no_draft(draft.set_auto_allow(true)));
    assert!(no_draft(draft.set_review(ReviewMode::AtEnd)));
    assert!(
        draft
            .rewarm(Rewarm::Backend(claude()), &mut Ids::new())
            .is_none()
    );
    assert_eq!(
        draft.event(BackendEvent::SessionClosed {
            session: SessionId::new(),
            error: SessionFailure::AgentExited,
        }),
        None
    );
    assert_eq!(draft.view(&project(), &backends_a_and_b()), None);
    assert_eq!(draft.project(), None);
    assert_eq!(draft.warm(), None);
}

#[test]
fn picking_the_same_backend_closes_nothing() {
    let project = project();
    let (mut draft, _warm) = opened(&project, &mut Ids::new());
    sheet_mut(&mut draft).failure = Some("earlier".into());

    assert!(matches!(draft.backend_change(&claude(), true), Ok(None)));
    // Every change clears the reason the last Create failed.
    assert_eq!(sheet(&draft).failure, None);

    sheet_mut(&mut draft).creating = Some(GitRequestId(1));
    assert!(matches!(
        draft.backend_change(&backend_id("b"), true),
        Err(AppError::Workspace(reason)) if reason == "the session is being created"
    ));
}

#[test]
fn an_unconfigured_backend_is_refused_before_anything_closes() {
    let project = project();
    let (mut draft, warm) = opened(&project, &mut Ids::new());

    let refused = draft.backend_change(&backend_id("gone"), false);

    assert!(
        matches!(refused, Err(AppError::UnknownBackend(backend)) if backend == backend_id("gone"))
    );
    assert!(draft.is_warm(&warm.session));
    assert_eq!(sheet(&draft).settings.backend, claude());
}

#[test]
fn a_new_backend_rewarms_under_a_new_id_and_keeps_the_choices() {
    let project = project();
    let mut ids = Ids::new();
    let (mut draft, warm) = ready(&project, &mut ids);
    pick(&mut draft, "opus");
    draft.set_effort(value("high")).unwrap();
    draft.set_auto_allow(true).unwrap();
    let b = backend_id("b");

    let close = draft.backend_change(&b, true).unwrap();
    assert_eq!(close, Some(warm.session.clone()));
    // Nothing changes until the close was accepted.
    assert!(draft.is_warm(&warm.session));

    let rewarmed = draft.rewarm(Rewarm::Backend(b.clone()), &mut ids).unwrap();

    assert_eq!(rewarmed.forget, warm.session);
    assert_ne!(rewarmed.warm.session, warm.session);
    assert_eq!(rewarmed.warm.request, RequestId(2));
    assert_eq!(rewarmed.warm.backend, b);
    assert_eq!(rewarmed.warm.cwd, project.root);
    assert!(draft.is_warm(&rewarmed.warm.session));
    assert!(!draft.is_warm(&warm.session));
    let settings = &sheet(&draft).settings;
    assert_eq!(settings.model, Some(value("opus")));
    assert_eq!(settings.effort, Some(value("high")));
    assert!(settings.auto_allow);
    let shown = view(&draft, &project);
    assert_eq!(shown.warmup, Warmup::Loading);
    assert_eq!(shown.model, DraftChoice::Waiting(Some(value("opus"))));
}

#[test]
fn picking_the_same_scope_closes_nothing() {
    let project = project();
    let (mut draft, _warm) = opened(&project, &mut Ids::new());

    assert!(matches!(
        draft.scope_change(&Scope::Project, false),
        Ok(None)
    ));
    assert!(matches!(
        draft.scope_change(&Scope::Project, true),
        Ok(Some(_))
    ));
}

#[test]
fn a_new_scope_drops_the_existing_branch_and_keeps_the_rest() {
    let project = project();
    let mut ids = Ids::new();
    let mut draft = Draft::default();
    let default = claude();
    let choice = BranchChoice {
        mode: BranchMode::ExistingBranch,
        existing: Some("x".into()),
        fetch: false,
        ..BranchChoice::default()
    };
    let warm = draft.open(
        project.id.clone(),
        Scope::Project,
        api_place(&project, choice, false),
        &empty_seed(&default),
        &mut ids,
    );
    draft.set_auto_allow(true).unwrap();
    draft.set_review(ReviewMode::AtEnd).unwrap();

    // The same scope as an orchestrator keeps the branch picked.
    let same = draft.scope_change(&Scope::Project, true).unwrap().unwrap();
    assert_eq!(same.choice.existing.as_deref(), Some("x"));

    let api_scope = Scope::Repository(api().id);
    let change = draft.scope_change(&api_scope, false).unwrap().unwrap();
    assert_eq!(change.project, project.id);
    assert_eq!(change.warm, warm.session);
    assert_eq!(change.choice.existing, None);
    assert_eq!(change.choice.mode, BranchMode::ExistingBranch);
    assert!(!change.choice.fetch);

    let place = api_place(&project, change.choice, true);
    let rewarmed = draft
        .rewarm(
            Rewarm::Scope {
                scope: api_scope.clone(),
                place,
            },
            &mut ids,
        )
        .unwrap();

    assert_eq!(rewarmed.forget, warm.session);
    assert_eq!(rewarmed.warm.role, ToolRole::Orchestrator);
    assert_eq!(rewarmed.warm.cwd, api().path);
    let settings = &sheet(&draft).settings;
    assert_eq!(settings.scope, api_scope);
    assert!(settings.orchestrator);
    assert_eq!(settings.backend, claude());
    assert!(settings.auto_allow);
    assert_eq!(settings.review, ReviewMode::AtEnd);
}

#[test]
fn a_model_is_set_only_once_the_backend_took_it() {
    let project = project();
    let (mut draft, warm) = ready(&project, &mut Ids::new());
    let models = model("fast", &["fast", "opus", "sonnet"]);

    let set = draft.model_change(value("opus")).unwrap();

    assert_eq!(
        set,
        SetModel {
            session: warm.session.clone(),
            option: ConfigId::new("model"),
            value: value("opus"),
        }
    );
    assert_eq!(view(&draft, &project).model, offered(&models, "fast"));
    assert_eq!(sheet(&draft).settings.model, None);

    draft.model_changed(&set);

    assert_eq!(view(&draft, &project).model, offered(&models, "opus"));
    assert_eq!(sheet(&draft).settings.model, Some(value("opus")));
}

#[test]
fn a_model_cannot_be_picked_before_the_agent_answered() {
    let project = project();
    let mut ids = Ids::new();
    let (draft, _warm) = opened(&project, &mut ids);
    assert!(matches!(
        draft.model_change(value("opus")),
        Err(AppError::NoSuchConfig(ConfigCategory::Model))
    ));

    let (mut without, warm) = opened(&project, &mut ids);
    without.event(created(&warm, vec![effort("low", &["low"])]));
    assert!(matches!(
        without.model_change(value("opus")),
        Err(AppError::NoSuchConfig(ConfigCategory::Model))
    ));
}

#[test]
fn effort_auto_allow_and_review_are_recorded() {
    let project = project();
    let (mut draft, _warm) = opened(&project, &mut Ids::new());

    draft.set_effort(value("high")).unwrap();
    draft.set_auto_allow(true).unwrap();
    draft.set_review(ReviewMode::AtEnd).unwrap();

    let settings = &sheet(&draft).settings;
    assert_eq!(settings.effort, Some(value("high")));
    assert!(settings.auto_allow);
    assert_eq!(settings.review, ReviewMode::AtEnd);

    sheet_mut(&mut draft).creating = Some(GitRequestId(1));
    let creating = |result: Result<(), AppError>| matches!(result, Err(AppError::Workspace(_)));
    assert!(creating(draft.set_effort(value("low"))));
    assert!(creating(draft.set_auto_allow(false)));
    assert!(creating(draft.set_review(ReviewMode::None)));
    assert_eq!(sheet(&draft).settings.effort, Some(value("high")));
}

#[test]
fn discarding_hands_out_the_warm_session_and_leaves_nothing() {
    let project = project();
    let mut ids = Ids::new();
    let (mut plain, warm) = opened(&project, &mut ids);
    assert_eq!(
        plain.discard(),
        Some(Discarded {
            warm: warm.session.clone(),
            hold: None,
            creating: None,
        })
    );
    assert_eq!(plain.warm(), None);
    assert!(!plain.is_warm(&warm.session));
    assert_eq!(plain.discard(), None);

    let (mut creating, warm) = opened(&project, &mut ids);
    let new_branch = BranchChoice {
        mode: BranchMode::NewBranch,
        branch: "feat/x".into(),
        base: Some("main".into()),
        fetch: false,
        existing: None,
    };
    let pressed = api_place(&project, new_branch, false)
        .branch
        .planned()
        .unwrap()
        .unwrap_or_else(|| panic!("a new branch needs git work"));
    let sheet = sheet_mut(&mut creating);
    sheet.creating = Some(GitRequestId(3));
    sheet.checked = Some((GitRequestId(3), pressed, Vec::new(), GitRequestId(4)));

    assert_eq!(
        creating.discard(),
        Some(Discarded {
            warm: warm.session,
            hold: Some(GitRequestId(4)),
            creating: Some(GitRequestId(3)),
        })
    );
    assert_eq!(creating.view(&project, &backends_a_and_b()), None);
}

// The view.

#[test]
fn the_pickers_wait_until_the_agent_answered() {
    let project = project();
    let (mut draft, warm) = opened(&project, &mut Ids::new());
    draft.set_effort(value("high")).unwrap();

    let shown = view(&draft, &project);
    assert_eq!(shown.model, DraftChoice::Waiting(None));
    assert_eq!(shown.effort, DraftChoice::Waiting(Some(value("high"))));
    assert_eq!(shown.warmup, Warmup::Loading);
    assert_eq!(shown.backends, backends_a_and_b());
    assert_eq!(shown.project, project.name);

    let efforts = effort("low", &["low", "high"]);
    draft.event(created(&warm, vec![efforts.clone()]));

    let shown = view(&draft, &project);
    assert_eq!(shown.model, DraftChoice::NotOffered);
    assert_eq!(shown.effort, offered(&efforts, "high"));
}

#[test]
fn review_is_offered_only_where_the_branch_box_offers_more_than_checked_out() {
    let project = project();
    let mut ids = Ids::new();
    let (mut folder, _warm) = opened(&project, &mut ids);
    folder.set_review(ReviewMode::EachUnit).unwrap();

    let shown = view(&folder, &project);
    assert!(!shown.review_offered);
    assert_eq!(shown.review, ReviewMode::None);
    assert_eq!(shown.review_shares, None);

    let mut repository = Draft::default();
    let default = claude();
    repository.open(
        project.id.clone(),
        Scope::Repository(api().id),
        api_place(&project, BranchChoice::default(), false),
        &empty_seed(&default),
        &mut ids,
    );
    repository.set_review(ReviewMode::EachUnit).unwrap();

    let shown = view(&repository, &project);
    assert!(shown.review_offered);
    assert_eq!(shown.review, ReviewMode::EachUnit);
    assert_eq!(shown.repository.as_deref(), Some("api"));
}

// The branch box.

/// A new branch `feat/x` from `main` in a worktree, without fetching.
fn worktree_choice() -> BranchChoice {
    BranchChoice {
        mode: BranchMode::Worktree,
        branch: "feat/x".into(),
        base: Some("main".into()),
        fetch: false,
        existing: None,
    }
}

/// The folder a worktree for `feat/x` of `api` goes to.
fn feat_x_folder() -> Worktree {
    Worktree(Some(PathBuf::from("/p/api-wt/feat/x")))
}

/// A sheet for a session of `api`, read already, starting from `choice`.
fn api_sheet(project: &Project, choice: BranchChoice) -> Draft {
    let mut draft = Draft::default();
    let default = claude();
    let _warm = draft.open(
        project.id.clone(),
        Scope::Repository(api().id),
        api_place(project, choice, false),
        &empty_seed(&default),
        &mut Ids::new(),
    );
    draft
}

fn branch_view(draft: &Draft, project: &Project) -> BranchView {
    view(draft, project).branch
}

#[test]
fn a_branch_change_is_refused_without_a_sheet_and_while_creating() {
    let global = GlobalSettings::default();
    let idle = context(&global, &never, &never);
    let mut none = Draft::default();
    assert!(matches!(
        none.change_branch(|_| Ok(()), &idle),
        Err(AppError::NoDraft)
    ));
    assert_eq!(none.refresh(&idle), None);
    none.recheck(&idle);
    none.inspected(GitRequestId(1), vec![Ok(GitAnswer::Repo(info()))]);
    assert_eq!(none.view(&project(), &backends_a_and_b()), None);

    let project = project();
    let mut draft = api_sheet(&project, BranchChoice::default());
    sheet_mut(&mut draft).creating = Some(GitRequestId(1));
    let mut ran = false;

    let refused = draft.change_branch(
        |branch| {
            ran = true;
            branch.set_branch("feat/x".into());
            Ok(())
        },
        &idle,
    );

    assert!(matches!(
        refused,
        Err(AppError::Workspace(reason)) if reason == "the session is being created"
    ));
    assert!(!ran);
    assert_eq!(branch_view(&draft, &project).branch, "");
}

#[test]
fn a_refused_branch_change_still_refreshes_the_box() {
    let global = GlobalSettings::default();
    let project = project();
    let mut draft = api_sheet(&project, worktree_choice());
    assert_eq!(branch_view(&draft, &project).blocker, None);
    sheet_mut(&mut draft).failure = Some("earlier".into());

    let changed = draft
        .change_branch(
            |branch| branch.set_base("nope".into()),
            &context(&global, &always, &never),
        )
        .unwrap();

    assert_eq!(
        changed.refused.as_deref(),
        Some("nope is not a branch to start from")
    );
    let shown = branch_view(&draft, &project);
    assert_eq!(
        shown.blocker.as_deref(),
        Some("api is busy with another branch change")
    );
    assert_eq!(shown.base.as_deref(), Some("main"));
    assert_eq!(changed.shown, Worktree(shown.worktree.clone()));
    assert_eq!(changed.shown, feat_x_folder());
    // Every change clears the reason the last Create failed, a refused one too.
    assert_eq!(sheet(&draft).failure, None);
}

#[test]
fn a_change_names_the_worktree_folder_the_box_would_use() {
    let global = GlobalSettings::default();
    let idle = context(&global, &never, &never);
    let project = project();
    let mut draft = api_sheet(
        &project,
        BranchChoice {
            base: Some("main".into()),
            fetch: false,
            ..BranchChoice::default()
        },
    );

    let moved = draft
        .change_branch(|branch| branch.set_mode(BranchMode::Worktree), &idle)
        .unwrap();
    assert_eq!(moved.refused, None);
    assert_eq!(
        moved.shown,
        Worktree(branch_view(&draft, &project).worktree)
    );

    let named = draft
        .change_branch(
            |branch| {
                branch.set_branch("feat/x".into());
                Ok(())
            },
            &idle,
        )
        .unwrap();

    assert_eq!(
        named,
        BranchChanged {
            shown: feat_x_folder(),
            refused: None,
        }
    );
}

#[test]
fn checked_out_shows_no_worktree_folder() {
    let global = GlobalSettings::default();
    let idle = context(&global, &never, &never);
    let project = project();
    let mut draft = api_sheet(&project, BranchChoice::default());

    let changed = draft
        .change_branch(
            |branch| {
                branch.set_branch("feat/x".into());
                Ok(())
            },
            &idle,
        )
        .unwrap();

    assert_eq!(
        changed,
        BranchChanged {
            shown: Worktree(None),
            refused: None,
        }
    );
    assert_eq!(draft.refresh(&idle), Some(Worktree(None)));
}

#[test]
fn an_inspect_answer_fills_the_box_only_for_the_request_it_waits_for() {
    let global = GlobalSettings::default();
    let idle = context(&global, &never, &never);
    let project = project();
    let mut draft = Draft::default();
    let default = claude();
    let place = api_place_in(
        &project,
        RepoState::Loading(GitRequestId(5)),
        BranchChoice::default(),
        false,
    );
    let _warm = draft.open(
        project.id.clone(),
        Scope::Repository(api().id),
        place,
        &empty_seed(&default),
        &mut Ids::new(),
    );
    let read = || vec![Ok(GitAnswer::Repo(info()))];
    assert!(branch_view(&draft, &project).loading);

    draft.inspected(GitRequestId(4), read());
    draft.recheck(&idle);
    assert!(branch_view(&draft, &project).loading);

    draft.inspected(GitRequestId(5), read());
    // The box shows the answer once it is checked again.
    assert!(branch_view(&draft, &project).loading);
    draft.recheck(&idle);

    let shown = branch_view(&draft, &project);
    assert!(!shown.loading);
    assert_eq!(shown.bases, vec!["main".to_owned(), "x".to_owned()]);
    assert_eq!(shown.base.as_deref(), Some("main"));
}

#[test]
fn rechecking_takes_in_a_folder_now_known_to_exist() {
    let global = GlobalSettings::default();
    let project = project();
    let mut draft = api_sheet(&project, worktree_choice());
    assert_eq!(branch_view(&draft, &project).blocker, None);

    draft.recheck(&context(&global, &never, &always));

    assert_eq!(
        branch_view(&draft, &project).blocker.as_deref(),
        Some("/p/api-wt/feat/x already exists")
    );
}

#[test]
fn a_busy_repository_blocks_the_box_until_refreshed() {
    let global = GlobalSettings::default();
    let project = project();
    let mut draft = api_sheet(&project, worktree_choice());

    let busy = draft.refresh(&context(&global, &always, &never));

    assert_eq!(busy, Some(feat_x_folder()));
    assert_eq!(
        branch_view(&draft, &project).blocker.as_deref(),
        Some("api is busy with another branch change")
    );

    let idle = draft.refresh(&context(&global, &never, &never));

    assert_eq!(idle, Some(feat_x_folder()));
    assert_eq!(branch_view(&draft, &project).blocker, None);
}
