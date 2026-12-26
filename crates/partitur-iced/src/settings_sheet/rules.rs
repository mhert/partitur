//! The backends and models blocks of the Project page: which backends proposals may suggest
//! and which models they may pick.
//!
//! `Backends proposals may suggest` has a checkbox per backend, the checked ones first with
//! ↑ and ↓ to reorder them; a checked backend `config.toml` lacks warns. `Models` has a block
//! per backend the project allows with a checkbox per model, and a field to add a model by
//! name; a backend with no models reported yet says so. A backend `models` names that
//! `config.toml` lacks follows with its entries, which can only be unchecked. A problem the
//! file has at either setting shows in red under its block. Every control is disabled while
//! the core does not let the setting be edited.

use iced::widget::Widget as _;
use iced::widget::{Id, button, checkbox, column, container, row, text, text_input};
use iced::{Alignment, Element};
use partitur_core::{App, BackendId, ModelBlock, ProjectId, ProjectKey, Scope, Shift};

use super::project::{ProjectMessage, msg, problem_at};
use super::{SettingsUi, settle};
use crate::app::{Message, State};
use crate::branch_controls::{CHECKBOX_SIZE, CHECKBOX_SPACING, PICKER_PADDING, field};
use crate::sheet::GAP;
use crate::{style, theme};

/// The warning of a checked backend `config.toml` does not have.
const UNCONFIGURED_BACKEND: &str = "not in config.toml — uncheck it";

/// The warning of a models block of a backend `config.toml` does not have.
const UNCONFIGURED_MODELS: &str = "not in config.toml — uncheck its models";

/// Applies a rules `message`; what was typed into another field is committed first.
pub(super) fn update(state: &mut State, message: ProjectMessage) {
    settle(state);
    match message {
        ProjectMessage::ToggleBackend(project, entry) => {
            state.app.toggle_project_backend(&project, &entry);
        }
        ProjectMessage::MoveBackend(project, entry, shift) => {
            state.app.move_project_backend(&project, &entry, shift);
        }
        ProjectMessage::ToggleModel(project, backend, model) => {
            state.app.toggle_project_model(&project, &backend, &model);
        }
        ProjectMessage::ModelInput(project, backend, text) => {
            state
                .settings_ui
                .model_inputs
                .insert((project, backend), text);
        }
        ProjectMessage::AddModel(project, backend) => {
            let input = state
                .settings_ui
                .model_inputs
                .remove(&(project.clone(), backend.clone()))
                .unwrap_or_default();
            state.app.add_project_model(&project, &backend, &input);
        }
        _ => {}
    }
}

/// The id of the checkbox of the backend row `entry`.
fn entry_id(entry: &str) -> Id {
    Id::from(format!("backend-check-{entry}"))
}

/// The id of the button that moves the checked backend `entry` towards `shift`.
fn shift_id(entry: &str, shift: Shift) -> Id {
    let way = match shift {
        Shift::Up => "up",
        Shift::Down => "down",
    };
    Id::from(format!("backend-{way}-{entry}"))
}

/// The id of the checkbox of `model` of `backend`.
fn model_id(backend: &BackendId, model: &str) -> Id {
    Id::from(format!("model-{backend}-{model}"))
}

/// The id of the field that adds a model of `backend`.
fn add_id(backend: &BackendId) -> Id {
    Id::from(format!("add-model-{backend}"))
}

/// The id of the button that adds the typed model of `backend`.
fn add_button_id(backend: &BackendId) -> Id {
    Id::from(format!("add-model-button-{backend}"))
}

/// A heading of a block.
fn heading<'a>(label: &'static str) -> Element<'a, Message> {
    text(label)
        .size(theme::SMALL)
        .font(theme::UI_SEMIBOLD)
        .boxed()
}

/// A line of red text.
fn problem<'a>(message: String) -> Element<'a, Message> {
    text(message)
        .size(theme::SMALL)
        .style(style::ink(|tokens| tokens.failed.fg))
        .boxed()
}

/// A checkbox that is `checked`, labelled `label`, found by `id`; it sends `toggle` unless
/// that is `None`.
fn tick<'a>(label: String, checked: bool, id: Id, toggle: Option<Message>) -> Element<'a, Message> {
    let tick = checkbox(checked)
        .label(label)
        .on_toggle_maybe(toggle.map(|message| move |_| message.clone()))
        .size(CHECKBOX_SIZE)
        .spacing(CHECKBOX_SPACING)
        .text_size(theme::SMALL);
    container(tick).id(id).boxed()
}

/// The two blocks: the backends and, below, the models.
pub(super) fn view<'a>(app: &App, project: &ProjectId, ui: &'a SettingsUi) -> Element<'a, Message> {
    column![backends(app, project), models(app, project, ui)]
        .spacing(GAP)
        .boxed()
}

/// The block of backends proposals may suggest.
fn backends<'a>(app: &App, project: &ProjectId) -> Element<'a, Message> {
    let editable = app.project_editable(project, &Scope::Project, ProjectKey::Backends);
    let mut block = column![heading("Backends proposals may suggest")].spacing(6);
    for backend in app.project_backend_rows(project) {
        let toggle = editable.then(|| {
            msg(ProjectMessage::ToggleBackend(
                project.clone(),
                backend.entry.clone(),
            ))
        });
        let mut line = row![tick(
            backend.name.clone(),
            backend.checked,
            entry_id(&backend.entry),
            toggle
        )]
        .spacing(8)
        .align_y(Alignment::Center);
        if backend.checked {
            for (label, shift) in [("↑", Shift::Up), ("↓", Shift::Down)] {
                let press = editable.then(|| {
                    msg(ProjectMessage::MoveBackend(
                        project.clone(),
                        backend.entry.clone(),
                        shift,
                    ))
                });
                line = line.push(
                    container(
                        button(text(label).size(theme::SMALL))
                            .padding([0, 6])
                            .style(style::outlined_button)
                            .on_press_maybe(press),
                    )
                    .id(shift_id(&backend.entry, shift))
                    .boxed(),
                );
            }
        }
        if !backend.configured {
            line = line.push(problem(UNCONFIGURED_BACKEND.to_owned()));
        }
        block = block.push(line.boxed());
    }
    if let Some(message) = problem_at(app, project, &Scope::Project, ProjectKey::Backends) {
        block = block.push(problem(message));
    }
    block.boxed()
}

/// The block of models: a sub-block per backend, the ones `config.toml` lacks last.
fn models<'a>(app: &App, project: &ProjectId, ui: &'a SettingsUi) -> Element<'a, Message> {
    let editable = app.project_editable(project, &Scope::Project, ProjectKey::Models);
    let mut block = column![heading("Models")].spacing(10);
    for each in app.project_model_blocks(project) {
        block = block.push(model_block(project, &each, editable, ui));
    }
    if let Some(message) = problem_at(app, project, &Scope::Project, ProjectKey::Models) {
        block = block.push(problem(message));
    }
    block.boxed()
}

/// The sub-block of `each`: its name, a checkbox per model, a note when there are none to
/// pick from yet (`loading…` while its models are being found, else that none were reported)
/// and, for a configured backend, the field that adds a model.
fn model_block<'a>(
    project: &ProjectId,
    each: &ModelBlock,
    editable: bool,
    ui: &'a SettingsUi,
) -> Element<'a, Message> {
    let mut block = column![
        text(each.name.clone())
            .size(theme::SMALL)
            .style(style::muted)
    ]
    .spacing(6);
    if !each.configured {
        block = block.push(problem(UNCONFIGURED_MODELS.to_owned()));
    }
    for model in &each.rows {
        let toggle = editable.then(|| {
            msg(ProjectMessage::ToggleModel(
                project.clone(),
                each.backend.clone(),
                model.model.clone(),
            ))
        });
        block = block.push(tick(
            model.label.clone(),
            model.checked,
            model_id(&each.backend, &model.model),
            toggle,
        ));
    }
    if !each.configured {
        return block.boxed();
    }
    if each.loading {
        block = block.push(
            text("loading…")
                .size(theme::SMALL)
                .style(style::muted)
                .boxed(),
        );
    } else if !each.cached {
        block = block.push(
            text("No models reported yet")
                .size(theme::SMALL)
                .style(style::muted)
                .boxed(),
        );
    }
    block
        .push(add_model(project, &each.backend, editable, ui))
        .boxed()
}

/// The field that adds a model of `backend` on Enter, with its `Add` button.
fn add_model<'a>(
    project: &ProjectId,
    backend: &BackendId,
    editable: bool,
    ui: &'a SettingsUi,
) -> Element<'a, Message> {
    let typed = ui
        .model_inputs
        .get(&(project.clone(), backend.clone()))
        .map_or("", String::as_str);
    let add = || msg(ProjectMessage::AddModel(project.clone(), backend.clone()));
    let (typing, owner) = (project.clone(), backend.clone());
    let input = text_input("Add model", typed)
        .id(add_id(backend))
        .size(theme::SMALL)
        .font(theme::MONO)
        .padding(PICKER_PADDING)
        .style(field)
        .on_input_maybe(editable.then_some(move |text| {
            msg(ProjectMessage::ModelInput(
                typing.clone(),
                owner.clone(),
                text,
            ))
        }))
        .on_submit_maybe(editable.then(add));
    let button = container(
        button(text("Add").size(theme::SMALL))
            .padding([6, 10])
            .style(style::outlined_button)
            .on_press_maybe(editable.then(add)),
    )
    .id(add_button_id(backend));
    row![input, button]
        .spacing(8)
        .align_y(Alignment::Center)
        .boxed()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::Call;
    use partitur_core::{
        AppliedConfig, BackendEvent, ConfigSnapshot, ProjectEdit, ProjectProblem, ProjectProblemAt,
        ProjectSnapshot, ProjectValues, SessionFailure, SettingsLayer,
    };

    use super::*;
    use crate::app::update as app_update;
    use crate::settings_sheet::SettingsMessage;
    use crate::settings_sheet::project::tests::{OnProject, on_project_over, repository, snapshot};
    use crate::settings_sheet::tests::valid;
    use crate::test_support::{backend, backend_id};

    /// `config.toml` with the backends `home` (the default) and `work`.
    fn config() -> ConfigSnapshot {
        let applied = AppliedConfig {
            hosts: Vec::new(),
            global: SettingsLayer::default(),
            backends: vec![backend("home", "home-acp"), backend("work", "work-acp")],
            default: backend_id("home"),
            update_check: true,
        };
        ConfigSnapshot {
            applied: Ok(applied),
            ..valid(1)
        }
    }

    /// The page of a project whose file sets `backends` and `models`.
    fn holding(backends: Option<&[&str]>, models: Option<&[&str]>) -> OnProject {
        let mut values = ProjectValues::default();
        let owned = |list: &[&str]| list.iter().map(|each| (*each).to_owned()).collect();
        values.project.backends = backends.map(owned);
        values.project.models = models.map(owned);
        on_project_over(config(), &[], |project| Ok(snapshot(project, values)))
    }

    /// The page of a project whose file does not apply because of `problem`.
    fn failing(at: ProjectProblemAt, message: &str) -> OnProject {
        let problem = ProjectProblem {
            at,
            message: message.into(),
            reason: "settings.toml is corrupt".into(),
        };
        on_project_over(config(), &[], |project| {
            Ok(ProjectSnapshot {
                applied: Err(problem),
                ..snapshot(project, ProjectValues::default())
            })
        })
    }

    /// The messages a click on `id` sends on the project's page.
    fn click(on: &OnProject, id: Id) -> Vec<Message> {
        let mut ui = on.page_alone(Scope::Project);
        ui.click(id).unwrap();
        ui.into_messages().collect()
    }

    /// Sends `messages` to the state.
    fn apply(on: &mut OnProject, messages: Vec<Message>) {
        for message in messages {
            let _task = app_update(&mut on.open.plain.state, message);
        }
    }

    fn rules(backends: Option<&[&str]>, models: Option<&[&str]>) -> ProjectEdit {
        let owned = |list: &[&str]| list.iter().map(|each| (*each).to_owned()).collect();
        ProjectEdit::Rules {
            backends: backends.map(owned),
            models: models.map(owned),
        }
    }

    #[test]
    fn checking_a_backend_writes_rules() {
        let mut on = holding(None, None);
        let messages = click(&on, entry_id("work"));
        assert_eq!(
            messages,
            [msg(ProjectMessage::ToggleBackend(
                on.project.clone(),
                "work".into()
            ))]
        );
        apply(&mut on, messages);
        assert_eq!(on.writes(), [rules(Some(&["work"]), None)]);
    }

    #[test]
    fn checked_backends_have_up_and_down() {
        let mut on = holding(Some(&["work", "home"]), None);
        let messages = click(&on, shift_id("work", Shift::Down));
        assert_eq!(
            messages,
            [msg(ProjectMessage::MoveBackend(
                on.project.clone(),
                "work".into(),
                Shift::Down
            ))]
        );
        apply(&mut on, messages);
        assert_eq!(on.writes(), [rules(Some(&["home", "work"]), None)]);

        // An unchecked backend has neither button.
        let on = holding(Some(&["work"]), None);
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find(shift_id("work", Shift::Up)).is_ok());
        assert!(ui.find(shift_id("home", Shift::Up)).is_err());
        assert!(ui.find(shift_id("home", Shift::Down)).is_err());
    }

    #[test]
    fn an_unconfigured_backend_warns() {
        let on = holding(Some(&["gone", "work"]), Some(&["gone/x"]));
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find(UNCONFIGURED_BACKEND).is_ok());
        assert!(ui.find(UNCONFIGURED_MODELS).is_ok());
        // Its entries can be unchecked, but no model added.
        assert!(
            ui.find(model_id(&crate::test_support::backend_id("gone"), "x"))
                .is_ok()
        );
        assert!(
            ui.find(add_id(&crate::test_support::backend_id("gone")))
                .is_err()
        );
        assert!(
            ui.find(add_id(&crate::test_support::backend_id("work")))
                .is_ok()
        );

        let on = holding(Some(&["work"]), None);
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find(UNCONFIGURED_BACKEND).is_err());
        assert!(ui.find(UNCONFIGURED_MODELS).is_err());
    }

    #[test]
    fn a_models_block_per_allowed_backend() {
        let on = holding(Some(&["work"]), Some(&["work/sonnet"]));
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find(add_id(&backend_id("work"))).is_ok());
        assert!(ui.find(add_id(&backend_id("home"))).is_err());
        assert!(ui.find(model_id(&backend_id("work"), "sonnet")).is_ok());

        // With no `backends` every configured backend is allowed.
        let on = holding(None, None);
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find(add_id(&backend_id("work"))).is_ok());
        assert!(ui.find(add_id(&backend_id("home"))).is_ok());
    }

    #[test]
    fn a_model_row_unchecks_its_entry() {
        let mut on = holding(Some(&["work"]), Some(&["work/sonnet"]));
        let messages = click(&on, model_id(&backend_id("work"), "sonnet"));
        assert_eq!(
            messages,
            [msg(ProjectMessage::ToggleModel(
                on.project.clone(),
                backend_id("work"),
                "sonnet".into()
            ))]
        );
        apply(&mut on, messages);
        assert_eq!(on.writes(), [rules(Some(&["work"]), None)]);
    }

    #[test]
    fn typing_a_model_writes_nothing_until_added() {
        let mut on = holding(Some(&["work"]), None);
        let (project, work) = (on.project.clone(), backend_id("work"));
        for text in ["n", "ne", "new"] {
            on.project_message(ProjectMessage::ModelInput(
                project.clone(),
                work.clone(),
                text.into(),
            ));
        }
        assert_eq!(on.writes(), []);
        let mut ui = on.page_alone(Scope::Project);
        let field = ui.find(add_id(&work)).unwrap();
        assert!(
            matches!(field, iced_test::selector::Target::TextInput { content, .. } if content == "new")
        );
        drop(ui);

        on.project_message(ProjectMessage::AddModel(project.clone(), work.clone()));
        assert_eq!(on.writes(), [rules(Some(&["work"]), Some(&["work/new"]))]);
        assert!(on.open.plain.state.settings_ui.model_inputs.is_empty());

        // Enter in the field and the `Add` button both add.
        let mut ui = on.page_alone(Scope::Project);
        ui.click(add_id(&work)).unwrap();
        let _ = ui.typewrite("x");
        let _ = ui.tap_key(iced::keyboard::key::Named::Enter);
        let messages: Vec<_> = ui.into_messages().collect();
        let add = msg(ProjectMessage::AddModel(project.clone(), work.clone()));
        assert_eq!(messages.last(), Some(&add));
        assert_eq!(click(&on, add_button_id(&work)), [add]);
    }

    #[test]
    fn adding_a_blank_model_writes_nothing() {
        let mut on = holding(Some(&["work"]), None);
        let (project, work) = (on.project.clone(), backend_id("work"));
        on.project_message(ProjectMessage::ModelInput(
            project.clone(),
            work.clone(),
            "  ".into(),
        ));
        on.project_message(ProjectMessage::AddModel(project, work));
        assert_eq!(on.writes(), []);
    }

    #[test]
    fn opening_the_dialog_drops_what_was_typed() {
        let mut on = holding(None, None);
        let (project, work) = (on.project.clone(), backend_id("work"));
        on.project_message(ProjectMessage::ModelInput(project, work, "half".into()));
        on.send(SettingsMessage::Close);
        on.send(SettingsMessage::Open);
        assert!(on.open.plain.state.settings_ui.model_inputs.is_empty());
    }

    #[test]
    fn a_probed_backend_says_loading() {
        let mut values = ProjectValues::default();
        values.project.backends = Some(vec!["work".to_owned()]);
        let on = on_project_over(config(), &["api"], |project| Ok(snapshot(project, values)));
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find("loading…").is_ok());
        assert!(ui.find("No models reported yet").is_err());
        assert!(ui.find(add_id(&backend_id("work"))).is_ok());
    }

    #[test]
    fn nothing_cached_says_so_and_offers_add_model() {
        let mut values = ProjectValues::default();
        values.project.backends = Some(vec!["work".to_owned()]);
        let mut on = on_project_over(config(), &["api"], |project| Ok(snapshot(project, values)));
        let work = backend_id("work");
        let (request, session) = on
            .open
            .plain
            .backend
            .calls()
            .into_iter()
            .rev()
            .find_map(|call| match call {
                Call::NewSession {
                    request,
                    session,
                    backend,
                    ..
                } if backend == work => Some((request, session)),
                _ => None,
            })
            .unwrap();
        let failed = BackendEvent::RequestFailed {
            request,
            session,
            error: SessionFailure::RequestFailed("no agent".into()),
        };
        let _task = app_update(&mut on.open.plain.state, Message::Backend(failed));
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find("No models reported yet").is_ok());
        assert!(ui.find("loading…").is_err());
        assert!(ui.find(add_id(&work)).is_ok());
        assert!(ui.find("Add").is_ok());
    }

    #[test]
    fn a_rules_problem_shows_under_its_block() {
        let on = failing(
            ProjectProblemAt::Setting {
                scope: Scope::Project,
                key: ProjectKey::Models,
            },
            "models names a model work lacks",
        );
        let mut ui = on.page_alone(Scope::Project);
        assert!(ui.find("models names a model work lacks").is_ok());
        let on = failing(
            ProjectProblemAt::Setting {
                scope: Scope::Project,
                key: ProjectKey::Backends,
            },
            "backends names a backend config.toml lacks",
        );
        let mut ui = on.page_alone(Scope::Project);
        assert!(
            ui.find("backends names a backend config.toml lacks")
                .is_ok()
        );
        assert!(ui.find("models names a model work lacks").is_err());
    }

    #[test]
    fn the_rules_blocks_are_disabled_under_a_parse_problem_elsewhere() {
        let on = failing(
            ProjectProblemAt::Setting {
                scope: repository("api"),
                key: ProjectKey::LinkOpener,
            },
            "link_opener is empty",
        );
        let mut ui = on.page_alone(Scope::Project);
        ui.click(entry_id("work")).unwrap();
        ui.click(add_id(&backend_id("work"))).unwrap();
        let _ = ui.typewrite("x");
        let _ = ui.tap_key(iced::keyboard::key::Named::Enter);
        ui.click(add_button_id(&backend_id("work"))).unwrap();
        assert_eq!(ui.into_messages().count(), 0);
    }
}
