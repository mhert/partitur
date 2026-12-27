//! Which channel carries a session's text to its agent: one rule, which does no I/O.
//!
//! A session's text is its setup's system text ([`SessionSetup::instructions`]) followed by its
//! role's tool guide ([`tool_guide`]), which [`session_text`] joins with a line break, leaving
//! out what is empty. An agent whose profile says it shows its model a tool server's
//! instructions ([`AgentProfile::shows_server_instructions`]) reads the guide where Partitur's
//! tool server sends it, so its text is the system text alone.
//!
//! [`delivery`] gives one of four values, by the first of these that applies:
//!
//! 1. The text is empty, as a command checker's is: nothing is sent ([`Delivery::Nothing`]). An
//!    empty text is never sent, and that is decided here and nowhere else.
//! 2. The profile says the agent reads Partitur's instructions file
//!    ([`AgentProfile::reads_instructions_file`]), and the connection's folder was written
//!    ([`SessionFolder::Written`]): the file carries the text ([`Delivery::File`]) and nothing
//!    else is sent. The file always holds the system text and the guide.
//! 3. The agent's `initialize` answer advertised the system prompt capability: every request
//!    that opens the session carries the text in its standard `systemPrompt`
//!    ([`Delivery::SystemPrompt`]).
//! 4. The agent creates the session: the text goes ahead of its first prompt
//!    ([`Delivery::FirstPrompt`]). A session the agent loads holds that prompt in its history,
//!    so it is sent nothing ([`Delivery::Nothing`]).
//!
//! So an agent that reads the file but has no written folder, because its backend has none or
//! because it could not be written, still gets the text, by the third or the fourth. The session
//! loop ([`crate::protocol::drive`]) asks once and only acts on the value.

use partitur_core::{SessionSetup, tool_guide};

use crate::agent::AgentProfile;
use crate::connection::{Open, SessionFolder};

/// The channel that carries a session's text to its agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// The instructions file in the connection's folder carries it, and nothing else is sent.
    File,
    /// The `systemPrompt` of every request that opens the session carries this text.
    SystemPrompt(String),
    /// This text goes ahead of the first prompt sent.
    FirstPrompt(String),
    /// Nothing is sent.
    Nothing,
}

/// Which channel carries `setup`'s text. `profile` gives the agent's two answers, `folder`
/// says what became of the connection's folder, `takes_system_prompt` whether the agent's
/// `initialize` answer advertised the capability, and `open` whether the agent creates the
/// session.
pub(crate) fn delivery(
    profile: &dyn AgentProfile,
    folder: SessionFolder,
    takes_system_prompt: bool,
    open: &Open,
    setup: &SessionSetup,
) -> Delivery {
    let text = session_text(setup, !profile.shows_server_instructions());
    if text.is_empty() {
        return Delivery::Nothing;
    }
    let read_from_the_file = match folder {
        SessionFolder::Written => profile.reads_instructions_file(),
        SessionFolder::Unwritten | SessionFolder::Absent => false,
    };
    if read_from_the_file {
        return Delivery::File;
    }
    if takes_system_prompt {
        return Delivery::SystemPrompt(text);
    }
    match open {
        Open::New => Delivery::FirstPrompt(text),
        Open::Load(_) => Delivery::Nothing,
    }
}

/// The text of a session opened with `setup`: its system text and, when `with_guide`, its
/// role's tool guide after a line break. What is empty is left out, so a session with neither
/// has an empty text.
pub(crate) fn session_text(setup: &SessionSetup, with_guide: bool) -> String {
    let guide = if with_guide {
        tool_guide(setup.role)
    } else {
        String::new()
    };
    [setup.instructions.as_str(), guide.as_str()]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use partitur_core::{BackendSessionId, ToolRole};

    use super::*;
    use crate::agent::claude::Claude;
    use crate::agent::for_agent;
    use crate::agent::gemini::Gemini;

    /// A plain session's setup whose system text is `system`.
    fn setup() -> SessionSetup {
        SessionSetup {
            role: ToolRole::Plain,
            instructions: "system".to_owned(),
        }
    }

    /// The text of [`setup`] with a plain session's tool guide.
    fn with_guide() -> String {
        format!("system\n{}", tool_guide(ToolRole::Plain))
    }

    /// A command checker's setup, which has no text of either kind.
    fn checker() -> SessionSetup {
        SessionSetup {
            role: ToolRole::Checker,
            instructions: String::new(),
        }
    }

    /// The profile of an agent Partitur does not know: it neither reads the file nor shows a
    /// server's instructions.
    fn unknown() -> &'static dyn AgentProfile {
        for_agent(None)
    }

    #[test]
    fn the_file_carries_the_text_of_an_agent_that_reads_it() {
        assert_eq!(
            delivery(&Gemini, SessionFolder::Written, true, &Open::New, &setup()),
            Delivery::File
        );
    }

    #[test]
    fn without_the_file_the_system_prompt_carries_it() {
        for folder in [SessionFolder::Unwritten, SessionFolder::Absent] {
            assert_eq!(
                delivery(&Gemini, folder, true, &Open::New, &setup()),
                Delivery::SystemPrompt(with_guide()),
                "{folder:?}"
            );
        }
        // A written folder is nothing to an agent that does not read it.
        assert_eq!(
            delivery(
                unknown(),
                SessionFolder::Written,
                true,
                &Open::New,
                &setup()
            ),
            Delivery::SystemPrompt(with_guide())
        );
    }

    #[test]
    fn without_either_it_goes_ahead_of_the_first_prompt_of_a_created_session() {
        let folder = SessionFolder::Written;
        assert_eq!(
            delivery(unknown(), folder, false, &Open::New, &setup()),
            Delivery::FirstPrompt(with_guide())
        );
        // A loaded session's history holds its first prompt, and the text ahead of it.
        let load = Open::Load(BackendSessionId::new("s-1"));
        assert_eq!(
            delivery(unknown(), folder, false, &load, &setup()),
            Delivery::Nothing
        );
    }

    #[test]
    fn an_agent_that_shows_server_instructions_gets_no_guide() {
        assert_eq!(
            delivery(&Claude, SessionFolder::Written, true, &Open::New, &setup()),
            Delivery::SystemPrompt("system".to_owned())
        );
    }

    #[test]
    fn an_empty_text_is_never_sent() {
        let folder = SessionFolder::Written;
        for (profile, takes_system_prompt) in [
            (&Gemini as &dyn AgentProfile, true),
            (unknown(), true),
            (unknown(), false),
        ] {
            let label = profile.label();
            assert_eq!(
                delivery(profile, folder, takes_system_prompt, &Open::New, &checker()),
                Delivery::Nothing,
                "{label} {takes_system_prompt}"
            );
        }
    }

    #[test]
    fn the_sessions_text_joins_what_is_not_empty() {
        assert_eq!(session_text(&setup(), true), with_guide());
        assert_eq!(session_text(&setup(), false), "system");
        let bare = SessionSetup {
            role: ToolRole::Plain,
            instructions: String::new(),
        };
        assert_eq!(session_text(&bare, true), tool_guide(ToolRole::Plain));
        assert_eq!(session_text(&checker(), true), "");
    }
}
