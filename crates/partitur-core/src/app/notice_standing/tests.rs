#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;
use crate::app::test_support::stored_session;
use crate::archive::Archived;
use crate::ids::{BackendId, PermissionId, ProjectId, ProposalId, QuestionId, RepositoryId};
use crate::project::Repository;
use crate::session::{Fold, Role, Scope};
use crate::settings::{GlobalSettings, Level, ProjectSettings, RepositorySettings, SettingsLayer};
use crate::workflow::{WorkflowEvent, apply};

/// The components a [`NoticeQuery`] reads, built with their own methods.
struct World {
    sessions: Sessions,
    settings: Settings,
    permissions: Permissions,
    undecided: Undecided,
    turns: Turns,
    /// The project every session of [`World::add`] belongs to.
    project: Project,
}

impl World {
    /// A world with the open project `shop`, whose repository `api` is named `API`, and whose
    /// settings switch on every event.
    fn new() -> Self {
        let project = shop("shop");
        let mut world = Self {
            sessions: Sessions::default(),
            settings: Settings::new(
                GlobalSettings::default(),
                Vec::new(),
                BackendId::try_from("claude").unwrap(),
            ),
            permissions: Permissions::default(),
            undecided: Undecided::default(),
            turns: Turns::default(),
            project: project.clone(),
        };
        world.sessions.add_project(project.clone());
        world.notify(&project.id, &NotifyEvent::ALL);
        world
    }

    /// The query over this world.
    fn query(&self) -> NoticeQuery<'_> {
        NoticeQuery::new(
            &self.sessions,
            &self.settings,
            &self.permissions,
            &self.undecided,
            &self.turns,
        )
    }

    /// Switches on just `events` for the sessions of `project`.
    fn notify(&mut self, project: &ProjectId, events: &[NotifyEvent]) {
        let settings = ProjectSettings {
            project: layer(Level::Project, events),
            ..ProjectSettings::default()
        };
        self.settings.set_project(project.clone(), Ok(settings));
    }

    /// Adds a plain session of the project titled `title` with `status`; returns its id.
    fn add(&mut self, title: &str, status: Status) -> SessionId {
        let mut session = stored_session(&self.project, title, 1);
        session.status = status;
        let id = session.id.clone();
        self.sessions.add(session);
        id
    }

    /// Adds an idle orchestrator and a child of it in `api`, titled `child`, with `status`;
    /// returns the orchestrator and the child.
    fn family(&mut self, status: Status) -> (SessionId, SessionId) {
        let parent = self.add("orchestrator", Status::Idle);
        self.change(&parent, |orchestrator| {
            orchestrator.role = Role::Orchestrator;
        });
        let child = self.add("child", status);
        self.change(&child, |spawned| {
            spawned.role = Role::Child {
                parent: parent.clone(),
            };
            spawned.scope = Scope::Repository(api());
        });
        (parent, child)
    }

    /// Marks the wait `child` has now as the one its orchestrator heard of, so it waits for
    /// its orchestrator.
    fn heard(&mut self, child: &SessionId) {
        let mark = Standing::new(
            &self.sessions,
            &self.permissions,
            &self.undecided,
            &self.turns,
        )
        .wait_mark(child);
        self.change(child, |reported| reported.wait_reported = mark);
    }

    /// Lets a permission request titled `title` of `session` wait for the user.
    fn ask_permission(&mut self, session: &SessionId, title: &str) {
        self.permissions
            .asked(session, PermissionId(1), Vec::new(), title.into());
    }

    /// Opens a question of `session`.
    fn ask_question(&mut self, session: &SessionId) {
        self.change(session, |asked| asked.question = Some(QuestionId::new()));
    }

    /// Opens a gate of `session`.
    fn reach_gate(&mut self, session: &SessionId) {
        self.change(session, |reached| {
            reached.workflow = apply(
                None,
                &WorkflowEvent::from(crate::SuperpowersV7Event::RequestDesignApproval {
                    path: "design.md".into(),
                }),
                100,
            );
        });
    }

    /// Leaves a proposal of `session` undecided.
    fn propose(&mut self, session: &SessionId) {
        self.undecided
            .proposed(session, ProposalId::new(), Vec::new());
    }

    /// Applies `change` to `session` through the repository.
    fn change(&mut self, session: &SessionId, change: impl FnOnce(&mut Session)) {
        self.sessions.update(session, change).unwrap();
    }

    /// The session `id`.
    fn session(&self, id: &SessionId) -> &Session {
        self.sessions.get(id).unwrap()
    }

    /// The reason `id` notifies for now.
    fn reason(&self, id: &SessionId) -> Option<NotifyEvent> {
        self.query().reason(self.session(id))
    }

    /// The body of the notice `id` notifies with now.
    fn body(&self, id: &SessionId) -> Option<String> {
        let (_, notice) = self.query().standing(id)??;
        Some(notice.body)
    }
}

/// An open project named `name` with the repository `api`, named `API`.
fn shop(name: &str) -> Project {
    Project {
        id: ProjectId::new(),
        root: PathBuf::from("/work/shop"),
        name: name.into(),
        repositories: vec![Repository {
            id: api(),
            path: PathBuf::from("/work/shop/api"),
            name: "API".into(),
            instruction_files: Vec::new(),
            is_root: false,
        }],
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::Open,
    }
}

/// The repository `api`.
fn api() -> RepositoryId {
    RepositoryId::try_from("api").unwrap()
}

/// A layer at `level` that switches on just `events`.
fn layer(level: Level, events: &[NotifyEvent]) -> SettingsLayer {
    let names: Vec<String> = events.iter().map(|event| event.name().to_owned()).collect();
    let mut layer = SettingsLayer::default();
    layer.set_list(level, "notify", &names).unwrap();
    layer
}

/// The statuses with their event as a session's and as a child's.
const STATUS_EVENTS: [(Status, Option<(NotifyEvent, NotifyEvent)>); 6] = [
    (
        Status::Running,
        Some((NotifyEvent::Running, NotifyEvent::ChildRunning)),
    ),
    (
        Status::Done,
        Some((NotifyEvent::Idle, NotifyEvent::ChildIdle)),
    ),
    (
        Status::Idle,
        Some((NotifyEvent::Idle, NotifyEvent::ChildIdle)),
    ),
    (
        Status::Failed,
        Some((NotifyEvent::Failed, NotifyEvent::ChildFailed)),
    ),
    (
        Status::Interrupted,
        Some((NotifyEvent::Interrupted, NotifyEvent::ChildInterrupted)),
    ),
    (Status::WaitingForYou, None),
];

#[test]
fn each_status_maps_to_its_event_as_a_sessions_and_as_a_childs() {
    for (status, events) in STATUS_EVENTS {
        assert_eq!(status_event(status), events, "{status:?}");
    }
}

#[test]
fn a_finished_turn_raises_the_idle_event_and_nothing_once_idle_is_off() {
    let mut world = World::new();
    let plain = world.add("plain", Status::Running);
    let (_, child) = world.family(Status::Running);
    for session in [&plain, &child] {
        world.change(session, |finished| finished.status = Status::Done);
    }

    assert_eq!(world.reason(&plain), Some(NotifyEvent::Idle));
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildIdle));
    assert!(world.body(&plain).unwrap().ends_with("is idle"));
    assert!(world.body(&child).unwrap().ends_with("is idle"));

    let project = world.project.id.clone();
    let all_but_idle: Vec<NotifyEvent> = NotifyEvent::ALL
        .into_iter()
        .filter(|event| !matches!(event, NotifyEvent::Idle | NotifyEvent::ChildIdle))
        .collect();
    world.notify(&project, &all_but_idle);
    assert_eq!(world.reason(&plain), None);
    assert_eq!(world.reason(&child), None);
}

#[test]
fn a_session_notifies_for_its_status_and_a_child_for_the_child_form() {
    for (status, events) in STATUS_EVENTS {
        let mut world = World::new();
        let plain = world.add("plain", status);
        let (_, child) = world.family(status);

        assert_eq!(
            world.reason(&plain),
            events.map(|(own, _)| own),
            "{status:?}"
        );
        assert_eq!(
            world.reason(&child),
            events.map(|(_, childs)| childs),
            "{status:?}"
        );
    }
}

#[test]
fn a_permission_request_comes_first_then_question_gate_proposal_and_status() {
    let mut world = World::new();
    let session = world.add("all", Status::WaitingForYou);
    world.ask_permission(&session, "Edit a.rs");
    world.ask_question(&session);
    world.reach_gate(&session);
    world.propose(&session);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Permission));

    world.permissions.forget(&session);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Question));

    world.change(&session, |answered| answered.question = None);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Gate));

    world.change(&session, |decided| decided.workflow = None);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Proposal));

    world.change(&session, |running| running.status = Status::Running);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Proposal));
    world.undecided.forget(&session);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Running));
}

#[test]
fn a_disabled_event_is_skipped_for_the_next_enabled_one() {
    let mut world = World::new();
    let session = world.add("all", Status::WaitingForYou);
    world.ask_permission(&session, "Edit a.rs");
    // The request outlasted its turn, so the question and the gate count.
    world.permissions.outlast(&session, Status::Done);
    world.ask_question(&session);
    world.reach_gate(&session);
    world.propose(&session);
    let project = world.project.id.clone();

    world.notify(&project, &[NotifyEvent::Question, NotifyEvent::Gate]);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Question));
    world.notify(&project, &[NotifyEvent::Gate, NotifyEvent::Proposal]);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Gate));
    world.notify(&project, &[NotifyEvent::Proposal]);
    assert_eq!(world.reason(&session), Some(NotifyEvent::Proposal));
    world.notify(&project, &[NotifyEvent::Running]);
    assert_eq!(world.reason(&session), None);
}

#[test]
fn a_question_and_a_gate_count_only_while_the_session_waits_for_you() {
    for status in [
        Status::Running,
        Status::Idle,
        Status::Done,
        Status::Failed,
        Status::Interrupted,
    ] {
        let mut world = World::new();
        let asked = world.add("asked", status);
        world.ask_question(&asked);
        let gated = world.add("gated", status);
        world.reach_gate(&gated);
        let project = world.project.id.clone();
        world.notify(&project, &[NotifyEvent::Question, NotifyEvent::Gate]);

        assert_eq!(world.reason(&asked), None, "{status:?}");
        assert_eq!(world.reason(&gated), None, "{status:?}");
    }

    let mut world = World::new();
    let asked = world.add("asked", Status::WaitingForYou);
    world.ask_question(&asked);
    let gated = world.add("gated", Status::WaitingForYou);
    world.reach_gate(&gated);

    assert_eq!(world.reason(&asked), Some(NotifyEvent::Question));
    assert_eq!(world.reason(&gated), Some(NotifyEvent::Gate));
}

#[test]
fn a_question_or_gate_is_no_reason_while_a_permission_request_of_the_turn_waits() {
    let mut world = World::new();
    let asked = world.add("asked", Status::WaitingForYou);
    world.ask_question(&asked);
    world.ask_permission(&asked, "Edit a.rs");
    let gated = world.add("gated", Status::WaitingForYou);
    world.reach_gate(&gated);
    world.ask_permission(&gated, "Edit b.rs");
    let (_, child) = world.family(Status::WaitingForYou);
    world.ask_question(&child);
    world.reach_gate(&child);
    world.ask_permission(&child, "Edit c.rs");
    let project = world.project.id.clone();
    world.notify(
        &project,
        &[
            NotifyEvent::Question,
            NotifyEvent::Gate,
            NotifyEvent::ChildQuestion,
            NotifyEvent::ChildGate,
        ],
    );

    assert_eq!(world.reason(&asked), None);
    assert_eq!(world.reason(&gated), None);
    assert_eq!(world.reason(&child), None);

    // The requests outlast the end of the turn: the question and the gate count again.
    for session in [&asked, &gated, &child] {
        world.permissions.outlast(session, Status::Done);
    }
    assert_eq!(world.reason(&asked), Some(NotifyEvent::Question));
    assert_eq!(world.reason(&gated), Some(NotifyEvent::Gate));
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildQuestion));
}

#[test]
fn a_permission_request_notifies_whatever_the_session_waits_for() {
    let mut world = World::new();
    let plain = world.add("plain", Status::Running);
    world.ask_permission(&plain, "Edit a.rs");
    let (_, child) = world.family(Status::Running);
    world.ask_permission(&child, "Edit b.rs");

    assert_eq!(world.reason(&plain), Some(NotifyEvent::Permission));
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildPermission));
}

#[test]
fn a_session_waiting_with_nothing_open_has_no_reason() {
    let mut world = World::new();
    let session = world.add("waiting", Status::WaitingForYou);

    assert_eq!(world.reason(&session), None);
}

#[test]
fn a_childs_question_or_gate_its_orchestrator_heard_of_is_no_reason() {
    let mut world = World::new();
    let (_, asked) = world.family(Status::WaitingForYou);
    world.ask_question(&asked);
    assert_eq!(world.reason(&asked), Some(NotifyEvent::ChildQuestion));
    world.heard(&asked);
    assert_eq!(world.reason(&asked), None);

    let (_, gated) = world.family(Status::WaitingForYou);
    world.reach_gate(&gated);
    assert_eq!(world.reason(&gated), Some(NotifyEvent::ChildGate));
    world.heard(&gated);
    assert_eq!(world.reason(&gated), None);
}

#[test]
fn a_child_names_each_reason_by_its_child_form_but_a_proposal_by_its_own() {
    let mut world = World::new();
    let (_, child) = world.family(Status::WaitingForYou);
    world.ask_permission(&child, "Edit a.rs");
    world.ask_question(&child);
    world.reach_gate(&child);
    world.propose(&child);
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildPermission));
    world.permissions.forget(&child);
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildQuestion));
    world.change(&child, |answered| answered.question = None);
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildGate));
    world.change(&child, |decided| decided.workflow = None);
    assert_eq!(world.reason(&child), Some(NotifyEvent::Proposal));
}

#[test]
fn a_session_ignores_the_child_forms_and_a_child_the_own_forms() {
    let mut world = World::new();
    let plain = world.add("plain", Status::WaitingForYou);
    world.ask_permission(&plain, "Edit a.rs");
    let (_, child) = world.family(Status::WaitingForYou);
    world.ask_permission(&child, "Edit b.rs");
    let project = world.project.id.clone();

    world.notify(&project, &[NotifyEvent::ChildPermission]);
    assert_eq!(world.reason(&plain), None);
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildPermission));

    world.notify(&project, &[NotifyEvent::Permission]);
    assert_eq!(world.reason(&plain), Some(NotifyEvent::Permission));
    assert_eq!(world.reason(&child), None);
}

#[test]
fn the_events_switched_on_come_from_the_sessions_project_and_repository() {
    let mut world = World::new();
    let project = world.project.id.clone();
    let plain = world.add("plain", Status::Idle);
    let (_, child) = world.family(Status::Idle);
    let mut repositories = BTreeMap::new();
    repositories.insert(
        api(),
        RepositorySettings {
            layer: layer(Level::Repository, &[NotifyEvent::ChildIdle]),
            folders: BTreeMap::new(),
        },
    );
    world.settings.set_project(
        project.clone(),
        Ok(ProjectSettings {
            project: layer(Level::Project, &[NotifyEvent::Idle]),
            repositories,
        }),
    );

    assert_eq!(world.reason(&plain), Some(NotifyEvent::Idle));
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildIdle));

    world.settings.set_project(project, Err("invalid".into()));
    assert_eq!(world.reason(&plain), Some(NotifyEvent::Idle));
    assert_eq!(world.reason(&child), Some(NotifyEvent::ChildIdle));
}

#[test]
fn a_session_whose_project_settings_were_never_read_switches_on_every_event() {
    let mut world = World::new();
    let unread = shop("unread");
    world.sessions.add_project(unread.clone());
    let mut session = stored_session(&unread, "unread", 1);
    session.status = Status::Idle;
    let id = session.id.clone();
    world.sessions.add(session);

    assert_eq!(world.reason(&id), Some(NotifyEvent::Idle));
}

#[test]
fn the_notice_is_keyed_by_the_session_titled_like_it_and_names_the_project() {
    let mut world = World::new();
    let session = world.add("Fix login", Status::Failed);

    assert_eq!(
        world.query().standing(&session),
        Some(Some((
            NotifyEvent::Failed,
            Notice {
                key: NoticeKey::Session(session.clone()),
                summary: "Fix login".into(),
                body: "shop — failed".into(),
            }
        )))
    );
}

#[test]
fn a_repository_sessions_notice_names_the_repository_after_the_project() {
    let mut world = World::new();
    let (_, child) = world.family(Status::Failed);
    assert_eq!(world.body(&child).unwrap(), "shop · API — failed");

    world.change(&child, |moved| {
        moved.scope = Scope::Repository(RepositoryId::try_from("web").unwrap());
    });
    assert_eq!(world.body(&child).unwrap(), "shop · web — failed");
}

#[test]
fn each_reason_reads_as_its_text() {
    let project = shop("shop");
    let mut session = stored_session(&project, "s", 1);
    let texts = [
        (NotifyEvent::Question, "has a question"),
        (NotifyEvent::ChildQuestion, "has a question"),
        (NotifyEvent::Gate, "waits at a gate"),
        (NotifyEvent::ChildGate, "waits at a gate"),
        (NotifyEvent::Proposal, "proposes a session"),
        (NotifyEvent::Running, "is running"),
        (NotifyEvent::ChildRunning, "is running"),
        (NotifyEvent::Idle, "is idle"),
        (NotifyEvent::ChildIdle, "is idle"),
        (NotifyEvent::Failed, "failed"),
        (NotifyEvent::ChildFailed, "failed"),
        (NotifyEvent::Interrupted, "was interrupted"),
        (NotifyEvent::ChildInterrupted, "was interrupted"),
    ];
    for (event, text) in texts {
        assert_eq!(
            notice_of(&session, &project, event, Some("Edit a.rs")).body,
            format!("shop — {text}"),
            "{event:?}"
        );
    }

    session.role = Role::Orchestrator;
    assert_eq!(
        notice_of(&session, &project, NotifyEvent::Proposal, None).body,
        "shop — proposes a split"
    );
}

#[test]
fn a_permission_notice_names_the_requests_title() {
    let project = shop("shop");
    let session = stored_session(&project, "s", 1);
    for event in [NotifyEvent::Permission, NotifyEvent::ChildPermission] {
        assert_eq!(
            notice_of(&session, &project, event, Some("Edit a.rs")).body,
            "shop — asks permission: Edit a.rs"
        );
        assert_eq!(
            notice_of(&session, &project, event, None).body,
            "shop — asks permission: "
        );
    }

    let mut world = World::new();
    let asking = world.add("asking", Status::WaitingForYou);
    world.ask_permission(&asking, "Run tests");
    assert_eq!(
        world.body(&asking).unwrap(),
        "shop — asks permission: Run tests"
    );
}

#[test]
fn an_archived_session_or_one_of_a_closed_or_unknown_project_does_not_notify() {
    let mut world = World::new();
    let archived = world.add("archived", Status::Done);
    world.change(&archived, |stored| {
        stored.archived = Some(Archived { at: 5 });
    });
    let open = world.add("open", Status::Done);
    let closed_project = Project {
        closed: true,
        ..shop("closed")
    };
    world.sessions.add_project(closed_project.clone());
    let closed = stored_session(&closed_project, "closed", 1);
    let closed_id = closed.id.clone();
    world.sessions.add(closed);
    let unknown = stored_session(&shop("gone"), "unknown", 1);
    let unknown_id = unknown.id.clone();
    world.sessions.add(unknown);

    assert_eq!(world.query().standing(&archived), None);
    assert_eq!(world.query().standing(&closed_id), None);
    assert_eq!(world.query().standing(&unknown_id), None);
    assert_eq!(world.query().standing(&SessionId::new()), None);
    let standings = world.query().standings();
    let ids: Vec<&SessionId> = standings.iter().map(|(id, _)| id).collect();
    assert_eq!(ids, vec![&open]);
}

#[test]
fn a_session_that_notifies_for_nothing_still_has_a_standing() {
    let mut world = World::new();
    let waiting = world.add("waiting", Status::WaitingForYou);

    assert_eq!(world.query().standing(&waiting), Some(None));
    assert_eq!(world.query().standings(), vec![(waiting, None)]);
}

#[test]
fn standings_follow_the_order_of_the_sessions_and_each_names_its_own_project() {
    let mut world = World::new();
    let other = shop("other");
    world.sessions.add_project(other.clone());
    let first = world.add("first", Status::Idle);
    let mut second = stored_session(&other, "second", 1);
    second.status = Status::Failed;
    let second_id = second.id.clone();
    world.sessions.add(second);
    let third = world.add("third", Status::Idle);

    let bodies: Vec<(SessionId, String)> = world
        .query()
        .standings()
        .into_iter()
        .map(|(id, seen)| (id, seen.unwrap().1.body))
        .collect();
    assert_eq!(
        bodies,
        vec![
            (first, "shop — is idle".into()),
            (second_id, "other — failed".into()),
            (third, "shop — is idle".into()),
        ]
    );
}

#[test]
fn the_standing_of_one_session_is_its_entry_among_the_standings() {
    let mut world = World::new();
    world.add("first", Status::Done);
    let second = world.add("second", Status::Failed);

    let standings = world.query().standings();
    let entry = standings.iter().find(|(id, _)| id == &second).unwrap();
    assert_eq!(world.query().standing(&second), Some(entry.1.clone()));
}
