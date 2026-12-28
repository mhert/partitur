#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::backend::{ConfigChoice, ConfigOption, PermissionKind, SessionFailure};
use crate::command_check::{CheckReason, CommandVerdict};
use crate::ids::{BackendSessionId, PermissionOptionId, ToolCallId};
use crate::testing::at;

/// The backend called `name`.
fn backend(name: &str) -> BackendId {
    BackendId::try_from(name).unwrap()
}

/// The orchestrator every check here belongs to.
fn orchestrator() -> SessionId {
    SessionId::new()
}

/// The check of `orchestrator`'s request `permission` on `claude`'s `model`.
fn request(orchestrator: &SessionId, permission: u64, model: &str) -> CheckRequest {
    request_on(orchestrator, permission, "claude", model)
}

/// The check of `orchestrator`'s request `permission` on `backend_name`'s `model`.
fn request_on(
    orchestrator: &SessionId,
    permission: u64,
    backend_name: &str,
    model: &str,
) -> CheckRequest {
    CheckRequest {
        orchestrator: orchestrator.clone(),
        permission: PermissionId(permission),
        backend: backend(backend_name),
        model: model.into(),
        cwd: at("/work"),
        prompt: format!("judge {permission}"),
    }
}

/// The options of an agent whose model option offers `models`.
fn models(models: &[&str]) -> Vec<ConfigOption> {
    vec![ConfigOption {
        id: ConfigId::new("model"),
        name: "Model".into(),
        category: ConfigCategory::Model,
        current: ConfigValueId::new("default"),
        choices: models
            .iter()
            .map(|id| ConfigChoice {
                id: ConfigValueId::new(*id),
                name: format!("Claude {id}"),
            })
            .collect(),
    }]
}

/// The answer to the create of `session`, offering `config`.
fn created(session: &SessionId, config: Vec<ConfigOption>) -> BackendEvent {
    BackendEvent::SessionCreated {
        request: RequestId(1),
        session: session.clone(),
        backend_session: BackendSessionId::new("checker"),
        config,
    }
}

/// `update` of `session`.
fn update(session: &SessionId, update: AgentUpdate) -> BackendEvent {
    BackendEvent::Update {
        session: session.clone(),
        update,
    }
}

/// The session of the last `Start` among `effects`.
fn started(effects: &[CheckerEffect]) -> SessionId {
    effects
        .iter()
        .rev()
        .find_map(|effect| match effect {
            CheckerEffect::Start { session, .. } => Some(session.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected a start, got {effects:?}"))
}

/// The prompt of `session` asking for request `permission`'s verdict.
fn prompt(session: &SessionId, permission: u64) -> CheckerEffect {
    CheckerEffect::Prompt {
        session: session.clone(),
        text: format!("judge {permission}"),
    }
}

/// The outcome `outcome` of the check of `orchestrator`'s request `permission`.
fn decided(orchestrator: &SessionId, permission: u64, outcome: CheckOutcome) -> CheckerEffect {
    CheckerEffect::Decided {
        orchestrator: orchestrator.clone(),
        permission: PermissionId(permission),
        outcome,
    }
}

/// The outcome of a check judged `verdict` for `reason`.
fn judged(verdict: CommandVerdict, reason: &str) -> CheckOutcome {
    CheckOutcome::Judged {
        verdict,
        reason: CheckReason::from(reason.to_owned()),
    }
}

/// The outcome of a check answered with [`NO_WRITES`].
fn passed() -> CheckOutcome {
    judged(CommandVerdict::NoWrites, "no reason given")
}

/// Checkers with `orchestrator`'s checker started at 0 for request 1 and ready at 0 on
/// `haiku`; its session.
fn ready(checkers: &mut Checkers, ids: &mut Ids, orchestrator: &SessionId) -> SessionId {
    let session = started(&checkers.check(request(orchestrator, 1, "haiku"), 0, ids));
    checkers.event(created(&session, models(&["haiku", "opus"])), 0);
    session
}

/// The agent's answer `text` to the running check, ending its turn normally, at `now`.
fn answer(
    checkers: &mut Checkers,
    session: &SessionId,
    text: &str,
    now: u64,
) -> Vec<CheckerEffect> {
    assert!(
        checkers
            .event(update(session, AgentUpdate::AgentText(text.into())), now)
            .is_empty()
    );
    checkers.event(
        update(session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        now,
    )
}

const NO_WRITES: &str = r#"{"verdict":"no_writes"}"#;

#[test]
fn a_check_starts_a_checker_and_prompts_once_it_is_ready() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();

    let effects = checkers.check(request(&parent, 1, "haiku"), 0, &mut ids);

    let session = started(&effects);
    assert_eq!(
        effects,
        [CheckerEffect::Start {
            request: RequestId(1),
            session: session.clone(),
            backend: backend("claude"),
            cwd: at("/work"),
        }]
    );
    assert!(checkers.is_checker(&session));
    assert!(!checkers.is_checker(&parent));
    assert!(checkers.pending());

    let effects = checkers.event(created(&session, models(&["opus", "haiku"])), 0);

    assert_eq!(
        effects,
        [
            CheckerEffect::SetModel {
                session: session.clone(),
                option: ConfigId::new("model"),
                value: ConfigValueId::new("haiku"),
            },
            prompt(&session, 1),
        ]
    );
}

#[test]
fn the_model_is_found_by_its_name_too() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = started(&checkers.check(request(&parent, 1, "claude haiku"), 0, &mut ids));

    let effects = checkers.event(created(&session, models(&["opus", "haiku"])), 0);

    assert_eq!(
        effects[0],
        CheckerEffect::SetModel {
            session,
            option: ConfigId::new("model"),
            value: ConfigValueId::new("haiku"),
        }
    );
}

#[test]
fn the_reply_decides_the_check() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);

    for chunk in [r#"{"verdict":"wri"#, r#"tes","reason":"x"}"#] {
        assert!(
            checkers
                .event(update(&session, AgentUpdate::AgentText(chunk.into())), 0)
                .is_empty()
        );
    }
    let effects = checkers.event(
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        0,
    );

    assert_eq!(
        effects,
        [decided(&parent, 1, judged(CommandVerdict::Writes, "x"))]
    );
    assert!(!checkers.pending());
}

#[test]
fn a_check_whose_turn_ends_otherwise_or_fails_has_failed() {
    for end in [
        AgentUpdate::TurnEnded(StopReason::MaxTokens),
        AgentUpdate::TurnEnded(StopReason::Refusal),
        AgentUpdate::Failed("crashed".into()),
    ] {
        let mut checkers = Checkers::default();
        let mut ids = Ids::new();
        let parent = orchestrator();
        let session = ready(&mut checkers, &mut ids, &parent);
        checkers.event(
            update(&session, AgentUpdate::AgentText(NO_WRITES.into())),
            0,
        );

        let effects = checkers.event(update(&session, end), 0);

        assert_eq!(effects, [decided(&parent, 1, CheckOutcome::Failed)]);
    }
}

#[test]
fn a_turn_end_without_a_check_changes_nothing() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    answer(&mut checkers, &session, NO_WRITES, 0);

    let effects = checkers.event(
        update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
        0,
    );

    assert!(effects.is_empty());
    assert!(
        checkers
            .event(update(&session, AgentUpdate::AgentText("late".into())), 0)
            .is_empty()
    );
}

#[test]
fn checks_wait_their_turn() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);

    assert!(
        checkers
            .check(request(&parent, 2, "haiku"), 5, &mut ids)
            .is_empty()
    );
    let effects = answer(&mut checkers, &session, NO_WRITES, 10);

    assert_eq!(
        effects,
        [decided(&parent, 1, passed()), prompt(&session, 2),]
    );
    // The second check's time runs from its prompt.
    assert!(checkers.tick(10 + CHECK_TIMEOUT - 1).is_empty());
    assert_eq!(
        answer(&mut checkers, &session, NO_WRITES, 11),
        [decided(&parent, 2, passed())]
    );
}

#[test]
fn a_ready_checker_without_a_check_prompts_the_next_at_once() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    answer(&mut checkers, &session, NO_WRITES, 0);

    let effects = checkers.check(request(&parent, 2, "haiku"), 3, &mut ids);

    assert_eq!(effects, [prompt(&session, 2)]);
    assert!(checkers.pending());
    assert!(checkers.tick(3 + CHECK_TIMEOUT - 1).is_empty());
    assert_eq!(checkers.tick(3 + CHECK_TIMEOUT).len(), 2);
}

#[test]
fn a_starting_checker_queues_its_checks() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = started(&checkers.check(request(&parent, 1, "haiku"), 0, &mut ids));

    assert!(
        checkers
            .check(request(&parent, 2, "haiku"), 0, &mut ids)
            .is_empty()
    );
    let effects = checkers.event(created(&session, models(&["haiku"])), 0);

    assert_eq!(effects.len(), 2);
    assert_eq!(effects[1], prompt(&session, 1));
}

#[test]
fn a_checker_asks_nothing() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    let options = vec![PermissionOption {
        id: PermissionOptionId::new("reject"),
        name: "Reject".into(),
        kind: PermissionKind::RejectOnce,
    }];

    let effects = checkers.event(
        update(
            &session,
            AgentUpdate::PermissionRequested {
                id: PermissionId(7),
                tool_call_id: ToolCallId::new("t"),
                title: "Run rm".into(),
                kind: crate::backend::ToolKind::Execute,
                options: options.clone(),
                name: None,
                locations: Vec::new(),
                partitur_tool: false,
                command: Some("rm -rf .".into()),
            },
        ),
        0,
    );

    assert_eq!(
        effects,
        [CheckerEffect::Reject {
            session,
            permission: PermissionId(7),
            options,
        }]
    );
}

#[test]
fn other_updates_change_nothing() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);

    for other in [
        AgentUpdate::AgentThought("hm".into()),
        AgentUpdate::ConfigOptions(models(&["haiku"])),
    ] {
        assert!(checkers.event(update(&session, other), 0).is_empty());
    }
    let loaded = BackendEvent::SessionLoaded {
        request: RequestId(1),
        session: session.clone(),
        config: Vec::new(),
    };
    assert!(checkers.event(loaded, 0).is_empty());
    assert_eq!(
        answer(&mut checkers, &session, NO_WRITES, 0),
        [decided(&parent, 1, passed())]
    );
}

#[test]
fn a_slow_check_times_out() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);

    assert!(checkers.tick(CHECK_TIMEOUT - 1).is_empty());
    let effects = checkers.tick(CHECK_TIMEOUT);

    assert_eq!(
        effects,
        [
            CheckerEffect::Cancel {
                session: session.clone(),
            },
            decided(&parent, 1, CheckOutcome::TimedOut),
        ]
    );
    assert!(checkers.tick(CHECK_TIMEOUT).is_empty());
}

#[test]
fn the_next_check_follows_the_end_of_the_cancelled_turn_and_ignores_its_reply() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    checkers.check(request(&parent, 2, "haiku"), 0, &mut ids);
    checkers.tick(CHECK_TIMEOUT);
    assert!(checkers.pending());

    // What the cancelled turn still says is ignored.
    assert!(
        checkers
            .event(
                update(&session, AgentUpdate::AgentText(NO_WRITES.into())),
                40
            )
            .is_empty()
    );
    let effects = checkers.event(
        update(&session, AgentUpdate::TurnEnded(StopReason::Cancelled)),
        40,
    );

    assert_eq!(effects, [prompt(&session, 2)]);
    assert!(checkers.tick(40 + CHECK_TIMEOUT - 1).is_empty());
    assert_eq!(
        answer(&mut checkers, &session, r#"{"verdict":"unsure"}"#, 41),
        [decided(
            &parent,
            2,
            judged(CommandVerdict::Unsure, "no reason given")
        )]
    );
}

#[test]
fn a_cancelled_turn_that_never_ends_fails_the_checker() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    checkers.check(request(&parent, 2, "haiku"), 0, &mut ids);
    checkers.tick(CHECK_TIMEOUT);

    assert!(checkers.tick(2 * CHECK_TIMEOUT - 1).is_empty());
    let effects = checkers.tick(2 * CHECK_TIMEOUT);

    assert_eq!(
        effects,
        [
            CheckerEffect::Unavailable {
                orchestrator: parent.clone(),
                error: STUCK.into(),
            },
            decided(&parent, 2, CheckOutcome::Failed),
            CheckerEffect::Close {
                session: session.clone(),
            },
        ]
    );
    assert!(!checkers.pending());
    assert!(checkers.is_checker(&session));
}

#[test]
fn an_unknown_model_makes_the_check_unavailable_once() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = started(&checkers.check(request(&parent, 1, "sonnet"), 0, &mut ids));
    checkers.check(request(&parent, 2, "sonnet"), 0, &mut ids);

    let effects = checkers.event(created(&session, models(&["haiku"])), 0);

    assert_eq!(
        effects,
        [
            CheckerEffect::Unavailable {
                orchestrator: parent.clone(),
                error: "the model \"sonnet\" is not offered by claude".into(),
            },
            decided(&parent, 1, CheckOutcome::Failed),
            decided(&parent, 2, CheckOutcome::Failed),
            CheckerEffect::Close {
                session: session.clone(),
            },
        ]
    );
    assert!(!checkers.pending());
    // Its late events are ignored.
    assert!(checkers.is_checker(&session));
    assert!(
        checkers
            .event(created(&session, models(&["sonnet"])), 0)
            .is_empty()
    );
}

#[test]
fn an_agent_without_a_model_option_offers_no_model() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = started(&checkers.check(request(&parent, 1, "haiku"), 0, &mut ids));
    let mut effort = models(&["haiku"]);
    effort[0].category = ConfigCategory::Effort;

    let effects = checkers.event(created(&session, effort), 0);

    assert_eq!(
        effects[0],
        CheckerEffect::Unavailable {
            orchestrator: parent,
            error: "the model \"haiku\" is not offered by claude".into(),
        }
    );
}

/// The failure of a checker session.
type Failure = fn(&SessionId) -> BackendEvent;

#[test]
fn a_failed_checker_is_started_again_for_the_next_check() {
    let failures: [(Failure, bool); 3] = [
        (
            |session| BackendEvent::RequestFailed {
                request: RequestId(1),
                session: session.clone(),
                error: SessionFailure::RequestFailed("only Claude Code can check commands".into()),
            },
            false,
        ),
        (
            |session| BackendEvent::SessionClosed {
                session: session.clone(),
                error: SessionFailure::RequestFailed("only Claude Code can check commands".into()),
            },
            false,
        ),
        (
            |session| {
                update(
                    session,
                    AgentUpdate::ConfigRejected {
                        option: ConfigId::new("model"),
                        value: ConfigValueId::new("haiku"),
                        error: "only Claude Code can check commands".into(),
                    },
                )
            },
            true,
        ),
    ];
    for (failure, open) in failures {
        let mut checkers = Checkers::default();
        let mut ids = Ids::new();
        let parent = orchestrator();
        let session = ready(&mut checkers, &mut ids, &parent);
        checkers.check(request(&parent, 2, "haiku"), 0, &mut ids);

        let effects = checkers.event(failure(&session), 0);

        let mut expected = vec![
            CheckerEffect::Unavailable {
                orchestrator: parent.clone(),
                error: "only Claude Code can check commands".into(),
            },
            decided(&parent, 1, CheckOutcome::Failed),
            decided(&parent, 2, CheckOutcome::Failed),
        ];
        if open {
            expected.push(CheckerEffect::Close {
                session: session.clone(),
            });
        }
        assert_eq!(effects, expected);
        assert!(!checkers.pending());
        assert!(checkers.event(failure(&session), 0).is_empty());

        let again = checkers.check(request(&parent, 3, "haiku"), 0, &mut ids);
        assert_ne!(started(&again), session);
        assert_eq!(again.len(), 1);
    }
}

#[test]
fn a_refused_create_model_switch_or_prompt_fails_the_checker() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let start = checkers.check(request(&parent, 1, "haiku"), 0, &mut ids);

    assert_eq!(
        checkers.refused(&start[0], "backend unavailable: down".into()),
        [
            CheckerEffect::Unavailable {
                orchestrator: parent.clone(),
                error: "backend unavailable: down".into(),
            },
            decided(&parent, 1, CheckOutcome::Failed),
        ]
    );
    assert!(checkers.refused(&start[0], "again".into()).is_empty());

    for refused in [0, 1] {
        let mut checkers = Checkers::default();
        let mut ids = Ids::new();
        let session = started(&checkers.check(request(&parent, 1, "haiku"), 0, &mut ids));
        let ready = checkers.event(created(&session, models(&["haiku"])), 0);

        let effects = checkers.refused(&ready[refused], "down".into());

        assert_eq!(
            effects,
            [
                CheckerEffect::Unavailable {
                    orchestrator: parent.clone(),
                    error: "down".into(),
                },
                decided(&parent, 1, CheckOutcome::Failed),
                CheckerEffect::Close { session },
            ]
        );
    }
}

#[test]
fn other_refusals_change_nothing() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);

    for effect in [
        CheckerEffect::Cancel {
            session: session.clone(),
        },
        CheckerEffect::Close {
            session: session.clone(),
        },
    ] {
        assert!(checkers.refused(&effect, "down".into()).is_empty());
    }
    assert!(checkers.pending());
}

#[test]
fn another_model_replaces_the_checker() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let old = ready(&mut checkers, &mut ids, &parent);
    checkers.check(request(&parent, 2, "haiku"), 0, &mut ids);

    for replacing in [
        request(&parent, 3, "opus"),
        request_on(&parent, 3, "work", "haiku"),
    ] {
        let mut checkers_now = Checkers::default();
        let mut ids_now = Ids::new();
        let old_now = ready(&mut checkers_now, &mut ids_now, &parent);
        let effects = checkers_now.check(replacing, 0, &mut ids_now);
        assert_eq!(effects[0], CheckerEffect::Close { session: old_now });
        assert_eq!(effects.len(), 2);
    }

    let effects = checkers.check(request(&parent, 3, "opus"), 0, &mut ids);

    let new = started(&effects);
    assert_eq!(
        effects[0],
        CheckerEffect::Close {
            session: old.clone()
        }
    );
    assert!(checkers.is_checker(&old));
    assert!(
        checkers
            .event(created(&old, models(&["haiku"])), 0)
            .is_empty()
    );
    // The new checker takes over the running check and the queued one, in order.
    let effects = checkers.event(created(&new, models(&["opus"])), 0);
    assert_eq!(effects[1], prompt(&new, 1));
    assert_eq!(
        answer(&mut checkers, &new, NO_WRITES, 0),
        [decided(&parent, 1, passed()), prompt(&new, 2)]
    );
    assert_eq!(
        answer(&mut checkers, &new, NO_WRITES, 0),
        [decided(&parent, 2, passed()), prompt(&new, 3)]
    );
}

#[test]
fn closing_the_orchestrator_closes_its_checker() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);

    let effects = checkers.close(&parent);

    assert_eq!(
        effects,
        [CheckerEffect::Close {
            session: session.clone(),
        }]
    );
    assert!(!checkers.pending());
    assert!(checkers.is_checker(&session));
    assert!(
        checkers
            .event(
                update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
                0
            )
            .is_empty()
    );
    assert!(checkers.close(&parent).is_empty());
    assert!(checkers.tick(CHECK_TIMEOUT).is_empty());
}

#[test]
fn each_orchestrator_has_its_own_checker() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let (first, second) = (orchestrator(), orchestrator());
    let one = ready(&mut checkers, &mut ids, &first);

    let two = started(&checkers.check(request(&second, 1, "haiku"), 0, &mut ids));

    assert_ne!(one, two);
    assert_eq!(
        answer(&mut checkers, &one, NO_WRITES, 0),
        [decided(&first, 1, passed())]
    );
    assert_eq!(
        checkers.close(&second),
        [CheckerEffect::Close { session: two }]
    );
}

#[test]
fn the_texts_name_what_failed() {
    assert_eq!(
        no_backend_error("work"),
        "no backend \"work\" is configured"
    );
    assert_eq!(
        unavailable_notice("x"),
        "command check unavailable: x; commands are asked"
    );
}

#[test]
fn the_folders_are_the_orchestrators_its_repositories_and_its_childrens_worktrees() {
    let repository = |path: &str| Repository {
        id: crate::ids::RepositoryId::try_from("api").unwrap(),
        path: at(path),
        name: "api".into(),
        instruction_files: Vec::new(),
        is_root: false,
    };

    assert_eq!(
        protected_folders(
            &at("/p"),
            &[repository("/p/api"), repository("/p/web")],
            &[&at("/wt/a")],
        ),
        [at("/p"), at("/p/api"), at("/p/web"), at("/wt/a"),]
    );
    assert_eq!(
        workflow_folders(&at("/p")),
        [at("/p/docs/superpowers"), at("/p/.superpowers"),]
    );
}

#[test]
fn a_checker_that_never_starts_is_given_up() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = started(&checkers.check(request(&parent, 1, "haiku"), 0, &mut ids));
    checkers.check(request(&parent, 2, "haiku"), 10, &mut ids);

    assert!(checkers.tick(CHECK_TIMEOUT - 1).is_empty());
    let effects = checkers.tick(CHECK_TIMEOUT);

    assert_eq!(
        effects,
        [
            CheckerEffect::Unavailable {
                orchestrator: parent.clone(),
                error: "the checker did not start in time".into(),
            },
            decided(&parent, 1, CheckOutcome::Failed),
            decided(&parent, 2, CheckOutcome::Failed),
            CheckerEffect::Close {
                session: session.clone(),
            },
        ]
    );
    assert!(!checkers.pending());
    assert!(
        checkers
            .event(created(&session, models(&["haiku"])), 31)
            .is_empty()
    );
}

#[test]
fn a_checker_that_started_is_not_given_up() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    answer(&mut checkers, &session, NO_WRITES, 0);

    assert!(checkers.tick(10 * CHECK_TIMEOUT).is_empty());
    assert_eq!(
        checkers.check(request(&parent, 2, "haiku"), 0, &mut ids),
        [prompt(&session, 2)]
    );
}

/// The reply gathered so far by `parent`'s running check.
fn reply_of(checkers: &Checkers, parent: &SessionId) -> String {
    match &checkers.by_orchestrator[parent].turn {
        Turn::Checking { reply, .. } => reply.clone(),
        other => panic!("no check runs: {other:?}"),
    }
}

#[test]
fn a_reply_takes_no_text_once_it_is_too_long_to_read() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    let text = |text: String| update(&session, AgentUpdate::AgentText(text));

    checkers.event(text("a".repeat(MAX_REPLY_KEPT)), 0);
    checkers.event(text("b".into()), 0);
    assert_eq!(reply_of(&checkers, &parent).len(), MAX_REPLY_KEPT + 1);
    checkers.event(text("c".repeat(10_000)), 0);

    assert_eq!(reply_of(&checkers, &parent).len(), MAX_REPLY_KEPT + 1);
    assert_eq!(
        checkers.event(
            update(&session, AgentUpdate::TurnEnded(StopReason::EndTurn)),
            0
        ),
        [decided(&parent, 1, CheckOutcome::Unreadable)]
    );
}

#[test]
fn a_backend_the_check_cannot_use_is_told_once_until_the_error_changes() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let told = |error: &str| {
        vec![CheckerEffect::Unavailable {
            orchestrator: parent.clone(),
            error: error.into(),
        }]
    };

    assert_eq!(checkers.unusable(&parent, "a".into()), told("a"));
    assert!(checkers.unusable(&parent, "a".into()).is_empty());
    assert_eq!(checkers.unusable(&parent, "b".into()), told("b"));
    // Another orchestrator is told on its own.
    let other = orchestrator();
    assert_eq!(checkers.unusable(&other, "b".into()).len(), 1);
    // A check that goes ahead forgets the error, so the next one is told again.
    checkers.check(request(&parent, 1, "haiku"), 0, &mut ids);
    assert_eq!(checkers.unusable(&parent, "b".into()), told("b"));
    // So does closing the orchestrator.
    checkers.close(&parent);
    assert_eq!(checkers.unusable(&parent, "b".into()), told("b"));
}

#[test]
fn a_withdrawn_queued_check_is_never_prompted() {
    let mut checkers = Checkers::default();
    let mut ids = Ids::new();
    let parent = orchestrator();
    let session = ready(&mut checkers, &mut ids, &parent);
    checkers.check(request(&parent, 2, "haiku"), 0, &mut ids);
    checkers.check(request(&parent, 3, "haiku"), 0, &mut ids);

    checkers.withdraw(&parent, PermissionId(2));
    // The running check is left to finish.
    checkers.withdraw(&parent, PermissionId(1));
    // Of no checker, or of none queued: nothing to withdraw.
    checkers.withdraw(&orchestrator(), PermissionId(3));
    checkers.withdraw(&parent, PermissionId(9));

    assert_eq!(
        answer(&mut checkers, &session, NO_WRITES, 1),
        [decided(&parent, 1, passed()), prompt(&session, 3)]
    );
    assert_eq!(
        answer(&mut checkers, &session, NO_WRITES, 2),
        [decided(&parent, 3, passed())]
    );
    assert!(!checkers.pending());
}

#[test]
fn the_disallowed_backend_text_names_the_backend() {
    assert_eq!(
        disallowed_backend_error("work"),
        "backend \"work\" is not allowed in this project"
    );
}
