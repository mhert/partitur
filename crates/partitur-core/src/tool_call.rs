//! Tool calls from sessions as an incoming port of the core, and the endpoint a session reaches
//! Partitur's tools at: its URL and the token that proves which session calls.
//!
//! Some tools have an answer that depends on the call alone, a workflow report and `ask_user`
//! ([`PartiturTool::fixed_answer`]). Whoever takes such a call answers the agent itself and sends
//! the tool on as a [`BackendEvent::ToolReported`](crate::BackendEvent::ToolReported). Every other
//! tool travels as a [`ToolCall`] and waits for the core's answer.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::backend::OrchestratorTool;
use crate::drawing::{Drawing, DrawingKind};
use crate::ids::{RepositoryId, SessionId};
use crate::proposal_settings::Suggested;
use crate::question::{self, QUESTION_RECORDED, Question};
use crate::tools::{ToolName, tools_block};
use crate::workflow::{self, ModuleEvent};

/// The answer to a tool call: `Ok` text is the tool's result, `Err` text an error result.
pub type ToolAnswer = Result<String, String>;

/// Where the answer to a [`ToolCall`] goes.
pub trait ToolReply: Send + Sync + fmt::Debug {
    /// Whether the caller still waits for an answer; `false` once it stopped waiting.
    fn is_waiting(&self) -> bool;

    /// Delivers the answer. Delivers at most once: later calls are ignored.
    fn send(&self, answer: ToolAnswer);
}

/// Which of Partitur's tools a session is offered, by the part it plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolRole {
    /// A session that is neither an orchestrator nor a child.
    Plain,
    /// A session that orchestrates child sessions.
    Orchestrator,
    /// A child session of an orchestrator.
    Child,
    /// A hidden session that judges a command and is offered no tool at all.
    Checker,
}

/// What stands in for a session's token wherever text about its endpoint is shown.
const HIDDEN_TOKEN: &str = "<token>";

/// Where a session reaches Partitur's tools, and the secret that proves it is that session.
///
/// The token is shown to nobody but the session's own agent: the debug output hides it, and
/// [`ToolEndpoint::redacted`] takes it out of text that is about to be logged.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ToolEndpoint {
    /// The URL of the session's tools, without the token.
    pub url: String,
    /// The session's secret.
    pub token: String,
}

impl ToolEndpoint {
    /// The URL with the token as its last segment, for an agent that cannot send a header.
    #[must_use]
    pub fn url_with_token(&self) -> String {
        format!("{}/{}", self.url, self.token)
    }

    /// The value of the `Authorization` header that carries the token.
    #[must_use]
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    /// `text` with every occurrence of the token replaced by `<token>`, and every piece of it
    /// too: text that was cut, as a long line of an agent's error output is, may start or end
    /// in the middle of a token. A piece is at least [`MIN_PIECE`] characters that follow one
    /// another in the token, and is replaced as far as it follows the token. A token shorter
    /// than that, or one that is not ASCII, is replaced only whole. An endpoint without a
    /// token leaves the text as it is.
    #[must_use]
    pub fn redacted(&self, text: &str) -> String {
        let token = self.token.as_bytes();
        let least = if self.token.is_ascii() {
            token.len().min(MIN_PIECE)
        } else {
            token.len()
        };
        if least == 0 {
            return text.to_owned();
        }
        let bytes = text.as_bytes();
        let mut shown = String::with_capacity(text.len());
        // Up to where the text was taken over, and up to where a piece reaches.
        let (mut copied, mut hidden) = (0, 0);
        // A piece starts with a byte of the token. Whether the token is ASCII or matched whole,
        // that byte starts a character, and the piece ends where one ends, so every cut below
        // falls between characters.
        for at in 0..bytes.len() {
            let piece = longest_piece(bytes.get(at..).unwrap_or_default(), token);
            if at < hidden || piece < least {
                continue;
            }
            shown.push_str(text.get(copied..at).unwrap_or_default());
            shown.push_str(HIDDEN_TOKEN);
            hidden = at + piece;
            copied = hidden;
        }
        shown.push_str(text.get(copied..).unwrap_or_default());
        shown
    }
}

/// How many characters of a token a text must show in a row to count as a piece of it. Sixteen
/// hexadecimal digits are 64 of a token's 256 bits: too few to guess the rest from.
const MIN_PIECE: usize = 16;

/// The length of the longest run of bytes that `text` starts with and that `token` holds
/// somewhere.
fn longest_piece(text: &[u8], token: &[u8]) -> usize {
    (0..token.len())
        .filter_map(|from| token.get(from..))
        .map(|piece| {
            piece
                .iter()
                .zip(text)
                .take_while(|(ours, theirs)| ours == theirs)
                .count()
        })
        .max()
        .unwrap_or_default()
}

/// Where each session reaches Partitur's tools: what a backend asks when it starts a session's
/// agent, and what it tells when the session is closed.
///
/// A function from a session and its role to the session's endpoint is such a lookup, with
/// nothing to forget.
pub trait ToolEndpoints: Send + Sync + 'static {
    /// Where `session` reaches its tools in `role`, and with which token.
    fn endpoint(&self, session: &SessionId, role: ToolRole) -> ToolEndpoint;

    /// Forgets the token of `session`, whose agent was ended: the token stops being accepted,
    /// and a later agent of the session is given a new one.
    fn forget(&self, _session: &SessionId) {}
}

impl<F> ToolEndpoints for F
where
    F: Fn(&SessionId, ToolRole) -> ToolEndpoint + Send + Sync + 'static,
{
    fn endpoint(&self, session: &SessionId, role: ToolRole) -> ToolEndpoint {
        self(session, role)
    }
}

impl fmt::Debug for ToolEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolEndpoint")
            .field("url", &self.url)
            .field("token", &HIDDEN_TOKEN)
            .finish()
    }
}

/// A tool about the calling session itself, or a session in its care.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SessionTool {
    /// Renames the caller, or `session`, one of the calling orchestrator's children.
    Rename {
        /// The new title, before it is trimmed.
        title: String,
        /// The child to rename; `None` renames the caller.
        session: Option<SessionId>,
    },
    /// Proposes a new title for the calling child to its orchestrator, which decides.
    ProposeTitle {
        /// The proposed title, before it is trimmed.
        title: String,
    },
}

impl From<SessionTool> for PartiturTool {
    fn from(tool: SessionTool) -> Self {
        Self::Session(tool)
    }
}

/// A tool about the other sessions of the caller's project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerTool {
    /// Proposes one new top-level session in the caller's project.
    ProposeSession {
        /// The repository the session works in; `None` for the caller's own.
        repository: Option<RepositoryId>,
        /// The session's display title.
        title: String,
        /// The first prompt the session receives.
        prompt: String,
        /// The branch a new branch starts from, as the caller suggests it.
        base: Option<String>,
        /// The settings the caller suggests for the session.
        suggested: Suggested,
    },
    /// Lists the sessions of the caller's project.
    ListSessions,
    /// Reads a session's conversation as text, a page at a time.
    ReadSession {
        /// The session to read.
        session: SessionId,
        /// The page to read; `None` for the last one.
        page: Option<usize>,
    },
}

impl From<PeerTool> for PartiturTool {
    fn from(tool: PeerTool) -> Self {
        Self::Peers(tool)
    }
}

/// One of Partitur's tools, asked for by a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartiturTool {
    /// A tool only an orchestrator may call.
    Orchestrator(OrchestratorTool),
    /// A report about the session's workflow, which any session may make.
    Workflow(ModuleEvent),
    /// A question for the user with options to pick from, which any session may ask.
    AskUser(Question),
    /// A tool about the calling session's title, offered by its role.
    Session(SessionTool),
    /// A tool about the other sessions of the project.
    Peers(PeerTool),
    /// A drawing to show the user, which any session may make.
    Show(Drawing),
    /// A picture file to show the user, which any session may make.
    ShowImage {
        /// The file, as the agent wrote its path.
        path: PathBuf,
    },
    /// A request for the user to review the commits the session made, answered once the
    /// user decided.
    RequestReview {
        /// What the commits do, in the agent's words.
        summary: String,
    },
    /// A report of a branch the session's agent made or switched to, and maybe a worktree it
    /// added, recorded once git confirms it.
    ReportWorkspace {
        /// The repository's directory name; `None` for the caller's own.
        repository: Option<RepositoryId>,
        /// The branch made or switched to, before it is trimmed.
        branch: String,
        /// A worktree the agent added, as the agent wrote it.
        worktree: Option<PathBuf>,
    },
}

impl PartiturTool {
    /// The tool the call asks for; `None` for a workflow report, whose tools are the workflow
    /// modules' own.
    #[must_use]
    pub fn name(&self) -> Option<ToolName> {
        Some(match self {
            Self::Orchestrator(tool) => match tool {
                OrchestratorTool::ProposeChildren(_) => ToolName::ProposeChildren,
                OrchestratorTool::ConfigureChildren(_) => ToolName::ConfigureChildren,
                OrchestratorTool::SendToChild { .. } => ToolName::SendToChild,
                OrchestratorTool::ListChildren => ToolName::ListChildren,
                OrchestratorTool::CancelChild { .. } => ToolName::CancelChild,
                OrchestratorTool::GetChildResult { .. } => ToolName::GetChildResult,
            },
            Self::Workflow(_) => return None,
            Self::AskUser(_) => ToolName::AskUser,
            Self::Session(SessionTool::Rename { .. }) => ToolName::RenameSession,
            Self::Session(SessionTool::ProposeTitle { .. }) => ToolName::ProposeTitle,
            Self::Peers(PeerTool::ProposeSession { .. }) => ToolName::ProposeSession,
            Self::Peers(PeerTool::ListSessions) => ToolName::ListSessions,
            Self::Peers(PeerTool::ReadSession { .. }) => ToolName::ReadSession,
            Self::Show(drawing) => match drawing.kind {
                DrawingKind::Svg => ToolName::ShowSvg,
                DrawingKind::Html => ToolName::ShowHtml,
            },
            Self::ShowImage { .. } => ToolName::ShowImage,
            Self::RequestReview { .. } => ToolName::RequestReview,
            Self::ReportWorkspace { .. } => ToolName::ReportWorkspace,
        })
    }

    /// The answer to the call when it depends on the call alone, so that whoever takes the
    /// call can give it: the text of a workflow report, and for a question that it is shown, or
    /// why it cannot be. `None` for every tool whose answer only the core knows.
    ///
    /// # Examples
    ///
    /// ```
    /// use partitur_core::{ModuleEvent, PartiturTool, PeerTool, SuperpowersV7Event};
    ///
    /// let report = PartiturTool::Workflow(ModuleEvent::from(SuperpowersV7Event::StartBrainstorming));
    /// assert_eq!(report.fixed_answer(), Some(Ok("recorded".into())));
    /// assert_eq!(PartiturTool::Peers(PeerTool::ListSessions).fixed_answer(), None);
    /// ```
    #[must_use]
    pub fn fixed_answer(&self) -> Option<ToolAnswer> {
        match self {
            Self::Workflow(event) => Some(Ok(workflow::tool_answer(event).to_owned())),
            Self::AskUser(question) => {
                Some(question::check(question).map(|()| QUESTION_RECORDED.to_owned()))
            }
            Self::Orchestrator(
                OrchestratorTool::ProposeChildren(_)
                | OrchestratorTool::ConfigureChildren(_)
                | OrchestratorTool::SendToChild { .. }
                | OrchestratorTool::ListChildren
                | OrchestratorTool::CancelChild { .. }
                | OrchestratorTool::GetChildResult { .. },
            )
            | Self::Session(SessionTool::Rename { .. } | SessionTool::ProposeTitle { .. })
            | Self::Peers(
                PeerTool::ProposeSession { .. }
                | PeerTool::ListSessions
                | PeerTool::ReadSession { .. },
            )
            | Self::Show(_)
            | Self::ShowImage { .. }
            | Self::RequestReview { .. }
            | Self::ReportWorkspace { .. } => None,
        }
    }
}

/// The instruction to write links, appended to every session's system prompt.
const LINKS: &str = "<partitur-links>
Write every URL, file and folder you mention as a Markdown link so the user can click it: [label](target). For a file or folder the target is its path, relative to your working folder or absolute, with :line appended when you point at a line, for example [`src/app.rs:42`](src/app.rs:42). This applies to file references in the file_path:line_number form too: wrap them in a link. Do not put links inside code blocks.
</partitur-links>";

/// The block appended to the system prompt of a session in `role`: the `<partitur-tools>`
/// block for the role, the `<partitur-links>` block, then the workflow instructions, an
/// orchestrator's with what each workflow adds for it, joined by line breaks.
#[must_use]
pub fn tool_instructions(role: ToolRole) -> String {
    format!(
        "{}\n{LINKS}\n{}",
        tools_block(role),
        workflow::instructions(role == ToolRole::Orchestrator)
    )
}

/// The text appended to the system prompt of a session in `role`: its
/// [tool instructions](tool_instructions), then a blank line and `orchestrator`, the block
/// naming a child's orchestrator, when there is one.
pub(crate) fn session_instructions(role: ToolRole, orchestrator: Option<&str>) -> String {
    let tools = tool_instructions(role);
    match orchestrator {
        Some(block) => format!("{tools}\n\n{block}"),
        None => tools,
    }
}

impl From<OrchestratorTool> for PartiturTool {
    fn from(tool: OrchestratorTool) -> Self {
        Self::Orchestrator(tool)
    }
}

impl From<ModuleEvent> for PartiturTool {
    fn from(event: ModuleEvent) -> Self {
        Self::Workflow(event)
    }
}

/// A session calling one of Partitur's tools, with the way to answer it.
#[derive(Debug, Clone)]
pub struct ToolCall {
    /// The session making the call.
    pub session: SessionId,
    /// What it asks for.
    pub tool: PartiturTool,
    /// Where the answer goes.
    pub reply: Arc<dyn ToolReply>,
}

impl PartialEq for ToolCall {
    /// Two calls are equal when they come from the same session, ask for the same thing and
    /// share one reply.
    fn eq(&self, other: &Self) -> bool {
        self.session == other.session
            && self.tool == other.tool
            && Arc::ptr_eq(&self.reply, &other.reply)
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

    use super::*;
    use crate::SuperpowersV7Event;
    use crate::question::{QUESTION_RECORDED, QuestionOption};
    use crate::testing::RecordingReply;

    fn endpoint() -> ToolEndpoint {
        ToolEndpoint {
            url: "http://127.0.0.1:9/s".into(),
            token: "abc123".into(),
        }
    }

    #[test]
    fn the_token_follows_the_url_as_its_last_segment() {
        assert_eq!(endpoint().url_with_token(), "http://127.0.0.1:9/s/abc123");
    }

    #[test]
    fn the_header_value_is_the_bearer_token() {
        assert_eq!(endpoint().bearer(), "Bearer abc123");
    }

    #[test]
    fn debug_output_hides_the_token() {
        let shown = format!("{:?}", endpoint());

        assert!(shown.contains("http://127.0.0.1:9/s"), "{shown}");
        assert!(shown.contains("<token>"), "{shown}");
        assert!(!shown.contains("abc123"), "{shown}");
    }

    #[test]
    fn redacting_replaces_every_token_and_leaves_an_empty_one_alone() {
        assert_eq!(
            endpoint().redacted("a abc123 b abc123"),
            "a <token> b <token>"
        );
        assert_eq!(ToolEndpoint::default().redacted("a b"), "a b");
    }

    #[test]
    fn a_function_gives_the_endpoints_and_has_nothing_to_forget() {
        let lookup = |session: &SessionId, role: ToolRole| ToolEndpoint {
            url: format!("{session}/{role:?}"),
            token: "t".into(),
        };
        let session = SessionId::new();

        ToolEndpoints::forget(&lookup, &session);

        assert_eq!(
            ToolEndpoints::endpoint(&lookup, &session, ToolRole::Child),
            ToolEndpoint {
                url: format!("{session}/Child"),
                token: "t".into(),
            }
        );
    }

    /// A token as the tool server makes them: 64 hexadecimal digits.
    const LONG: &str = "f579b374c9294b699c653747fbdeb8ed0e678861a5f249f683c207205283aebe";

    fn long() -> ToolEndpoint {
        ToolEndpoint {
            url: "http://127.0.0.1:9/s".into(),
            token: LONG.into(),
        }
    }

    #[test]
    fn the_whole_token_is_replaced_once() {
        assert_eq!(
            long().redacted(&format!("at http://h/s/{LONG} now")),
            "at http://h/s/<token> now"
        );
        assert_eq!(long().redacted(LONG), "<token>");
    }

    #[test]
    fn the_start_of_a_token_that_a_cut_line_ends_with_is_replaced() {
        assert_eq!(
            long().redacted(&format!("cannot reach http://h/s/{}", &LONG[..16])),
            "cannot reach http://h/s/<token>"
        );
        assert_eq!(
            long().redacted(&format!("http://h/s/{}… [cut]", &LONG[..40])),
            "http://h/s/<token>… [cut]"
        );
    }

    #[test]
    fn the_end_of_a_token_that_a_cut_text_starts_with_is_replaced() {
        assert_eq!(
            long().redacted(&format!("{} refused", &LONG[40..])),
            "<token> refused"
        );
        assert_eq!(long().redacted(&LONG[48..]), "<token>");
    }

    #[test]
    fn a_piece_from_the_middle_of_a_token_is_replaced() {
        assert_eq!(
            long().redacted(&format!("x{}y", &LONG[20..40])),
            "x<token>y"
        );
    }

    #[test]
    fn fewer_than_sixteen_characters_of_a_long_token_are_left() {
        for piece in [&LONG[..15], &LONG[49..], &LONG[30..45], &LONG[..1]] {
            let text = format!("see {piece} there");

            assert_eq!(long().redacted(&text), text);
        }
        assert_eq!(long().redacted(&LONG[..15]), &LONG[..15]);
    }

    #[test]
    fn every_piece_in_a_text_is_replaced() {
        assert_eq!(
            long().redacted(&format!("{} and {} and {LONG}", &LONG[..20], &LONG[30..50])),
            "<token> and <token> and <token>"
        );
    }

    #[test]
    fn a_piece_that_follows_another_at_once_is_replaced_too() {
        assert_eq!(
            long().redacted(&format!("{}{}", &LONG[20..36], &LONG[..16])),
            "<token><token>"
        );
        assert_eq!(
            long().redacted(&format!("{}{} end", &LONG[40..], &LONG[..17])),
            "<token><token> end"
        );
    }

    #[test]
    fn a_piece_is_replaced_as_far_as_it_follows_the_token() {
        // Sixteen characters of the token, then one that the token does not go on with.
        let other = if LONG.as_bytes()[36] == b'0' {
            '1'
        } else {
            '0'
        };

        assert_eq!(
            long().redacted(&format!("{}{other}", &LONG[20..36])),
            format!("<token>{other}")
        );
    }

    #[test]
    fn text_around_a_piece_keeps_its_characters() {
        assert_eq!(
            long().redacted(&format!("é{}ü — ✓", &LONG[..20])),
            "é<token>ü — ✓"
        );
        assert_eq!(long().redacted("é ü — ✓"), "é ü — ✓");
    }

    #[test]
    fn a_token_shorter_than_a_piece_is_replaced_only_whole() {
        let short = ToolEndpoint {
            url: String::new(),
            token: "0123456789abcdefg".into(),
        };

        assert_eq!(short.redacted("a 0123456789abcdefg b"), "a <token> b");
        assert_eq!(short.redacted("a 0123456789abcdef b"), "a <token> b");
        assert_eq!(short.redacted("a 0123456789abcde b"), "a 0123456789abcde b");
        assert_eq!(endpoint().redacted("abc12 bc123"), "abc12 bc123");
    }

    #[test]
    fn a_token_that_is_not_ascii_is_replaced_only_whole() {
        let odd = ToolEndpoint {
            url: String::new(),
            token: "schlüssel-äöü-geheim-0123456789".into(),
        };

        assert_eq!(
            odd.redacted("a schlüssel-äöü-geheim-0123456789 b"),
            "a <token> b"
        );
        assert_eq!(
            odd.redacted("a üssel-äöü-geheim-0123456789 b"),
            "a üssel-äöü-geheim-0123456789 b"
        );
    }

    fn call(session: &SessionId, prompt: &str, reply: &Arc<RecordingReply>) -> ToolCall {
        ToolCall {
            session: session.clone(),
            tool: OrchestratorTool::SendToChild {
                child: session.clone(),
                prompt: prompt.into(),
                decision: None,
            }
            .into(),
            reply: reply.clone(),
        }
    }

    fn question(labels: &[&str]) -> PartiturTool {
        PartiturTool::AskUser(Question {
            text: "Which way?".into(),
            options: labels
                .iter()
                .map(|label| QuestionOption {
                    label: (*label).into(),
                    description: None,
                })
                .collect(),
        })
    }

    fn start_session() -> PartiturTool {
        PartiturTool::Workflow(ModuleEvent::from(SuperpowersV7Event::StartSession {
            topic: "a".into(),
        }))
    }

    #[test]
    fn a_fixed_answer_depends_on_the_call_alone() {
        assert_eq!(start_session().fixed_answer(), Some(Ok("recorded".into())));
        assert_eq!(
            question(&["Inline", "Subagent"]).fixed_answer(),
            Some(Ok(QUESTION_RECORDED.into()))
        );
        assert_eq!(
            question(&["Inline"]).fixed_answer(),
            Some(Err("ask_user takes 2 to 6 options, got 1".into()))
        );
        assert_eq!(
            PartiturTool::Peers(PeerTool::ListSessions).fixed_answer(),
            None
        );
    }

    /// One value of every tool that is neither a workflow report nor a question.
    fn tools_the_app_answers() -> Vec<PartiturTool> {
        let session = SessionId::new();
        let child = session.clone();
        vec![
            OrchestratorTool::ProposeChildren(Vec::new()).into(),
            OrchestratorTool::ConfigureChildren(Vec::new()).into(),
            OrchestratorTool::SendToChild {
                child: child.clone(),
                prompt: "go".into(),
                decision: None,
            }
            .into(),
            OrchestratorTool::ListChildren.into(),
            OrchestratorTool::CancelChild {
                child: child.clone(),
            }
            .into(),
            OrchestratorTool::GetChildResult { child }.into(),
            SessionTool::Rename {
                title: "a".into(),
                session: None,
            }
            .into(),
            SessionTool::ProposeTitle { title: "a".into() }.into(),
            PeerTool::ProposeSession {
                repository: None,
                title: "a".into(),
                prompt: "b".into(),
                base: None,
                suggested: Suggested::default(),
            }
            .into(),
            PeerTool::ListSessions.into(),
            PeerTool::ReadSession {
                session,
                page: Some(1),
            }
            .into(),
            PartiturTool::Show(Drawing {
                kind: DrawingKind::Svg,
                markup: "<svg/>".into(),
            }),
            PartiturTool::ShowImage {
                path: "a.png".into(),
            },
            PartiturTool::RequestReview {
                summary: "a".into(),
            },
            PartiturTool::ReportWorkspace {
                repository: None,
                branch: "b".into(),
                worktree: None,
            },
        ]
    }

    #[test]
    fn only_reports_and_questions_have_a_fixed_answer() {
        for tool in tools_the_app_answers() {
            assert_eq!(tool.fixed_answer(), None, "{tool:?}");
        }
    }

    #[test]
    fn every_tool_survives_json() {
        let tools = tools_the_app_answers()
            .into_iter()
            .chain([start_session(), question(&["a", "b"])]);
        for tool in tools {
            let json = serde_json::to_string(&tool).unwrap();
            assert_eq!(serde_json::from_str::<PartiturTool>(&json).unwrap(), tool);
        }
    }

    #[test]
    fn session_instructions_append_the_orchestrator_block_after_a_blank_line() {
        assert_eq!(
            session_instructions(ToolRole::Child, Some("<block>")),
            format!("{}\n\n<block>", tool_instructions(ToolRole::Child))
        );
        assert_eq!(
            session_instructions(ToolRole::Plain, None),
            tool_instructions(ToolRole::Plain)
        );
    }

    #[test]
    fn tool_instructions_start_with_the_tools_block() {
        let instructions = tool_instructions(ToolRole::Child);

        assert!(instructions.starts_with("<partitur-tools>"));
        assert!(instructions.contains("report_workspace"));
        assert!(!tool_instructions(ToolRole::Orchestrator).contains("report_workspace"));
        assert!(instructions.contains(&workflow::instructions(false)));
        assert!(tool_instructions(ToolRole::Orchestrator).contains(&workflow::instructions(true)));
    }

    #[test]
    fn tool_instructions_ask_for_clickable_links() {
        for role in [ToolRole::Plain, ToolRole::Child, ToolRole::Orchestrator] {
            let instructions = tool_instructions(role);

            assert!(instructions.contains("<partitur-links>"), "{role:?}");
            assert!(
                instructions.contains("[`src/app.rs:42`](src/app.rs:42)"),
                "{role:?}"
            );
        }
    }

    #[test]
    fn calls_are_equal_when_session_tool_and_reply_match() {
        let reply = RecordingReply::new();
        let a = SessionId::new();

        assert_eq!(call(&a, "go", &reply), call(&a, "go", &reply));
        assert_eq!(call(&a, "go", &reply), call(&a, "go", &reply).clone());
    }

    #[test]
    fn calls_differ_in_session_tool_or_reply() {
        let reply = RecordingReply::new();
        let a = SessionId::new();

        assert_ne!(
            call(&a, "go", &reply),
            call(&SessionId::new(), "go", &reply)
        );
        assert_ne!(call(&a, "go", &reply), call(&a, "stop", &reply));
        assert_ne!(
            call(&a, "go", &reply),
            call(&a, "go", &RecordingReply::new())
        );
    }

    #[test]
    fn a_reply_keeps_only_its_first_answer() {
        let reply = RecordingReply::new();
        assert!(reply.is_waiting());

        reply.send(Ok("first".into()));
        reply.send(Err("second".into()));

        assert_eq!(reply.answers(), [Ok("first".to_owned())]);
    }
}
