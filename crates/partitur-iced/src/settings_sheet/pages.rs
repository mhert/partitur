//! The pages of the settings dialog and the sidebar that picks them.
//!
//! The sidebar scrolls, found by `settings-sidebar`. It lists the heading `Application` with
//! its three sections, then one group per open project, in the tree's order: a heading with
//! the project's name, `Project` (found by `settings-page-<project>`) and one entry per
//! repository by name (found by `settings-page-<project>-<repository>`). Every heading and
//! every entry has a fixed height, so the offset of an entry is known without a layout, and
//! the gear of a project's row scrolls the sidebar to its group. A page that holds an invalid
//! draft or its file's problem carries a red dot.

use iced::widget::Widget as _;
use iced::widget::text::Wrapping;
use iced::widget::{Id, Space, button, column, container, row, scrollable, text};
use iced::{Alignment, Border, Element, Length, Padding, Theme};
use partitur_core::{App, ProjectId, RepositoryId, SettingsGroup};

use super::{DOT, SIDEBAR, Section, SettingsMessage, flagged};
use crate::app::Message;
use crate::theme::Tokens;
use crate::{style, theme};

/// The id of the sidebar's scrollable.
pub(super) const SIDEBAR_ID: &str = "settings-sidebar";

/// The height of an entry of the sidebar.
const ENTRY_HEIGHT: f32 = 28.0;

/// The height of a heading of the sidebar.
const HEADING_HEIGHT: f32 = 24.0;

/// A page of the dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    /// A section of `config.toml`.
    App(Section),
    /// The `[project]` section of the project's `settings.toml`.
    Project(ProjectId),
    /// The section of one repository in the project's `settings.toml`.
    Repository(ProjectId, RepositoryId),
}

impl Default for Page {
    fn default() -> Self {
        Self::App(Section::General)
    }
}

/// The page shown for `page`: a page of a project or repository `groups` no longer lists
/// falls back to Application › General.
pub(super) fn shown_page(page: &Page, groups: &[SettingsGroup]) -> Page {
    let listed = match page {
        Page::App(_) => true,
        Page::Project(project) => groups.iter().any(|group| group.project == *project),
        Page::Repository(project, repository) => groups
            .iter()
            .any(|group| group.project == *project && group.repositories.contains(repository)),
    };
    if listed {
        page.clone()
    } else {
        Page::default()
    }
}

/// How far the sidebar listing `groups` scrolls to show `page`: to the heading of a project's
/// group for its Project page, to the entry of a repository's page, and not at all for an
/// Application page.
pub(super) fn sidebar_offset(groups: &[SettingsGroup], page: &Page) -> f32 {
    let (project, repository) = match page {
        Page::App(_) => return 0.0,
        Page::Project(project) => (project, None),
        Page::Repository(project, repository) => (project, Some(repository)),
    };
    let mut offset = HEADING_HEIGHT + entries(Section::ALL.len());
    for group in groups {
        if group.project == *project {
            return match repository {
                None => offset,
                Some(repository) => {
                    let before = group
                        .repositories
                        .iter()
                        .take_while(|each| *each != repository)
                        .count();
                    offset + HEADING_HEIGHT + entries(before + 1)
                }
            };
        }
        offset += HEADING_HEIGHT + entries(group.repositories.len() + 1);
    }
    0.0
}

/// The height of `count` entries.
#[allow(clippy::cast_precision_loss)]
fn entries(count: usize) -> f32 {
    count as f32 * ENTRY_HEIGHT
}

/// The sidebar over `groups`, with `selected` marked.
pub(super) fn sidebar<'a>(
    app: &App,
    groups: &[SettingsGroup],
    selected: &Page,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let mut list = column![heading("Application".to_owned())];
    for section in Section::ALL {
        list = list.push(entry(
            app,
            section.label().to_owned(),
            Page::App(section),
            selected,
            tokens,
        ));
    }
    for group in groups {
        list = list.push(heading(group.name.clone()));
        let page = Page::Project(group.project.clone());
        list = list.push(
            container(entry(app, "Project".to_owned(), page, selected, tokens))
                .id(format!("settings-page-{}", group.project))
                .boxed(),
        );
        for repository in &group.repositories {
            let page = Page::Repository(group.project.clone(), repository.clone());
            list = list.push(
                container(entry(app, repository.to_string(), page, selected, tokens))
                    .id(format!("settings-page-{}-{repository}", group.project))
                    .boxed(),
            );
        }
    }
    scrollable(list.width(SIDEBAR))
        .smooth_scroll(false)
        .id(Id::new(SIDEBAR_ID))
        .width(SIDEBAR)
        .height(Length::Fill)
        .boxed()
}

/// A heading of the sidebar that says `label`.
fn heading<'a>(label: String) -> Element<'a, Message> {
    container(
        text(label)
            .size(theme::SMALL)
            .font(theme::UI_SEMIBOLD)
            .style(style::muted)
            .wrapping(Wrapping::None),
    )
    .height(HEADING_HEIGHT)
    .width(Length::Fill)
    .padding(Padding::ZERO.left(10))
    .align_y(Alignment::End)
    .boxed()
}

/// The entry of `page`, which says `label`, marked when it is `selected`, with a red dot when
/// [`flagged`] names it.
fn entry<'a>(
    app: &App,
    label: String,
    page: Page,
    selected: &Page,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let red = tokens.failed.fg;
    let mut line = row![
        text(label).size(theme::SMALL).wrapping(Wrapping::None),
        Space::new().width(Length::Fill)
    ]
    .align_y(Alignment::Center);
    if flagged(app, &page) {
        line = line.push(
            container(Space::new())
                .width(DOT)
                .height(DOT)
                .style(move |_: &Theme| container::Style {
                    background: Some(red.into()),
                    border: Border::default().rounded(DOT / 2.0),
                    ..container::Style::default()
                })
                .boxed(),
        );
    }
    let style = if page == *selected {
        style::selected_row_button
    } else {
        style::row_button
    };
    button(line)
        .width(Length::Fill)
        .height(ENTRY_HEIGHT)
        .padding([6, 10])
        .style(style)
        .on_press(Message::Settings(SettingsMessage::Page(page)))
        .boxed()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use crate::test_support::simulator;
    use iced::Rectangle;
    use iced_test::Simulator;
    use iced_test::selector::Candidate;
    use partitur_core::ProjectValues;

    use super::*;
    use crate::app::{update as app_update, view as app_view};
    use crate::settings_sheet::project::tests::{OnProject, holding_in};

    fn repository(name: &str) -> RepositoryId {
        RepositoryId::try_from(name).unwrap()
    }

    fn group(name: &str, repositories: &[&str]) -> SettingsGroup {
        SettingsGroup {
            project: ProjectId::new(),
            name: name.to_owned(),
            repositories: repositories.iter().map(|name| repository(name)).collect(),
        }
    }

    /// The top of the text `label` drawn inside the sidebar.
    fn top_in_sidebar(ui: &mut Simulator<'_, Message>, label: &str) -> f32 {
        let sidebar = ui.find(Id::new(SIDEBAR_ID)).unwrap().bounds();
        let label = label.to_owned();
        ui.find(move |candidate: Candidate<'_>| match candidate {
            Candidate::Text {
                content, bounds, ..
            } if content == label && sidebar.contains(bounds.center()) => Some(bounds.y),
            _ => None,
        })
        .unwrap()
    }

    fn on_api_and_web() -> OnProject {
        holding_in(&["api", "web"], ProjectValues::default())
    }

    #[test]
    fn the_sidebar_lists_application_then_each_open_project() {
        let on = on_api_and_web();
        let name = on.open.plain.state.app.settings_groups()[0].name.clone();
        let mut ui = simulator(app_view(&on.open.plain.state));
        let tops: Vec<f32> = ["Application", name.as_str(), "Project", "api", "web"]
            .into_iter()
            .map(|label| top_in_sidebar(&mut ui, label))
            .collect();
        assert!(tops.is_sorted_by(|a, b| a < b), "{tops:?}");
        let general = top_in_sidebar(&mut ui, "General");
        assert!(tops[0] < general && general < tops[1]);

        // The entries are found by the page they open, and open it.
        let mut ui = simulator(app_view(&on.open.plain.state));
        ui.click(Id::from(format!("settings-page-{}-web", on.project)))
            .unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Page(Page::Repository(
                on.project.clone(),
                repository("web")
            )))]
        );
        let mut ui = simulator(app_view(&on.open.plain.state));
        ui.click(Id::from(format!("settings-page-{}", on.project)))
            .unwrap();
        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Settings(SettingsMessage::Page(Page::Project(
                on.project.clone()
            )))]
        );
    }

    #[test]
    fn the_offset_of_a_project_page_counts_the_entries_above() {
        let first = group("first", &["api", "web"]);
        let second = group("second", &["app"]);
        let groups = [first.clone(), second.clone()];
        let application = 24.0 + 3.0 * 28.0;
        let cases = [
            (Page::App(Section::Notifications), 0.0),
            (Page::Project(first.project.clone()), application),
            (
                Page::Project(second.project.clone()),
                application + 24.0 + 3.0 * 28.0,
            ),
            (
                Page::Repository(first.project.clone(), repository("web")),
                application + 24.0 + 2.0 * 28.0,
            ),
            (
                Page::Repository(second.project.clone(), repository("app")),
                application + 24.0 + 3.0 * 28.0 + 24.0 + 28.0,
            ),
            (Page::Project(ProjectId::new()), 0.0),
        ];
        for (page, offset) in cases {
            assert!(
                (sidebar_offset(&groups, &page) - offset).abs() < f32::EPSILON,
                "{page:?}: {}",
                sidebar_offset(&groups, &page)
            );
        }

        // The sidebar as drawn agrees: the Project entry starts one heading below the offset.
        let on = on_api_and_web();
        let groups = on.open.plain.state.app.settings_groups();
        let mut ui = simulator(app_view(&on.open.plain.state));
        let sidebar = ui.find(Id::new(SIDEBAR_ID)).unwrap().bounds();
        let entry = |ui: &mut Simulator<'_, Message>, id: String| -> Rectangle {
            ui.find(Id::from(id)).unwrap().bounds()
        };
        let project = entry(&mut ui, format!("settings-page-{}", on.project));
        let web = entry(&mut ui, format!("settings-page-{}-web", on.project));
        let drawn = project.y - sidebar.y;
        let offset = sidebar_offset(&groups, &Page::Project(on.project.clone()));
        assert!(
            (drawn - offset - HEADING_HEIGHT).abs() < 0.5,
            "{drawn} {offset}"
        );
        let offset = sidebar_offset(
            &groups,
            &Page::Repository(on.project.clone(), repository("web")),
        );
        assert!((web.y - sidebar.y - offset).abs() < 0.5, "{web:?} {offset}");
    }

    #[test]
    fn a_page_of_a_closed_project_shows_general() {
        let listed = group("listed", &["api"]);
        let groups = [listed.clone()];
        let kept = [
            Page::App(Section::Backends),
            Page::Project(listed.project.clone()),
            Page::Repository(listed.project.clone(), repository("api")),
        ];
        for page in kept {
            assert_eq!(shown_page(&page, &groups), page);
        }
        let gone = [
            Page::Project(ProjectId::new()),
            Page::Repository(ProjectId::new(), repository("api")),
            Page::Repository(listed.project.clone(), repository("web")),
        ];
        for page in gone {
            assert_eq!(shown_page(&page, &groups), Page::default());
        }
        assert_eq!(Page::default(), Page::App(Section::General));

        // Closing the project of the page shown shows General.
        let mut on = on_api_and_web();
        let _task = app_update(
            &mut on.open.plain.state,
            Message::Projects(crate::projects_view::ProjectsMessage::Close(
                on.project.clone(),
            )),
        );
        let mut ui = simulator(app_view(&on.open.plain.state));
        assert!(ui.find(Id::new("worktree_path")).is_ok());
        assert!(ui.find("/home/me/.config/partitur/config.toml").is_ok());
    }

    #[test]
    fn opening_a_projects_page_scrolls_the_sidebar_to_it() {
        let mut on = on_api_and_web();
        on.send(SettingsMessage::Close);
        let task = app_update(
            &mut on.open.plain.state,
            Message::Settings(SettingsMessage::OpenProject(on.project.clone())),
        );
        assert_eq!(task.units(), 1);
        assert_eq!(
            on.open.plain.state.settings_ui.page,
            Page::Project(on.project.clone())
        );
        assert!(on.open.plain.state.app.settings().is_some());
    }
}
