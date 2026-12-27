//! The Env tab: what shaped the selected session.
//!
//! Under the session's breadcrumb row sit cards of labelled values. Two share a row:
//! `Instructions` lists the `AGENTS.md` files that apply to the session (each opens in the
//! desktop's default application when clicked, or with the session's `file_opener` when it is on
//! a host, and tells when it was not sent to the agent)
//! and, for a session an orchestrator started, how the orchestrator's first prompt begins;
//! `Backend` names the backend, its command, the folder it runs in (and the host that is on),
//! the model and the
//! reasoning effort, and, while an approved settings proposal waits for the session's turn to
//! end, the pending settings as one line (`pending: <backend> · <model> · <effort> · review
//! <mode> · applies when its turn ends`). Below them, for a session that runs in a repository, `Git` spans the
//! window: the repository, the workspace and the branch the session was made on (or first
//! seen on), what git read of its folder now, and a warning line when it is on another branch
//! or touched files outside its folder. Then `Context` spans the window: how much of its
//! context the session has used, as counts and as a bar, once the agent has reported it. A
//! session that reports a workflow has the flow rail under the breadcrumb, as on the Session
//! tab. An archived session has a banner under them that says when it was archived and
//! restores it.

use iced::widget::Widget as _;

use iced::widget::{Column, Row, Space, Text, button, column, container, row, scrollable, stack};
use iced::{Alignment, Border, Element, Length, Padding, Pixels, Task, Theme};
use partitur_core::{
    EnvViewModel, GitCardView, InstructionFileView, InstructionScope, LiveGit, Machine,
    MachinePath, SessionId, Workspace, head_label,
};

use crate::app::{Message, State};
use crate::controls::usage_fill;
use crate::ellipsis::{keep_end, keep_start};
use crate::theme::Tokens;
use crate::{breadcrumb, flow_rail, home_path, layout, link, style, theme, tokens_label};

/// The space above the first card and below the last.
const MARGIN_Y: f32 = 24.0;

/// The space between two cards, side by side or one below the other.
const CARD_GAP: f32 = 16.0;

/// The room a card keeps around its content: above and below, then left and right.
const CARD_PADDING: [f32; 2] = [14.0, 16.0];

/// The space between a card's heading and the rows under it.
const HEADING_GAP: f32 = 8.0;

/// The space between the heading, the bar and whatever follows in the `Context` card, whose
/// parts are blocks rather than lines of text.
const CONTEXT_GAP: f32 = 10.0;

/// The space between two rows of a card.
const ROW_GAP: f32 = 4.0;

/// The width of the column the labels sit in, so every value of a card starts at the same
/// place.
const LABEL_WIDTH: f32 = 120.0;

/// The space between a label and its value.
const LABEL_GAP: f32 = 12.0;

/// The height of the bar that shows the context usage, in logical pixels.
const BAR_HEIGHT: f32 = 8.0;

/// The parts the context bar is divided into: the filled share is counted in them, so the
/// bar is exact to a thousandth of its width, whatever that is.
const BAR_PARTS: u16 = 1000;

/// The most characters of the orchestrator's first prompt its row shows: what one line of
/// the card holds in a window of the usual width.
const BRIEF_BUDGET: usize = 48;

/// The most characters of the backend's command and of the session's folder their rows
/// show, which is what fits the value column of a card in a window of the usual width.
const PATH_BUDGET: usize = 44;

/// The id of the context bar, which has no text to find it by.
const USAGE_BAR: &str = "context-usage";

/// An interaction on the Env tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvMessage {
    /// The user clicked an instruction file: it opens in the desktop's default application, or
    /// with the session's `file_opener` when it is on a host.
    Open(MachinePath),
}

/// The Env tab for the selected `session`, whose environment is `model` and whose machine has
/// the home folder `home`, with the flow rail
/// under the breadcrumb when the session reports a workflow (its approve button enabled when
/// `approvable`, its colours those of `tokens`, the token set of the active theme), and the
/// banner that restores it under them when it is archived.
///
/// The element owns what it shows, so it does not borrow `model`, which the caller builds
/// afresh for every frame. A model or effort the backend does not offer reads "default".
pub fn view<'a>(
    session: &SessionId,
    model: &EnvViewModel,
    home: Option<&MachinePath>,
    approvable: bool,
    tokens: &Tokens,
) -> Element<'a, Message> {
    let remark = [
        Text::new("·").size(theme::SMALL).style(style::dim).boxed(),
        Text::new("what shaped this session")
            .size(theme::SMALL)
            .style(style::muted)
            .boxed(),
    ];
    let cards = column![side_by_side(instructions(model), backend(model, home)),].spacing(CARD_GAP);
    let cards = match &model.git {
        Some(card) => cards.push(git_card(card, &model.cwd, home)),
        None => cards,
    }
    .push(context(model.usage));
    let mut page = column![breadcrumb::breadcrumb(&model.breadcrumb, remark)];
    if let Some(workflow) = &model.workflow {
        page = page.push(flow_rail::rail(workflow, None, approvable, tokens));
    }
    if let Some(archived) = model.archived {
        page = page.push(layout::archived_banner(session, archived));
    }
    let cards = layout::framed(cards, Padding::ZERO.top(MARGIN_Y).bottom(MARGIN_Y));
    page.push(
        scrollable(cards)
            .smooth_scroll(false)
            .width(Length::Fill)
            .height(Length::Fill)
            .boxed(),
    )
    .boxed()
}

/// Applies `message` to the Env tab and returns the follow-up work: a clicked file is opened
/// on a thread of its own, in its default application or, on a host, with the session's
/// `file_opener` (see [`link::open_of`]), and the error bar tells when that cannot be started.
pub(crate) fn update(state: &mut State, message: EnvMessage) -> Task<Message> {
    match message {
        EnvMessage::Open(path) => match state.app.current_session() {
            Some(session) => link::open_of(state, &session, path),
            None => Task::none(),
        },
    }
}

/// Two cards in one row, equally wide and both as high as the higher one.
///
/// A row sizes each of its parts by itself, so the cards' surfaces are drawn under the
/// contents instead of around them: the contents give the row its height, and each surface
/// fills its half of that.
fn side_by_side<'a>(
    left: Column<Element<'a, Message>>,
    right: Column<Element<'a, Message>>,
) -> Element<'a, Message> {
    let surface = || {
        container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(style::card)
    };
    let contents = row![left.width(Length::Fill), right.width(Length::Fill)].spacing(CARD_GAP);
    let surfaces = row![surface(), surface()]
        .spacing(CARD_GAP)
        .height(Length::Fill);
    stack![contents]
        .push_under(surfaces.boxed())
        .width(Length::Fill)
        .boxed()
}

/// A card's content: `heading` over `body`, with the room a card keeps around them.
fn card<'a>(
    heading: impl iced::widget::Widget<Message> + 'a,
    body: impl iced::widget::Widget<Message> + 'a,
) -> Column<Element<'a, Message>> {
    column![heading.boxed(), body.boxed()]
        .spacing(HEADING_GAP)
        .padding(CARD_PADDING)
}

/// A card's heading.
fn heading(title: &str) -> Text<'_> {
    Text::new(title)
        .size(theme::HEADING)
        .font(theme::UI_SEMIBOLD)
        .line_height(Pixels(theme::LINE_HEIGHT))
}

/// One row of a card: `label` in its column, then `value`.
fn field<'a>(
    label: &'a str,
    value: impl iced::widget::Widget<Message> + 'a,
) -> Element<'a, Message> {
    row![
        prose(label).width(LABEL_WIDTH).style(style::muted),
        value.boxed()
    ]
    .spacing(LABEL_GAP)
    .boxed()
}

/// A line of text in the interface font, as high as every line of a card.
fn prose<'a>(words: impl iced::widget::text::IntoFragment<'a>) -> Text<'a> {
    Text::new(words).line_height(Pixels(theme::LINE_HEIGHT))
}

/// A path, file name, command or count: monospaced and small, on a line as high as the
/// label beside it.
fn mono<'a>(words: impl iced::widget::text::IntoFragment<'a>) -> Text<'a> {
    prose(words).font(theme::MONO).size(theme::SMALL)
}

/// What the `Instructions` card says until the instruction files were first read.
const READING: &str = "reading AGENTS.md…";

/// The `Instructions` card: a row per instruction file, a note that none applies, or, before
/// the files were first read, that they are being read; and for a session an orchestrator
/// started how the orchestrator's first prompt begins.
fn instructions<'a>(model: &EnvViewModel) -> Column<Element<'a, Message>> {
    let mut rows = Column::<Element<'_, Message>>::new().spacing(ROW_GAP);
    if !model.instructions_read {
        rows = rows.push(prose(READING).size(theme::SMALL).style(style::dim).boxed());
    } else if model.instruction_files.is_empty() {
        rows = rows.push(
            prose("No AGENTS.md applies to this session")
                .style(style::muted)
                .boxed(),
        );
    }
    for file in &model.instruction_files {
        rows = rows.push(instruction(file));
    }
    if let Some(brief) = &model.orchestrator_brief {
        rows = rows.push(field(
            "from orchestrator",
            prose(brief_beginning(brief)).style(style::soft),
        ));
    }
    card(heading("Instructions"), rows)
}

/// The row of one instruction file: where it applies as the label, then the file as a
/// button that opens it, then its state unless it was simply sent to the agent.
fn instruction<'a>(file: &InstructionFileView) -> Element<'a, Message> {
    let scope = match file.scope {
        InstructionScope::Global => "global",
        InstructionScope::Repository => "repo",
    };
    let open = button(mono(file_label(&file.path)))
        .padding(0)
        .style(style::soft_link_button)
        .on_press(Message::Env(EnvMessage::Open(file.path.clone())));
    let mut value = Row::<Element<'_, Message>>::new()
        .spacing(8)
        .push(open.boxed());
    if let Some(reason) = &file.skipped_reason {
        value = value.push(
            state(format!("skipped: {reason}"))
                .style(style::ink(|tokens| tokens.failed.fg))
                .boxed(),
        );
    } else if !file.injected {
        value = value.push(state("not injected yet").style(style::muted).boxed());
    }
    field(scope, value)
}

/// What is to tell about an instruction file beside its name: small, and wrapping in the
/// room the name leaves, since the reason a file was skipped can be long.
fn state<'a>(words: impl iced::widget::text::IntoFragment<'a>) -> Text<'a> {
    prose(words).size(theme::SMALL).width(Length::Fill)
}

/// How the interface names the file at `path`: its folder and its name, which tells the
/// project's file from a repository's without the whole path.
fn file_label(path: &MachinePath) -> String {
    let folder = path.parent();
    folder
        .as_ref()
        .and_then(MachinePath::file_name)
        .into_iter()
        .chain(path.file_name())
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// How the orchestrator's first prompt `brief` begins, on one line: the row is a reminder
/// of the prompt, which the session's transcript holds in full.
fn brief_beginning(brief: &str) -> String {
    let line = brief.split_whitespace().collect::<Vec<_>>().join(" ");
    keep_start(&line, BRIEF_BUDGET)
}

/// The `Backend` card: the backend's id and command, the folder the session runs in with
/// the `home` directory shortened and ` on <host>` after it when it is on a host, the model and the
/// reasoning effort, then the line of the settings an approved proposal keeps pending until the
/// session's turn ends, if any.
fn backend<'a>(model: &EnvViewModel, home: Option<&MachinePath>) -> Column<Element<'a, Message>> {
    let command: Element<'a, Message> = match &model.command {
        Some(command) => mono(keep_start(command, PATH_BUDGET))
            .style(style::soft)
            .boxed(),
        None => prose("not configured").style(style::muted).boxed(),
    };
    let folder = keep_end(&home_path::abbreviated(&model.cwd, home), PATH_BUDGET);
    let folder = match model.cwd.machine() {
        Machine::Host(host) => format!("{folder} on {host}"),
        Machine::Local => folder,
    };
    let mut rows = column![
        field("backend", prose(model.backend.clone()).style(style::soft)),
        field("command", command),
        field("folder", mono(folder).style(style::soft)),
        field(
            "model",
            prose(or_default(model.model.as_ref())).style(style::soft)
        ),
        field(
            "effort",
            prose(or_default(model.effort.as_ref())).style(style::soft)
        ),
    ]
    .spacing(ROW_GAP);
    if let Some(pending) = &model.pending {
        rows = rows.push(prose(pending.clone()).style(style::muted).boxed());
    }
    card(heading("Backend"), rows)
}

/// The `Git` card across the window: the repository, the workspace the session was made with
/// and the branch it was made on (or first seen on), what git read of its `folder` now, and
/// a warning line for a changed branch and for files touched outside the folder. Paths are
/// written with the `home` directory shortened.
fn git_card<'a>(
    git: &GitCardView,
    folder: &MachinePath,
    home: Option<&MachinePath>,
) -> Element<'a, Message> {
    let path = |path: &MachinePath| keep_end(&home_path::abbreviated(path, home), PATH_BUDGET);
    let workspace = match &git.workspace {
        Workspace::CheckedOut => "checked out".to_owned(),
        Workspace::NewBranch { .. } => "new branch".to_owned(),
        Workspace::Worktree { path: at, .. } => format!("worktree {}", path(at)),
        Workspace::ExistingBranch { .. } => "existing branch".to_owned(),
        Workspace::WorktreeOnExisting { path: at, .. } => {
            format!("worktree {} · existing branch", path(at))
        }
        Workspace::ExistingWorktree { path: at, .. } => format!("existing worktree {}", path(at)),
    };
    let mut rows = column![
        field(
            "repository",
            prose(git.repository.clone()).style(style::soft)
        ),
        field("workspace", mono(workspace).style(style::soft)),
    ]
    .spacing(ROW_GAP);
    let expected_label = if git.expected_seen {
        "first seen on"
    } else {
        "made on"
    };
    if let Some(made) = made_on(git) {
        rows = rows.push(field(expected_label, mono(made).style(style::soft)));
    }
    let now: Element<'a, Message> = match &git.live {
        LiveGit::NotChecked => prose("not checked").style(style::muted).boxed(),
        LiveGit::Checking => prose("checking…")
            .size(theme::SMALL)
            .style(style::dim)
            .boxed(),
        LiveGit::Read { head, uncommitted } => {
            mono(format!("{} · {uncommitted} uncommitted", head_label(head)))
                .style(style::soft)
                .boxed()
        }
        LiveGit::Failed(reason) => state(format!("git could not read {}: {reason}", path(folder)))
            .style(style::ink(|tokens| tokens.failed.fg))
            .boxed(),
    };
    rows = rows.push(field("now", now));
    if let (Some(current), Some(expected)) = (git.branch_drift(), &git.expected) {
        rows = rows.push(warning(format!(
            "now on {current}, {expected_label} {expected}"
        )));
    }
    if let Some(first) = git.outside.first() {
        let count = git.outside.len();
        let files = if count == 1 { "file" } else { "files" };
        let more = if count > 1 { "…" } else { "" };
        rows = rows.push(warning(format!(
            "touched {count} {files} outside its folder: {}{more}",
            path(first)
        )));
    }
    container(card(heading("Git"), rows))
        .width(Length::Fill)
        .style(style::card)
        .boxed()
}

/// The branch the session was made on and its base, `, fetched` added when the base was
/// fetched first; for a session on an existing branch that branch alone; for a checked-out
/// session the branch first seen. `None` when there is neither.
fn made_on(card: &GitCardView) -> Option<String> {
    match &card.workspace {
        Workspace::NewBranch {
            branch,
            base,
            fetched,
        }
        | Workspace::Worktree {
            branch,
            base,
            fetched,
            ..
        } => {
            let fetched = if *fetched { ", fetched" } else { "" };
            Some(format!("{branch} from {base}{fetched}"))
        }
        Workspace::ExistingBranch { branch }
        | Workspace::WorktreeOnExisting { branch, .. }
        | Workspace::ExistingWorktree { branch, .. } => Some(branch.clone()),
        Workspace::CheckedOut => card.expected.clone(),
    }
}

/// A warning line of the `Git` card, in the colour of what asks the user to look.
fn warning<'a>(words: String) -> Element<'a, Message> {
    prose(words)
        .size(theme::SMALL)
        .width(Length::Fill)
        .style(style::ink(|tokens| tokens.asks_you.fg))
        .boxed()
}

/// The current choice's name, or "default" when the backend offers no such option.
fn or_default(name: Option<&String>) -> String {
    name.map_or_else(|| "default".to_owned(), Clone::clone)
}

/// The `Context` card across the window: the heading with the used and the available
/// tokens of `usage` beside it, over a bar filled with the used share. Before the agent
/// reported a usage there is no bar, and the heading says so.
fn context<'a>(usage: Option<(u64, u64)>) -> Element<'a, Message> {
    let title = |remark: Text<'a>| {
        row![heading("Context"), remark.style(style::muted)]
            .spacing(12)
            .align_y(Alignment::Center)
    };
    let content = match usage {
        Some((used, size)) => column![
            title(mono(tokens_label::usage(used, size))),
            usage_bar(used, size)
        ],
        None => column![title(prose("not reported yet").size(theme::SMALL))],
    };
    container(content.spacing(CONTEXT_GAP).padding(CARD_PADDING))
        .width(Length::Fill)
        .style(style::card)
        .boxed()
}

/// The bar across the `Context` card, filled from the left as far as `used` of `size`
/// tokens reach.
fn usage_bar<'a>(used: u64, size: u64) -> Element<'a, Message> {
    let part = |parts: u16, pick: fn(&Tokens) -> iced::Color| {
        container(Space::new())
            .width(Length::FillPortion(parts))
            .height(BAR_HEIGHT)
            .style(move |theme: &Theme| container::Style {
                background: Some(pick(theme::tokens(theme)).into()),
                border: Border::default().rounded(BAR_HEIGHT / 2.0),
                ..container::Style::default()
            })
    };
    let filled = usage_fill(used, size, BAR_PARTS);
    // The track lies under the whole bar, so its rounded ends show whatever is filled.
    let bar = stack![
        part(BAR_PARTS, |tokens| tokens.track),
        row![
            part(filled, |tokens| tokens.muted_strong),
            Space::new().width(Length::FillPortion(BAR_PARTS.saturating_sub(filled)))
        ]
    ]
    .width(Length::Fill);
    container(bar).id(USAGE_BAR).boxed()
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::{at, at_host};
    use std::fs;

    use crate::test_support::simulator;
    use futures::channel::mpsc;
    use iced::widget::Id;
    use partitur_core::testing::{
        Call, MemoryFiles, MemoryGit, MemoryStore, RecordingBackend, single_claude,
    };
    use partitur_core::{
        App, BackendEvent, BackendSessionId, ConfigCategory, ConfigChoice, ConfigId, ConfigOption,
        ConfigValueId, Folder, GlobalSettings, Head, Scope, StopReason, TranscriptRecord,
    };
    use tempfile::TempDir;

    use super::*;
    use crate::app::{State, Tab, boot, update, view};
    use crate::projects_view::ProjectsMessage;
    use crate::test_support::{
        configure_host, feed, first_output, orchestrated, session_on_host, settle_files,
        state_on_removed_backend, temp_dir, two_backends,
    };

    /// A project folder with an `AGENTS.md` (holding `global`) and the repository `api` with
    /// its own `AGENTS.md`.
    fn project_dir(global: &[u8]) -> TempDir {
        let dir = temp_dir();
        fs::create_dir_all(dir.path().join("api").join(".git")).unwrap();
        fs::write(dir.path().join("AGENTS.md"), global).unwrap();
        fs::write(dir.path().join("api").join("AGENTS.md"), "api only").unwrap();
        dir
    }

    /// A state on the Env tab whose current session runs in the repository `api` of `dir`
    /// and was created by the backend.
    fn repository_session(dir: &TempDir) -> State {
        repository_session_on_git(dir).0
    }

    /// As [`repository_session`], with the fake git the app reads.
    fn repository_session_on_git(dir: &TempDir) -> (State, MemoryGit) {
        let (state, git, _) = repository_session_with(dir);
        (state, git)
    }

    /// As [`repository_session`], with the fake git and the fake files the app reads. The
    /// session's files, which its attaching asked for, have been read.
    fn repository_session_with(dir: &TempDir) -> (State, MemoryGit, MemoryFiles) {
        let (mut state, git, files) = repository_session_reading(dir);
        settle_files(&mut state, &files);
        (state, git, files)
    }

    /// As [`repository_session_with`], with the read of the session's files that its
    /// attaching asked for not answered yet.
    fn repository_session_reading(dir: &TempDir) -> (State, MemoryGit, MemoryFiles) {
        let backend = RecordingBackend::new();
        let git = MemoryGit::new();
        let (backends, default) = single_claude();
        let memory = MemoryStore::new();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(memory.clone());
        let app = App::load(
            Box::new(backend.clone()),
            Box::new(memory.clone()),
            Box::new(memory),
            Box::new(git.clone()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(partitur_core::testing::FixedClock::default()),
        )
        .unwrap();
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        let project =
            partitur_core::testing::open_project(&mut state.app, &files, dir.path()).unwrap();
        let repository = state.app.tree().projects[0].repositories[0].id.clone();
        let session = state
            .app
            .new_session(project, Scope::Repository(repository))
            .unwrap();
        let request = backend
            .calls()
            .iter()
            .find_map(Call::as_new_session)
            .map(|(request, ..)| request)
            .unwrap();
        let created = BackendEvent::SessionCreated {
            request,
            session,
            backend_session: BackendSessionId::new("b-1"),
            config: Vec::new(),
        };
        let _task = update(&mut state, Message::Backend(created));
        state.tab = Tab::Env;
        assert_eq!(state.error, None);
        (state, git, files)
    }

    /// Reports `update` for the current session of `state`, as its backend would.
    fn report(state: &mut State, record: TranscriptRecord) {
        let session = state.app.current_session().unwrap();
        feed(state, &session, record);
    }

    /// The name of the folder `dir`, as the label of a file in it starts.
    fn folder_name(dir: &TempDir) -> String {
        dir.path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    }

    /// An environment with nothing to tell: no instruction files, the backend `claude`
    /// without options, the folder `/work`, no usage, no orchestrator and no Git card.
    fn bare_model() -> EnvViewModel {
        EnvViewModel {
            breadcrumb: vec!["work".into(), "untitled".into()],
            instruction_files: Vec::new(),
            instructions_read: true,
            backend: "claude".into(),
            command: Some("claude-agent-acp".into()),
            model: None,
            effort: None,
            pending: None,
            cwd: at("/work"),
            usage: None,
            orchestrator_brief: None,
            archived: None,
            workflow: None,
            git: None,
        }
    }

    #[test]
    fn the_breadcrumb_row_says_what_the_tab_is_about() {
        let dir = project_dir(b"global rules");
        let state = repository_session(&dir);

        let mut ui = simulator(view(&state));

        ui.find(folder_name(&dir).as_str()).unwrap();
        ui.find("untitled").unwrap();
        ui.find("what shaped this session").unwrap();
        for card in ["Instructions", "Backend", "Context"] {
            ui.find(card).unwrap();
        }
    }

    #[test]
    fn the_env_view_lists_instruction_files_with_their_state() {
        let dir = project_dir(b"global rules");
        let (mut state, _, files) = repository_session_with(&dir);
        let global = format!("{}/AGENTS.md", folder_name(&dir));

        let mut ui = simulator(view(&state));
        ui.find("global").unwrap();
        ui.find(global.as_str()).unwrap();
        ui.find("repo").unwrap();
        ui.find("api/AGENTS.md").unwrap();
        ui.find("not injected yet").unwrap();
        assert!(ui.find("No AGENTS.md applies to this session").is_err());
        drop(ui);

        state.app.submit_prompt("Hello").unwrap();
        settle_files(&mut state, &files);

        // A file that was sent to the agent needs no remark.
        let mut ui = simulator(view(&state));
        ui.find(global.as_str()).unwrap();
        ui.find("api/AGENTS.md").unwrap();
        assert!(ui.find("not injected yet").is_err());
    }

    #[test]
    fn showing_the_env_tab_reads_the_instructions_again() {
        let dir = project_dir(b"global rules");
        let (mut state, _, files) = repository_session_with(&dir);
        let _task = update(&mut state, Message::SelectTab(Tab::Session));
        fs::remove_file(dir.path().join("api").join("AGENTS.md")).unwrap();

        let _task = update(&mut state, Message::SelectTab(Tab::Env));

        // The files shown are the ones read before, until the new read arrives.
        let mut ui = simulator(view(&state));
        ui.find("api/AGENTS.md").unwrap();
        drop(ui);
        settle_files(&mut state, &files);
        let mut ui = simulator(view(&state));
        assert!(ui.find("api/AGENTS.md").is_err());
        ui.find(format!("{}/AGENTS.md", folder_name(&dir)).as_str())
            .unwrap();
    }

    #[test]
    fn a_file_is_named_by_its_folder_and_its_name() {
        assert_eq!(
            file_label(&at("/home/me/shop-app/backend/AGENTS.md")),
            "backend/AGENTS.md"
        );
        assert_eq!(file_label(&at("/AGENTS.md")), "AGENTS.md");
        assert_eq!(file_label(&at("AGENTS.md")), "AGENTS.md");
    }

    #[test]
    fn an_unreadable_instruction_file_shows_why_it_was_skipped() {
        let dir = project_dir(&[0xff, 0xfe, 0xfd]);
        let state = repository_session(&dir);
        let model = state.app.env_view().unwrap();
        let skipped = model
            .instruction_files
            .iter()
            .find_map(|file| file.skipped_reason.clone())
            .unwrap();

        let mut ui = simulator(view(&state));

        ui.find(format!("skipped: {skipped}").as_str()).unwrap();
        ui.find(format!("{}/AGENTS.md", folder_name(&dir)).as_str())
            .unwrap();
        // The readable file of the repository still waits for the first prompt.
        ui.find("api/AGENTS.md").unwrap();
        ui.find("not injected yet").unwrap();
    }

    #[test]
    fn clicking_an_instruction_file_asks_to_open_it() {
        let dir = project_dir(b"global rules");
        let state = repository_session(&dir);
        let path = dir.path().join("api").join("AGENTS.md");

        let mut ui = simulator(view(&state));
        ui.click("api/AGENTS.md").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();

        assert_eq!(messages, [Message::Env(EnvMessage::Open(at(path)))]);
    }

    #[test]
    fn env_open_returns_a_task_and_starts_nothing() {
        let dir = project_dir(b"global rules");
        let mut state = repository_session(&dir);
        let path = dir.path().join("AGENTS.md");

        // The opener starts only once the task runs, off the update loop.
        let task = super::update(&mut state, EnvMessage::Open(at(path)));

        assert!(task.units() > 0);
        assert_eq!(state.error, None);
    }

    #[test]
    fn a_hosts_file_of_the_env_tab_opens_with_the_hosts_opener() {
        let (mut on, _) = session_on_host(Folder::MainCheckout);
        let open = || EnvMessage::Open(at_host("host", "/home/host/partitur/AGENTS.md"));

        assert_eq!(super::update(&mut on.state, open()).units(), 0);
        let told = "set a file opener for host in the settings, under Hosts, to open its files";
        assert_eq!(on.state.error.as_deref(), Some(told));

        let opener = Some("partitur-no-such-opener");
        configure_host(&mut on.state.app, &on.links, opener);
        let Message::Error(error) = first_output(super::update(&mut on.state, open())) else {
            panic!("the opener does not exist");
        };
        let expected = "cannot open /home/host/partitur/AGENTS.md with partitur-no-such-opener: ";
        assert!(error.starts_with(expected), "{error}");
    }

    #[test]
    fn the_folder_of_a_session_on_a_host_names_the_host() {
        let (mut on, _) = session_on_host(Folder::MainCheckout);
        on.state.tab = Tab::Env;

        let folder = std::path::Path::new("~").join("partitur").join("api");
        let mut ui = simulator(view(&on.state));
        ui.find(format!("{} on host", folder.display())).unwrap();
    }

    #[test]
    fn the_instructions_say_they_are_being_read_until_the_first_read_arrives() {
        let dir = temp_dir();
        fs::create_dir_all(dir.path().join("api").join(".git")).unwrap();
        let (mut state, _, files) = repository_session_reading(&dir);

        for mode in [iced::theme::Mode::Light, iced::theme::Mode::Dark] {
            let _task = update(&mut state, Message::SystemTheme(mode));
            let mut ui = simulator(view(&state));
            ui.find(READING).unwrap();
            assert!(ui.find("No AGENTS.md applies to this session").is_err());
        }

        settle_files(&mut state, &files);
        let mut ui = simulator(view(&state));
        assert!(ui.find(READING).is_err());
        ui.find("No AGENTS.md applies to this session").unwrap();
    }

    #[test]
    fn without_instruction_files_the_env_view_says_so() {
        let dir = temp_dir();
        fs::create_dir_all(dir.path().join("api").join(".git")).unwrap();
        let state = repository_session(&dir);

        let mut ui = simulator(view(&state));

        ui.find("No AGENTS.md applies to this session").unwrap();
        assert!(ui.find("global").is_err());
        assert!(ui.find("repo").is_err());
        assert!(ui.find("from orchestrator").is_err());
    }

    #[test]
    fn a_session_an_orchestrator_started_shows_how_its_brief_begins() {
        let mut fixture = orchestrated();
        let state = &mut fixture.state;
        state.tab = Tab::Env;

        // The orchestrator itself was prompted by nobody but the user.
        let mut ui = simulator(view(state));
        assert!(ui.find("from orchestrator").is_err());
        drop(ui);

        let _task = update(state, Message::SelectSession(fixture.child.clone()));
        state.tab = Tab::Env;

        let mut ui = simulator(view(state));
        ui.find("from orchestrator").unwrap();
        ui.find("Add the endpoint").unwrap();
    }

    #[test]
    fn a_long_brief_is_cut_to_one_line() {
        let brief = format!("Add the\n\nendpoint.  {}", "é".repeat(BRIEF_BUDGET));

        let beginning = brief_beginning(&brief);

        // On one line the words before the filler are "Add the endpoint. ": 18 characters.
        let kept = "é".repeat(BRIEF_BUDGET - 18);
        assert_eq!(beginning, format!("Add the endpoint. {kept}…"));
        assert_eq!(brief_beginning("Add the\nendpoint"), "Add the endpoint");
    }

    #[test]
    fn the_backend_card_names_the_backend_its_command_and_the_folder() {
        let dir = project_dir(b"global rules");
        let state = repository_session(&dir);
        let folder = home_path::abbreviated(&at(dir.path().join("api")), None);

        let mut ui = simulator(view(&state));

        for label in ["backend", "command", "folder", "model", "effort"] {
            ui.find(label).unwrap();
        }
        ui.find("claude").unwrap();
        ui.find("claude-agent-acp").unwrap();
        ui.find(keep_end(&folder, PATH_BUDGET).as_str()).unwrap();
        // Without options from the backend, model and effort are its defaults.
        ui.find("default").unwrap();
    }

    #[test]
    fn the_backend_card_names_the_model_and_the_effort_in_effect() {
        let dir = project_dir(b"global rules");
        let mut state = repository_session(&dir);
        let picker = |id: &str, category, current: &str| ConfigOption {
            id: ConfigId::new(id),
            name: id.into(),
            category,
            current: ConfigValueId::new(current),
            choices: vec![ConfigChoice {
                id: ConfigValueId::new(current),
                name: current.to_uppercase(),
            }],
        };
        report(
            &mut state,
            TranscriptRecord::ConfigOptions(vec![
                picker("model", ConfigCategory::Model, "opus"),
                picker("effort", ConfigCategory::Effort, "high"),
            ]),
        );

        let mut ui = simulator(view(&state));

        ui.find("OPUS").unwrap();
        ui.find("HIGH").unwrap();
        assert!(ui.find("default").is_err());
    }

    #[test]
    fn the_backend_card_shows_pending_settings_as_one_line() {
        let line =
            "pending: work · gpt · agent default · review at_end · applies when its turn ends";
        let mut model = bare_model();
        let none: Element<'_, Message> = backend(&model, None).boxed();
        let mut ui = simulator(none);
        assert!(ui.find(line).is_err());
        drop(ui);

        model.pending = Some(line.into());
        let pending: Element<'_, Message> = backend(&model, None).boxed();
        let mut ui = simulator(pending);
        ui.find(line).unwrap();
    }

    #[test]
    fn the_folder_is_written_from_the_home_directory_and_keeps_its_end() {
        let mut model = bare_model();
        model.cwd = at("/home/me/shop");
        let near: Element<'_, Message> = backend(&model, Some(&at("/home/me"))).boxed();
        let mut ui = simulator(near);
        ui.find(format!("~{}shop", std::path::MAIN_SEPARATOR).as_str())
            .unwrap();
        drop(ui);

        model.cwd = at(format!("/home/me/{}/shop", "d".repeat(PATH_BUDGET)));
        model.command = Some(format!("agent {}", "x".repeat(PATH_BUDGET)));
        let far: Element<'_, Message> = backend(&model, Some(&at("/home/me"))).boxed();
        let mut ui = simulator(far);
        let kept = "d".repeat(PATH_BUDGET - "/shop".len());
        ui.find(format!("…{kept}/shop").as_str()).unwrap();
        // A command is read from its start, so that is what a long one keeps.
        let kept = "x".repeat(PATH_BUDGET - "agent ".len());
        ui.find(format!("agent {kept}…").as_str()).unwrap();
    }

    #[test]
    fn the_env_tab_shows_the_backend_command_or_not_configured() {
        let dir = temp_dir();
        let (backends, default) = two_backends();
        let memory = MemoryStore::new();
        let files =
            partitur_core::testing::MemoryFiles::on_disk().with_settings_from(memory.clone());
        let app = App::load(
            Box::new(RecordingBackend::new()),
            Box::new(memory.clone()),
            Box::new(memory),
            Box::new(MemoryGit::new()),
            Box::new(files.clone()),
            backends,
            default,
            GlobalSettings::default(),
            Box::new(partitur_core::testing::FixedClock::default()),
        )
        .unwrap();
        let mut state = boot(app, mpsc::unbounded().1, mpsc::unbounded().1).0;
        let project =
            partitur_core::testing::open_project(&mut state.app, &files, dir.path()).unwrap();
        state.app.new_session(project, Scope::Project).unwrap();
        state.tab = Tab::Env;

        let mut ui = simulator(view(&state));
        ui.find("claude-main").unwrap();
        ui.find("claude-main-acp").unwrap();
        assert!(ui.find("not configured").is_err());
        drop(ui);

        let mut state = state_on_removed_backend(&dir);
        state.tab = Tab::Env;
        let mut ui = simulator(view(&state));
        ui.find("gone").unwrap();
        ui.find("not configured").unwrap();
        assert!(ui.find("gone-acp").is_err());
    }

    #[test]
    fn the_context_card_shows_the_usage_once_the_agent_reported_it() {
        let dir = project_dir(b"global rules");
        let mut state = repository_session(&dir);

        let mut ui = simulator(view(&state));
        ui.find("Context").unwrap();
        ui.find("not reported yet").unwrap();
        assert!(ui.find(Id::new(USAGE_BAR)).is_err());
        drop(ui);

        report(
            &mut state,
            TranscriptRecord::Usage {
                used: 41_260,
                size: 200_000,
            },
        );

        let mut ui = simulator(view(&state));
        ui.find("Context").unwrap();
        ui.find("41k / 200k").unwrap();
        ui.find(Id::new(USAGE_BAR)).unwrap();
        assert!(ui.find("not reported yet").is_err());
    }

    #[test]
    fn a_usage_without_a_context_size_leaves_the_bar_empty() {
        let mut model = bare_model();
        model.usage = Some((1200, 0));

        let mut ui = simulator(context(model.usage));

        ui.find("1k / 0").unwrap();
        ui.find(Id::new(USAGE_BAR)).unwrap();
    }

    #[test]
    fn the_env_tab_shows_the_banner_for_an_archived_session() {
        let dir = project_dir(b"global rules");
        let mut state = repository_session(&dir);
        let session = state.app.current_session().unwrap();
        {
            let mut ui = simulator(view(&state));
            assert!(ui.find(Id::new("banner-restore")).is_err());
        }
        state.app.archive(session.clone()).unwrap();
        let mark = state.app.env_view().unwrap().archived.unwrap();

        let mut ui = simulator(view(&state));
        ui.find(format!("Archived {}", partitur_core::day_month(mark.at)).as_str())
            .unwrap();
        ui.click(Id::new("banner-restore")).unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [Message::Projects(ProjectsMessage::Restore(session))]
        );
    }

    /// The Git card of a session in the worktree `/home/me/api-feat-x` on `feat/x`, made from
    /// `main` after a fetch, with `live` read from git.
    fn worktree_card(live: LiveGit) -> GitCardView {
        GitCardView {
            repository: "api".into(),
            workspace: Workspace::Worktree {
                branch: "feat/x".into(),
                base: "main".into(),
                fetched: true,
                path: at("/home/me/api-feat-x"),
            },
            expected: Some("feat/x".into()),
            expected_seen: false,
            live,
            outside: Vec::new(),
        }
    }

    /// The card drawn for a session in `/home/me/api-feat-x`, the home folder `/home/me`.
    fn drawn(card: &GitCardView) -> Element<'static, Message> {
        git_card(card, &at("/home/me/api-feat-x"), Some(&at("/home/me")))
    }

    fn feat_x_read() -> LiveGit {
        LiveGit::Read {
            head: Head::Branch("feat/x".into()),
            uncommitted: 2,
        }
    }

    #[test]
    fn the_git_card_names_the_repository_workspace_and_branches() {
        let card = worktree_card(feat_x_read());
        let mut ui = simulator(drawn(&card));

        for label in ["Git", "repository", "workspace", "made on", "now"] {
            ui.find(label).unwrap();
        }
        ui.find("api").unwrap();
        ui.find(format!("worktree ~{}api-feat-x", std::path::MAIN_SEPARATOR).as_str())
            .unwrap();
        ui.find("feat/x from main, fetched").unwrap();
        ui.find("feat/x · 2 uncommitted").unwrap();
        assert!(ui.find("now on").is_err());
    }

    #[test]
    fn the_git_card_names_a_new_branch_and_a_checked_out_repository() {
        let mut card = worktree_card(feat_x_read());
        card.workspace = Workspace::NewBranch {
            branch: "feat/x".into(),
            base: "main".into(),
            fetched: false,
        };
        let mut ui = simulator(drawn(&card));
        ui.find("new branch").unwrap();
        ui.find("feat/x from main").unwrap();
        drop(ui);

        card.workspace = Workspace::CheckedOut;
        card.expected = None;
        let mut ui = simulator(drawn(&card));
        ui.find("checked out").unwrap();
        assert!(ui.find("made on").is_err());
    }

    #[test]
    fn the_git_card_names_existing_branches_and_worktrees() {
        let worktree = at("/home/me/api-feat-x");
        let shown = format!("~{}api-feat-x", std::path::MAIN_SEPARATOR);
        let mut card = worktree_card(feat_x_read());

        card.workspace = Workspace::ExistingBranch {
            branch: "feat/x".into(),
        };
        let mut ui = simulator(drawn(&card));
        ui.find("existing branch").unwrap();
        ui.find("feat/x").unwrap();
        drop(ui);

        card.workspace = Workspace::WorktreeOnExisting {
            branch: "feat/x".into(),
            path: worktree.clone(),
        };
        let mut ui = simulator(drawn(&card));
        ui.find(format!("worktree {shown} · existing branch").as_str())
            .unwrap();
        drop(ui);

        card.workspace = Workspace::ExistingWorktree {
            branch: "feat/x".into(),
            path: worktree,
        };
        let mut ui = simulator(drawn(&card));
        ui.find(format!("existing worktree {shown}").as_str())
            .unwrap();
    }

    #[test]
    fn the_git_card_says_checking_while_git_reads() {
        let mut ui = simulator(drawn(&worktree_card(LiveGit::Checking)));
        ui.find("checking…").unwrap();
    }

    #[test]
    fn the_git_card_says_when_git_was_not_read() {
        let mut ui = simulator(drawn(&worktree_card(LiveGit::NotChecked)));
        ui.find("not checked").unwrap();
    }

    #[test]
    fn the_git_card_warns_about_a_switched_branch() {
        let card = worktree_card(LiveGit::Read {
            head: Head::Branch("main".into()),
            uncommitted: 0,
        });
        let mut ui = simulator(drawn(&card));
        ui.find("main · 0 uncommitted").unwrap();
        ui.find("now on main, made on feat/x").unwrap();
    }

    #[test]
    fn a_detached_head_is_named_by_its_commit() {
        let card = worktree_card(LiveGit::Read {
            head: Head::Detached("abc1234def".into()),
            uncommitted: 0,
        });
        let mut ui = simulator(drawn(&card));
        ui.find("(detached at abc1234) · 0 uncommitted").unwrap();
        ui.find("now on (detached at abc1234), made on feat/x")
            .unwrap();
    }

    #[test]
    fn a_checked_out_baseline_is_labelled_first_seen() {
        let mut card = worktree_card(LiveGit::Read {
            head: Head::Branch("main".into()),
            uncommitted: 0,
        });
        card.workspace = Workspace::CheckedOut;
        card.expected = Some("dev".into());
        card.expected_seen = true;
        let mut ui = simulator(drawn(&card));
        ui.find("first seen on").unwrap();
        ui.find("dev").unwrap();
        ui.find("now on main, first seen on dev").unwrap();
    }

    #[test]
    fn the_git_card_warns_about_files_outside_the_folder() {
        let mut card = worktree_card(feat_x_read());
        card.outside = vec![at("/home/me").join("web").join("a.rs")];
        let mut ui = simulator(drawn(&card));
        ui.find(
            format!(
                "touched 1 file outside its folder: ~{0}web{0}a.rs",
                std::path::MAIN_SEPARATOR
            )
            .as_str(),
        )
        .unwrap();
        drop(ui);

        card.outside.push(at("/srv/b.rs"));
        let mut ui = simulator(drawn(&card));
        ui.find(
            format!(
                "touched 2 files outside its folder: ~{0}web{0}a.rs…",
                std::path::MAIN_SEPARATOR
            )
            .as_str(),
        )
        .unwrap();
    }

    #[test]
    fn a_failed_check_says_why() {
        let mut ui = simulator(drawn(&worktree_card(LiveGit::Failed("boom".into()))));
        ui.find(
            format!(
                "git could not read ~{}api-feat-x: boom",
                std::path::MAIN_SEPARATOR
            )
            .as_str(),
        )
        .unwrap();
    }

    #[test]
    fn the_env_tab_shows_the_git_card_of_a_repository_session_only() {
        let dir = project_dir(b"global rules");
        let state = repository_session(&dir);
        let mut ui = simulator(view(&state));
        ui.find("repository").unwrap();
        drop(ui);

        let mut ui = simulator(crate::env_view::view(
            &state.app.current_session().unwrap(),
            &bare_model(),
            None,
            false,
            theme::tokens_for(state.mode),
        ));
        assert!(ui.find("repository").is_err());
    }

    #[test]
    fn selecting_the_env_tab_asks_git_about_the_session() {
        let dir = project_dir(b"global rules");
        let (mut state, git) = repository_session_on_git(&dir);
        state.tab = Tab::Session;

        let _task = update(&mut state, Message::SelectTab(Tab::Env));
        assert_eq!(git.waiting(), 1);
        let _ = git.answer();

        let _task = update(&mut state, Message::SelectTab(Tab::Session));
        report(&mut state, TranscriptRecord::TurnEnded(StopReason::EndTurn));
        assert_eq!(git.waiting(), 0);
        let _task = update(&mut state, Message::SelectTab(Tab::Env));
        report(&mut state, TranscriptRecord::TurnEnded(StopReason::EndTurn));
        assert_eq!(git.waiting(), 2);
    }
}
