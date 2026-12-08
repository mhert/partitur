#![allow(clippy::unwrap_used)]

use super::*;

#[test]
fn settings_round_trip_through_json() {
    let settings = ChildSettings {
        backend: BackendId::try_from("claude").unwrap(),
        model: None,
        effort: Some(ConfigValueId::new("high")),
        review: ReviewMode::AtEnd,
    };
    let json = serde_json::to_string(&settings).unwrap();
    assert_eq!(
        serde_json::from_str::<ChildSettings>(&json).unwrap(),
        settings
    );
}

#[test]
fn an_unchanged_outcome_is_stored_in_snake_case() {
    let json = serde_json::to_string(&ConfigOutcome::Unchanged).unwrap();

    assert_eq!(json, "\"unchanged\"");
    assert_eq!(
        serde_json::from_str::<ConfigOutcome>(&json).unwrap(),
        ConfigOutcome::Unchanged
    );
}
