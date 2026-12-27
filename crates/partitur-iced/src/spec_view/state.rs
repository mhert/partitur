//! What the user does about the current session's workflow: approving the gate it waits
//! at, asking for changes instead, and reading the documents it reported, such as its design
//! and its plan.
//!
//! Approving sends the gate's fixed approval prompt, from the rail's button, the Spec tab's
//! gate bar or with Enter on the Session and Spec tabs. It is offered only while the
//! session waits at a gate, is not in a turn and is not archived, as the core tells it;
//! otherwise Enter does nothing while a gate is open, so a proposed split is never approved
//! in its place. Without a gate, Enter does on the Session tab what it always does there, and
//! nothing on the Spec tab. Asking for changes shows the Session tab with the prompt box
//! holding the start of the request, such as `Changes to the plan: `, before any draft the
//! box held, the cursor at the end and the focus in the box. The gate closes once that
//! prompt is sent, as it does for any prompt the session is sent.
//!
//! The documents the session reported are read for the Spec tab through the files port and
//! parsed on a thread of their own (`document-parser`), so neither a slow disk nor a long
//! document holds up the window. Bare URLs and paths that exist, looked for as a click would
//! and asked of the files port as well, become links there.
//! A document is read again whenever the agent reports a new revision of it, or the
//! user asks to refresh it; until the text arrives the document is shown as being read. A
//! path is taken relative to the session's working folder unless it is absolute. A text that
//! arrives for a revision or a path the session no longer reports is dropped. Opening a
//! document in the editor hands it to the desktop's opener, in the background as well, and a
//! link clicked in a document opens in the application's process environment: a web link
//! with the session's `link_opener`, a file or folder with its `file_opener`, a relative path
//! looked for in the document's folder before the working folder.

use std::collections::HashMap;

use iced::Task;
use iced::widget::markdown;
use partitur_core::{
    FilesAnswer, FilesAnswers, FilesError, FilesQuery, MachinePath, ReportedDoc, SessionId,
    SessionViewModel, WorkflowView, linkify,
};

use crate::app::{self, Message, State, Tab};
use crate::background::off_loop;
use crate::lookups::{self, Lookup};
use crate::{link, projects_view, session_view};

/// A document as its reader hands it over: its title and its Markdown, parsed already.
#[derive(Debug, Clone)]
pub struct Parsed {
    /// The text it was parsed from.
    text: String,
    /// Its first `# ` heading, or its file name.
    title: String,
    /// Its Markdown without the title's heading.
    items: Vec<markdown::Item>,
}

impl Parsed {
    /// Parses `text`, read from `path`, taking its title out of the Markdown. Bare URLs, and
    /// paths that `found` holds under one of `bases` (written from `home` with `~`), become
    /// links. Nothing here looks at the disk: `found` is what the files port found.
    pub(crate) fn new(
        text: String,
        path: &MachinePath,
        bases: &[MachinePath],
        home: Option<&MachinePath>,
        found: &[MachinePath],
    ) -> Self {
        let title = document_title(&text, path);
        let linked = linkify(&without_title(&text), true, home, &mut |candidate| {
            Some(
                bases
                    .iter()
                    .any(|base| lookups::holds(found, &base.join(candidate))),
            )
        });
        let items = markdown::Content::parse(&linked).items().to_vec();
        Self { text, title, items }
    }
}

/// The parsed Markdown follows from the text and the title, so those two tell documents
/// apart; the parsed items cannot be compared.
impl PartialEq for Parsed {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && self.title == other.title
    }
}

/// Why a document could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadFailure {
    /// There is no file at its path.
    NotFound,
    /// The file is there but cannot be read, for the reason given.
    Other(String),
}

/// An interaction with the current session's workflow.
#[derive(Debug, Clone, PartialEq)]
pub enum FlowMessage {
    /// The user approved the gate the session waits at.
    Approve,
    /// The user asked for changes to what the gate offers instead of approving it.
    RequestChanges,
    /// The user asked to see the document of this key on the Spec tab.
    Open(String),
    /// The user picked the document of this key in the row of a session's children's documents.
    Select(String),
    /// The user asked to read the shown document again.
    Refresh,
    /// The user asked to open the document the gate offers in their editor.
    OpenInEditor,
    /// A document was read in the background.
    Read {
        /// The session that reported the document.
        session: SessionId,
        /// The key of the document it is.
        doc: String,
        /// Where it was read from.
        path: MachinePath,
        /// The revision it was read for.
        rev: u32,
        /// It parsed, or why it could not be read.
        result: Result<Parsed, ReadFailure>,
    },
    /// The user clicked a link in a document.
    LinkClicked(markdown::Uri),
}

/// What the interface remembers of the sessions' documents: which one the Spec tab shows
/// for each session, and each document as it was last read.
#[derive(Debug, Default)]
pub struct FlowState {
    /// The key of the document the user picked per session; without a pick the workflow's
    /// default document.
    selected: HashMap<SessionId, String>,
    /// Every document read or being read, by session and document key.
    documents: HashMap<(SessionId, String), Loaded>,
}

/// A document at the path and revision it is read for.
#[derive(Debug)]
struct Loaded {
    /// Where it is read from.
    path: MachinePath,
    /// The revision it is read for.
    rev: u32,
    /// How far reading it has come.
    state: DocumentState,
}

/// How far reading a document has come.
#[derive(Debug)]
pub(crate) enum DocumentState {
    /// It is being read.
    Loading,
    /// It was read: its title and its parsed text without the title's heading.
    Ready {
        /// Its first `# ` heading, or its file name.
        title: String,
        /// Its Markdown.
        items: Vec<markdown::Item>,
    },
    /// There is no file at its path.
    Missing,
    /// It cannot be read, for the reason given.
    Failed(String),
}

impl FlowState {
    /// The key of the document the Spec tab shows for `session`, whose workflow `view`
    /// tells: the one the user picked, or else the workflow's default document; `None` when
    /// the workflow has no document.
    pub(crate) fn selected(&self, session: &SessionId, view: &WorkflowView) -> Option<String> {
        self.selected
            .get(session)
            .cloned()
            .or_else(|| view.default_document().map(str::to_owned))
    }

    /// How far reading the document keyed `doc` of `session` has come; `None` before it was
    /// asked for.
    pub(crate) fn document(&self, session: &SessionId, doc: &str) -> Option<&DocumentState> {
        self.documents
            .get(&(session.clone(), doc.to_owned()))
            .map(|loaded| &loaded.state)
    }

    /// Forgets the picked document and every document read or being read of `sessions`,
    /// which left the tree. A read that arrives for one of them afterwards is dropped.
    pub(crate) fn forget(&mut self, sessions: &[SessionId]) {
        self.selected
            .retain(|session, _| !sessions.contains(session));
        self.documents
            .retain(|(session, _), _| !sessions.contains(session));
    }

    /// Whether anything of `session` is remembered: a picked document or a document read.
    #[cfg(test)]
    pub(crate) fn remembers(&self, session: &SessionId) -> bool {
        self.selected.contains_key(session)
            || self.documents.keys().any(|(owner, _)| owner == session)
    }

    /// Marks the document keyed `doc` of `session` as being read from `path` for `rev`.
    fn start(&mut self, session: SessionId, doc: String, path: MachinePath, rev: u32) {
        let loaded = Loaded {
            path,
            rev,
            state: DocumentState::Loading,
        };
        self.documents.insert((session, doc), loaded);
    }

    /// Takes in the outcome of a read when the document is still asked for at that `path`
    /// and `rev`; drops it otherwise.
    fn finish(
        &mut self,
        key: &(SessionId, String),
        path: &MachinePath,
        rev: u32,
        result: Result<Parsed, ReadFailure>,
    ) {
        let Some(loaded) = self.documents.get_mut(key) else {
            return;
        };
        if loaded.path != *path || loaded.rev != rev {
            return;
        }
        loaded.state = match result {
            Ok(parsed) => DocumentState::Ready {
                title: parsed.title,
                items: parsed.items,
            },
            Err(ReadFailure::NotFound) => DocumentState::Missing,
            Err(ReadFailure::Other(error)) => DocumentState::Failed(error),
        };
    }
}

/// Applies `message` to the current session and returns the follow-up work: approving
/// scrolls the transcript to the prompt it sent, asking for changes focuses the prompt box,
/// and reading a document or opening it runs in the background. An approval the core
/// refuses is shown in the error bar.
pub fn update(state: &mut State, message: FlowMessage) -> Task<Message> {
    match message {
        FlowMessage::Approve => approve(state),
        FlowMessage::RequestChanges => request_changes(state),
        FlowMessage::Open(doc) => {
            select(state, doc);
            if app::tab_enabled(state, Tab::Spec) {
                state.tab = Tab::Spec;
            }
            sync(state);
            Task::none()
        }
        FlowMessage::Select(doc) => {
            select(state, doc);
            Task::none()
        }
        FlowMessage::Refresh => refresh(state),
        FlowMessage::OpenInEditor => open_in_editor(state),
        FlowMessage::Read {
            session,
            doc,
            path,
            rev,
            result,
        } => {
            state.flow.finish(&(session, doc), &path, rev, result);
            Task::none()
        }
        FlowMessage::LinkClicked(uri) => {
            let bases = link_bases(state);
            link::open_clicked(state, &uri, &bases)
        }
    }
}

/// Where a relative path clicked in the shown document is looked for: the document's own
/// folder first, then the session's working folder.
fn link_bases(state: &State) -> Vec<MachinePath> {
    let Some(model) = state.app.session_view() else {
        return Vec::new();
    };
    let document = model.workflow.as_ref().and_then(|workflow| {
        let key = state.flow.selected(&model.id, workflow)?;
        let reported = workflow.document(&key)?.reported.as_ref()?;
        Some(absolute(&model, reported))
    });
    match document {
        Some(path) => document_bases(&path, &model.cwd),
        None => vec![model.cwd.clone()],
    }
}

/// Where a relative path in the document at `path` is looked for: its folder, then `cwd`.
fn document_bases(path: &MachinePath, cwd: &MachinePath) -> Vec<MachinePath> {
    path.parent().into_iter().chain([cwd.clone()]).collect()
}

/// Asks the files port, for the current session, for every document it reported whose path
/// and revision are not read or being read yet. Nothing is read here: [`text_read`] takes
/// each text when the port answers.
pub(crate) fn sync(state: &mut State) {
    let Some(model) = state.app.session_view() else {
        return;
    };
    let Some(workflow) = &model.workflow else {
        return;
    };
    let mut reads = Vec::new();
    for doc in &workflow.documents {
        let Some(reported) = &doc.reported else {
            continue;
        };
        let path = absolute(&model, reported);
        let key = (model.id.clone(), doc.key.clone());
        let known = state
            .flow
            .documents
            .get(&key)
            .is_some_and(|loaded| loaded.path == path && loaded.rev == reported.rev);
        if !known {
            state.flow.start(
                model.id.clone(),
                doc.key.clone(),
                path.clone(),
                reported.rev,
            );
            reads.push(Reading {
                session: model.id.clone(),
                doc: doc.key.clone(),
                bases: document_bases(&path, &model.cwd),
                path,
                rev: reported.rev,
                home: state.app.session_home(&model.id).cloned(),
            });
        }
    }
    for reading in reads {
        let query = FilesQuery::Read(reading.path.clone());
        lookups::ask(state, vec![query], Lookup::Document(reading));
    }
}

/// Where the session `model` keeps the `reported` document: its path taken relative to the
/// session's working folder, unless it is absolute.
pub(crate) fn absolute(model: &SessionViewModel<'_>, reported: &ReportedDoc) -> MachinePath {
    model.cwd.join(&reported.path)
}

/// The title of the document with the text `text` at `path`: its first `# ` heading, or
/// else its file name.
pub(crate) fn document_title(text: &str, path: &MachinePath) -> String {
    heading(text).map_or_else(
        || {
            path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        },
        |(_, title)| title.to_owned(),
    )
}

/// The first `# ` heading of `text`: the byte range of its line and its title.
fn heading(text: &str) -> Option<(std::ops::Range<usize>, &str)> {
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        if let Some(title) = line.trim_end().strip_prefix("# ") {
            return Some((start..start + line.len(), title.trim()));
        }
        start += line.len();
    }
    None
}

/// `text` without the line of its first `# ` heading, which the Spec tab shows as the
/// document's title instead.
fn without_title(text: &str) -> String {
    match heading(text) {
        Some((line, _)) => {
            let (before, after) = (text.get(..line.start), text.get(line.end..));
            format!(
                "{}{}",
                before.unwrap_or_default(),
                after.unwrap_or_default()
            )
        }
        None => text.to_owned(),
    }
}

/// A document being read: which session reports it under which key, where and at which
/// revision, and where the paths it names are looked for.
#[derive(Debug, Clone)]
pub(crate) struct Reading {
    session: SessionId,
    doc: String,
    path: MachinePath,
    rev: u32,
    /// Where a relative path in the document is looked for, in order.
    bases: Vec<MachinePath>,
    home: Option<MachinePath>,
}

impl Reading {
    /// The message that hands `result` over as the outcome of this read.
    fn done(self, result: Result<Parsed, ReadFailure>) -> Message {
        Message::Flow(FlowMessage::Read {
            session: self.session,
            doc: self.doc,
            path: self.path,
            rev: self.rev,
            result,
        })
    }
}

/// Takes the text the files port read for `reading`, or why it could not. A document that
/// is missing or unreadable says so at once. One that names paths asks the port which of
/// them exist before it is parsed; any other is parsed right away, in the background.
pub(crate) fn text_read(
    state: &mut State,
    reading: Reading,
    answers: FilesAnswers,
) -> Task<Message> {
    let failure = match answers.into_iter().next() {
        Some(Ok(FilesAnswer::Read(Some(text)))) => return read_text(state, reading, text),
        Some(Ok(FilesAnswer::Read(None))) => ReadFailure::NotFound,
        // The Spec tab names the path itself, so only the reason is kept.
        Some(Err(FilesError::Io { message, .. })) => ReadFailure::Other(message),
        Some(Err(error)) => ReadFailure::Other(error.to_string()),
        _ => ReadFailure::Other("the files port did not answer".into()),
    };
    let key = (reading.session, reading.doc);
    state
        .flow
        .finish(&key, &reading.path, reading.rev, Err(failure));
    Task::none()
}

/// Goes on with the `text` read for `reading`: asks which of the paths it names exist, or
/// parses it right away when it names none.
fn read_text(state: &mut State, reading: Reading, text: String) -> Task<Message> {
    let places = named_places(&text, &reading.bases, reading.home.as_ref());
    if places.is_empty() {
        return parse(reading, text, Vec::new());
    }
    lookups::ask(
        state,
        vec![FilesQuery::Resolve(places)],
        Lookup::DocumentLinks(reading, text),
    );
    Task::none()
}

/// Every place a path named in `text` may be at: each path under each of `bases`.
fn named_places(text: &str, bases: &[MachinePath], home: Option<&MachinePath>) -> Vec<MachinePath> {
    let mut places = Vec::new();
    let _ = linkify(&without_title(text), true, home, &mut |candidate| {
        places.extend(bases.iter().map(|base| base.join(candidate)));
        None
    });
    places
}

/// Parses `text`, read for `reading`, on a thread of its own, with the paths among `found`
/// as links; the document arrives as [`FlowMessage::Read`].
pub(crate) fn parse(reading: Reading, text: String, found: Vec<MachinePath>) -> Task<Message> {
    let (path, bases, home) = (
        reading.path.clone(),
        reading.bases.clone(),
        reading.home.clone(),
    );
    Task::perform(
        off_loop("document-parser", move || {
            Parsed::new(text, &path, &bases, home.as_ref(), &found)
        }),
        move |parsed| {
            reading
                .clone()
                .done(parsed.ok_or_else(|| ReadFailure::Other("the parser stopped".into())))
        },
    )
}

/// Shows the document keyed `doc` on the Spec tab for the current session.
fn select(state: &mut State, doc: String) {
    if let Some(session) = state.app.current_session() {
        state.flow.selected.insert(session, doc);
    }
}

/// Reads the document the Spec tab shows for the current session again.
fn refresh(state: &mut State) -> Task<Message> {
    let Some(model) = state.app.session_view() else {
        return Task::none();
    };
    let Some(workflow) = &model.workflow else {
        return Task::none();
    };
    let Some(doc) = state.flow.selected(&model.id, workflow) else {
        return Task::none();
    };
    let Some(reported) = workflow
        .document(&doc)
        .and_then(|document| document.reported.as_ref())
    else {
        return Task::none();
    };
    let path = absolute(&model, reported);
    state
        .flow
        .start(model.id.clone(), doc.clone(), path.clone(), reported.rev);
    let reading = Reading {
        session: model.id.clone(),
        doc,
        bases: document_bases(&path, &model.cwd),
        path,
        rev: reported.rev,
        home: state.app.session_home(&model.id).cloned(),
    };
    let query = FilesQuery::Read(reading.path.clone());
    lookups::ask(state, vec![query], Lookup::Document(reading));
    Task::none()
}

/// Opens the document the current session's gate offers with the desktop's opener, or with the
/// session's `file_opener` when it is on a host, in the background; nothing happens without such
/// a document.
fn open_in_editor(state: &mut State) -> Task<Message> {
    let doc = state.app.session_view().and_then(|model| {
        let workflow = model.workflow.as_ref()?;
        let doc = workflow.gate.as_ref()?.doc.as_deref()?;
        let path = absolute(&model, workflow.document(doc)?.reported.as_ref()?);
        Some((model.id, path))
    });
    doc.map_or_else(Task::none, |(session, path)| {
        link::open_of(state, &session, path)
    })
}

/// What G does on every tab when no widget took the key: it selects the session that has
/// waited longest at a gate or a review, wherever it is, and opens its Spec tab for a gate or
/// its Review tab for a review (a session at both shows its gate); it does nothing when no
/// session waits for the user.
pub(crate) fn next_gate(state: &mut State) -> Task<Message> {
    let Some(session) = state.app.next_gate() else {
        return Task::none();
    };
    let tab = if state.app.waits_at_review(&session) {
        Tab::Review
    } else {
        Tab::Spec
    };
    if app::report(&mut state.error, state.app.select_session(session)).is_none() {
        return Task::none();
    }
    projects_view::show_current_session(state);
    state.tab = tab;
    sync(state);
    Task::none()
}

/// What Enter does on the Session tab when no widget took the key: while a gate is open it
/// approves the gate when it can be approved and does nothing otherwise, so a proposed split
/// is never approved in its place; without a gate it does what Enter does on the tab.
pub(crate) fn press_enter(state: &mut State) -> Task<Message> {
    let gate_open = state
        .app
        .current_workflow()
        .is_some_and(|status| status.gate.is_some());
    if !gate_open {
        session_view::press_enter(state)
    } else if state.app.approvable_gate().is_some() {
        approve(state)
    } else {
        Task::none()
    }
}

/// What Enter does on the Spec tab when no widget took the key: it approves the gate when
/// it can be approved, and does nothing otherwise. A proposed split is never approved from
/// here, since only the Session tab shows it.
pub(crate) fn press_enter_on_spec(state: &mut State) -> Task<Message> {
    if state.app.approvable_gate().is_some() {
        approve(state)
    } else {
        Task::none()
    }
}

/// Approves the current session's gate, then shows the transcript's end.
fn approve(state: &mut State) -> Task<Message> {
    let Some(session) = state.app.current_session() else {
        return Task::none();
    };
    if app::report(&mut state.error, state.app.approve_gate(session)).is_none() {
        return Task::none();
    }
    session_view::to_the_end(&mut state.session)
}

/// Shows the Session tab with the start of a request for changes to the current session's
/// gate in the prompt box, its cursor at the end and the focus in the box. A draft the box
/// holds already is kept behind that start, or as it is when it begins with it. Without a
/// gate nothing changes.
fn request_changes(state: &mut State) -> Task<Message> {
    let prefix = state
        .app
        .session_view()
        .and_then(|model| Some(model.workflow?.gate?.change_prefix));
    let Some(prefix) = prefix else {
        return Task::none();
    };
    session_view::prefill_prompt(state, &prefix)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::at;
    use partitur_core::testing::on_disk;
    use std::path::Path;
    use std::path::PathBuf;

    use crate::test_support::simulator;
    use partitur_core::testing::{Call, MemoryStore, RecordingBackend};
    use partitur_core::workflow::bmad_v6_12::{
        EpicPlan, Event as BmadEvent, RunPath, StoryRef, WorkflowKind,
    };
    use partitur_core::{
        ModuleEvent, PartiturTool, PlannedTask, PromptContent, ProposalId, ProposedChild,
        RepositoryId, SessionId, SuperpowersV7Event, TranscriptRecord,
    };

    use super::*;
    use crate::app::{BareKey, update as apply, view};
    use crate::test_support::{
        Orchestrated, Plain, answer_files, composer_of, configure_host, deliver_tool, end_turn,
        feed, first_output, orchestrated, plain, plain_on_another_machine, read_message,
        shown_composer,
    };
    use iced::widget::text_editor;

    /// Feeds the superpowers report `event` of `session` through the application.
    fn report(state: &mut State, session: &SessionId, event: SuperpowersV7Event) {
        deliver_tool(state, session.clone(), ModuleEvent::from(event));
    }

    /// The plan of `count` tasks, task `n` titled `Task n`.
    fn tasks(count: u32) -> Vec<PlannedTask> {
        (1..=count)
            .map(|n| PlannedTask {
                n,
                title: format!("Task {n}"),
                files: Vec::new(),
            })
            .collect()
    }

    /// Asks for approval of a plan of eleven tasks.
    fn request_plan(state: &mut State, session: &SessionId) {
        report(
            state,
            session,
            SuperpowersV7Event::RequestPlanApproval {
                path: PathBuf::from("plans/p.md"),
                tasks: tasks(11),
                checkpoints: vec![3, 6],
            },
        );
    }

    /// The texts of every prompt `backend` was sent.
    fn prompts(backend: &RecordingBackend) -> Vec<String> {
        backend
            .calls()
            .into_iter()
            .filter_map(|call| match call {
                Call::Prompt { content, .. } => Some(content),
                _ => None,
            })
            .map(|content| {
                content
                    .into_iter()
                    .filter_map(|part| match part {
                        PromptContent::Text(text) => Some(text),
                        _ => None,
                    })
                    .collect::<String>()
            })
            .collect()
    }

    /// Has `orchestrator` propose a split of one child and returns the proposal's id.
    fn propose_split(state: &mut State, orchestrator: &SessionId) -> ProposalId {
        let id = ProposalId::new();
        feed(
            state,
            orchestrator,
            TranscriptRecord::ChildrenProposed {
                id: id.clone(),
                children: vec![ProposedChild {
                    suggested: partitur_core::Suggested::default(),
                    repository: RepositoryId::try_from("web").unwrap(),
                    prompt: "Add the page".into(),
                    title: "Web page".into(),
                    title_source: partitur_core::TitleSource::Given,
                    base: None,
                }],
            },
        );
        id
    }

    /// A plain session waiting at the plan's gate, its turn ended, on the Session tab.
    fn waiting_at_the_plan() -> Plain {
        let mut fixture = plain();
        let session = fixture.session.clone();
        request_plan(&mut fixture.state, &session);
        end_turn(&mut fixture.state, &session);
        fixture.state.tab = Tab::Session;
        fixture
    }

    #[test]
    fn the_rail_shows_the_steps_and_the_current_task() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        request_plan(state, &session);
        end_turn(state, &session);
        let _task = update(state, FlowMessage::Approve);
        report(
            state,
            &session,
            SuperpowersV7Event::StartExecution {
                mode: partitur_core::ExecutionMode::Subagent,
            },
        );
        report(
            state,
            &session,
            SuperpowersV7Event::StartTask { n: 4, note: None },
        );

        let mut ui = simulator(view(state));
        ui.find("superpowers 7").unwrap();
        for step in ["brainstorm", "design", "plan", "execute", "finish"] {
            ui.find(step).unwrap();
        }
        ui.find("task 4 of 11").unwrap();
        ui.find("Task 4").unwrap();
        assert!(ui.find("tdd green").is_err());

        drop(ui);
        report(
            state,
            &session,
            SuperpowersV7Event::MakeTestPass { n: 4, note: None },
        );
        let mut ui = simulator(view(state));
        ui.find("tdd green").unwrap();
    }

    /// Feeds the BMAD reports `events` of `session` through the application.
    fn report_bmad(state: &mut State, session: &SessionId, events: Vec<BmadEvent>) {
        for event in events {
            deliver_tool(state, session.clone(), PartiturTool::Workflow(event.into()));
        }
    }

    /// An orchestrator on the Session tab whose BMAD project run of four epics, the second
    /// of eight stories, has story 2.3 in review by `Quinn · qa`.
    fn bmad_run_in_review() -> Orchestrated {
        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        let epic = |id: usize, size: usize| EpicPlan {
            id: id.to_string(),
            title: format!("Epic {id}"),
            stories: (1..=size)
                .map(|n| StoryRef {
                    id: format!("{id}.{n}"),
                    title: format!("Story {id}.{n}"),
                })
                .collect(),
        };
        report_bmad(
            state,
            &orchestrator,
            vec![
                BmadEvent::StartRun {
                    topic: "Invoices".into(),
                    path: RunPath::Project,
                },
                BmadEvent::PlanStories {
                    epics: vec![epic(1, 2), epic(2, 8), epic(3, 1), epic(4, 1)],
                },
                BmadEvent::StartStory {
                    id: "2.3".into(),
                    path: Some(PathBuf::from("stories/2.3.md")),
                    persona: Some("Amelia · dev".into()),
                },
                BmadEvent::StartStoryReview {
                    id: "2.3".into(),
                    persona: Some("Quinn · qa".into()),
                },
            ],
        );
        fixture
    }

    #[test]
    fn a_bmad_run_rail_shows_its_loop_box() {
        let fixture = bmad_run_in_review();

        let mut ui = simulator(view(&fixture.state));
        ui.find("bmad 6.12").unwrap();
        ui.find("epic 2 of 4 · story 3 of 8").unwrap();
        ui.find("build").unwrap();
        ui.find("review").unwrap();
        ui.find("Quinn · qa").unwrap();
        ui.find("Story 2.3").unwrap();
        ui.find("open story").unwrap();
    }

    #[test]
    fn the_rail_names_the_persona_and_opens_the_story() {
        let mut fixture = bmad_run_in_review();
        let orchestrator = fixture.orchestrator.clone();

        let mut ui = simulator(view(&fixture.state));
        ui.find("Quinn · qa").unwrap();
        ui.click("open story").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Open("story".into()))]);
        for message in messages {
            let _task = apply(&mut fixture.state, message);
        }

        let state = &fixture.state;
        let workflow = state.app.session_view().unwrap().workflow.unwrap();
        assert_eq!(
            (state.tab, state.flow.selected(&orchestrator, &workflow)),
            (Tab::Spec, Some("story".to_owned()))
        );
        let cwd = state.app.session_view().unwrap().cwd;
        assert_eq!(entry(state, "story"), (cwd.join("stories/2.3.md"), 1, true));
    }

    /// The child of an orchestrator, the current session on the Session tab, whose BMAD build
    /// of story 1.2 waits at its plan's gate, its turn ended.
    fn child_at_its_plan_gate() -> Orchestrated {
        let mut fixture = orchestrated();
        let child = fixture.child.clone();
        let state = &mut fixture.state;
        state.app.select_session(child.clone()).unwrap();
        state.tab = Tab::Session;
        report_bmad(
            state,
            &child,
            vec![
                BmadEvent::StartWorkflow {
                    kind: WorkflowKind::Build,
                    persona: Some("Amelia · dev".into()),
                    story: Some("1.2".into()),
                    epic: None,
                },
                BmadEvent::RequestBuildPlanApproval {
                    story: "1.2".into(),
                    path: PathBuf::from("plans/1.2.md"),
                },
            ],
        );
        end_turn(state, &child);
        fixture
    }

    #[test]
    fn a_child_at_its_plan_gate_approves_with_approve_plan() {
        let mut fixture = child_at_its_plan_gate();

        let mut ui = simulator(view(&fixture.state));
        ui.find("bmad 6.12 · build").unwrap();
        ui.find("· waiting for your approval").unwrap();
        ui.click("Approve plan").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Approve)]);
        for message in messages {
            let _task = apply(&mut fixture.state, message);
        }
        assert_eq!(
            prompts(&fixture.backend).last().unwrap(),
            "Plan approved. Build it."
        );
        assert_eq!(fixture.state.error, None);

        let mut fixture = child_at_its_plan_gate();
        let _task = apply(&mut fixture.state, Message::Key(BareKey::Enter));
        assert_eq!(
            prompts(&fixture.backend).last().unwrap(),
            "Plan approved. Build it."
        );
        assert!(fixture.state.app.current_workflow().unwrap().gate.is_none());
    }

    #[test]
    fn the_rail_names_the_phase_of_the_current_task() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        report(
            state,
            &session,
            SuperpowersV7Event::WriteFailingTest { n: 2, note: None },
        );
        // Before the plan is executed, the rail names no task's phase.
        let mut ui = simulator(view(state));
        assert!(ui.find("tdd red").is_err());
        drop(ui);
        report(
            state,
            &session,
            SuperpowersV7Event::StartExecution {
                mode: partitur_core::ExecutionMode::Inline,
            },
        );
        let mut ui = simulator(view(state));
        ui.find("tdd red").unwrap();

        drop(ui);
        report(
            state,
            &session,
            SuperpowersV7Event::StartRefactoring { n: 2, note: None },
        );
        let mut ui = simulator(view(state));
        ui.find("tdd refactor").unwrap();
    }

    #[test]
    fn the_rail_sums_up_the_plan_and_tells_the_outcome() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        report(state, &session, SuperpowersV7Event::StartWritingPlan);
        request_plan(state, &session);
        // The gate's detail stands in for the plan's summary while it waits.
        let mut ui = simulator(view(state));
        assert!(ui.find("11 tasks · 2 checkpoints").is_err());
        drop(ui);
        end_turn(state, &session);
        let _task = update(state, FlowMessage::RequestChanges);
        state.app.submit_prompt("Fewer tasks").unwrap();
        let mut ui = simulator(view(state));
        ui.find("11 tasks · 2 checkpoints").unwrap();
        assert!(ui.find("· waiting for your approval").is_err());

        drop(ui);
        report(
            state,
            &session,
            SuperpowersV7Event::FinishSession {
                outcome: partitur_core::Outcome::PrOpened,
            },
        );
        let mut ui = simulator(view(state));
        ui.find("PR opened").unwrap();
    }

    #[test]
    fn the_rail_sums_up_a_plan_without_checkpoints_by_its_tasks() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        report(
            state,
            &session,
            SuperpowersV7Event::RequestPlanApproval {
                path: PathBuf::from("plans/p.md"),
                tasks: tasks(12),
                checkpoints: Vec::new(),
            },
        );
        end_turn(state, &session);
        state.app.submit_prompt("Fewer tasks").unwrap();

        let mut ui = simulator(view(state));

        ui.find("12 tasks").unwrap();
    }

    #[test]
    fn a_session_without_a_workflow_has_no_rail() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;

        let mut ui = simulator(view(&fixture.state));

        assert!(ui.find("superpowers 7").is_err());
        drop(ui);
        fixture.state.tab = Tab::Env;
        let mut ui = simulator(view(&fixture.state));
        assert!(ui.find("superpowers 7").is_err());
    }

    #[test]
    fn a_waiting_gate_offers_approve_and_enter_sends_it() {
        let mut fixture = waiting_at_the_plan();

        let mut ui = simulator(view(&fixture.state));
        ui.find("· waiting for your approval").unwrap();
        ui.find("Enter").unwrap();
        ui.click("Approve plan").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Approve)]);
        for message in messages {
            let _task = apply(&mut fixture.state, message);
        }
        assert_eq!(
            prompts(&fixture.backend).last().unwrap(),
            "Plan approved. Execute it."
        );
        assert_eq!(fixture.state.error, None);
        let mut ui = simulator(view(&fixture.state));
        assert!(ui.find("Approve plan").is_err());

        let mut fixture = waiting_at_the_plan();
        let _task = apply(&mut fixture.state, Message::Key(BareKey::Enter));
        assert_eq!(
            prompts(&fixture.backend).last().unwrap(),
            "Plan approved. Execute it."
        );
    }

    #[test]
    fn approve_is_disabled_while_the_turn_runs() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        fixture.state.tab = Tab::Session;
        report(
            &mut fixture.state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        let before = fixture.backend.calls();

        let mut ui = simulator(view(&fixture.state));
        ui.find("· waiting for your approval").unwrap();
        ui.click("Approve design").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
        let _task = apply(&mut fixture.state, Message::Key(BareKey::Enter));

        assert_eq!(fixture.backend.calls(), before);
        assert_eq!(fixture.state.error, None);
    }

    #[test]
    fn enter_prefers_the_gate_over_an_undecided_split() {
        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        let id = propose_split(state, &orchestrator);
        report(
            state,
            &orchestrator,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        end_turn(state, &orchestrator);

        let _task = apply(state, Message::Key(BareKey::Enter));

        let model = state.app.session_view().unwrap();
        assert!(model.entries.iter().any(|entry| matches!(
            entry,
            partitur_core::Entry::Proposal { id: shown, decision: None, .. } if *shown == id
        )));
        assert!(model.entries.iter().any(|entry| matches!(
            entry,
            partitur_core::Entry::User { text, .. }
                if text == "Design approved. Write the implementation plan."
        )));
    }

    #[test]
    fn enter_leaves_an_undecided_split_alone_while_a_gate_waits_in_the_turn() {
        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        let id = propose_split(state, &orchestrator);
        report(
            state,
            &orchestrator,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        end_turn(state, &orchestrator);
        state.app.submit_prompt("Go on").unwrap();
        report(
            state,
            &orchestrator,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        assert!(state.app.current_workflow().unwrap().gate.is_some());
        assert!(state.app.approvable_gate().is_none());

        let _task = apply(state, Message::Key(BareKey::Enter));

        let model = state.app.session_view().unwrap();
        assert!(model.entries.iter().any(|entry| matches!(
            entry,
            partitur_core::Entry::Proposal { id: shown, decision: None, .. } if *shown == id
        )));
        assert!(!model.entries.iter().any(|entry| matches!(
            entry,
            partitur_core::Entry::User { text, .. }
                if text == "Design approved. Write the implementation plan."
        )));
    }

    #[test]
    fn enter_acts_on_an_undecided_split_once_the_gate_closed() {
        let mut fixture = orchestrated();
        let orchestrator = fixture.orchestrator.clone();
        let state = &mut fixture.state;
        state.tab = Tab::Session;
        let id = propose_split(state, &orchestrator);
        report(
            state,
            &orchestrator,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from("docs/design.md"),
            },
        );
        end_turn(state, &orchestrator);
        state.app.submit_prompt("Go on").unwrap();
        end_turn(state, &orchestrator);
        assert!(state.app.current_workflow().unwrap().gate.is_none());

        let _task = apply(state, Message::Key(BareKey::Enter));

        let model = state.app.session_view().unwrap();
        assert!(model.entries.iter().any(|entry| matches!(
            entry,
            partitur_core::Entry::Proposal { id: shown, decision: Some(_), .. } if *shown == id
        )));
    }

    #[test]
    fn request_changes_keeps_a_typed_draft_behind_the_prefix() {
        for (draft, expected) in [
            ("Fewer tasks", "Changes to the plan: Fewer tasks"),
            (
                "Changes to the plan: Fewer tasks",
                "Changes to the plan: Fewer tasks",
            ),
        ] {
            let mut fixture = waiting_at_the_plan();
            shown_composer(&mut fixture.state).prompt = text_editor::Content::with_text(draft);

            let _task = apply(
                &mut fixture.state,
                Message::Flow(FlowMessage::RequestChanges),
            );

            assert_eq!(composer_of(&fixture.state).prompt.text(), expected);
            assert_eq!(
                composer_of(&fixture.state).prompt.cursor().position,
                iced::advanced::text::Position {
                    line: 0,
                    index: expected.len()
                }
            );
        }
    }

    #[test]
    fn request_changes_prefills_and_focuses_the_prompt() {
        let mut fixture = waiting_at_the_plan();
        fixture.state.tab = Tab::Env;

        let _task = apply(
            &mut fixture.state,
            Message::Flow(FlowMessage::RequestChanges),
        );

        assert_eq!(fixture.state.tab, Tab::Session);
        assert_eq!(
            composer_of(&fixture.state).prompt.text(),
            "Changes to the plan: "
        );
        assert_eq!(
            composer_of(&fixture.state).prompt.cursor().position,
            iced::advanced::text::Position {
                line: 0,
                index: "Changes to the plan: ".len()
            }
        );
    }

    #[test]
    fn request_changes_without_a_gate_changes_nothing() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Env;

        let _task = update(&mut fixture.state, FlowMessage::RequestChanges);

        assert_eq!(fixture.state.tab, Tab::Env);
        assert_eq!(composer_of(&fixture.state).prompt.text(), "");
    }

    #[test]
    fn the_env_tab_shows_the_rail_too() {
        let mut fixture = waiting_at_the_plan();
        fixture.state.tab = Tab::Env;

        let mut ui = simulator(view(&fixture.state));

        ui.find("superpowers 7").unwrap();
        ui.find("· waiting for your approval").unwrap();
        ui.click("Approve plan").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Approve)]);
    }

    #[test]
    fn an_archived_session_cannot_be_approved() {
        let mut fixture = waiting_at_the_plan();
        let session = fixture.session.clone();
        fixture.state.app.archive(session).unwrap();
        let before = fixture.backend.calls();

        let mut ui = simulator(view(&fixture.state));
        ui.click("Approve plan").unwrap();
        assert_eq!(ui.into_messages().count(), 0);
        let _task = apply(&mut fixture.state, Message::Key(BareKey::Enter));

        assert_eq!(fixture.backend.calls(), before);
    }

    #[test]
    fn a_refused_approval_shows_in_the_error_bar() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;

        let _task = update(&mut fixture.state, FlowMessage::Approve);

        assert!(fixture.state.error.is_some());
    }

    /// The cache entry of the current session's document `doc`: its path, its revision and
    /// whether it is still being read.
    fn entry(state: &State, doc: &str) -> (MachinePath, u32, bool) {
        let session = state.app.current_session().unwrap();
        let loaded = &state.flow.documents[&(session, doc.to_owned())];
        let loading = matches!(loaded.state, DocumentState::Loading);
        (loaded.path.clone(), loaded.rev, loading)
    }

    /// Reports a design document at `path` for the session of `fixture`, which asks the files
    /// port for its text.
    fn report_design(fixture: &mut Plain, path: &str) {
        let session = fixture.session.clone();
        report(
            &mut fixture.state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: PathBuf::from(path),
            },
        );
    }

    /// The files the port was asked to read, over every request.
    fn reads(fixture: &Plain) -> Vec<MachinePath> {
        fixture
            .files
            .queries()
            .into_iter()
            .filter_map(|query| match query {
                FilesQuery::Read(path) => Some(path),
                _ => None,
            })
            .collect()
    }

    /// The state of the design document of the session of `fixture`.
    fn design(fixture: &Plain) -> &DocumentState {
        fixture
            .state
            .flow
            .document(&fixture.session, "design")
            .unwrap()
    }

    #[test]
    fn a_report_asks_the_files_port_for_the_document_once() {
        let mut fixture = plain();
        let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
        let before = reads(&fixture).len();

        // A report only asks for the read: the entry waits until its text arrives.
        report_design(&mut fixture, "docs/design.md");

        let path = cwd.join("docs/design.md");
        assert_eq!(
            reads(&fixture).get(before..),
            Some([path.clone()].as_slice())
        );
        assert_eq!(entry(&fixture.state, "design"), (path, 1, true));
        // Asked again for the same revision, nothing is read twice.
        sync(&mut fixture.state);
        assert_eq!(reads(&fixture).len(), before + 1);
    }

    #[test]
    fn a_document_the_files_port_does_not_find_is_missing() {
        let mut fixture = plain();
        report_design(&mut fixture, "docs/design.md");

        let messages = answer_files(&mut fixture.state, &fixture.files);

        assert!(messages.is_empty(), "{messages:?}");
        assert!(matches!(design(&fixture), DocumentState::Missing));
    }

    #[test]
    fn a_document_the_files_port_cannot_read_says_why_without_its_path() {
        let mut fixture = plain();
        let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
        // A folder is there but is no text to read.
        std::fs::create_dir_all(on_disk(&cwd).join("docs/design.md")).unwrap();
        report_design(&mut fixture, "docs/design.md");

        let _messages = answer_files(&mut fixture.state, &fixture.files);

        let DocumentState::Failed(reason) = design(&fixture) else {
            panic!("the read did not fail: {:?}", design(&fixture));
        };
        // The Spec tab writes `cannot read <path>: <reason>` itself.
        assert!(!reason.is_empty());
        assert!(!reason.contains("design.md"), "{reason}");
    }

    /// The link targets of the paragraphs of `items`.
    fn targets(items: &[markdown::Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                markdown::Item::Paragraph(text) => Some(text),
                _ => None,
            })
            .flat_map(|text| {
                crate::prose::Ink(&crate::theme::DARK)
                    .spans(text, crate::style::markdown())
                    .iter()
                    .filter_map(|span| span.link.clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn paths_in_a_document_are_linked_against_its_folder_then_the_working_folder() {
        let cwd = at("/work");
        let file = cwd.join("docs/a.md");
        let bases = [cwd.join("docs"), cwd.clone()];
        // What the files port found; the parser itself never looks.
        let found = [cwd.join("docs/b.rs"), cwd.join("src/c.rs")];

        let parsed = Parsed::new(
            "# T\n\n`b.rs` `src/c.rs` `nope.rs` https://x.com".to_owned(),
            &file,
            &bases,
            None,
            &found,
        );

        assert_eq!(
            targets(&parsed.items),
            ["b.rs", "src/c.rs", "https://x.com"]
        );
    }

    #[test]
    fn a_document_is_read_through_the_files_port_and_parsed_on_a_thread_of_its_own() {
        let mut fixture = plain();
        let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
        std::fs::create_dir_all(on_disk(&cwd).join("docs")).unwrap();
        std::fs::write(on_disk(&cwd).join("docs/design.md"), "# Design\nBody").unwrap();
        report_design(&mut fixture, "docs/design.md");

        let messages = answer_files(&mut fixture.state, &fixture.files);

        // The text names no path, so it is parsed without another question to the port.
        let [Message::Flow(FlowMessage::Read { result, .. })] = messages.as_slice() else {
            panic!("expected the parsed document, got {messages:?}");
        };
        let parsed = result.clone().unwrap();
        // The thread hands the document over parsed, its title taken out of the Markdown.
        assert_eq!(parsed.title, "Design");
        assert_eq!(parsed.items.len(), 1);
        assert!(matches!(design(&fixture), DocumentState::Loading));
        for message in messages {
            let _task = apply(&mut fixture.state, message);
        }
        assert!(matches!(design(&fixture), DocumentState::Ready { .. }));
    }

    #[test]
    fn the_paths_a_document_names_become_links_once_the_files_port_found_them() {
        let mut fixture = plain();
        let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
        std::fs::create_dir_all(on_disk(&cwd).join("docs")).unwrap();
        std::fs::create_dir_all(on_disk(&cwd).join("src")).unwrap();
        std::fs::write(on_disk(&cwd).join("docs/b.rs"), "").unwrap();
        std::fs::write(on_disk(&cwd).join("src/c.rs"), "").unwrap();
        std::fs::write(
            on_disk(&cwd).join("docs/design.md"),
            "# T\n\n`b.rs` `src/c.rs` `nope.rs`",
        )
        .unwrap();
        report_design(&mut fixture, "docs/design.md");

        // The text arrives first; which of its paths exist is the port's next answer.
        let read = answer_files(&mut fixture.state, &fixture.files);
        assert!(read.is_empty(), "{read:?}");
        let asked: Vec<MachinePath> = fixture
            .files
            .queries()
            .into_iter()
            .filter_map(|query| match query {
                FilesQuery::Resolve(paths) => Some(paths),
                _ => None,
            })
            .next_back()
            .unwrap();
        assert!(asked.contains(&cwd.join("docs/b.rs")));
        assert!(asked.contains(&cwd.join("src/c.rs")));
        let messages = answer_files(&mut fixture.state, &fixture.files);
        for message in messages {
            let _task = apply(&mut fixture.state, message);
        }

        let DocumentState::Ready { items, .. } = design(&fixture) else {
            panic!("the document is not ready: {:?}", design(&fixture));
        };
        assert_eq!(targets(items), ["b.rs", "src/c.rs"]);
    }

    #[test]
    fn an_absolute_path_is_read_where_it_is() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        // Absolute on every platform and outside the session's folder: a bare `/srv` has no
        // drive on Windows.
        let elsewhere = std::env::temp_dir()
            .join("srv")
            .join("specs")
            .join("design.md");
        report(
            &mut fixture.state,
            &session,
            SuperpowersV7Event::RequestDesignApproval {
                path: elsewhere.clone(),
            },
        );

        assert_eq!(entry(&fixture.state, "design").0, at(elsewhere));
    }

    #[test]
    fn a_stale_read_is_dropped() {
        let mut fixture = waiting_at_the_plan();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        let rev_one = read_message(state, "plan", Ok("# Old\n".into()));

        request_plan(state, &session);
        let _task = apply(state, rev_one);

        let (_, rev, loading) = entry(state, "plan");
        assert_eq!((rev, loading), (2, true));

        // A read from another path is dropped as well.
        let Message::Flow(FlowMessage::Read {
            session, doc, rev, ..
        }) = read_message(state, "plan", Ok(String::new()))
        else {
            unreachable!()
        };
        let elsewhere = Message::Flow(FlowMessage::Read {
            session,
            doc,
            path: at("/elsewhere.md"),
            rev,
            result: Ok(Parsed::new(
                "# Elsewhere\n".into(),
                &at("/elsewhere.md"),
                &[],
                None,
                &[],
            )),
        });
        let _task = apply(state, elsewhere);
        assert!(entry(state, "plan").2);

        let current = read_message(state, "plan", Ok("# New\n".into()));
        let _task = apply(state, current);
        assert!(!entry(state, "plan").2);
    }

    #[test]
    fn a_read_for_a_document_never_asked_for_is_dropped() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;

        let _task = update(
            state,
            FlowMessage::Read {
                session: session.clone(),
                doc: "plan".into(),
                path: at("/p.md"),
                rev: 1,
                result: Ok(Parsed::new("# P\n".into(), &at("/p.md"), &[], None, &[])),
            },
        );

        assert!(state.flow.document(&session, "plan").is_none());
    }

    #[test]
    fn refreshing_reads_the_shown_document_again() {
        let mut fixture = waiting_at_the_plan();
        let state = &mut fixture.state;
        let read = read_message(state, "plan", Ok("# Plan\n".into()));
        let _task = apply(state, read);
        assert!(!entry(state, "plan").2);

        let before = reads(&fixture).len();

        let _task = update(&mut fixture.state, FlowMessage::Refresh);

        let path = entry(&fixture.state, "plan").0;
        assert_eq!(reads(&fixture).get(before..), Some([path].as_slice()));
        assert!(entry(&fixture.state, "plan").2);

        // A document not reported yet has nothing to refresh.
        let mut fixture = plain();
        let session = fixture.session.clone();
        report(
            &mut fixture.state,
            &session,
            SuperpowersV7Event::StartBrainstorming,
        );
        let before = reads(&fixture).len();
        let _task = update(&mut fixture.state, FlowMessage::Refresh);
        assert_eq!(reads(&fixture).len(), before);
        let mut fixture = plain();
        let before = reads(&fixture).len();
        let _task = update(&mut fixture.state, FlowMessage::Refresh);
        assert_eq!(reads(&fixture).len(), before);
    }

    #[test]
    fn a_document_is_titled_by_its_first_heading() {
        let path = Path::new("/work/plans/p.md");

        assert_eq!(
            document_title("Intro\n# The plan \nBody", &at(path)),
            "The plan"
        );
        assert_eq!(document_title("## Sub\nBody", &at(path)), "p.md");
        assert_eq!(document_title("", &at("/")), "/");
        assert_eq!(without_title("Intro\n# The plan\nBody"), "Intro\nBody");
        assert_eq!(without_title("# The plan"), "");
        assert_eq!(without_title("Body"), "Body");
    }

    #[test]
    fn open_in_editor_runs_off_the_update_loop() {
        let mut fixture = waiting_at_the_plan();
        let state = &mut fixture.state;
        let before = (state.tab, state.error.clone(), entry(state, "plan"));

        let task = update(state, FlowMessage::OpenInEditor);

        assert!(task.units() > 0);
        assert_eq!(
            (state.tab, state.error.clone(), entry(state, "plan")),
            before
        );

        // Without a gate there is no document to open.
        let mut fixture = plain();
        assert_eq!(
            update(&mut fixture.state, FlowMessage::OpenInEditor).units(),
            0
        );
    }

    #[test]
    fn a_hosts_document_opens_with_the_hosts_opener() {
        let mut fixture = plain_on_another_machine();
        let session = fixture.session.clone();
        request_plan(&mut fixture.state, &session);
        let path = fixture
            .state
            .app
            .session_view()
            .unwrap()
            .cwd
            .join("plans/p.md");
        let path = path.display();

        let task = update(&mut fixture.state, FlowMessage::OpenInEditor);
        assert_eq!(task.units(), 0);
        let told = "set a file opener for host in the settings, under Hosts, to open its files";
        assert_eq!(fixture.state.error.as_deref(), Some(told));

        let links = partitur_core::testing::RecordingHostLinks::new();
        let opener = Some("partitur-no-such-opener");
        configure_host(&mut fixture.state.app, &links, opener);
        let task = update(&mut fixture.state, FlowMessage::OpenInEditor);
        let Message::Error(error) = first_output(task) else {
            panic!("the opener does not exist");
        };
        let expected = format!("cannot open {path} with partitur-no-such-opener: ");
        assert!(error.starts_with(&expected), "{error}");
    }

    #[test]
    fn a_link_in_a_document_opens_in_the_background() {
        let mut fixture = waiting_at_the_plan();

        let task = update(
            &mut fixture.state,
            FlowMessage::LinkClicked("https://example.com".into()),
        );

        assert!(task.units() > 0);
        assert_eq!(fixture.state.error, None);
    }

    #[test]
    fn a_path_in_a_document_prefers_the_document_folder() {
        let global =
            crate::test_support::global_openers("partitur-no-such-link", "partitur-no-such-file");
        let mut fixture = crate::test_support::plain_with(MemoryStore::new(), global);
        let session = fixture.session.clone();
        report(
            &mut fixture.state,
            &session,
            SuperpowersV7Event::RequestPlanApproval {
                path: PathBuf::from("docs/a.md"),
                tasks: tasks(2),
                checkpoints: Vec::new(),
            },
        );
        let cwd = fixture.state.app.session_view().unwrap().cwd.clone();
        std::fs::create_dir_all(on_disk(&cwd).join("docs")).unwrap();
        std::fs::write(on_disk(&cwd).join("docs/b.rs"), "").unwrap();

        // The document's folder is joined with the clicked name, the working folder with the
        // path as clicked.
        let in_document = Path::new("docs").join("b.rs");
        for (clicked, reported) in [
            ("b.rs", in_document.as_path()),
            ("src/x.rs", Path::new("src/x.rs")),
        ] {
            // The click asks the files port which place holds the path; its answer opens it.
            let _task = update(&mut fixture.state, FlowMessage::LinkClicked(clicked.into()));
            let messages = answer_files(&mut fixture.state, &fixture.files);
            let [Message::Error(error)] = messages.as_slice() else {
                panic!("the file opener cannot start: {messages:?}");
            };
            let path = cwd.join(reported);
            assert!(
                error.starts_with(&format!(
                    "cannot open {} with partitur-no-such-file: ",
                    path.display()
                )),
                "{error}"
            );
        }
    }

    #[test]
    fn without_a_shown_document_only_the_working_folder_is_looked_in() {
        let fixture = plain();
        let cwd = fixture.state.app.session_view().unwrap().cwd;
        assert_eq!(link_bases(&fixture.state), [cwd]);
    }

    #[test]
    fn a_document_is_looked_for_paths_in_its_folder_then_the_working_folder() {
        assert_eq!(
            document_bases(&at("/w/docs/a.md"), &at("/w")),
            [at("/w/docs"), at("/w")]
        );
    }

    #[test]
    fn a_rail_step_opens_its_document() {
        let mut fixture = waiting_at_the_plan();
        let session = fixture.session.clone();

        let mut ui = simulator(view(&fixture.state));
        ui.click("design").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(
            messages,
            [Message::Flow(FlowMessage::Open("design".into()))]
        );
        for message in messages {
            let _task = apply(&mut fixture.state, message);
        }
        assert_eq!(fixture.state.tab, Tab::Spec);
        let workflow = fixture.state.app.session_view().unwrap().workflow.unwrap();
        assert_eq!(
            fixture.state.flow.selected(&session, &workflow),
            Some("design".to_owned())
        );

        // While the plan is executed, the rail links to it.
        let state = &mut fixture.state;
        let _task = update(state, FlowMessage::Approve);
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
            SuperpowersV7Event::StartTask { n: 1, note: None },
        );
        state.tab = Tab::Session;
        let mut ui = simulator(view(state));
        ui.click("open plan").unwrap();
        let messages: Vec<Message> = ui.into_messages().collect();
        assert_eq!(messages, [Message::Flow(FlowMessage::Open("plan".into()))]);
        for message in messages {
            let _task = apply(state, message);
        }
        let workflow = state.app.session_view().unwrap().workflow.unwrap();
        assert_eq!(
            (state.tab, state.flow.selected(&session, &workflow)),
            (Tab::Spec, Some("plan".to_owned()))
        );
    }

    #[test]
    fn opening_a_document_without_a_workflow_stays_on_the_tab() {
        let mut fixture = plain();
        fixture.state.tab = Tab::Session;

        let _task = update(&mut fixture.state, FlowMessage::Open("plan".into()));

        assert_eq!(fixture.state.tab, Tab::Session);
    }

    #[test]
    fn the_default_document_is_the_current_steps() {
        let mut fixture = plain();
        let session = fixture.session.clone();
        let state = &mut fixture.state;
        let shown = |state: &State| {
            let workflow = state.app.session_view().unwrap().workflow.unwrap();
            state.flow.selected(&session, &workflow).unwrap()
        };
        report(
            state,
            &session,
            SuperpowersV7Event::StartSession {
                topic: "Topic".into(),
            },
        );
        assert_eq!(shown(state), "design");
        for (event, doc) in [
            (SuperpowersV7Event::StartBrainstorming, "design"),
            (SuperpowersV7Event::StartWritingPlan, "plan"),
            (SuperpowersV7Event::StartFinishingBranch, "plan"),
        ] {
            report(state, &session, event);
            assert_eq!(shown(state), doc);
        }
    }
}
