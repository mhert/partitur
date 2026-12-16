#![allow(clippy::unwrap_used, clippy::panic)]

use std::cell::Cell;

use super::*;
use crate::app::test_support::{effort, model, option, value};

/// The options of an agent running model `opus` (offering `opus` and `sonnet`) at effort
/// `high` (offering `low` and `high`).
fn options() -> Vec<ConfigOption> {
    vec![
        model("opus", &["opus", "sonnet"]),
        effort("high", &["low", "high"]),
    ]
}

#[test]
fn the_current_value_is_the_one_of_the_options_category() {
    let options = options();

    assert_eq!(
        current_value(&options, &ConfigCategory::Model),
        Some(value("opus"))
    );
    assert_eq!(
        current_value(&options, &ConfigCategory::Effort),
        Some(value("high"))
    );
}

#[test]
fn the_current_value_is_the_one_of_the_first_option_of_its_category() {
    let options = vec![
        effort("high", &["high"]),
        option("second", ConfigCategory::Effort, "low", &["low"]),
    ];

    assert_eq!(
        current_value(&options, &ConfigCategory::Effort),
        Some(value("high"))
    );
}

#[test]
fn no_option_of_the_category_has_no_current_value() {
    let options = vec![model("opus", &["opus"])];

    assert_eq!(current_value(&options, &ConfigCategory::Effort), None);
}

#[test]
fn nothing_recorded_is_reapplied_as_nothing() {
    assert_eq!(
        reapply(&options(), &ConfigCategory::Model, None),
        Reapply::Record(None)
    );
}

#[test]
fn a_recorded_value_of_a_category_the_agent_does_not_offer_is_kept_unsent() {
    let options = vec![model("opus", &["opus"])];

    assert_eq!(
        reapply(&options, &ConfigCategory::Effort, Some(value("max"))),
        Reapply::Record(Some(value("max")))
    );
}

#[test]
fn a_recorded_value_the_option_does_not_list_is_replaced_by_its_current_one_unsent() {
    assert_eq!(
        reapply(&options(), &ConfigCategory::Model, Some(value("haiku"))),
        Reapply::Record(Some(value("opus")))
    );
}

#[test]
fn a_listed_value_other_than_the_current_one_is_sent() {
    let reapplied = reapply(&options(), &ConfigCategory::Model, Some(value("sonnet")));

    assert_eq!(reapplied, Reapply::Send(value("sonnet")));
    assert!(reapplied.sends());
}

#[test]
fn the_current_value_is_kept_unsent() {
    let reapplied = reapply(&options(), &ConfigCategory::Model, Some(value("opus")));

    assert_eq!(reapplied, Reapply::Record(Some(value("opus"))));
    assert!(!reapplied.sends());
}

#[test]
fn a_value_is_reapplied_against_the_option_of_its_own_category() {
    // `low` is listed by the effort option only: as a model it is not offered.
    assert_eq!(
        reapply(&options(), &ConfigCategory::Model, Some(value("low"))),
        Reapply::Record(Some(value("opus")))
    );
    assert_eq!(
        reapply(&options(), &ConfigCategory::Effort, Some(value("low"))),
        Reapply::Send(value("low"))
    );
}

#[test]
fn a_model_sent_leaves_the_recorded_effort_waiting() {
    let reapplying = reapplying(&options(), Some(value("sonnet")), Some(value("low")), false);

    assert_eq!(
        reapplying,
        Reapplying {
            model: Reapply::Send(value("sonnet")),
            effort: EffortStep::Waits(Some(value("low"))),
        }
    );
}

#[test]
fn a_model_change_on_its_way_leaves_the_recorded_effort_waiting() {
    let reapplying = reapplying(&options(), Some(value("opus")), Some(value("low")), true);

    assert_eq!(
        reapplying,
        Reapplying {
            model: Reapply::Record(Some(value("opus"))),
            effort: EffortStep::Waits(Some(value("low"))),
        }
    );
}

#[test]
fn without_a_model_change_the_recorded_effort_is_settled_and_reapplied() {
    let reapplying = reapplying(&options(), Some(value("opus")), Some(value("low")), false);

    assert_eq!(
        reapplying,
        Reapplying {
            model: Reapply::Record(Some(value("opus"))),
            effort: EffortStep::Settled(Reapply::Send(value("low"))),
        }
    );
}

#[test]
fn the_model_and_the_effort_are_each_reapplied_from_their_own_recorded_value() {
    // A recorded model no option lists, and an effort the effort option lists as current.
    let reapplying = reapplying(&options(), Some(value("haiku")), Some(value("high")), false);

    assert_eq!(
        reapplying,
        Reapplying {
            model: Reapply::Record(Some(value("opus"))),
            effort: EffortStep::Settled(Reapply::Record(Some(value("high")))),
        }
    );
}

#[test]
fn without_a_wait_the_effort_settles_on_the_current_one_and_reads_no_record() {
    let read = Cell::new(false);

    let settled = settled_effort(false, Some(value("high")), &options(), || {
        read.set(true);
        Ok(Some(value("low")))
    })
    .unwrap();

    assert_eq!(settled, Reapply::Record(Some(value("high"))));
    assert!(!read.get());
}

#[test]
fn a_model_without_an_effort_settles_on_none_and_reads_no_record() {
    let read = Cell::new(false);

    let settled = settled_effort(true, None, &options(), || {
        read.set(true);
        Ok(Some(value("low")))
    })
    .unwrap();

    assert_eq!(settled, Reapply::Record(None));
    assert!(!read.get());
}

#[test]
fn after_a_wait_a_recorded_effort_the_model_offers_is_reapplied() {
    let settled = settled_effort(true, Some(value("high")), &options(), || {
        Ok(Some(value("low")))
    })
    .unwrap();

    assert_eq!(settled, Reapply::Send(value("low")));
}

#[test]
fn after_a_wait_a_recorded_effort_the_model_does_not_offer_becomes_the_current_one() {
    let settled = settled_effort(true, Some(value("high")), &options(), || {
        Ok(Some(value("max")))
    })
    .unwrap();

    assert_eq!(settled, Reapply::Record(Some(value("high"))));
}

#[test]
fn after_a_wait_without_a_recorded_effort_the_current_one_is_recorded() {
    let settled = settled_effort(true, Some(value("low")), &options(), || Ok(None)).unwrap();

    assert_eq!(settled, Reapply::Record(Some(value("low"))));
}

#[test]
fn after_a_wait_the_recorded_effort_is_reapplied_against_the_effort_option() {
    // `sonnet` is listed by the model option only.
    let settled = settled_effort(true, Some(value("high")), &options(), || {
        Ok(Some(value("sonnet")))
    })
    .unwrap();

    assert_eq!(settled, Reapply::Record(Some(value("high"))));
}

#[test]
fn the_error_of_reading_the_recorded_effort_is_returned() {
    let settled = settled_effort(true, Some(value("high")), &options(), || {
        Err(AppError::NoCurrentSession)
    });

    assert!(matches!(settled, Err(AppError::NoCurrentSession)));
}

#[test]
fn only_a_refused_model_settles_the_effort() {
    assert!(refusal_settles_effort(&ConfigCategory::Model));
    assert!(!refusal_settles_effort(&ConfigCategory::Effort));
    assert!(!refusal_settles_effort(&ConfigCategory::Mode));
}

#[test]
fn after_a_wait_a_recorded_effort_kept_unsent_wins_over_the_current_one() {
    // The options list `high` as current; `current` names another effort.
    let settled = settled_effort(true, Some(value("low")), &options(), || {
        Ok(Some(value("high")))
    })
    .unwrap();

    assert_eq!(settled, Reapply::Record(Some(value("high"))));
}
