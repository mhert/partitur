#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::backend::ProposedChild;
use crate::ids::{BackendId, BackendInfo, ConfigValueId};
use crate::settings::{Level, SettingsLayer};

fn checked_out() -> BranchChoice {
    BranchChoice {
        mode: BranchMode::CheckedOut,
        branch: String::new(),
        base: Some("main".into()),
        fetch: true,
        existing: None,
    }
}

#[test]
fn an_old_proposal_reads_without_suggestions() {
    let child: ProposedChild =
        serde_json::from_str(r#"{"repository":"api","prompt":"p","title":"t"}"#).unwrap();

    assert_eq!(child.suggested, Suggested::default());
    let json = serde_json::to_string(&child).unwrap();
    for key in [
        "backend",
        "model",
        "effort",
        "review",
        "folder",
        "branch",
        "branch_name",
    ] {
        assert!(!json.contains(&format!("\"{key}\"")), "{key} in {json}");
    }
}

#[test]
fn suggestions_survive_a_round_trip_beside_the_child() {
    let mut child: ProposedChild =
        serde_json::from_str(r#"{"repository":"api","prompt":"p","title":"t"}"#).unwrap();
    child.suggested.model = Some("opus".into());
    child.suggested.folder = Some(Folder::Worktree);

    let json = serde_json::to_string(&child).unwrap();

    assert!(json.contains(r#""model":"opus""#), "{json}");
    assert!(json.contains(r#""folder":"worktree""#), "{json}");
    assert_eq!(serde_json::from_str::<ProposedChild>(&json).unwrap(), child);
}

#[test]
fn suggested_branch_applies_folder_kind_and_name() {
    let new_in_worktree = suggested_branch(
        checked_out(),
        &Suggested {
            folder: Some(Folder::Worktree),
            branch: Some(BranchKind::New),
            branch_name: Some("fix-x".into()),
            ..Suggested::default()
        },
    );
    assert_eq!(new_in_worktree.mode, BranchMode::Worktree);
    assert_eq!(new_in_worktree.branch, "fix-x");
    assert_eq!(new_in_worktree.base.as_deref(), Some("main"));
    assert!(new_in_worktree.fetch);

    let existing = suggested_branch(
        checked_out(),
        &Suggested {
            branch: Some(BranchKind::Existing),
            branch_name: Some("dev".into()),
            ..Suggested::default()
        },
    );
    assert_eq!(existing.mode, BranchMode::ExistingBranch);
    assert_eq!(existing.existing.as_deref(), Some("dev"));
    assert_eq!(existing.branch, "");

    let as_is_in_worktree = suggested_branch(
        checked_out(),
        &Suggested {
            folder: Some(Folder::Worktree),
            branch: Some(BranchKind::AsIs),
            ..Suggested::default()
        },
    );
    assert_eq!(as_is_in_worktree, checked_out());

    let only_folder = suggested_branch(
        checked_out(),
        &Suggested {
            folder: Some(Folder::Worktree),
            ..Suggested::default()
        },
    );
    assert_eq!(only_folder.mode, BranchMode::Worktree);
}

#[test]
fn suggested_branch_treats_a_lone_name_as_a_new_branch() {
    let named = |folder| Suggested {
        folder,
        branch_name: Some("fix-x".into()),
        ..Suggested::default()
    };

    let in_place = suggested_branch(checked_out(), &named(None));
    assert_eq!(in_place.mode, BranchMode::NewBranch);
    assert_eq!(in_place.branch, "fix-x");
    assert_eq!(in_place.existing, None);

    let in_worktree = suggested_branch(checked_out(), &named(Some(Folder::Worktree)));
    assert_eq!(in_worktree.mode, BranchMode::Worktree);
    assert_eq!(in_worktree.branch, "fix-x");

    let from_a_worktree = suggested_branch(
        BranchChoice {
            mode: BranchMode::Worktree,
            ..checked_out()
        },
        &named(None),
    );
    assert_eq!(from_a_worktree.mode, BranchMode::Worktree);
    assert_eq!(from_a_worktree.branch, "fix-x");

    let from_an_existing_branch = suggested_branch(
        BranchChoice {
            mode: BranchMode::ExistingBranch,
            ..checked_out()
        },
        &named(None),
    );
    assert_eq!(from_an_existing_branch.mode, BranchMode::NewBranch);
    assert_eq!(from_an_existing_branch.branch, "fix-x");
}

#[test]
fn suggested_branch_without_suggestions_changes_nothing() {
    assert_eq!(
        suggested_branch(checked_out(), &Suggested::default()),
        checked_out()
    );
}

#[test]
fn find_choice_matches_id_or_name_ignoring_case() {
    let choices =
        [("claude-opus-5-5", "Opus"), ("sonnet", "Sonnet")].map(|(id, name)| ConfigChoice {
            id: ConfigValueId::new(id),
            name: name.into(),
        });

    assert_eq!(find_choice(&choices, "OPUS"), choices.first());
    assert_eq!(find_choice(&choices, "Sonnet"), choices.get(1));
    assert_eq!(find_choice(&choices, "CLAUDE-opus-5-5"), choices.first());
    assert_eq!(find_choice(&choices, "haiku"), None);
}

fn info(id: &str) -> BackendInfo {
    BackendInfo {
        id: BackendId::try_from(id).unwrap(),
        name: id.to_owned(),
        command: "agent".to_owned(),
    }
}

fn backend(id: &str) -> BackendId {
    BackendId::try_from(id).unwrap()
}

fn layer(backends: Option<&[&str]>, models: Option<&[&str]>) -> SettingsLayer {
    let list = |items: &[&str]| items.iter().map(|i| (*i).to_owned()).collect::<Vec<_>>();
    let mut layer = SettingsLayer::default();
    if let Some(items) = backends {
        layer
            .set_list(Level::Project, "backends", &list(items))
            .unwrap();
    }
    if let Some(items) = models {
        layer
            .set_list(Level::Project, "models", &list(items))
            .unwrap();
    }
    layer
}

fn configured() -> Vec<BackendInfo> {
    vec![info("claude-work"), info("copilot-private")]
}

fn ids(infos: &[&BackendInfo]) -> Vec<String> {
    infos.iter().map(|i| i.id.to_string()).collect()
}

#[test]
fn rules_without_settings_allow_everything() {
    let configured = configured();
    let rules = ProposalRules::new(&SettingsLayer::default(), &configured).unwrap();

    for info in &configured {
        assert!(rules.allows_backend(&info.id));
        assert_eq!(rules.allowed_models(&info.id), None);
    }
    assert_eq!(
        ids(&rules.allowed_backends(&configured)),
        ["claude-work", "copilot-private"]
    );
}

#[test]
fn rules_follow_the_settings() {
    let configured = configured();
    let settings = layer(
        Some(&["copilot-private", "claude-work"]),
        Some(&["claude-work/opus", "claude-work/sonnet"]),
    );
    let rules = ProposalRules::new(&settings, &configured).unwrap();

    assert_eq!(
        ids(&rules.allowed_backends(&configured)),
        ["copilot-private", "claude-work"]
    );
    assert!(!rules.allows_backend(&backend("other")));
    assert!(rules.allows_backend(&backend("claude-work")));
    assert_eq!(
        rules.allowed_models(&backend("claude-work")),
        Some(&["opus".to_owned(), "sonnet".to_owned()][..])
    );
    assert_eq!(rules.allowed_models(&backend("copilot-private")), None);
}

#[test]
fn rules_match_backends_by_name_ignoring_case() {
    let mut configured = configured();
    configured[0].name = "Claude Work".to_owned();
    let rules = ProposalRules::new(&layer(Some(&["claude work"]), None), &configured).unwrap();

    assert!(rules.allows_backend(&backend("claude-work")));
    assert!(!rules.allows_backend(&backend("copilot-private")));
}

#[test]
fn rules_list_a_backend_named_twice_once() {
    let mut configured = configured();
    configured[0].name = "Claude Work".to_owned();
    let settings = layer(
        Some(&["claude-work", "copilot-private", "CLAUDE WORK"]),
        None,
    );
    let rules = ProposalRules::new(&settings, &configured).unwrap();

    let ids: Vec<&BackendId> = rules
        .allowed_backends(&configured)
        .iter()
        .map(|info| &info.id)
        .collect();
    assert_eq!(ids, [&backend("claude-work"), &backend("copilot-private")]);
    assert_eq!(
        rules.note(&configured),
        "Backends you may suggest: Claude Work, copilot-private."
    );
}

#[test]
fn rules_refuse_unconfigured_or_unlisted_backends() {
    let configured = configured();
    assert_eq!(
        ProposalRules::new(&layer(Some(&["nope"]), None), &configured),
        Err(RulesError::UnknownBackend("nope".to_owned()))
    );
    assert_eq!(
        ProposalRules::new(&layer(None, Some(&["nope/x"])), &configured),
        Err(RulesError::UnknownModelBackend {
            entry: "nope/x".to_owned(),
            backend: "nope".to_owned()
        })
    );
    assert_eq!(
        ProposalRules::new(
            &layer(Some(&["claude-work"]), Some(&["copilot-private/x"])),
            &configured
        ),
        Err(RulesError::DisallowedModelBackend {
            entry: "copilot-private/x".to_owned(),
            backend: "copilot-private".to_owned()
        })
    );
}

#[test]
fn rules_errors_keep_their_sentences_and_name_their_key() {
    let unknown = RulesError::UnknownBackend("nope".into());
    assert_eq!(
        unknown.to_string(),
        "backends names nope, which is not a configured backend"
    );
    assert_eq!(unknown.key(), ProjectKey::Backends);
    let missing = RulesError::UnknownModelBackend {
        entry: "nope/x".into(),
        backend: "nope".into(),
    };
    assert_eq!(
        missing.to_string(),
        "models entry \"nope/x\" names nope, which is not a configured backend"
    );
    assert_eq!(missing.key(), ProjectKey::Models);
    let disallowed = RulesError::DisallowedModelBackend {
        entry: "b/x".into(),
        backend: "b".into(),
    };
    assert_eq!(
        disallowed.to_string(),
        "models entry \"b/x\" names b, which backends does not allow"
    );
    assert_eq!(disallowed.key(), ProjectKey::Models);
}

#[test]
fn the_note_names_what_may_be_suggested() {
    let settings = layer(
        Some(&["copilot-private", "claude-work"]),
        Some(&["claude-work/opus", "claude-work/sonnet"]),
    );
    let configured = configured();
    let rules = ProposalRules::new(&settings, &configured).unwrap();
    assert_eq!(
        rules.note(&configured),
        "Backends you may suggest: copilot-private, claude-work. \
         Models you may suggest on claude-work: opus, sonnet."
    );

    let rules = ProposalRules::new(&SettingsLayer::default(), &configured).unwrap();
    assert_eq!(
        rules.note(&configured),
        "Backends you may suggest: claude-work, copilot-private."
    );
}

// The reported-options cache.

fn reported(
    category: crate::backend::ConfigCategory,
    current: &str,
    choices: &[&str],
) -> crate::backend::ConfigOption {
    crate::backend::ConfigOption {
        id: crate::ids::ConfigId::new("option"),
        name: "option".into(),
        category,
        current: ConfigValueId::new(current),
        choices: choices.iter().map(|id| listed(id)).collect(),
    }
}

fn listed(id: &str) -> ConfigChoice {
    ConfigChoice {
        id: ConfigValueId::new(id),
        name: id.into(),
    }
}

fn listing(ids: &[&str]) -> Vec<ConfigChoice> {
    ids.iter().map(|id| listed(id)).collect()
}

#[test]
fn the_cache_keeps_models_and_each_models_efforts() {
    use crate::backend::ConfigCategory::{Effort, Model};
    let backend = BackendId::trusted("claude");
    let mut cache = ModelCache::default();

    cache.record(
        &Machine::Local,
        &backend,
        &[
            reported(Model, "opus", &["opus", "sonnet"]),
            reported(Effort, "high", &["low", "high"]),
        ],
        100,
    );

    assert_eq!(
        cache.models(&Machine::Local, &backend, 100),
        Some(listing(&["opus", "sonnet"]).as_slice())
    );
    assert_eq!(
        cache.efforts(&Machine::Local, &backend, &ConfigValueId::new("opus"), 100),
        Some(listing(&["low", "high"]).as_slice())
    );
    assert_eq!(
        cache.efforts(
            &Machine::Local,
            &backend,
            &ConfigValueId::new("sonnet"),
            100
        ),
        None
    );

    cache.record(
        &Machine::Local,
        &backend,
        &[
            reported(Model, "sonnet", &["opus", "sonnet"]),
            reported(Effort, "medium", &["medium"]),
        ],
        200,
    );

    assert_eq!(
        cache.efforts(&Machine::Local, &backend, &ConfigValueId::new("opus"), 200),
        Some(listing(&["low", "high"]).as_slice())
    );
    assert_eq!(
        cache.efforts(
            &Machine::Local,
            &backend,
            &ConfigValueId::new("sonnet"),
            200
        ),
        Some(listing(&["medium"]).as_slice())
    );
    assert_eq!(
        cache.models(&Machine::Local, &BackendId::trusted("other"), 200),
        None,
        "another backend has its own entries"
    );
}

#[test]
fn the_cache_forgets_after_a_day() {
    use crate::backend::ConfigCategory::{Effort, Model};
    let backend = BackendId::trusted("claude");
    let opus = ConfigValueId::new("opus");
    let mut cache = ModelCache::default();
    cache.record(
        &Machine::Local,
        &backend,
        &[
            reported(Model, "opus", &["opus"]),
            reported(Effort, "high", &["high"]),
        ],
        100,
    );

    assert_eq!(CACHE_TTL, 86_400);
    assert!(
        cache
            .models(&Machine::Local, &backend, 100 + CACHE_TTL)
            .is_some()
    );
    assert!(
        cache
            .efforts(&Machine::Local, &backend, &opus, 100 + CACHE_TTL)
            .is_some()
    );
    assert!(
        cache
            .models(&Machine::Local, &backend, 100 + CACHE_TTL + 1)
            .is_none()
    );
    assert!(
        cache
            .efforts(&Machine::Local, &backend, &opus, 100 + CACHE_TTL + 1)
            .is_none()
    );
}

#[test]
fn a_report_without_a_model_option_changes_nothing() {
    use crate::backend::ConfigCategory::{Effort, Mode};
    let backend = BackendId::trusted("claude");
    let mut cache = ModelCache::default();

    cache.record(
        &Machine::Local,
        &backend,
        &[
            reported(Mode, "plan", &["plan"]),
            reported(Effort, "high", &["high"]),
        ],
        100,
    );

    assert_eq!(cache.models(&Machine::Local, &backend, 100), None);
    assert_eq!(
        cache.efforts(&Machine::Local, &backend, &ConfigValueId::new("plan"), 100),
        None
    );
}

#[test]
fn a_model_without_efforts_has_an_empty_list() {
    use crate::backend::ConfigCategory::Model;
    let backend = BackendId::trusted("claude");
    let mut cache = ModelCache::default();

    cache.record(
        &Machine::Local,
        &backend,
        &[reported(Model, "haiku", &["haiku"])],
        100,
    );

    assert_eq!(
        cache.efforts(&Machine::Local, &backend, &ConfigValueId::new("haiku"), 100),
        Some(&[][..])
    );
}

#[test]
fn suggested_branch_ignores_a_name_for_an_as_is_checkout() {
    let kept = suggested_branch(
        checked_out(),
        &Suggested {
            branch: Some(BranchKind::AsIs),
            branch_name: Some("fix-x".into()),
            ..Suggested::default()
        },
    );

    assert_eq!(kept, checked_out());
}
