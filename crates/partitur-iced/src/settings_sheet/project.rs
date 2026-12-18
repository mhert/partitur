//! The project and repository pages of the settings dialog: one section of a project's
//! `settings.toml` each, the Project page for its `[project]` section and a repository page
//! for that repository's.
//!
//! A page shows the three text settings of General, under the same labels; their help does
//! not say that an empty field uses the system's handler, since here it falls back. An empty field
//! falls back, and shows greyed what to and where from: `… — from config.toml`, `… — from
//! the project` or `… — default`. The fields debounce like those of General; a draft that is
//! invalid or was refused shows its reason with `not saved`, and the file's problem at a
//! setting shows in red under it. Below them `notify` is a switch between the inherited
//! events and chosen ones, with the grid of the Notifications section, disabled while the
//! events are inherited. The Project page ends with the backends and models blocks, see
//! [`super::rules`].
//!
//! The banners say that `settings.toml` changed outside Partitur, that it cannot be read or
//! that it does not apply as a whole, each with *Reload*, and why the last change of the
//! notify switch or grid was not saved.

use iced::widget::Widget as _;
use iced::widget::{Id, column, container, scrollable, text, text_input};
use iced::{Element, Length, Padding, Task};
use partitur_core::{
    App, BackendId, Fallback, FallbackFrom, NotifyEvent, ProjectId, ProjectKey, ProjectPage,
    ProjectProblemAt, Scope, SettingField, SettingsDialog, Shift,
};

use super::notifications::grid;
use super::rules;
use super::{
    Editing, SettingsMessage, SettingsUi, banner, begin_edit, described, finish_commit, not_saved,
    settle, text_control,
};
use crate::app::{Message, State};
use crate::branch_controls::switch;
use crate::sheet::GAP;
use crate::theme::Tokens;
use crate::{style, theme};

/// The text settings a page shows, in their order.
const FIELDS: [SettingField; 4] = [
    SettingField::WorktreePath,
    SettingField::LinkOpener,
    SettingField::FileOpener,
    SettingField::CommandCheckModel,
];

/// An interaction with a project or repository page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectMessage {
    /// The user typed into the text field of the setting in the section; the draft is now
    /// the text.
    Edit(ProjectId, Scope, SettingField, String),
    /// The typing in the field has rested, or the user pressed Enter in it: the draft is
    /// committed, unless it was edited again since the generation this message carries.
    Commit(ProjectId, Scope, SettingField, u64),
    /// The user picked the inherited events of the section, or chosen ones for `false`.
    Inherit(ProjectId, Scope, bool),
    /// The user flipped the checkbox of an event the section chose.
    Notify(ProjectId, Scope, NotifyEvent),
    /// The user asked to read the project's file again.
    Reload(ProjectId),
    /// The user checked or unchecked the backend row `entry` of the project's backends.
    ToggleBackend(ProjectId, String),
    /// The user moved the checked backend `entry` one place.
    MoveBackend(ProjectId, String, Shift),
    /// The user checked or unchecked a model of a backend.
    ToggleModel(ProjectId, BackendId, String),
    /// The user typed into the field that adds a model of a backend; the text stays on the
    /// screen until it is added.
    ModelInput(ProjectId, BackendId, String),
    /// The user pressed Enter in that field or its `Add` button: the typed model is checked.
    AddModel(ProjectId, BackendId),
}

/// `message` as the dialog's message.
pub(super) fn msg(message: ProjectMessage) -> Message {
    Message::Settings(SettingsMessage::Project(message))
}

/// Applies `message`; what was typed into another field is committed first.
pub(super) fn update(state: &mut State, message: ProjectMessage) -> Task<Message> {
    match message {
        ProjectMessage::Edit(project, scope, field, value) => {
            let editing = Editing::ProjectField(project.clone(), scope.clone(), field);
            let commit = (project.clone(), scope.clone());
            return begin_edit(
                state,
                &editing,
                |app| app.edit_project_setting(&project, scope, field, value),
                |generation| {
                    let (project, scope) = commit;
                    SettingsMessage::Project(ProjectMessage::Commit(
                        project, scope, field, generation,
                    ))
                },
            );
        }
        ProjectMessage::Commit(project, scope, field, generation) => {
            let fallback = Editing::ProjectField(project, scope, field);
            finish_commit(state, generation, Some(fallback));
        }
        ProjectMessage::Inherit(project, scope, inherited) => {
            settle(state);
            state
                .app
                .set_project_notify_inherited(&project, &scope, inherited);
        }
        ProjectMessage::Notify(project, scope, event) => {
            settle(state);
            state.app.toggle_project_notify(&project, &scope, event);
        }
        ProjectMessage::Reload(project) => {
            settle(state);
            state.app.reload_project_settings(&project);
        }
        rules => rules::update(state, rules),
    }
    Task::none()
}

/// Whether the page of `scope`'s section of `project` holds an invalid draft or its file's
/// problem; the Project page also stands for the file as a whole: a problem there, a file
/// that cannot be read and a change that was not saved.
pub(super) fn flagged(
    app: &App,
    dialog: &SettingsDialog,
    project: &ProjectId,
    scope: &Scope,
) -> bool {
    let Some(page) = dialog.project(project) else {
        return false;
    };
    let drafts = FIELDS.into_iter().any(|field| {
        page.draft(scope, field)
            .is_some_and(|draft| draft.error.is_some())
    });
    let problem = app.project_problem(project).map(|problem| problem.at);
    let here = matches!(&problem, Some(ProjectProblemAt::Setting { scope: at, .. }) if at == scope);
    let whole = *scope == Scope::Project
        && (problem == Some(ProjectProblemAt::File)
            || page.file_error().is_some()
            || page.failure().is_some());
    drafts || here || whole
}

/// The banners of `project`'s pages: its file changed outside Partitur, cannot be read or
/// does not apply as a whole, each with *Reload*, and the last change that was not saved.
pub(super) fn banners<'a>(
    app: &App,
    dialog: &SettingsDialog,
    project: &ProjectId,
    tokens: &Tokens,
) -> Vec<Element<'a, Message>> {
    let mut banners = Vec::new();
    let Some(page) = dialog.project(project) else {
        return banners;
    };
    let reload = || Some(msg(ProjectMessage::Reload(project.clone())));
    if page.conflict() {
        banners.push(banner(
            "settings.toml changed outside Partitur".to_owned(),
            reload(),
            tokens,
        ));
    }
    if let Some(error) = page.file_error() {
        banners.push(banner(error.to_string(), reload(), tokens));
    }
    if let Some(problem) = app
        .project_problem(project)
        .filter(|problem| problem.at == ProjectProblemAt::File)
    {
        banners.push(banner(problem.message, reload(), tokens));
    }
    if let Some(failure) = page.failure() {
        banners.push(banner(failure.to_owned(), None, tokens));
    }
    banners
}

/// The page of `scope`'s section of `project`: the text settings, then the notify switch and
/// grid.
pub(super) fn view<'a>(
    app: &'a App,
    dialog: &'a SettingsDialog,
    project: ProjectId,
    scope: Scope,
    ui: &'a SettingsUi,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let page = dialog.project(&project);
    let mut body = iced::widget::Column::<Element<'_, Message>>::new().spacing(GAP);
    for field in FIELDS
        .into_iter()
        .filter(|field| scope == Scope::Project || ProjectKey::of(*field).at_repository())
    {
        body = body.push(text_field(
            app,
            page,
            (&project, &scope),
            field,
            ui.generation,
            tokens,
        ));
    }
    let rules = (scope == Scope::Project).then(|| rules::view(app, &project, ui));
    body = body.push(notify(app, project, scope));
    if let Some(rules) = rules {
        body = body.push(rules);
    }
    scrollable(container(body).padding(Padding::ZERO.right(12)))
        .smooth_scroll(false)
        .width(Length::Fill)
        .height(Length::Fill)
        .boxed()
}

/// The greyed text of a field that falls back to `fallback`.
fn placeholder(fallback: &Fallback) -> String {
    let from = match fallback.from {
        FallbackFrom::Config => "from config.toml",
        FallbackFrom::Project => "from the project",
        FallbackFrom::Default => "default",
    };
    format!("{} — {from}", fallback.value)
}

/// The id of the text field of `field` on a project or repository page.
fn field_id(field: SettingField) -> Id {
    Id::from(format!("project-{}", field.key()))
}

/// The text field of `field` in the section `at` names, a project and a scope: the draft or
/// what the section sets, else empty with its fallback greyed; below it the draft's error and
/// the file's problem at the setting.
fn text_field<'a>(
    app: &App,
    page: Option<&'a ProjectPage>,
    at: (&ProjectId, &Scope),
    field: SettingField,
    generation: u64,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let (project, scope) = at;
    let draft = page.and_then(|page| page.draft(scope, field));
    let filed = page
        .and_then(ProjectPage::values)
        .and_then(|values| values.layer(scope))
        .and_then(|layer| match field {
            SettingField::WorktreePath => layer.worktree_path.as_deref(),
            SettingField::LinkOpener => layer.link_opener.as_deref(),
            SettingField::FileOpener => layer.file_opener.as_deref(),
            SettingField::CommandCheckModel => layer.command_check_model.as_deref(),
        });
    let value = draft.map_or_else(|| filed.unwrap_or_default(), |draft| draft.value.as_str());
    let key = ProjectKey::of(field);
    let mut errors: Vec<String> = draft
        .and_then(|draft| draft.error.as_deref())
        .map(not_saved)
        .into_iter()
        .collect();
    errors.extend(problem_at(app, project, scope, key));
    let editable = app.project_editable(project, scope, key);
    let edit = (project.clone(), scope.clone());
    let input = text_input(
        placeholder(&app.project_fallback(project, scope, field)),
        value,
    )
    .id(field_id(field))
    .on_input_maybe(editable.then_some(move |value| {
        let (project, scope) = edit.clone();
        msg(ProjectMessage::Edit(project, scope, field, value))
    }))
    .on_submit_maybe(editable.then(|| {
        msg(ProjectMessage::Commit(
            project.clone(),
            scope.clone(),
            field,
            generation,
        ))
    }));
    text_control(described(field, true), input, errors, tokens)
}

/// The message of the file's problem when it lies at `key` of `scope`'s section.
pub(super) fn problem_at(
    app: &App,
    project: &ProjectId,
    scope: &Scope,
    key: ProjectKey,
) -> Option<String> {
    app.project_problem(project)
        .filter(|problem| {
            problem.at
                == ProjectProblemAt::Setting {
                    scope: scope.clone(),
                    key,
                }
        })
        .map(|problem| problem.message)
}

/// The notify block of `scope`'s section: the switch between the inherited events and chosen
/// ones, the file's problem at `notify`, and the grid, disabled while the events are
/// inherited.
fn notify<'a>(app: &App, project: ProjectId, scope: Scope) -> Element<'a, Message> {
    let choice = app.project_notify(&project, &scope);
    let editable = app.project_editable(&project, &scope, ProjectKey::Notify);
    let problem = problem_at(app, &project, &scope, ProjectKey::Notify);
    let pick = (project.clone(), scope.clone());
    let switch = switch(
        &[
            (true, "Use the inherited events", false),
            (false, "Choose events", false),
        ],
        choice.inherited,
        |inherited| {
            Id::new(if inherited {
                "project-notify-inherited"
            } else {
                "project-notify-chosen"
            })
        },
        editable.then_some(move |inherited| {
            let (project, scope) = pick.clone();
            msg(ProjectMessage::Inherit(project, scope, inherited))
        }),
    );
    let on_toggle = (editable && !choice.inherited).then_some(move |event| {
        msg(ProjectMessage::Notify(
            project.clone(),
            scope.clone(),
            event,
        ))
    });
    let mut block = column![
        text("Notify me when")
            .size(theme::SMALL)
            .font(theme::UI_SEMIBOLD),
        switch,
    ]
    .spacing(8);
    if let Some(problem) = problem {
        block = block.push(
            text(problem)
                .size(theme::SMALL)
                .style(style::ink(|tokens| tokens.failed.fg))
                .boxed(),
        );
    }
    block.push(grid(&choice.events, on_toggle)).boxed()
}

#[cfg(test)]
pub(super) mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use crate::test_support::{simulator, sized_simulator};
    use partitur_core::testing::{ProjectSettingsCall, ScriptedProjectSettingsFile};
    use partitur_core::{
        ConfigFileError, ConfigSnapshot, Fingerprint, LayerValues, ProjectEdit, ProjectProblem,
        ProjectSettings, ProjectSettingsEvent, ProjectSnapshot, ProjectValues, RepositoryId,
    };

    use super::*;
    use crate::app::{update as app_update, view as app_view};
    use crate::settings_sheet::notifications::box_id;
    use crate::settings_sheet::notifications::tests::drawn_checked_in;
    use crate::settings_sheet::tests::{Opened, opened_on, valid};
    use crate::settings_sheet::{Page, Section, flagged};
    use crate::test_support::plain_in;

    /// The path the project's file is read from.
    const PATH: &str = "/work/.partitur/settings.toml";

    /// The dialog opened over a project with repositories, its file read, on its Project page.
    pub(in crate::settings_sheet) struct OnProject {
        pub(in crate::settings_sheet) open: Opened,
        pub(in crate::settings_sheet) files: ScriptedProjectSettingsFile,
        pub(in crate::settings_sheet) project: ProjectId,
    }

    /// A read of the project's file that holds `values` and applies.
    pub(in crate::settings_sheet) fn snapshot(
        project: &ProjectId,
        values: ProjectValues,
    ) -> ProjectSnapshot {
        ProjectSnapshot {
            project: project.clone(),
            path: PATH.into(),
            fingerprint: Fingerprint(5),
            values,
            applied: Ok(ProjectSettings::default()),
        }
    }

    /// [`OnProject`] over a project with `repositories`, whose file reads as `outcome` makes it.
    pub(in crate::settings_sheet) fn on_project(
        repositories: &[&str],
        outcome: impl FnOnce(&ProjectId) -> Result<ProjectSnapshot, ConfigFileError>,
    ) -> OnProject {
        on_project_over(valid(1), repositories, outcome)
    }

    /// [`on_project`] with `config.toml` read as `config`.
    pub(in crate::settings_sheet) fn on_project_over(
        config: ConfigSnapshot,
        repositories: &[&str],
        outcome: impl FnOnce(&ProjectId) -> Result<ProjectSnapshot, ConfigFileError>,
    ) -> OnProject {
        let mut plain = plain_in(repositories);
        let files = ScriptedProjectSettingsFile::new();
        plain
            .state
            .app
            .set_project_settings_file(Box::new(files.clone()));
        let project = plain
            .state
            .app
            .tree()
            .project_of(&plain.session)
            .unwrap()
            .clone();
        let open = opened_on(plain, Ok(config));
        let mut on = OnProject {
            open,
            files,
            project: project.clone(),
        };
        on.answer_read(outcome(&project));
        on.open
            .send(SettingsMessage::Page(Page::Project(project.clone())));
        on
    }

    /// [`on_project`] over a file that holds `values`.
    pub(in crate::settings_sheet) fn holding_in(
        repositories: &[&str],
        values: ProjectValues,
    ) -> OnProject {
        on_project(repositories, |project| Ok(snapshot(project, values)))
    }

    /// The section of the repository `name`.
    pub(in crate::settings_sheet) fn repository(name: &str) -> Scope {
        Scope::Repository(RepositoryId::try_from(name).unwrap())
    }

    impl OnProject {
        pub(in crate::settings_sheet) fn send(&mut self, message: SettingsMessage) {
            self.open.send(message);
        }

        pub(in crate::settings_sheet) fn project_message(&mut self, message: ProjectMessage) {
            self.send(SettingsMessage::Project(message));
        }

        /// Answers the latest read of the project's file with `outcome`.
        pub(in crate::settings_sheet) fn answer_read(
            &mut self,
            outcome: Result<ProjectSnapshot, ConfigFileError>,
        ) {
            let request = self
                .files
                .calls()
                .into_iter()
                .rev()
                .find_map(|call| match call {
                    ProjectSettingsCall::Read(request, read) if read == self.project => {
                        Some(request)
                    }
                    _ => None,
                })
                .unwrap();
            let _task = app_update(
                &mut self.open.plain.state,
                Message::ProjectSettings(Box::new(ProjectSettingsEvent::Read {
                    request,
                    project: self.project.clone(),
                    path: PATH.into(),
                    outcome,
                })),
            );
        }

        /// The edits written to the project's file.
        pub(in crate::settings_sheet) fn writes(&self) -> Vec<ProjectEdit> {
            self.files
                .calls()
                .into_iter()
                .filter_map(|call| match call {
                    ProjectSettingsCall::Write(_, _, edit, _) => Some(edit),
                    ProjectSettingsCall::Read(..) => None,
                })
                .collect()
        }

        fn edit(&mut self, scope: Scope, field: SettingField, value: &str) {
            let project = self.project.clone();
            self.project_message(ProjectMessage::Edit(project, scope, field, value.into()));
        }

        fn generation(&self) -> u64 {
            self.open.plain.state.settings_ui.generation
        }

        pub(in crate::settings_sheet) fn app(&self) -> &App {
            &self.open.plain.state.app
        }

        /// The page of `scope` drawn alone, in a window tall enough for all of it.
        pub(in crate::settings_sheet) fn page_alone(
            &self,
            scope: Scope,
        ) -> iced_test::Simulator<'_, Message> {
            let state = &self.open.plain.state;
            sized_simulator(
                iced::Size::new(1024.0, 1400.0),
                view(
                    &state.app,
                    state.app.settings().unwrap(),
                    self.project.clone(),
                    scope,
                    &state.settings_ui,
                    theme::tokens_for(state.mode),
                ),
            )
        }
    }

    fn worktree_text(value: &str) -> ProjectEdit {
        ProjectEdit::Text {
            scope: Scope::Project,
            field: SettingField::WorktreePath,
            value: Some(value.into()),
        }
    }

    #[test]
    fn a_project_field_debounces_and_commits_its_draft() {
        let mut on = holding_in(&[], ProjectValues::default());
        on.edit(Scope::Project, SettingField::WorktreePath, "../a/{branch}");
        on.edit(Scope::Project, SettingField::WorktreePath, "../t/{branch}");
        assert_eq!(on.writes(), []);

        let project = on.project.clone();
        let stale = on.generation() - 1;
        on.project_message(ProjectMessage::Commit(
            project.clone(),
            Scope::Project,
            SettingField::WorktreePath,
            stale,
        ));
        assert_eq!(on.writes(), []);

        let generation = on.generation();
        let commit = ProjectMessage::Commit(
            project,
            Scope::Project,
            SettingField::WorktreePath,
            generation,
        );
        on.project_message(commit.clone());
        assert_eq!(on.writes(), [worktree_text("../t/{branch}")]);
        // The commit scheduled for the same typing finds its generation spent.
        on.project_message(commit);
        assert_eq!(on.writes().len(), 1);
    }

    #[test]
    fn the_project_fields_carry_the_labels_of_general_and_edit_on_enter() {
        let on = holding_in(&["api"], ProjectValues::default());
        let mut ui = simulator(app_view(&on.open.plain.state));
        for label in [
            "Worktree path",
            "Open links with",
            "Open files and folders with",
            "Notify me when",
        ] {
            assert!(ui.find(label).is_ok(), "{label}");
        }
        ui.click(field_id(SettingField::LinkOpener)).unwrap();
        let _ = ui.typewrite("x");
        let _ = ui.tap_key(iced::keyboard::key::Named::Enter);
        let generation = on.generation();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [
                msg(ProjectMessage::Edit(
                    on.project.clone(),
                    Scope::Project,
                    SettingField::LinkOpener,
                    "x".into()
                )),
                msg(ProjectMessage::Commit(
                    on.project.clone(),
                    Scope::Project,
                    SettingField::LinkOpener,
                    generation
                )),
            ]
        );
    }

    #[test]
    fn leaving_a_project_field_for_a_general_field_commits_it() {
        let mut on = holding_in(&["api"], ProjectValues::default());
        on.edit(Scope::Project, SettingField::WorktreePath, "../t/{branch}");
        on.send(SettingsMessage::Edit(
            SettingField::LinkOpener,
            "firefox".into(),
        ));
        assert_eq!(on.writes(), [worktree_text("../t/{branch}")]);
        // Nor does the general field wait once a project field is typed into.
        on.edit(repository("api"), SettingField::FileOpener, "code");
        assert_eq!(
            on.open.writes(),
            [partitur_core::ConfigEdit::LinkOpener(Some(
                "firefox".into()
            ))]
        );
    }

    #[test]
    fn the_check_model_field_is_only_on_the_project_page() {
        let mut on = holding_in(&["api"], ProjectValues::default());
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("Command check model").is_ok());
        ui.click(field_id(SettingField::CommandCheckModel)).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(ProjectMessage::Edit(
                on.project.clone(),
                Scope::Project,
                SettingField::CommandCheckModel,
                "x".into()
            ))]
        );

        let project = on.project.clone();
        on.send(SettingsMessage::Page(Page::Repository(
            project,
            RepositoryId::try_from("api").unwrap(),
        )));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("Open files and folders with").is_ok());
        assert!(ui.find("Command check model").is_err());
    }

    #[test]
    fn every_way_out_of_a_project_field_commits_it() {
        let leave = |project: &ProjectId| -> [SettingsMessage; 15] {
            [
                SettingsMessage::Close,
                SettingsMessage::Page(Page::App(Section::Backends)),
                SettingsMessage::Page(Page::Repository(project.clone(), {
                    RepositoryId::try_from("api").unwrap()
                })),
                SettingsMessage::Reload,
                SettingsMessage::ToggleUpdateCheck,
                SettingsMessage::Notify(NotifyEvent::Idle),
                SettingsMessage::Project(ProjectMessage::Reload(project.clone())),
                SettingsMessage::Project(ProjectMessage::Inherit(
                    project.clone(),
                    Scope::Project,
                    false,
                )),
                SettingsMessage::Project(ProjectMessage::Notify(
                    project.clone(),
                    Scope::Project,
                    NotifyEvent::Idle,
                )),
                SettingsMessage::Project(ProjectMessage::Edit(
                    project.clone(),
                    repository("api"),
                    SettingField::WorktreePath,
                    "../r/{branch}".into(),
                )),
                SettingsMessage::Project(ProjectMessage::ToggleBackend(
                    project.clone(),
                    "claude-main".into(),
                )),
                SettingsMessage::Project(ProjectMessage::MoveBackend(
                    project.clone(),
                    "claude-main".into(),
                    Shift::Down,
                )),
                SettingsMessage::Project(ProjectMessage::ToggleModel(
                    project.clone(),
                    crate::test_support::backend_id("claude-main"),
                    "sonnet".into(),
                )),
                SettingsMessage::Project(ProjectMessage::ModelInput(
                    project.clone(),
                    crate::test_support::backend_id("claude-main"),
                    "sonnet".into(),
                )),
                SettingsMessage::Project(ProjectMessage::AddModel(
                    project.clone(),
                    crate::test_support::backend_id("claude-main"),
                )),
            ]
        };
        let count = leave(&ProjectId::new()).len();
        for index in 0..count {
            let mut on = holding_in(&["api"], ProjectValues::default());
            on.edit(Scope::Project, SettingField::WorktreePath, "../t/{branch}");
            let message = leave(&on.project)[index].clone();
            on.send(message.clone());
            assert_eq!(
                on.writes().first(),
                Some(&worktree_text("../t/{branch}")),
                "{message:?}"
            );
            // The timer of that typing finds its generation spent.
            let stale = on.generation() - 1;
            let project = on.project.clone();
            on.project_message(ProjectMessage::Commit(
                project,
                Scope::Project,
                SettingField::WorktreePath,
                stale,
            ));
            assert_eq!(on.writes().len(), 1, "{message:?}");
        }
    }

    #[test]
    fn an_empty_field_shows_where_it_falls_back_from() {
        let mut values = ProjectValues::default();
        values.project.worktree_path = Some("../p/{branch}".into());
        let on = holding_in(&["api"], values);
        let app = on.app();
        let fallback =
            |scope: &Scope, field| placeholder(&app.project_fallback(&on.project, scope, field));
        assert_eq!(
            fallback(&repository("api"), SettingField::WorktreePath),
            "../p/{branch} — from the project"
        );
        assert_eq!(
            fallback(&Scope::Project, SettingField::WorktreePath),
            format!(
                "{} — default",
                app.project_fallback(&on.project, &Scope::Project, SettingField::WorktreePath)
                    .value
            )
        );
        assert_eq!(
            placeholder(&Fallback {
                value: "firefox".into(),
                from: FallbackFrom::Config
            }),
            "firefox — from config.toml"
        );
        // The Project page shows what its section sets, the repository page nothing but
        // its fallback, which the field reports in place of its empty value.
        let mut ui = simulator(app_view(&on.open.plain.state));
        let field = ui.find(field_id(SettingField::WorktreePath)).unwrap();
        assert!(
            matches!(field, iced_test::selector::Target::TextInput { content, .. } if content == "../p/{branch}")
        );
        drop(ui);
        let mut ui = on.page_alone(repository("api"));
        let field = ui.find(field_id(SettingField::WorktreePath)).unwrap();
        assert!(
            matches!(&field, iced_test::selector::Target::TextInput { content, .. }
                if content == "../p/{branch} — from the project"),
            "{field:?}"
        );
    }

    #[test]
    fn choose_events_shows_the_inherited_set_checked() {
        let mut values = ProjectValues::default();
        values.project.notify = Some(vec!["permission".into(), "gate".into()]);
        let mut on = holding_in(&["api"], values);
        let api = repository("api");
        // Inherited, the grid shows the project's events and takes no click.
        let mut ui = on.page_alone(api.clone());
        ui.click(box_id(NotifyEvent::Question)).unwrap();
        assert_eq!(ui.into_messages().count(), 0);
        assert!(drawn_checked_in(
            on.page_alone(api.clone()),
            NotifyEvent::Permission
        ));
        assert!(!drawn_checked_in(
            on.page_alone(api.clone()),
            NotifyEvent::Question
        ));

        let mut ui = on.page_alone(api.clone());
        ui.click(Id::new("project-notify-chosen")).unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        let inherit = msg(ProjectMessage::Inherit(
            on.project.clone(),
            api.clone(),
            false,
        ));
        assert_eq!(messages, [inherit]);
        for message in messages {
            let _task = app_update(&mut on.open.plain.state, message);
        }

        assert_eq!(
            on.writes(),
            [ProjectEdit::Notify {
                scope: api.clone(),
                events: Some(vec!["permission".into(), "gate".into()])
            }]
        );
        for (event, checked) in [
            (NotifyEvent::Permission, true),
            (NotifyEvent::Gate, true),
            (NotifyEvent::Question, false),
            (NotifyEvent::ChildPermission, false),
        ] {
            assert_eq!(
                drawn_checked_in(on.page_alone(api.clone()), event),
                checked,
                "{event:?}"
            );
        }
        let mut ui = on.page_alone(api.clone());
        ui.click(box_id(NotifyEvent::Question)).unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(ProjectMessage::Notify(
                on.project.clone(),
                api,
                NotifyEvent::Question
            ))]
        );
    }

    #[test]
    fn the_title_shows_the_settings_toml_path_on_project_pages() {
        let mut on = holding_in(&["api"], ProjectValues::default());
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find(PATH).is_ok());
        assert!(ui.find("/home/me/.config/partitur/config.toml").is_err());
        drop(ui);

        let api = Page::Repository(on.project.clone(), RepositoryId::try_from("api").unwrap());
        on.send(SettingsMessage::Page(api));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find(PATH).is_ok());
        drop(ui);

        on.send(SettingsMessage::Page(Page::App(Section::General)));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("/home/me/.config/partitur/config.toml").is_ok());
        assert!(ui.find(PATH).is_err());
    }

    #[test]
    fn an_unreadable_file_disables_the_page_and_offers_reload() {
        let mut on = on_project(&["api"], |_| Err(ConfigFileError::Io("denied".into())));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("denied").is_ok());
        // The file has to be fixed by hand, so the title row names it.
        assert!(ui.find(PATH).is_ok());
        ui.click(field_id(SettingField::WorktreePath)).unwrap();
        let _ = ui.typewrite("x");
        ui.click(Id::new("project-notify-chosen")).unwrap();
        assert_eq!(ui.into_messages().count(), 0);

        let mut ui = simulator(app_view(&on.open.plain.state));
        ui.click("Reload").unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert_eq!(messages, [msg(ProjectMessage::Reload(on.project.clone()))]);
        let reads = on.files.calls().len();
        on.send(messages[0].clone().settings());
        assert_eq!(on.files.calls().len(), reads + 1);
        assert!(flagged(on.app(), &Page::Project(on.project.clone())));
        // Its banner is the project's: an Application page does not show it.
        on.send(SettingsMessage::Page(Page::App(Section::General)));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("denied").is_err());
    }

    #[test]
    fn a_file_that_is_not_toml_shows_its_path() {
        let on = on_project(&[], |_| {
            Err(ConfigFileError::Syntax {
                message: "expected `]`".into(),
                line: 3,
                column: 9,
            })
        });
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find(PATH).is_ok());
        assert!(ui.find("Reload").is_ok());
    }

    #[test]
    fn a_conflict_and_a_problem_in_the_whole_file_offer_reload() {
        let on = on_project(&[], |project| {
            Ok(ProjectSnapshot {
                applied: Err(ProjectProblem {
                    at: ProjectProblemAt::File,
                    message: "unknown key `colour`".into(),
                    reason: "settings.toml is corrupt".into(),
                }),
                ..snapshot(project, ProjectValues::default())
            })
        });
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("unknown key `colour`").is_ok());
        ui.click("Reload").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(ProjectMessage::Reload(on.project.clone()))]
        );
        assert!(flagged(on.app(), &Page::Project(on.project.clone())));

        let mut on = holding_in(&[], ProjectValues::default());
        on.project_message(ProjectMessage::Inherit(
            on.project.clone(),
            Scope::Project,
            false,
        ));
        let request = on
            .files
            .calls()
            .into_iter()
            .find_map(|call| match call {
                ProjectSettingsCall::Write(request, ..) => Some(request),
                ProjectSettingsCall::Read(..) => None,
            })
            .unwrap();
        let _task = app_update(
            &mut on.open.plain.state,
            Message::ProjectSettings(Box::new(ProjectSettingsEvent::Refused {
                request,
                project: on.project.clone(),
                reason: partitur_core::WriteRefusal::Conflict,
            })),
        );
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("settings.toml changed outside Partitur").is_ok());
        ui.click("Reload").unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [msg(ProjectMessage::Reload(on.project.clone()))]
        );
    }

    #[test]
    fn a_problem_at_a_field_shows_under_it_and_flags_its_page() {
        let mut on = on_project(&["api"], |project| {
            Ok(ProjectSnapshot {
                applied: Err(ProjectProblem {
                    at: ProjectProblemAt::Setting {
                        scope: repository("api"),
                        key: ProjectKey::LinkOpener,
                    },
                    message: "link_opener is empty".into(),
                    reason: "settings.toml is corrupt".into(),
                }),
                ..snapshot(project, ProjectValues::default())
            })
        });
        let project = on.project.clone();
        let api = Page::Repository(project.clone(), RepositoryId::try_from("api").unwrap());
        assert!(flagged(on.app(), &api));
        assert!(!flagged(on.app(), &Page::Project(project.clone())));
        on.send(SettingsMessage::Page(api));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("link_opener is empty").is_ok());
        // Only that setting can be edited.
        ui.click(field_id(SettingField::WorktreePath)).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(ui.into_messages().count(), 0);
        let mut ui = simulator(app_view(&on.open.plain.state));
        ui.click(field_id(SettingField::LinkOpener)).unwrap();
        let _ = ui.typewrite("x");
        assert_eq!(ui.into_messages().count(), 1);

        // An invalid draft shows its reason with `not saved` and flags its page.
        let mut on = holding_in(&["api"], ProjectValues::default());
        on.edit(Scope::Project, SettingField::WorktreePath, "{nope}");
        let generation = on.generation();
        on.project_message(ProjectMessage::Commit(
            on.project.clone(),
            Scope::Project,
            SettingField::WorktreePath,
            generation,
        ));
        let reason = on
            .app()
            .settings()
            .unwrap()
            .project(&on.project)
            .unwrap()
            .draft(&Scope::Project, SettingField::WorktreePath)
            .unwrap()
            .error
            .clone()
            .unwrap();
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find(not_saved(&reason)).is_ok());
        assert!(flagged(on.app(), &Page::Project(on.project.clone())));
        assert!(!flagged(on.app(), &Page::App(Section::General)));
    }

    #[test]
    fn the_footer_counts_unsaved_changes_of_every_page() {
        let mut on = holding_in(&["api"], ProjectValues::default());
        on.edit(repository("api"), SettingField::WorktreePath, "{nope}");
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("1 change not saved").is_ok());
        drop(ui);

        on.send(SettingsMessage::Page(Page::App(Section::General)));
        on.send(SettingsMessage::Edit(
            SettingField::WorktreePath,
            "{nope}".into(),
        ));
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find("2 changes not saved").is_ok());
    }

    /// A message the dialog takes, as the settings message it wraps.
    trait Settings {
        fn settings(self) -> SettingsMessage;
    }

    impl Settings for Message {
        fn settings(self) -> SettingsMessage {
            match self {
                Message::Settings(message) => message,
                other => panic!("not a settings message: {other:?}"),
            }
        }
    }

    #[test]
    fn layer_values_are_shown_on_their_page() {
        let mut values = ProjectValues::default();
        values.repositories.insert(
            "api".into(),
            LayerValues {
                file_opener: Some("code -g {path}".into()),
                ..LayerValues::default()
            },
        );
        let on = holding_in(&["api"], values);
        let mut ui = on.page_alone(repository("api"));
        assert!(ui.find("code -g {path}").is_ok());
    }
}
