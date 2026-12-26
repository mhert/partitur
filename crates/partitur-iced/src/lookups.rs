//! What the views asked of the files port and still wait for.
//!
//! No view looks at the disk. Whether the paths an answer names exist, the text of a
//! document a session reports, which of the paths that document names exist, which of
//! the places a clicked path may be at holds it and which folders a folder holds are all asked
//! through
//! [`App::ask_files`](partitur_core::App::ask_files). Each question is kept here under its
//! request with what it was asked for, and [`answered`] hands every answer that arrived to
//! the view that asked.

use std::collections::HashMap;

use iced::Task;
use partitur_core::{
    FilesAnswer, FilesAnswers, FilesQuery, FilesRequestId, MachinePath, SessionId,
};

use crate::app::{Message, State};
use crate::spec_view::state as flow;
use crate::{link, open_sheet, session_view};

/// What a question to the files port was asked for.
#[derive(Debug)]
pub(crate) enum Lookup {
    /// Whether the paths the answers of a session name exist.
    Paths(SessionId, Vec<session_view::PathCheck>),
    /// The text of a document a session reports.
    Document(flow::Reading),
    /// Which of the paths the text of a document names exist.
    DocumentLinks(flow::Reading, String),
    /// Which of the places a clicked path may be at holds it.
    Open(link::Opening),
    /// The folders of the folder the open sheet lists.
    Folders(MachinePath),
}

/// The questions on their way, by request.
#[derive(Debug, Default)]
pub(crate) struct Lookups(HashMap<FilesRequestId, Lookup>);

/// Queues `queries` at the files port and keeps what they are asked for.
pub(crate) fn ask(state: &mut State, queries: Vec<FilesQuery>, lookup: Lookup) {
    let request = state.app.ask_files(queries);
    state.lookups.0.insert(request, lookup);
}

/// Hands every answer the application took in since the last call to the view that asked,
/// and returns the work that follows: parsing a document, or starting an opener.
pub(crate) fn answered(state: &mut State) -> Task<Message> {
    let mut tasks = Vec::new();
    for (request, answers) in state.app.take_files_answers() {
        let Some(lookup) = state.lookups.0.remove(&request) else {
            continue;
        };
        tasks.push(match lookup {
            Lookup::Paths(session, checks) => {
                session_view::paths_checked(state, &session, checks, existing(&answers).as_deref());
                Task::none()
            }
            Lookup::Document(reading) => flow::text_read(state, reading, answers),
            Lookup::DocumentLinks(reading, text) => {
                flow::parse(reading, text, existing(&answers).unwrap_or_default())
            }
            Lookup::Folders(folder) => {
                open_sheet::listed(state, &folder, answers);
                Task::none()
            }
            Lookup::Open(opening) => {
                link::resolved(opening, &existing(&answers).unwrap_or_default())
            }
        });
    }
    Task::batch(tasks)
}

/// The paths the first of `answers`, to a [`FilesQuery::Resolve`], found something at: those
/// that resolve, as a symbolic link that leads nowhere does not. `None` when the port could
/// not tell.
fn existing(answers: &FilesAnswers) -> Option<Vec<MachinePath>> {
    match answers.first() {
        Some(Ok(FilesAnswer::Resolved(resolved))) => Some(
            resolved
                .iter()
                .filter(|fact| fact.canonical.is_some())
                .map(|fact| fact.given.clone())
                .collect(),
        ),
        _ => None,
    }
}

/// Whether `found`, the paths a question found something at, holds `path`.
pub(crate) fn holds(found: &[MachinePath], path: &MachinePath) -> bool {
    found.iter().any(|existing| existing == path)
}
