use super::*;
use crate::app::test_support::{effort, model, value};

/// A prompt with `text` and no attachments.
fn prompt(text: &str) -> QueuedPrompt {
    QueuedPrompt {
        text: text.into(),
        attachments: Vec::new(),
    }
}

/// The texts of `prompts`, in order.
fn texts(prompts: &[QueuedPrompt]) -> Vec<&str> {
    prompts.iter().map(|prompt| prompt.text.as_str()).collect()
}

/// The current value of `session`'s option of `category`.
fn current(agents: &Agents, session: &SessionId, category: &ConfigCategory) -> ConfigValueId {
    agents
        .option_of(session, category)
        .map_or_else(|| value("none"), |option| option.current.clone())
}

/// A session that is attached, runs two background tasks, has a waiting prompt, a model and
/// an effort option, a pending model change and an unanswered change of its model from `old`
/// to `new`.
fn linked() -> (Agents, SessionId) {
    let session = SessionId::new();
    let mut agents = Agents::default();
    agents.attached(&session);
    agents.background_reported(&session, 2);
    agents.queue(&session, prompt("waits"));
    agents.options_reported(
        &session,
        vec![model("old", &["old", "new"]), effort("high", &["high"])],
    );
    agents.effort_waits(&session);
    agents.changed(&session, &ConfigId::new("model"), &value("new"));
    (agents, session)
}

#[test]
fn an_unknown_session_reads_as_empty() {
    let agents = Agents::default();
    let session = SessionId::new();
    assert!(!agents.is_attached(&session));
    assert!(!agents.has_queued(&session));
    assert!(!agents.effort_pending(&session));
    assert!(agents.options(&session).is_empty());
    assert!(agents.option_of(&session, &ConfigCategory::Model).is_none());
    assert_eq!(agents.background(&session), 0);
    assert_eq!(BackgroundTasks::background(&agents, &session), 0);
    assert!(!agents.holds(&session));
}

#[test]
fn attached_marks_the_session_attached_only() {
    let mut agents = Agents::default();
    let (session, other) = (SessionId::new(), SessionId::new());
    agents.attached(&session);
    assert!(agents.is_attached(&session));
    assert!(!agents.is_attached(&other));
    assert!(agents.holds(&session));
}

#[test]
fn closed_resets_attached_background_and_queued_and_keeps_the_rest() {
    let (mut agents, session) = linked();
    agents.closed(&session);
    assert!(!agents.is_attached(&session));
    assert_eq!(agents.background(&session), 0);
    assert!(!agents.has_queued(&session));
    assert_eq!(agents.options(&session).len(), 2);
    assert!(agents.effort_pending(&session));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        Some(ConfigCategory::Model),
        "the unanswered change is still kept"
    );
}

#[test]
fn failed_resets_queued_and_background_and_keeps_the_rest() {
    let (mut agents, session) = linked();
    agents.failed(&session);
    assert!(!agents.has_queued(&session));
    assert_eq!(agents.background(&session), 0);
    assert!(agents.is_attached(&session));
    assert_eq!(agents.options(&session).len(), 2);
    assert!(agents.effort_pending(&session));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        Some(ConfigCategory::Model),
        "the unanswered change is still kept"
    );
}

#[test]
fn backend_switched_resets_as_closed_and_drops_the_options() {
    let (mut agents, session) = linked();
    agents.backend_switched(&session);
    assert!(!agents.is_attached(&session));
    assert_eq!(agents.background(&session), 0);
    assert!(!agents.has_queued(&session));
    assert!(agents.options(&session).is_empty());
    assert!(agents.effort_pending(&session));
}

#[test]
fn a_change_of_an_existing_entry_makes_none_for_an_unknown_session() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.closed(&session);
    agents.failed(&session);
    agents.backend_switched(&session);
    assert!(agents.take_queued(&session).is_empty());
    assert!(!agents.effort_settled(&session));
    agents.background_reported(&session, 0);
    agents.changed(&session, &ConfigId::new("model"), &value("new"));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        None
    );
    assert!(!agents.holds(&session));
}

#[test]
fn the_resets_leave_another_session_alone() {
    let (mut agents, session) = linked();
    let other = SessionId::new();
    agents.attached(&other);
    agents.queue(&other, prompt("other"));
    agents.background_reported(&other, 1);
    agents.closed(&session);
    agents.failed(&session);
    agents.backend_switched(&session);
    assert!(agents.is_attached(&other));
    assert!(agents.has_queued(&other));
    assert_eq!(agents.background(&other), 1);
}

#[test]
fn take_queued_gives_the_prompts_oldest_first_and_empties() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.queue(&session, prompt("first"));
    agents.queue(&session, prompt("second"));
    assert!(agents.has_queued(&session));
    assert_eq!(texts(&agents.take_queued(&session)), ["first", "second"]);
    assert!(!agents.has_queued(&session));
    assert!(agents.take_queued(&session).is_empty());
}

#[test]
fn options_reported_replaces_the_options() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.options_reported(&session, vec![model("a", &["a"])]);
    agents.options_reported(&session, vec![effort("low", &["low"])]);
    assert_eq!(agents.options(&session).len(), 1);
    assert!(agents.option_of(&session, &ConfigCategory::Model).is_none());
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Effort),
        value("low")
    );
}

#[test]
fn options_reported_drops_every_kept_value() {
    let (mut agents, session) = linked();
    agents.changed(&session, &ConfigId::new("effort"), &value("low"));
    agents.options_reported(
        &session,
        vec![
            model("new", &["old", "new"]),
            effort("low", &["low", "high"]),
        ],
    );
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        None
    );
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("effort"), &value("low")),
        None
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("new")
    );
}

#[test]
fn changed_records_the_value_as_current() {
    let (agents, session) = linked();
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("new")
    );
}

#[test]
fn two_changes_of_one_option_keep_the_first_reported_value() {
    let (mut agents, session) = linked();
    agents.changed(&session, &ConfigId::new("model"), &value("third"));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("third")),
        Some(ConfigCategory::Model)
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("old")
    );
}

#[test]
fn changed_of_an_unknown_option_changes_nothing() {
    let (mut agents, session) = linked();
    agents.changed(&session, &ConfigId::new("mode"), &value("plan"));
    assert_eq!(agents.options(&session).len(), 2);
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("mode"), &value("plan")),
        None
    );
}

#[test]
fn change_on_its_way_keeps_the_reported_value() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.options_reported(&session, vec![model("new", &["old", "new"])]);
    agents.change_on_its_way(&session, ConfigId::new("model"), value("old"));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        Some(ConfigCategory::Model)
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("old")
    );
}

#[test]
fn rejected_of_the_current_value_restores_it_and_ends_the_change() {
    let (mut agents, session) = linked();
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        Some(ConfigCategory::Model)
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("old")
    );
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("old")),
        None,
        "the change ended, so a second rejection of the restored value finds no kept value"
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("old")
    );
    agents.changed(&session, &ConfigId::new("model"), &value("new"));
    agents.options_reported(&session, vec![model("new", &["old", "new"])]);
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        None,
        "a report drops the kept value"
    );
}

#[test]
fn rejected_ends_only_that_change() {
    let (mut agents, session) = linked();
    agents.changed(&session, &ConfigId::new("effort"), &value("low"));
    agents.rejected(&session, &ConfigId::new("model"), &value("new"));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("effort"), &value("low")),
        Some(ConfigCategory::Effort)
    );
}

#[test]
fn rejected_of_an_earlier_value_changes_nothing() {
    let (mut agents, session) = linked();
    agents.changed(&session, &ConfigId::new("model"), &value("third"));
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        None
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("third")
    );
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("third")),
        Some(ConfigCategory::Model),
        "the kept value is still there"
    );
}

#[test]
fn rejected_of_an_unknown_option_or_session_changes_nothing() {
    let (mut agents, session) = linked();
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("mode"), &value("new")),
        None
    );
    assert_eq!(
        agents.rejected(&SessionId::new(), &ConfigId::new("model"), &value("new")),
        None
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("new")
    );
}

#[test]
fn rejected_without_a_kept_value_changes_nothing() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.options_reported(&session, vec![model("new", &["old", "new"])]);
    assert_eq!(
        agents.rejected(&session, &ConfigId::new("model"), &value("new")),
        None
    );
    assert_eq!(
        current(&agents, &session, &ConfigCategory::Model),
        value("new")
    );
}

#[test]
fn effort_settled_is_true_once() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.effort_waits(&session);
    assert!(agents.effort_pending(&session));
    assert!(agents.effort_settled(&session));
    assert!(!agents.effort_pending(&session));
    assert!(!agents.effort_settled(&session));
}

#[test]
fn background_follows_the_reports() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.background_reported(&session, 3);
    assert_eq!(agents.background(&session), 3);
    assert_eq!(BackgroundTasks::background(&agents, &session), 3);
    agents.background_reported(&session, 0);
    assert_eq!(agents.background(&session), 0);
}

#[test]
fn option_of_finds_the_option_of_its_category() {
    let (agents, session) = linked();
    assert_eq!(
        agents
            .option_of(&session, &ConfigCategory::Effort)
            .map(|option| option.id.clone()),
        Some(ConfigId::new("effort"))
    );
}

#[test]
fn forget_leaves_nothing_of_the_session_and_all_of_another() {
    let (mut agents, session) = linked();
    let other = SessionId::new();
    agents.attached(&other);
    agents.queue(&other, prompt("other"));
    agents.options_reported(&other, vec![model("old", &["old"])]);
    agents.forget(&session);
    assert!(!agents.holds(&session));
    assert!(!agents.is_attached(&session));
    assert!(!agents.has_queued(&session));
    assert!(agents.options(&session).is_empty());
    assert!(!agents.effort_pending(&session));
    assert_eq!(agents.background(&session), 0);
    assert!(agents.holds(&other));
    assert!(agents.is_attached(&other));
    assert!(agents.has_queued(&other));
    assert_eq!(agents.options(&other).len(), 1);
}

#[test]
fn nothing_queued_and_no_options_look_at_every_session() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    assert!(agents.nothing_queued());
    assert!(agents.no_options());
    agents.queue(&session, prompt("waits"));
    agents.options_reported(&session, vec![model("old", &["old"])]);
    assert!(!agents.nothing_queued());
    assert!(!agents.no_options());
    assert_eq!(agents.sessions().collect::<Vec<_>>(), [&session]);
}

#[test]
fn an_attached_agent_without_a_model_change_waiting_takes_prompts() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.attached(&session);

    assert!(agents.takes_prompts(&session));
}

#[test]
fn an_agent_not_attached_takes_no_prompts() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.queue(&session, prompt("waits"));

    assert!(!agents.takes_prompts(&session));
}

#[test]
fn an_attached_agent_takes_no_prompts_while_a_model_change_waits() {
    let mut agents = Agents::default();
    let session = SessionId::new();
    agents.attached(&session);
    agents.effort_waits(&session);

    assert!(!agents.takes_prompts(&session));
}
