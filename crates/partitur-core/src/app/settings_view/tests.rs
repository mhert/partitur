#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::{project_fallback, project_model_blocks, settings_demand};
use crate::app::ids::Ids;
use crate::app::probes::{ModelDemand, Probes, Wanted};
use crate::app::settings::Settings;
use crate::app::settings_dialog::{
    ConfigEffect, Fallback, FallbackFrom, ModelBlock, ModelRow, SettingField, SettingsEditor,
};
use crate::app::test_support::{backend_id, repository};
use crate::backend::{ConfigCategory, ConfigChoice, ConfigOption};
use crate::config_file::Fingerprint;
use crate::file_opener::FileOpener;
use crate::ids::{BackendId, BackendInfo, ConfigId, ConfigValueId, ProjectId};
use crate::link_opener::LinkOpener;
use crate::machine_path::Machine;
use crate::project::{Project, Repository};
use crate::project_settings_file::{
    LayerValues, ProjectSettingsEvent, ProjectSnapshot, ProjectValues,
};
use crate::session::{Fold, Scope};
use crate::settings::{GlobalSettings, Level, ProjectSettings, SettingsLayer};
use crate::testing::at;

/// The time every probe and cache of these tests works at.
const NOW: u64 = 0;

fn api() -> Scope {
    Scope::Repository(repository("api"))
}

fn web() -> Scope {
    Scope::Repository(repository("web"))
}

fn work() -> BackendId {
    backend_id("work")
}

fn private() -> BackendId {
    backend_id("private")
}

fn list(items: &[&str]) -> Vec<String> {
    items.iter().map(|&item| item.to_owned()).collect()
}

/// The open project `shop` with the repositories `api` and `web`.
fn shop() -> Project {
    let root = at("/work/shop");
    Project {
        id: ProjectId::new(),
        repositories: ["api", "web"]
            .into_iter()
            .map(|name| Repository {
                id: repository(name),
                path: root.join(name),
                name: name.into(),
                instruction_files: Vec::new(),
                is_root: false,
            })
            .collect(),
        root,
        name: "shop".into(),
        instruction_files: Vec::new(),
        closed: false,
        fold: Fold::default(),
    }
}

/// Settings on the backends `work` and `private`, in that order and each named as its id, with
/// the global layer setting each `(key, value)`.
fn settings_with(global: &[(&str, &str)]) -> Settings {
    let mut layer = SettingsLayer::default();
    for (key, value) in global {
        layer.set(Level::Global, key, value).unwrap();
    }
    let backends = ["work", "private"]
        .into_iter()
        .map(|id| BackendInfo {
            id: backend_id(id),
            name: id.into(),
            command: format!("agent-{id}"),
        })
        .collect();
    Settings::new(
        GlobalSettings {
            layer,
            ..GlobalSettings::default()
        },
        backends,
        work(),
    )
}

/// The editor with the dialog open and `project`'s page read with `values`.
fn opened(project: &Project, settings: &Settings, values: ProjectValues) -> SettingsEditor {
    let mut editor = SettingsEditor::new();
    let mut ids = Ids::new();
    editor.open(&mut ids);
    let projects = [project.clone()];
    let reads = editor.read_project_pages(&projects, &mut ids);
    let [ConfigEffect::ReadProject { request, .. }] = reads.as_slice() else {
        panic!("not one read: {reads:?}");
    };
    let path = at("/work/shop/.partitur/settings.toml");
    let snapshot = ProjectSnapshot {
        project: project.id.clone(),
        path: path.clone().as_path().to_path_buf(),
        fingerprint: Fingerprint(1),
        values,
        applied: Ok(ProjectSettings::default()),
    };
    editor.project_answered(
        ProjectSettingsEvent::Read {
            request: *request,
            project: project.id.clone(),
            path: path.as_path().to_path_buf(),
            outcome: Ok(snapshot),
        },
        &projects,
        settings,
        &mut ids,
    );
    editor
}

/// Values whose `[project]` section is `project`.
fn at_project(project: LayerValues) -> ProjectValues {
    ProjectValues {
        project,
        ..ProjectValues::default()
    }
}

/// Values whose `[project]` section sets `backends` and `models` where given.
fn rules(backends: Option<&[&str]>, models: Option<&[&str]>) -> ProjectValues {
    at_project(LayerValues {
        backends: backends.map(list),
        models: models.map(list),
        ..LayerValues::default()
    })
}

/// Probes whose probe of each of `backends` is finding its models.
fn probing(backends: &[BackendId]) -> Probes {
    let mut probes = Probes::new();
    let wanted: Vec<Wanted> = backends
        .iter()
        .map(|backend| Wanted {
            demand: ModelDemand {
                backend: backend.clone(),
                project: ProjectId::new(),
                repository: repository("api"),
                model: None,
            },
            machine: Machine::Local,
            folder: Some(at("/work/shop/api")),
        })
        .collect();
    probes.sync(&wanted, &mut Ids::new(), NOW);
    probes
}

/// Makes `probes` remember that `backend` reported the models `choices`, as `(id, name)`.
fn cache(probes: &mut Probes, backend: &BackendId, choices: &[(&str, &str)]) {
    let option = ConfigOption {
        id: ConfigId::new("model"),
        name: "Model".into(),
        category: ConfigCategory::Model,
        current: ConfigValueId::new(choices[0].0),
        choices: choices
            .iter()
            .map(|&(id, name)| ConfigChoice {
                id: ConfigValueId::new(id),
                name: name.into(),
            })
            .collect(),
    };
    probes.remember(&Machine::Local, backend, &[option], NOW);
}

fn row(model: &str, label: &str, checked: bool) -> ModelRow {
    ModelRow {
        model: model.into(),
        label: label.into(),
        checked,
    }
}

/// The backends of the blocks, in order.
fn block_backends(blocks: &[ModelBlock]) -> Vec<BackendId> {
    blocks.iter().map(|block| block.backend.clone()).collect()
}

/// The model blocks of `project`'s page read with `values`, over the `work` and `private`
/// backends and `probes`.
fn blocks_of(values: ProjectValues, probes: &Probes) -> Vec<ModelBlock> {
    let project = shop();
    let settings = settings_with(&[]);
    let editor = opened(&project, &settings, values);
    project_model_blocks(
        &editor,
        &settings,
        std::slice::from_ref(&project),
        probes,
        NOW,
        &project.id,
    )
}

/// The fallback of `field` in `scope`'s section of `shop`'s page read with `values`, over a
/// global layer that sets each of `global`.
fn fallback_of(
    values: ProjectValues,
    global: &[(&str, &str)],
    scope: &Scope,
    field: SettingField,
) -> Fallback {
    let project = shop();
    let settings = settings_with(global);
    let editor = opened(&project, &settings, values);
    project_fallback(&editor, &settings, &project.id, scope, field)
}

/// The `[project]` section setting the link opener to `project-open`.
fn project_link_opener() -> ProjectValues {
    at_project(LayerValues {
        link_opener: Some("project-open".into()),
        ..LayerValues::default()
    })
}

#[test]
fn a_repository_falls_back_to_the_projects_own_section() {
    let global = [("link_opener", "global-open")];
    for scope in [api(), web()] {
        assert_eq!(
            fallback_of(
                project_link_opener(),
                &global,
                &scope,
                SettingField::LinkOpener
            ),
            Fallback {
                value: "project-open".into(),
                from: FallbackFrom::Project
            }
        );
    }
}

#[test]
fn the_project_page_falls_back_to_config_past_its_own_section() {
    assert_eq!(
        fallback_of(
            project_link_opener(),
            &[("link_opener", "global-open")],
            &Scope::Project,
            SettingField::LinkOpener
        ),
        Fallback {
            value: "global-open".into(),
            from: FallbackFrom::Config
        }
    );
}

#[test]
fn each_field_falls_back_to_its_own_key_in_config() {
    let global = [
        ("worktree_path", "/wt/{repo}/{branch}"),
        ("file_opener", "code"),
    ];
    assert_eq!(
        fallback_of(
            project_link_opener(),
            &global,
            &api(),
            SettingField::WorktreePath
        ),
        Fallback {
            value: "/wt/{repo}/{branch}".into(),
            from: FallbackFrom::Config
        }
    );
    assert_eq!(
        fallback_of(
            project_link_opener(),
            &global,
            &api(),
            SettingField::FileOpener
        ),
        Fallback {
            value: "code".into(),
            from: FallbackFrom::Config
        }
    );
}

#[test]
fn an_unset_field_falls_back_to_the_default() {
    assert_eq!(
        fallback_of(
            project_link_opener(),
            &[],
            &api(),
            SettingField::WorktreePath
        ),
        Fallback {
            value: "{repo_path}/../{repo}-wt/{branch}".into(),
            from: FallbackFrom::Default
        }
    );
    assert_eq!(
        fallback_of(
            project_link_opener(),
            &[],
            &Scope::Project,
            SettingField::FileOpener
        ),
        Fallback {
            value: FileOpener::default().to_string(),
            from: FallbackFrom::Default
        }
    );
    assert_eq!(
        fallback_of(
            project_link_opener(),
            &[],
            &Scope::Project,
            SettingField::LinkOpener
        ),
        Fallback {
            value: LinkOpener::default().to_string(),
            from: FallbackFrom::Default
        }
    );
}

#[test]
fn every_configured_backend_has_a_block_while_backends_is_unset() {
    let blocks = blocks_of(rules(None, None), &probing(&[work(), private()]));

    assert_eq!(block_backends(&blocks), vec![work(), private()]);
    assert_eq!(
        blocks[1],
        ModelBlock {
            backend: private(),
            name: "private".into(),
            rows: Vec::new(),
            cached: false,
            configured: true,
            loading: true,
        }
    );
}

#[test]
fn the_blocks_follow_the_allowed_backends_in_their_order() {
    let probes = Probes::new();
    assert_eq!(
        block_backends(&blocks_of(rules(Some(&["private"]), None), &probes)),
        vec![private()]
    );
    assert_eq!(
        block_backends(&blocks_of(
            rules(Some(&["Private", "ghost", "work"]), None),
            &probes
        )),
        vec![private(), work()]
    );
    assert_eq!(blocks_of(rules(Some(&[]), None), &probes), vec![]);
}

#[test]
fn a_cached_backend_offers_its_models_and_is_not_loading() {
    let mut probes = probing(&[work(), private()]);
    cache(
        &mut probes,
        &work(),
        &[("opus-id", "Opus"), ("sonnet-id", "Sonnet")],
    );

    assert_eq!(
        blocks_of(rules(None, Some(&["Work/opus"])), &probes)[0],
        ModelBlock {
            backend: work(),
            name: "work".into(),
            rows: vec![
                row("opus-id", "Opus", true),
                row("sonnet-id", "Sonnet", false)
            ],
            cached: true,
            configured: true,
            loading: false,
        }
    );
}

#[test]
fn an_uncached_entry_stays_a_checked_row() {
    let mut probes = probing(&[private()]);
    cache(&mut probes, &work(), &[("opus-id", "Opus")]);

    let blocks = blocks_of(
        rules(None, Some(&["work/legacy", "private/legacy"])),
        &probes,
    );

    assert_eq!(
        blocks[0].rows,
        vec![row("opus-id", "Opus", false), row("legacy", "legacy", true)]
    );
    assert_eq!(
        blocks[1],
        ModelBlock {
            backend: private(),
            name: "private".into(),
            rows: vec![row("legacy", "legacy", true)],
            cached: false,
            configured: true,
            loading: true,
        }
    );
}

#[test]
fn a_backend_no_probe_looks_at_is_not_loading() {
    let blocks = blocks_of(rules(None, None), &probing(&[work()]));

    assert!(blocks[0].loading);
    assert!(!blocks[1].loading);
    assert!(!blocks[1].cached);
}

#[test]
fn unconfigured_blocks_follow_in_the_order_models_names_them() {
    let blocks = blocks_of(
        rules(
            None,
            Some(&["Ghost/x", "work/a", "phantom/p", "GHOST/y", "a\\b/z"]),
        ),
        &probing(&[backend_id("ghost")]),
    );

    assert_eq!(
        block_backends(&blocks),
        vec![
            work(),
            private(),
            backend_id("ghost"),
            backend_id("phantom")
        ]
    );
    assert_eq!(blocks[2].name, "Ghost");
    assert_eq!(
        blocks[2].rows,
        vec![row("x", "x", true), row("y", "y", true)]
    );
    assert!(!blocks[2].configured);
    assert!(!blocks[2].loading);
    assert!(blocks[0].configured);
}

#[test]
fn without_a_page_every_configured_backend_has_a_block() {
    let project = shop();
    let settings = settings_with(&[]);
    let mut editor = opened(&project, &settings, rules(Some(&["work"]), None));
    editor.close();

    assert_eq!(
        block_backends(&project_model_blocks(
            &editor,
            &settings,
            std::slice::from_ref(&project),
            &Probes::new(),
            NOW,
            &project.id
        )),
        vec![work(), private()]
    );
}

#[test]
fn a_read_page_wants_its_backends_while_its_project_is_open_and_nothing_once_it_is_closed() {
    let mut project = shop();
    let settings = settings_with(&[]);
    let editor = opened(&project, &settings, ProjectValues::default());
    let probes = Probes::new();
    let wants = |backend: BackendId, project: &Project| ModelDemand {
        backend,
        project: project.id.clone(),
        repository: repository("api"),
        model: None,
    };

    let open = settings_demand(&editor, &settings, &[project.clone()], &probes, NOW);
    assert_eq!(
        open,
        vec![wants(work(), &project), wants(private(), &project)]
    );

    project.closed = true;
    let closed = settings_demand(&editor, &settings, &[project], &probes, NOW);
    assert_eq!(closed, Vec::new());
}
