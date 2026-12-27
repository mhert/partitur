//! The Spec tab: the documents of the selected session's workflow, such as its design and
//! its plan, for a session that reports one. The toolbar's Spec tab is disabled for every
//! other session. The tab draws the workflow's display data and knows no workflow of its own.
//!
//! Under the breadcrumb and the flow rail sits the document, in the frame every tab keeps
//! its content in. The rail is the way from one document to the next: a click on a step
//! shows its document, and the step of the document shown stands on the selection colour.
//! A document no step opens, such as one a child of an orchestrator reported, has a button
//! in a row above the document, the shown one on the selection colour; the row is there only
//! for a workflow with such documents.
//!
//! The document shows its title, its revision with the local time it was submitted and a
//! link that reads it again. Under the title a line tells where the document stands in the
//! workflow: its step, which turns to the colour of a session that asks the user and reads
//! `· gate` while a gate waits at it and reads `· approved` once the user approved the
//! document, then its path and what the workflow remarks, a remark's time in local time. A
//! document that lists tasks shows all of them, each with its
//! number, its title and its files, a finished task with a `done` pill and the current task
//! on the selection colour, then what the workflow adds, such as after which tasks it stops
//! for the user. Then comes the document's text as Markdown; its
//! links open with the session's `link_opener`, and its paths with the `file_opener`. While the file is read the document says
//! `reading…`, and it tells when the file is not there or cannot be read. A document without
//! a file that lists tasks, such as a list of stories, shows its name as the title and its
//! rows, with no revision, no refresh link and no text. Any other document the agent has not
//! reported yet is named as missing.
//!
//! While a gate waits, a bar at the foot of the document approves it (also with Enter),
//! asks for changes (not for an archived session, which takes no prompt), opens the gate's
//! document in the desktop's editor when it has one and tells what approving does. Enter on this tab
//! approves nothing but the gate: a proposed split is approved only where it is shown, on
//! the Session tab.
//!
//! What the user does about the workflow, and the documents read for this tab, live in
//! [`state`].

pub(crate) mod state;

use iced::widget::Widget as _;
use iced::widget::{
    Column, Row, Space, button, column, container, markdown, row, scrollable, text,
};
use iced::{Alignment, Border, Element, Length, Padding, Pixels, Theme};
use partitur_core::{
    BlockMark, GateView, OutlineLine, RailStep, SessionViewModel, TaskList, TaskRowView,
    WorkflowView,
};

use self::state::{self as flow, DocumentState, FlowMessage, FlowState};
use crate::app::Message;
use crate::ellipsis::keep_start;
use crate::prose::{Ink, LinkTarget, Prose};
use crate::status_pills;
use crate::theme::{self, Tokens};
use crate::{badge, breadcrumb, clock, flow_rail, layout, style};

/// The most characters of a document's path the line under its title shows.
const PATH_BUDGET: usize = 72;

/// The most characters of a task's files its row shows.
const FILES_BUDGET: usize = 24;

/// The size of a document's title.
const TITLE_SIZE: f32 = 18.0;

/// The size of a section heading in a document, between its title's and the text's.
const HEADING_SIZE: f32 = 15.0;

/// The widths of a task row's number and files columns.
const TASK_COLUMNS: (f32, f32) = (24.0, 180.0);

/// The space above and below the document's content, which stands in the frame.
const PANE_PADDING: Padding = Padding {
    top: 24.0,
    right: 0.0,
    bottom: 24.0,
    left: 0.0,
};

/// The space above the row of the documents no step opens.
const OTHERS_TOP: f32 = 16.0;

/// What the document says while its file is read.
const READING: &str = "reading…";

/// The Spec tab for the session `model`, its documents as `flow` holds them, drawn in the
/// colours of `tokens`, the token set of the active theme. The approve buttons are enabled
/// when the gate is `approvable`, as the core tells it. A session without a workflow has no
/// Spec tab and gets an empty page.
pub fn view<'a>(
    model: &SessionViewModel<'a>,
    flow: &'a FlowState,
    approvable: bool,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let Some(workflow) = &model.workflow else {
        return Space::new().boxed();
    };
    let shown = flow.selected(&model.id, workflow);
    let shown = shown.as_deref();
    let mut page = column![
        breadcrumb::breadcrumb(&model.breadcrumb, status_pills::trailing(model)),
        flow_rail::rail(workflow, shown, approvable, tokens),
    ];
    if let Some(archived) = model.archived {
        page = page.push(layout::archived_banner(&model.id, archived));
    }
    if let Some(others) = others(workflow, shown) {
        page = page.push(others);
    }
    page = page.push(
        container(pane(model, workflow, shown, flow, tokens))
            .width(Length::Fill)
            .height(Length::Fill)
            .boxed(),
    );
    let live = model.archived.is_none() && model.away.is_none();
    if let Some(bar) = gate_bar(workflow, approvable, live, tokens) {
        page = page.push(bar);
    }
    page.boxed()
}

/// The row of the documents of `workflow` that no step of its rail opens, each a button
/// that shows it, the one keyed `shown` on the selection colour; `None` for a workflow whose
/// rail opens every document.
fn others<'a>(workflow: &WorkflowView, shown: Option<&str>) -> Option<Element<'a, Message>> {
    let on_rail = |key: &str| {
        workflow.rail.steps.iter().any(|step| {
            let (RailStep::Plain { doc, .. } | RailStep::Loop { doc, .. }) = step;
            doc.as_deref() == Some(key)
        })
    };
    let mut keys: Vec<&str> = Vec::new();
    for key in workflow
        .outline
        .iter()
        .filter_map(|block| block.doc.as_deref())
    {
        if !on_rail(key) && !keys.contains(&key) {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return None;
    }
    let buttons = keys.into_iter().map(|key| {
        let label = workflow
            .document(key)
            .map_or(key, |document| document.label.as_str());
        let style: fn(&Theme, button::Status) -> button::Style = if shown == Some(key) {
            style::selected_row_button
        } else {
            style::outlined_button
        };
        button(text(label.to_owned()).size(theme::SMALL))
            .padding([4, 10])
            .style(style)
            .on_press(Message::Flow(FlowMessage::Select(key.to_owned())))
            .boxed()
    });
    let row = Row::with_children(buttons).spacing(8).wrap();
    Some(layout::framed(row, Padding::ZERO.top(OTHERS_TOP)).boxed())
}

/// The line under a document's title that tells where the document keyed `key` stands in
/// `workflow`: its step with its mark, then what the step tells; `None` for a document no
/// step names.
fn standing<'a>(
    workflow: &WorkflowView,
    key: &str,
    tokens: &Tokens,
) -> Option<Element<'a, Message>> {
    let block = workflow
        .outline
        .iter()
        .find(|block| block.doc.as_deref() == Some(key))?;
    let mut label = block.label.clone();
    match block.mark {
        BlockMark::Gate => label.push_str(" · gate"),
        BlockMark::Approved => label.push_str(" · approved"),
        BlockMark::None => {}
    }
    let colour = if block.mark == BlockMark::Gate {
        tokens.asks_you.fg
    } else {
        tokens.muted
    };
    let mut line = Row::<Element<'_, Message>>::new()
        .spacing(14)
        .align_y(Alignment::Center)
        .push(
            text(label)
                .size(theme::TINY)
                .font(theme::UI_MEDIUM)
                .color(colour)
                .boxed(),
        );
    for each in &block.lines {
        line = line.push(match each {
            OutlineLine::Path(path) => text(keep_start(path, PATH_BUDGET))
                .size(theme::SMALL)
                .font(theme::MONO)
                .color(tokens.text_soft)
                .boxed(),
            OutlineLine::Note(note) => text(note.clone())
                .size(theme::SMALL)
                .color(tokens.muted)
                .boxed(),
            OutlineLine::Timed { text: words, at } => {
                text(format!("{words} · {}", clock::local_time(*at)))
                    .size(theme::SMALL)
                    .color(tokens.muted)
                    .boxed()
            }
        });
    }
    Some(line.boxed())
}

/// The document keyed `shown` of the session `model`, scrolling under its header: the one
/// the Spec tab shows. The scrollable spans the window, so its scrollbar sits at the
/// window's edge, clear of the frame the content stands in.
fn pane<'a>(
    model: &SessionViewModel<'_>,
    workflow: &WorkflowView,
    shown: Option<&str>,
    flow: &'a FlowState,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let Some(key) = shown else {
        return Space::new().boxed();
    };
    let document = workflow.document(key);
    let label = document.map_or(key, |document| document.label.as_str());
    let standing = standing(workflow, key, tokens);
    let reported = document.and_then(|document| document.reported.as_ref());
    let tasks = document.and_then(|document| document.tasks.as_ref());
    let Some(reported) = reported else {
        // A document without a file is only the list of its tasks, under its name; without
        // tasks it is named as missing.
        let Some(tasks) = tasks else {
            return layout::framed(
                text(format!("no {label} reported yet"))
                    .size(theme::SMALL)
                    .color(tokens.muted),
                PANE_PADDING,
            )
            .height(Length::Fill)
            .boxed();
        };
        let content = column![
            headed(title_text(label.to_owned(), tokens), standing),
            task_list(tasks, tokens)
        ];
        return scrollable(layout::framed(content.spacing(20), PANE_PADDING))
            .smooth_scroll(false)
            .width(Length::Fill)
            .height(Length::Fill)
            .boxed();
    };
    let path = flow::absolute(model, reported);
    let state = flow.document(&model.id, key);
    let title = match state {
        Some(DocumentState::Ready { title, .. }) => title.clone(),
        _ => flow::document_title("", &path),
    };
    let refresh = button(text("refresh").size(theme::SMALL))
        .padding(0)
        .style(style::link_button)
        .on_press(Message::Flow(FlowMessage::Refresh));
    let header = row![
        title_text(title, tokens),
        text(format!(
            "rev {} · {}",
            reported.rev,
            clock::local_time(reported.at)
        ))
        .size(theme::SMALL)
        .font(theme::MONO)
        .color(tokens.dim),
        Space::new().width(Length::Fill),
        refresh,
    ]
    .spacing(12)
    .align_y(Alignment::Center);
    let mut content = column![headed(header.boxed(), standing)].spacing(20);
    if let Some(tasks) = tasks {
        content = content.push(task_list(tasks, tokens));
    }
    let note = |words: String| -> Element<'a, Message> {
        text(words).size(theme::SMALL).color(tokens.muted).boxed()
    };
    let body = match state {
        None | Some(DocumentState::Loading) => {
            text(READING).size(theme::SMALL).color(tokens.dim).boxed()
        }
        Some(DocumentState::Missing) => note(format!("not found at {}", path.display())),
        Some(DocumentState::Failed(error)) => {
            note(format!("cannot read {}: {error}", path.display()))
        }
        Some(DocumentState::Ready { items, .. }) => {
            let soft = tokens.text_soft;
            let markdown =
                markdown::view_with(items, prose(), &Prose::<InDocument>::new(Ink::of(tokens)));
            container(markdown)
                .style(move |_: &Theme| container::Style {
                    text_color: Some(soft),
                    ..container::Style::default()
                })
                .boxed()
        }
    };
    scrollable(layout::framed(content.push(body), PANE_PADDING))
        .smooth_scroll(false)
        .width(Length::Fill)
        .height(Length::Fill)
        .boxed()
}

/// A document's `header` over the line that tells where it `standing`s, when it has one.
fn headed<'a>(
    header: Element<'a, Message>,
    standing: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    match standing {
        Some(standing) => column![header, standing].spacing(8).boxed(),
        None => header,
    }
}

/// A document's `title` at the head of the pane.
fn title_text<'a>(title: String, tokens: &Tokens) -> Element<'a, Message> {
    text(title)
        .size(TITLE_SIZE)
        .font(theme::UI_SEMIBOLD)
        .color(tokens.text)
        .boxed()
}

/// A document's `tasks`: every task as a row, so a reviewer sees the whole plan, then what
/// the workflow adds after them.
fn task_list<'a>(tasks: &TaskList, tokens: &Tokens) -> Element<'a, Message> {
    let mut section = Column::<Element<'_, Message>>::new().spacing(6).push(
        container(
            text("Tasks")
                .size(theme::TEXT)
                .font(theme::UI_SEMIBOLD)
                .color(tokens.text),
        )
        .padding(Padding::ZERO.bottom(4))
        .boxed(),
    );
    for task in &tasks.rows {
        section = section.push(task_row(task, tokens));
    }
    if let Some(footnote) = &tasks.footnote {
        section = section.push(
            container(
                text(footnote.clone())
                    .size(theme::SMALL)
                    .color(tokens.muted),
            )
            .padding([2, 12])
            .boxed(),
        );
    }
    section.boxed()
}

/// One task's row: its number, its title with a `done` pill once it is done and, on an
/// orchestrator's plan, the child working on it with its tdd phase, and its files, on the
/// selection colour while it is the current task.
fn task_row<'a>(task: &TaskRowView, tokens: &Tokens) -> Element<'a, Message> {
    let (number_width, files_width) = TASK_COLUMNS;
    let mut title = row![
        text(task.title.clone())
            .size(theme::TEXT)
            .color(tokens.text)
    ]
    .spacing(8)
    .align_y(Alignment::Center);
    if task.done {
        title = title.push(badge::pill("done", |tokens| tokens.done));
    }
    if let Some(worker) = &task.worker {
        title = title.push(
            text(worker.clone())
                .size(theme::SMALL)
                .color(tokens.muted)
                .boxed(),
        );
    }
    let background = if task.current {
        tokens.selection
    } else {
        tokens.panel
    };
    let border = tokens.border;
    container(
        row![
            text(task.n.clone())
                .size(theme::SMALL)
                .font(theme::MONO)
                .color(tokens.muted)
                .width(number_width),
            title.width(Length::Fill),
            text(keep_start(&task.files.join(", "), FILES_BUDGET))
                .size(theme::SMALL)
                .font(theme::MONO)
                .color(tokens.muted)
                .width(files_width),
        ]
        .spacing(12)
        .align_y(Alignment::Center),
    )
    .padding([8, 12])
    .width(Length::Fill)
    .style(move |_: &Theme| container::Style {
        background: Some(background.into()),
        border: Border::default()
            .rounded(style::ROW_RADIUS)
            .width(1)
            .color(border),
        ..container::Style::default()
    })
    .boxed()
}

/// The bar under the document while the gate of `workflow` waits: approve (enabled when
/// `approvable`), request changes (enabled while the session is `live`, not archived and its host
/// connected, so it can take the prompt), open the gate's document in the editor when it has one,
/// and what approving does.
fn gate_bar<'a>(
    workflow: &WorkflowView,
    approvable: bool,
    live: bool,
    tokens: &Tokens,
) -> Option<Element<'a, Message>> {
    let gate: &GateView = workflow.gate.as_ref()?;
    let approve = button(
        row![
            text(gate.approve_label.clone()).size(theme::SMALL),
            badge::key_cap_on_primary("Enter"),
        ]
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .padding([6, 12])
    .style(style::primary_button)
    .on_press_maybe(approvable.then_some(Message::Flow(FlowMessage::Approve)));
    let secondary = |label: &'static str, message: Option<FlowMessage>| {
        button(text(label).size(theme::SMALL))
            .padding([6, 12])
            .style(style::outlined_button)
            .on_press_maybe(message.map(Message::Flow))
    };
    let changes = live.then_some(FlowMessage::RequestChanges);
    let mut bar = row![approve, secondary("Request changes", changes)]
        .spacing(10)
        .align_y(Alignment::Center);
    if gate.doc.is_some() {
        bar = bar.push(secondary("Open in editor", Some(FlowMessage::OpenInEditor)).boxed());
    }
    bar = bar.push(
        container(
            text(gate.hint.clone())
                .size(theme::SMALL)
                .color(tokens.muted),
        )
        .width(Length::Fill)
        .padding(Padding::ZERO.left(6))
        .boxed(),
    );
    let bar = layout::framed(bar, Padding::ZERO.top(12).bottom(12))
        .style(style::fill(|tokens| tokens.panel));
    Some(column![style::hairline(|tokens| tokens.border), bar].boxed())
}

/// How a document's Markdown is drawn: as the transcript draws an answer,
/// except that its headings stay below the size of the document's title.
fn prose() -> markdown::Settings {
    let section = Pixels(HEADING_SIZE);
    let text = Pixels(theme::TEXT);
    markdown::Settings {
        h1_size: Pixels(TITLE_SIZE),
        h2_size: section,
        h3_size: text,
        h4_size: text,
        h5_size: text,
        h6_size: text,
        ..style::markdown()
    }
}

/// The links in a document, which the Spec tab opens.
struct InDocument;

impl LinkTarget for InDocument {
    fn message(uri: markdown::Uri) -> Message {
        Message::Flow(FlowMessage::LinkClicked(uri))
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::path::PathBuf;

    use crate::test_support::simulator;
    use iced::keyboard::{Key, Modifiers, key};
    use partitur_core::{
        ModuleEvent, ModuleState, PartiturTool, PlannedTask, SessionId, SuperpowersV7Event,
        SuperpowersV7State, WorkflowStatus,
    };

    use super::state::ReadFailure;
    use super::*;
    use crate::app::{BareKey, State, Tab, tab_shortcut, update, view};
    use crate::test_support::{Plain, composer_of, deliver_tool, end_turn, plain, read_message};

    /// Feeds the superpowers report `event` of `session` through the application.
    fn report(state: &mut State, session: &SessionId, event: SuperpowersV7Event) {
        deliver_tool(state, session.clone(), ModuleEvent::from(event));
    }

    /// Feeds every message through `update`, dropping the tasks: the simulator cannot run
    /// them.
    fn apply(state: &mut State, messages: impl IntoIterator<Item = Message>) {
        for message in messages {
            let _task = update(state, message);
        }
    }

    /// Asks for approval of a plan of eleven tasks, `Task n` each touching `src/n.rs`, with
    /// checkpoints after tasks 3, 6 and 9.
    fn request_plan(state: &mut State, session: &SessionId) {
        let tasks = (1..=11)
            .map(|n| PlannedTask {
                n,
                title: format!("Task {n}"),
                files: vec![format!("src/{n}.rs")],
            })
            .collect();
        report(
            state,
            session,
            SuperpowersV7Event::RequestPlanApproval {
                path: PathBuf::from("plans/p.md"),
                tasks,
                checkpoints: vec![3, 6, 9],
            },
        );
    }

    /// A plain session whose design was approved and that waits at its plan's gate, its turn
    /// ended, on the Session tab.
    fn at_the_plan() -> Plain {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(state, &session, SuperpowersV7Event::StartBrainstorming);
        report(
            state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        end_turn(state, &session);
        state.app.approve_gate(session.clone()).unwrap();
        request_plan(state, &session);
        end_turn(state, &session);
        state.tab = Tab::Session;
        fixture
    }

    /// The status of the current session's workflow.
    fn status(state: &State) -> WorkflowStatus {
        state.app.current_workflow().unwrap().clone()
    }

    /// The superpowers state of the current session's workflow.
    fn superpowers(state: &State) -> SuperpowersV7State {
        match status(state).state {
            ModuleState::SuperpowersV7(superpowers) => superpowers,
            other @ ModuleState::BmadV6_12(_) => panic!("not a superpowers state: {other:?}"),
        }
    }

    #[test]
    fn a_plan_row_names_the_child_working_on_it() {
        let mut fixture = crate::test_support::orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let child = fixture.child.clone();
        let state = &mut fixture.state;
        request_plan(state, &orchestrator);
        for event in [
            SuperpowersV7Event::StartExecution {
                mode: partitur_core::ExecutionMode::Inline,
            },
            SuperpowersV7Event::StartTask { n: 2, note: None },
            SuperpowersV7Event::WriteFailingTest { n: 2, note: None },
        ] {
            report(state, &child, event);
        }
        state.app.select_session(orchestrator).unwrap();
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));
        ui.find("api · tdd red").unwrap();
    }

    #[test]
    fn the_spec_tab_is_disabled_without_a_workflow() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;

        let mut ui = simulator(view(&fixture.state));
        ui.click("Spec").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
        apply(&mut fixture.state, [Message::SelectTab(Tab::Spec)]);
        assert_eq!(fixture.state.tab, Tab::Session);
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Env);
        assert_eq!(Tab::Session.next(|tab| tab != Tab::Spec), Tab::Env);
    }

    #[test]
    fn a_session_with_a_workflow_enables_the_spec_tab() {
        let mut fixture = at_the_plan();

        let mut ui = simulator(view(&fixture.state));
        ui.click("Spec").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::SelectTab(Tab::Spec)]);
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Spec);
        apply(&mut fixture.state, [Message::Key(BareKey::Tab)]);
        assert_eq!(fixture.state.tab, Tab::Env);
    }

    #[test]
    fn ctrl_digits_select_the_first_four_tabs() {
        let press = |character: &str, code| {
            tab_shortcut(
                &Key::Character(character.into()),
                key::Physical::Code(code),
                Modifiers::COMMAND,
            )
        };

        assert_eq!(press("1", key::Code::Digit1), Some(Tab::Projects));
        assert_eq!(press("2", key::Code::Digit2), Some(Tab::Session));
        assert_eq!(press("3", key::Code::Digit3), Some(Tab::Spec));
        assert_eq!(press("4", key::Code::Digit4), Some(Tab::Env));
        assert_eq!(press("&", key::Code::Digit3), Some(Tab::Spec));
        assert_eq!(press("'", key::Code::Digit4), Some(Tab::Env));
        assert_eq!(press("6", key::Code::Digit6), None);
    }

    #[test]
    fn opening_the_spec_tab_reads_the_plan_in_the_background() {
        let mut fixture = at_the_plan();
        let state = &mut fixture.state;

        apply(state, [Message::SelectTab(Tab::Spec)]);

        assert_eq!(state.tab, Tab::Spec);
        let session = fixture.session.clone();
        assert!(matches!(
            state.flow.document(&session, "plan"),
            Some(DocumentState::Loading)
        ));
        let mut ui = simulator(view(state));
        ui.find(READING).unwrap();
        drop(ui);

        let read = read_message(
            state,
            "plan",
            Ok("# Worktree support — implementation plan\n\nBody".into()),
        );
        apply(state, [read]);

        let at = superpowers(state).plan.unwrap().at;
        let mut ui = simulator(view(state));
        ui.find("Worktree support — implementation plan").unwrap();
        ui.find(format!("rev 1 · {}", clock::local_time(at)).as_str())
            .unwrap();
        ui.find("Body").unwrap();
        assert!(ui.find(READING).is_err());
    }

    #[test]
    fn a_documents_code_block_offers_no_copy() {
        let mut fixture = at_the_plan();
        let state = &mut fixture.state;
        apply(state, [Message::SelectTab(Tab::Spec)]);
        let read = read_message(
            state,
            "plan",
            Ok("# Plan\n\n```sh\ncargo test\n```\n".into()),
        );
        apply(state, [read]);

        let mut ui = simulator(view(state));
        let code = ui.find("cargo test").unwrap().bounds();
        ui.point_at(code.center());

        assert!(ui.find(crate::prose::COPY).is_err());
    }

    #[test]
    fn a_missing_document_reads_as_not_found() {
        let mut fixture = at_the_plan();
        let state = &mut fixture.state;
        apply(state, [Message::SelectTab(Tab::Spec)]);
        let path = state.app.session_view().unwrap().cwd.join("plans/p.md");

        apply(
            state,
            [read_message(state, "plan", Err(ReadFailure::NotFound))],
        );
        let mut ui = simulator(view(state));
        ui.find(format!("not found at {}", path.display()).as_str())
            .unwrap();
        // Without a heading to name it, the document is named after its file.
        ui.find("p.md").unwrap();
        drop(ui);

        apply(
            state,
            [read_message(
                state,
                "plan",
                Err(ReadFailure::Other("Permission denied".into())),
            )],
        );
        let mut ui = simulator(view(state));
        ui.find(format!("cannot read {}: Permission denied", path.display()).as_str())
            .unwrap();
    }

    #[test]
    fn a_document_not_reported_yet_says_so() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(state, &session, SuperpowersV7Event::StartBrainstorming);
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));
        ui.find("no design reported yet").unwrap();
        drop(ui);
        apply(state, [Message::Flow(FlowMessage::Select("plan".into()))]);
        let mut ui = simulator(view(state));
        ui.find("no plan reported yet").unwrap();
    }

    #[test]
    fn the_story_list_shows_without_a_file() {
        use partitur_core::workflow::bmad_v6_12::{EpicPlan, Event, RunPath, StoryRef};

        let mut fixture = crate::test_support::orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let state = &mut fixture.state;
        let stories = (1..=3)
            .map(|n| StoryRef {
                id: format!("1.{n}"),
                title: format!("Story 1.{n}"),
            })
            .collect();
        for event in [
            Event::StartRun {
                topic: "Invoices".into(),
                path: RunPath::Epic,
            },
            Event::PlanStories {
                epics: vec![EpicPlan {
                    id: "1".into(),
                    title: "Epic 1".into(),
                    stories,
                }],
            },
            Event::StartStory {
                id: "1.2".into(),
                path: None,
                persona: None,
            },
        ] {
            deliver_tool(
                state,
                orchestrator.clone(),
                PartiturTool::Workflow(event.into()),
            );
        }
        apply(state, [Message::SelectTab(Tab::Spec)]);
        let mut ui = simulator(view(state));
        // The rail's loop opens the list of its stories.
        ui.click("build").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [Message::Flow(FlowMessage::Open("stories".into()))]
        );
        apply(state, messages);

        let mut ui = simulator(view(state));

        ui.find("stories").unwrap();
        for n in 1..=3 {
            ui.find(format!("Story 1.{n}").as_str()).unwrap();
        }
        assert!(ui.find("no stories reported yet").is_err());
        assert!(ui.find("refresh").is_err());
        assert!(ui.find(READING).is_err());
        assert!(state.flow.document(&orchestrator, "stories").is_none());
    }

    #[test]
    fn the_plan_shows_every_task_then_the_checkpoints() {
        let mut fixture = at_the_plan();
        let state = &mut fixture.state;
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));

        ui.find("Tasks").unwrap();
        for n in 1..=11 {
            ui.find(format!("Task {n}").as_str()).unwrap();
            ui.find(format!("src/{n}.rs").as_str()).unwrap();
        }
        ui.find("checkpoints after task 3, 6, 9").unwrap();
    }

    #[test]
    fn a_plan_without_checkpoints_names_none() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        let tasks = (1..=12)
            .map(|n| PlannedTask {
                n,
                title: format!("Task {n}"),
                files: Vec::new(),
            })
            .collect();
        report(
            state,
            &session,
            SuperpowersV7Event::RequestPlanApproval {
                path: PathBuf::from("plans/p.md"),
                tasks,
                checkpoints: Vec::new(),
            },
        );
        end_turn(state, &session);
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));

        ui.find("12 tasks").unwrap();
        ui.find("Task 12").unwrap();
        assert!(ui.find("checkpoints after task").is_err());
    }

    #[test]
    fn finished_tasks_carry_a_done_pill() {
        let mut fixture = at_the_plan();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        state.app.approve_gate(session.clone()).unwrap();
        report(
            state,
            &session,
            SuperpowersV7Event::StartExecution {
                mode: partitur_core::ExecutionMode::Inline,
            },
        );
        for n in 1..=2 {
            report(
                state,
                &session,
                SuperpowersV7Event::StartTask { n, note: None },
            );
            report(
                state,
                &session,
                SuperpowersV7Event::FinishTask { n, note: None },
            );
        }
        report(
            state,
            &session,
            SuperpowersV7Event::StartTask { n: 3, note: None },
        );
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));

        assert_eq!(crate::test_support::shown(&mut ui, "done"), 2);
        ui.find("task 3 of 11").unwrap();
        ui.find("PLAN · approved").unwrap();
    }

    #[test]
    fn a_document_tells_where_it_stands_under_its_title() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(state, &session, SuperpowersV7Event::StartBrainstorming);
        report(
            state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        end_turn(state, &session);
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));
        ui.find("DESIGN · gate").unwrap();
        ui.find("docs/design.md").unwrap();
        // The steps without a document tell nothing on this tab.
        assert!(ui.find("BRAINSTORM").is_err());
        assert!(ui.find("merge or PR").is_err());
        drop(ui);

        state.app.approve_gate(session.clone()).unwrap();
        request_plan(state, &session);
        end_turn(state, &session);
        let mut ui = simulator(view(state));
        ui.find("PLAN · gate").unwrap();
        ui.find("11 tasks · 3 checkpoints").unwrap();
        // Only the document shown tells where it stands; the rail leads to the others.
        assert!(ui.find("DESIGN · approved").is_err());
        ui.click("design").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [Message::Flow(FlowMessage::Open("design".into()))]
        );
        apply(state, messages);
        let workflow = state.app.session_view().unwrap().workflow.unwrap();
        assert_eq!(
            state.flow.selected(&session, &workflow),
            Some("design".to_owned())
        );
        let mut ui = simulator(view(state));
        ui.find("DESIGN · approved").unwrap();
        assert!(ui.find("PLAN · gate").is_err());
    }

    #[test]
    fn only_steps_with_a_document_can_be_clicked() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(state, &session, SuperpowersV7Event::StartBrainstorming);
        report(
            state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        end_turn(state, &session);
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));
        for step in ["brainstorm", "execute", "finish"] {
            ui.click(step).unwrap();
        }
        assert_eq!(ui.into_messages().count(), 0);
    }

    #[test]
    fn the_rail_tells_the_outcome() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(
            state,
            &session,
            SuperpowersV7Event::FinishSession {
                outcome: partitur_core::Outcome::Merged,
            },
        );
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));

        ui.find("merged").unwrap();
    }

    #[test]
    fn the_gate_bar_approves_and_requests_changes() {
        let mut fixture = at_the_plan();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(&fixture.state));
        ui.find("approval is written to the transcript · execution starts with task 1")
            .unwrap();
        ui.find("Open in editor").unwrap();
        ui.click("Request changes").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::RequestChanges)]);
        apply(&mut fixture.state, messages);
        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(
            composer_of(&fixture.state).prompt.text(),
            "Changes to the plan: "
        );

        let mut fixture = at_the_plan();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Spec)]);
        let mut ui = simulator(view(&fixture.state));
        ui.click("Approve plan").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Approve)]);
        apply(&mut fixture.state, messages);
        assert!(status(&fixture.state).gate.is_none());
        let mut ui = simulator(view(&fixture.state));
        assert!(ui.find("Request changes").is_err());

        let mut fixture = at_the_plan();
        apply(
            &mut fixture.state,
            [Message::SelectTab(Tab::Spec), Message::Key(BareKey::Enter)],
        );
        assert!(status(&fixture.state).gate.is_none());
        assert_eq!(fixture.state.tab, Tab::Spec);
    }

    #[test]
    fn a_checkpoint_has_no_document_to_open() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(
            state,
            &session,
            SuperpowersV7Event::StartExecution {
                mode: partitur_core::ExecutionMode::Inline,
            },
        );
        report(
            state,
            &session,
            SuperpowersV7Event::ReachCheckpoint { after_task: 3 },
        );
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));

        ui.find("· waiting for your approval").unwrap();
        ui.find("Continue").unwrap();
        ui.find("approval is written to the transcript · execution continues")
            .unwrap();
        assert!(ui.find("Open in editor").is_err());
    }

    #[test]
    fn the_design_gate_tells_what_comes_next() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        report(
            state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(state));

        ui.find("approval is written to the transcript · the plan is written next")
            .unwrap();
        // The turn still runs, so the gate cannot be approved yet.
        ui.click("Approve design").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
    }

    #[test]
    fn the_spec_tab_gives_way_to_the_session_tab_for_a_session_without_a_workflow() {
        let mut fixture = at_the_plan();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Spec)]);
        let project = fixture
            .state
            .app
            .tree()
            .projects
            .first()
            .map(|project| project.id.clone())
            .unwrap();
        let other = fixture
            .state
            .app
            .new_session(project, partitur_core::Scope::Project)
            .unwrap();

        apply(&mut fixture.state, [Message::Tick]);

        assert_eq!(fixture.state.app.current_session(), Some(other));
        assert_eq!(fixture.state.tab, Tab::Session);
    }

    #[test]
    fn an_archived_session_cannot_ask_for_changes() {
        let mut fixture = at_the_plan();
        let session = fixture.session.clone();
        fixture.state.app.archive(session).unwrap();
        apply(&mut fixture.state, [Message::SelectTab(Tab::Spec)]);

        let mut ui = simulator(view(&fixture.state));
        ui.find("Request changes").unwrap();
        ui.click("Request changes").unwrap();
        ui.click("Approve plan").unwrap();
        ui.click("Open in editor").unwrap();

        assert_eq!(
            ui.into_messages().collect::<Vec<_>>(),
            [Message::Flow(FlowMessage::OpenInEditor)]
        );
    }

    #[test]
    fn enter_on_the_spec_tab_never_approves_a_split() {
        let mut fixture = crate::test_support::orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let state = &mut fixture.state;
        let id = partitur_core::ProposalId::new();
        crate::test_support::feed(
            state,
            &orchestrator,
            partitur_core::TranscriptRecord::ChildrenProposed {
                id: id.clone(),
                children: vec![partitur_core::ProposedChild {
                    suggested: partitur_core::Suggested::default(),
                    repository: partitur_core::RepositoryId::try_from("web").unwrap(),
                    prompt: "Add the page".into(),
                    title: "Web page".into(),
                    title_source: partitur_core::TitleSource::Given,
                    base: None,
                }],
            },
        );
        // The gate opens while the turn still runs, so it cannot be approved.
        report(
            state,
            &orchestrator,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        let undecided = |state: &State| {
            state.app.session_view().unwrap().entries.iter().any(|entry| {
                matches!(
                    entry,
                    partitur_core::Entry::Proposal { id: shown, decision: None, .. } if *shown == id
                )
            })
        };
        let before = fixture.backend.calls();

        apply(
            state,
            [Message::SelectTab(Tab::Spec), Message::Key(BareKey::Enter)],
        );

        assert_eq!(state.tab, Tab::Spec);
        assert!(undecided(state));
        assert_eq!(fixture.backend.calls(), before);
        assert!(status(state).gate.is_some());

        // On the Session tab, where the split is shown, the open gate keeps Enter off it too.
        apply(
            state,
            [
                Message::SelectTab(Tab::Session),
                Message::Key(BareKey::Enter),
            ],
        );
        assert!(undecided(state));
        assert_eq!(fixture.backend.calls(), before);
    }

    #[test]
    fn the_orchestrator_opens_a_childs_document() {
        use partitur_core::workflow::bmad_v6_12::{DocKind, Event, RunPath};

        let mut fixture = crate::test_support::orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let child = fixture.child.clone();
        let state = &mut fixture.state;
        let start_run = Event::StartRun {
            topic: "Invoices".into(),
            path: RunPath::Epic,
        };
        deliver_tool(
            state,
            orchestrator.clone(),
            PartiturTool::Workflow(start_run.into()),
        );
        let prd = Event::RequestDocumentApproval {
            doc: DocKind::Prd,
            path: PathBuf::from("docs/prd.md"),
        };
        deliver_tool(state, child.clone(), PartiturTool::Workflow(prd.into()));
        state.app.select_session(child.clone()).unwrap();
        let expected = state.app.session_view().unwrap().cwd.join("docs/prd.md");
        state.app.select_session(orchestrator.clone()).unwrap();
        apply(state, [Message::SelectTab(Tab::Spec)]);

        let key = format!("{child}/document");
        let mut ui = simulator(view(state));
        // No step of the orchestrator's rail opens a child's document, so it has a button.
        ui.click("API endpoint · prd").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Select(key.clone()))]);
        apply(state, messages);
        assert!(matches!(
            state.flow.document(&orchestrator, &key),
            Some(DocumentState::Loading)
        ));

        let read = read_message(state, &key, Ok("# Invoices PRD\n\nBody".into()));
        let Message::Flow(FlowMessage::Read { path, .. }) = &read else {
            panic!("not a read: {read:?}");
        };
        assert_eq!(path, &expected);
        apply(state, [read]);

        let mut ui = simulator(view(state));
        ui.find("Invoices PRD").unwrap();
        ui.find("Body").unwrap();
    }
}
