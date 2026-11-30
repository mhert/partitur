//! Reads a Claude Code session file. Every line is a JSON object kept as an open-ended
//! `serde_json::Value`, since the format has many line kinds and grows. The conversation is the
//! active branch: the chain of user and assistant lines that leads back from the last one
//! through `parentUuid` (and `logicalParentUuid` across a compaction), so abandoned branches of
//! a rewound conversation are left out. Sidechain, meta and compaction summary lines are never
//! kept, and the text Claude Code injects into user turns is dropped or, for a slash command,
//! turned back into what the user typed. A tool call shows as the Claude adapter shows it (see
//! `tools`) and a result completes the call it answers; a result with no call before it on the
//! branch is dropped, and a call that never got a result ends failed after the last line.

mod tools;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::backend::SentAttachment;
use crate::ids::BackendSessionId;
use crate::record::TranscriptRecord;
use crate::session::split_skill;

/// What can make a session file unreadable as a conversation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ParseError {
    /// Not one line of the text is a JSON object.
    #[error("no line is JSON")]
    NotJsonLines,
    /// The file holds neither a user prompt nor an agent reply.
    #[error("no prompt and no reply")]
    NoConversation,
}

/// An image a user turn carried, still as base64 text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedImage {
    /// The file name the image gets: `image-<n>.<ext>`, `n` counting from 1 in the session.
    pub name: String,
    /// The media type, such as `image/png`.
    pub mime: String,
    /// The image's bytes in base64.
    pub base64: String,
}

/// A Claude Code session read from its file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeSession {
    /// The session's id, taken from the file name.
    pub id: BackendSessionId,
    /// The working directory of the first line that names one.
    pub cwd: PathBuf,
    /// The first timestamp, in Unix seconds.
    pub created_at: u64,
    /// The last timestamp, in Unix seconds.
    pub last_activity: u64,
    /// The latest title Claude Code generated.
    pub ai_title: Option<String>,
    /// The latest title the user gave with `/rename`.
    pub custom_title: Option<String>,
    /// The text of the first kept user prompt.
    pub first_prompt: String,
    /// The git branch the session ended on.
    pub branch: Option<String>,
    /// Whether the file mentions Partitur's own tools, so it was driven by Partitur.
    pub names_partitur: bool,
    /// The id of every user and assistant line, kept or not.
    pub message_ids: BTreeSet<String>,
    /// The active branch's conversation.
    pub records: Vec<TranscriptRecord>,
    /// The images of the conversation, in the order they appear.
    pub images: Vec<ImportedImage>,
}

/// Text Claude Code injects into a user turn, which the user never typed.
const INJECTED: [&str; 7] = [
    "<local-command-stdout>",
    "<local-command-caveat>",
    "<system-reminder>",
    "<bash-input>",
    "<bash-stdout>",
    "<bash-stderr>",
    "[Request interrupted by user",
];

/// Reads a session file's text. `id` is the session's id (the file name without extension).
///
/// Lines that are not JSON objects, a truncated last line among them, are skipped.
///
/// # Errors
///
/// [`ParseError::NotJsonLines`] when no line is a JSON object, and
/// [`ParseError::NoConversation`] when the active branch has no user text and no agent text.
pub fn parse_session(id: &str, text: &str) -> Result<ClaudeSession, ParseError> {
    let lines: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(Value::is_object)
        .collect();
    if lines.is_empty() {
        return Err(ParseError::NotJsonLines);
    }

    let mut cwd = None;
    let mut branch = None;
    let mut ai_title = None;
    let mut custom_title = None;
    let mut times = Vec::new();
    for line in &lines {
        if cwd.is_none() {
            cwd = str_field(line, "cwd").map(PathBuf::from);
        }
        if let Some(value) = str_field(line, "gitBranch") {
            branch = Some(value.to_owned());
        }
        if let Some(seconds) = str_field(line, "timestamp").and_then(seconds) {
            times.push(seconds);
        }
        match str_field(line, "type") {
            Some("ai-title") => {
                ai_title = str_field(line, "aiTitle").map(str::to_owned).or(ai_title);
            }
            Some("custom-title") => {
                custom_title = str_field(line, "customTitle")
                    .map(str::to_owned)
                    .or(custom_title);
            }
            _ => {}
        }
    }

    let messages: Vec<&Value> = lines.iter().filter(|line| is_message(line)).collect();
    let message_ids = messages
        .iter()
        .filter_map(|line| str_field(line, "uuid"))
        .map(str::to_owned)
        .collect();
    let chain = active_chain(&lines);

    let mut records = Vec::new();
    let mut images = Vec::new();
    let mut first_prompt = None;
    let mut open_calls = Vec::new();
    let working_dir = cwd.unwrap_or_default();
    for line in messages.iter().filter(|line| {
        str_field(line, "uuid").is_some_and(|uuid| chain.contains(uuid)) && !is_dropped(line)
    }) {
        let content = line.pointer("/message/content");
        if str_field(line, "type") == Some("user") {
            user_records(
                content,
                &mut records,
                &mut images,
                &mut first_prompt,
                &mut open_calls,
            );
        } else {
            assistant_records(content, &mut records, &mut open_calls, &working_dir);
        }
    }
    records.extend(open_calls.iter().map(|id| tools::unanswered(id)));
    let conversation = records.iter().any(|record| {
        matches!(
            record,
            TranscriptRecord::UserText(_) | TranscriptRecord::AgentText(_)
        )
    });
    if !conversation {
        return Err(ParseError::NoConversation);
    }
    if let Some(title) = &ai_title {
        records.push(TranscriptRecord::Title(title.clone()));
    }

    Ok(ClaudeSession {
        id: BackendSessionId::new(id),
        cwd: working_dir,
        created_at: times.first().copied().unwrap_or_default(),
        last_activity: times.last().copied().unwrap_or_default(),
        ai_title,
        custom_title,
        first_prompt: first_prompt.unwrap_or_default(),
        branch: branch.filter(|branch| !branch.is_empty()),
        names_partitur: text.contains("mcp__partitur__"),
        message_ids,
        records,
        images,
    })
}

fn str_field<'a>(line: &'a Value, key: &str) -> Option<&'a str> {
    line.get(key).and_then(Value::as_str)
}

/// A timestamp as Unix seconds; one before 1970 or not in RFC 3339 does not count.
fn seconds(text: &str) -> Option<u64> {
    let timestamp: jiff::Timestamp = text.parse().ok()?;
    u64::try_from(timestamp.as_second()).ok()
}

fn is_message(line: &Value) -> bool {
    matches!(str_field(line, "type"), Some("user" | "assistant"))
}

fn flag(line: &Value, key: &str) -> bool {
    line.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Lines that are never kept, though they may sit on the chain.
fn is_dropped(line: &Value) -> bool {
    flag(line, "isSidechain") || flag(line, "isMeta") || flag(line, "isCompactSummary")
}

/// The ids on the path from the last message back to the first. The path runs through every
/// line with a `uuid`, since attachment and system lines (a compaction's boundary among them)
/// sit between messages.
fn active_chain(lines: &[Value]) -> HashSet<String> {
    let by_id: HashMap<&str, &Value> = lines
        .iter()
        .filter_map(|line| Some((str_field(line, "uuid")?, line)))
        .collect();
    let mut chain = HashSet::new();
    let mut next = lines
        .iter()
        .rev()
        .filter(|line| is_message(line) && !flag(line, "isSidechain"))
        .find_map(|line| str_field(line, "uuid"));
    while let Some(uuid) = next {
        if !chain.insert(uuid.to_owned()) {
            break;
        }
        next = by_id.get(uuid).and_then(|line| {
            str_field(line, "parentUuid").or_else(|| str_field(line, "logicalParentUuid"))
        });
    }
    chain
}

/// The blocks of a message's content; a plain string has none.
fn blocks(content: Option<&Value>) -> Vec<&Value> {
    match content {
        Some(Value::Array(blocks)) => blocks.iter().collect(),
        _ => Vec::new(),
    }
}

fn user_records(
    content: Option<&Value>,
    records: &mut Vec<TranscriptRecord>,
    images: &mut Vec<ImportedImage>,
    first_prompt: &mut Option<String>,
    open_calls: &mut Vec<String>,
) {
    let mut texts = Vec::new();
    let mut sent = Vec::new();
    if let Some(Value::String(text)) = content {
        texts.extend(user_text(text));
    }
    for block in blocks(content) {
        match str_field(block, "type") {
            Some("tool_result") => {
                let id = str_field(block, "tool_use_id").unwrap_or_default();
                if let Some(position) = open_calls.iter().position(|open| open == id) {
                    open_calls.remove(position);
                    records.push(tools::tool_result(
                        id,
                        block.get("content").unwrap_or(&Value::Null),
                        flag(block, "is_error"),
                    ));
                }
            }
            Some("text") => texts.extend(str_field(block, "text").and_then(user_text)),
            Some("image") => {
                if let Some(image) = image(block, images.len() + 1) {
                    sent.push(SentAttachment::Image {
                        name: image.name.clone(),
                        copy: image.name.clone().into(),
                        preview: None,
                    });
                    images.push(image);
                }
            }
            _ => {}
        }
    }
    if texts.is_empty() && sent.is_empty() {
        return;
    }
    let text = texts.join("\n");
    if first_prompt.is_none() && !text.is_empty() {
        *first_prompt = Some(typed(&text));
    }
    records.push(TranscriptRecord::TurnStarted);
    records.push(TranscriptRecord::UserText(text));
    if !sent.is_empty() {
        records.push(TranscriptRecord::UserAttachments(sent));
    }
}

/// The prompt with its leading skill, if any, kept in front of the rest.
fn typed(text: &str) -> String {
    match split_skill(text) {
        (Some(skill), "") => skill,
        (Some(skill), rest) => format!("{skill} {rest}"),
        (None, rest) => rest.to_owned(),
    }
}

/// What a user text block contributes: nothing for injected text, the typed command for a
/// slash command, else the text itself.
fn user_text(text: &str) -> Option<String> {
    let trimmed = text.trim_start();
    if trimmed.starts_with("<command-name>") {
        let name = tag(trimmed, "command-name")?;
        let args = tag(trimmed, "command-args").unwrap_or_default();
        return Some(format!("{name} {args}").trim().to_owned());
    }
    if INJECTED.iter().any(|prefix| trimmed.starts_with(prefix)) {
        return None;
    }
    Some(text.to_owned())
}

/// The trimmed text between `<name>` and `</name>`.
fn tag<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let (_, after) = text.split_once(&format!("<{name}>"))?;
    let (inside, _) = after.split_once(&format!("</{name}>"))?;
    Some(inside.trim())
}

fn image(block: &Value, number: usize) -> Option<ImportedImage> {
    let source = block.get("source")?;
    let mime = str_field(source, "media_type")?;
    let data = str_field(source, "data")?;
    let extension = match mime.strip_prefix("image/")? {
        "jpeg" => "jpg",
        other => other,
    };
    Some(ImportedImage {
        name: format!("image-{number}.{extension}"),
        mime: mime.to_owned(),
        base64: data.to_owned(),
    })
}

fn assistant_records(
    content: Option<&Value>,
    records: &mut Vec<TranscriptRecord>,
    open_calls: &mut Vec<String>,
    cwd: &Path,
) {
    for block in blocks(content) {
        match str_field(block, "type") {
            Some("tool_use") => {
                if let (Some(id), Some(name)) = (str_field(block, "id"), str_field(block, "name")) {
                    let input = block.get("input").unwrap_or(&Value::Null);
                    records.push(tools::tool_call(id, name, input, cwd));
                    open_calls.push(id.to_owned());
                }
            }
            Some("text") => {
                if let Some(text) = str_field(block, "text") {
                    records.push(TranscriptRecord::AgentText(text.to_owned()));
                }
            }
            Some("thinking") => {
                if let Some(text) = str_field(block, "thinking") {
                    records.push(TranscriptRecord::AgentThought(text.to_owned()));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::backend::ToolStatus;
    use crate::ids::ToolCallId;

    fn user(uuid: &str, parent: &str, content: &str) -> String {
        let parent = if parent.is_empty() {
            "null".to_owned()
        } else {
            format!("\"{parent}\"")
        };
        format!(
            "{{\"type\":\"user\",\"uuid\":\"{uuid}\",\"parentUuid\":{parent},\"cwd\":\"/w/p\",\"timestamp\":\"2026-05-01T10:00:00Z\",\"message\":{{\"role\":\"user\",\"content\":{content}}}}}\n"
        )
    }

    fn assistant(uuid: &str, parent: &str, blocks: &str) -> String {
        format!(
            "{{\"type\":\"assistant\",\"uuid\":\"{uuid}\",\"parentUuid\":\"{parent}\",\"timestamp\":\"2026-05-01T10:05:00Z\",\"message\":{{\"role\":\"assistant\",\"content\":{blocks}}}}}\n"
        )
    }

    fn text(value: &str) -> String {
        format!("[{{\"type\":\"text\",\"text\":\"{value}\"}}]")
    }

    fn texts(session: &ClaudeSession) -> Vec<&str> {
        session
            .records
            .iter()
            .filter_map(|record| match record {
                TranscriptRecord::UserText(text) | TranscriptRecord::AgentText(text) => {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect()
    }

    fn basic() -> String {
        concat!(
            "{\"type\":\"user\",\"uuid\":\"u1\",\"parentUuid\":null,\"cwd\":\"/w/p\",\"gitBranch\":\"main\",\"timestamp\":\"2026-05-01T10:00:00Z\",\"message\":{\"role\":\"user\",\"content\":\"Fix the login\"}}\n",
            "{\"type\":\"assistant\",\"uuid\":\"u2\",\"parentUuid\":\"u1\",\"timestamp\":\"2026-05-01T10:05:00Z\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"thinking\",\"thinking\":\"Hmm\"},{\"type\":\"text\",\"text\":\"Done\"},{\"type\":\"tool_use\",\"id\":\"t\",\"name\":\"Bash\",\"input\":{}}]}}\n",
            "{\"type\":\"ai-title\",\"aiTitle\":\"Login fix\"}\n",
            "{\"type\":\"custom-title\",\"customTitle\":\"My name\"}\n",
            "\n",
        )
        .to_owned()
    }

    #[test]
    fn reads_metadata() {
        let session = parse_session("s-1", &basic()).unwrap();
        assert_eq!(session.id, BackendSessionId::new("s-1"));
        assert_eq!(session.cwd, PathBuf::from("/w/p"));
        assert_eq!(session.created_at, 1_777_629_600);
        assert_eq!(session.last_activity, 1_777_629_900);
        assert_eq!(session.ai_title.as_deref(), Some("Login fix"));
        assert_eq!(session.custom_title.as_deref(), Some("My name"));
        assert_eq!(session.first_prompt, "Fix the login");
        assert_eq!(session.branch.as_deref(), Some("main"));
        assert_eq!(
            session.message_ids,
            BTreeSet::from(["u1".to_owned(), "u2".to_owned()])
        );
        assert!(!session.names_partitur);
    }

    #[test]
    fn records_turns_text_and_thoughts() {
        let session = parse_session("s-1", &basic()).unwrap();
        assert_eq!(
            session.records,
            vec![
                TranscriptRecord::TurnStarted,
                TranscriptRecord::UserText("Fix the login".into()),
                TranscriptRecord::AgentThought("Hmm".into()),
                TranscriptRecord::AgentText("Done".into()),
                tools::tool_call("t", "Bash", &serde_json::json!({}), Path::new("/w/p")),
                failed("t"),
                TranscriptRecord::Title("Login fix".into()),
            ]
        );
    }

    fn failed(id: &str) -> TranscriptRecord {
        TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new(id),
            title: None,
            kind: None,
            status: Some(ToolStatus::Failed),
            content: None,
            raw_output: None,
            raw_input: None,
            call_result: None,
            widget: None,
        }
    }

    fn call_block(id: &str, command: &str) -> String {
        format!(
            "[{{\"type\":\"tool_use\",\"id\":\"{id}\",\"name\":\"Bash\",\"input\":{{\"command\":\"{command}\"}}}}]"
        )
    }

    fn result_block(id: &str, content: &str, error: bool) -> String {
        format!(
            "[{{\"type\":\"tool_result\",\"tool_use_id\":\"{id}\",\"content\":\"{content}\",\"is_error\":{error}}}]"
        )
    }

    #[test]
    fn tool_calls_join_the_transcript() {
        let file = [
            user("u1", "", "\"run it\""),
            assistant("a1", "u1", &call_block("t1", "ls")),
            user("u2", "a1", &result_block("t1", "files", false)),
            assistant("a2", "u2", &text("done")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(
            session.records,
            vec![
                TranscriptRecord::TurnStarted,
                TranscriptRecord::UserText("run it".into()),
                tools::tool_call(
                    "t1",
                    "Bash",
                    &serde_json::json!({"command": "ls"}),
                    Path::new("/w/p")
                ),
                tools::tool_result("t1", &serde_json::json!("files"), false),
                TranscriptRecord::AgentText("done".into()),
            ]
        );
        assert_eq!(session.first_prompt, "run it");
    }

    #[test]
    fn a_failed_result_fails_the_call() {
        let file = [
            user("u1", "", "\"run it\""),
            assistant("a1", "u1", &call_block("t1", "ls")),
            user("u2", "a1", &result_block("t1", "boom", true)),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(
            session.records.last(),
            Some(&tools::tool_result("t1", &serde_json::json!("boom"), true))
        );
    }

    #[test]
    fn drops_orphan_results() {
        let file = [
            user("u1", "", &result_block("gone", "stray", false)),
            assistant("a1", "u1", &call_block("t1", "ls")),
            user("u2", "a1", &result_block("t1", "ok", false)),
            user("u3", "u2", &result_block("t1", "again", false)),
            assistant("a2", "u3", &text("done")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        let updates: Vec<_> = session
            .records
            .iter()
            .filter(|record| matches!(record, TranscriptRecord::ToolCallUpdate { .. }))
            .collect();
        assert_eq!(
            updates,
            vec![&tools::tool_result("t1", &serde_json::json!("ok"), false)]
        );
        assert!(!session.records.contains(&TranscriptRecord::TurnStarted));
        assert_eq!(session.first_prompt, "");
    }

    #[test]
    fn unanswered_call_ends_failed() {
        let file = [
            user("u1", "", "\"go\""),
            assistant("a1", "u1", &call_block("t1", "ls")),
            assistant("a2", "a1", &text("later")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(session.records.last(), Some(&failed("t1")));
        let ends = session.records.len();
        assert_eq!(
            session.records.get(ends - 2),
            Some(&TranscriptRecord::AgentText("later".into()))
        );
    }

    #[test]
    fn tool_blocks_without_an_id_or_name_are_skipped() {
        let blocks = "[{\"type\":\"tool_use\",\"name\":\"Bash\"},{\"type\":\"tool_use\",\"id\":\"x\"},{\"type\":\"text\",\"text\":\"hi\"}]";
        let file = [user("u1", "", "\"go\""), assistant("a1", "u1", blocks)].concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(texts(&session), vec!["go", "hi"]);
        assert_eq!(session.records.len(), 3);
    }

    #[test]
    fn an_empty_branch_is_no_branch_and_the_last_line_wins() {
        let file = format!(
            "{}{}{}",
            basic(),
            "{\"type\":\"mode\",\"gitBranch\":\"feat/x\"}\n",
            "{\"type\":\"mode\",\"gitBranch\":\"\"}\n"
        );
        assert_eq!(parse_session("s", &file).unwrap().branch, None);
        let file = format!(
            "{}{}",
            basic(),
            "{\"type\":\"mode\",\"gitBranch\":\"feat/x\"}\n"
        );
        assert_eq!(
            parse_session("s", &file).unwrap().branch.as_deref(),
            Some("feat/x")
        );
    }

    #[test]
    fn follows_the_last_branch() {
        let file = [
            user("u1", "", "\"first\""),
            assistant("a1", "u1", &text("answer one")),
            user("u2", "a1", "\"abandoned\""),
            assistant("a2", "u2", &text("abandoned answer")),
            user("u3", "a1", "\"rewound\""),
            assistant("a3", "u3", &text("last answer")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(
            texts(&session),
            vec!["first", "answer one", "rewound", "last answer"]
        );
        assert_eq!(session.message_ids.len(), 6);
        assert_eq!(session.first_prompt, "first");
    }

    #[test]
    fn continues_across_compaction() {
        let file = [
            user("u1", "", "\"before\""),
            assistant("a1", "u1", &text("earlier")),
            "{\"type\":\"system\",\"subtype\":\"compact_boundary\",\"uuid\":\"b1\",\"parentUuid\":null,\"logicalParentUuid\":\"a1\"}\n".to_owned(),
            "{\"type\":\"user\",\"uuid\":\"c1\",\"parentUuid\":\"b1\",\"isCompactSummary\":true,\"message\":{\"role\":\"user\",\"content\":\"summary of it all\"}}\n".to_owned(),
            user("u2", "c1", "\"after\""),
            assistant("a2", "u2", &text("later")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(texts(&session), vec!["before", "earlier", "after", "later"]);
        assert_eq!(session.message_ids.len(), 5);
    }

    #[test]
    fn walks_through_attachment_parents() {
        let file = [
            user("u1", "", "\"first\""),
            "{\"type\":\"attachment\",\"uuid\":\"t1\",\"parentUuid\":\"u1\",\"attachment\":{\"type\":\"hook\"}}\n".to_owned(),
            assistant("a1", "t1", &text("reply")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(texts(&session), vec!["first", "reply"]);
        assert_eq!(
            session.message_ids,
            BTreeSet::from(["u1".to_owned(), "a1".to_owned()])
        );
    }

    #[test]
    fn a_missing_parent_ends_the_chain() {
        let file = [
            user("u1", "", "\"lost\""),
            assistant("a1", "gone", &text("kept")),
        ]
        .concat();
        assert_eq!(texts(&parse_session("s", &file).unwrap()), vec!["kept"]);
    }

    #[test]
    fn a_cycle_ends_the_chain() {
        let file = [
            user("u1", "a1", "\"loop\""),
            assistant("a1", "u1", &text("round")),
        ]
        .concat();
        assert_eq!(
            texts(&parse_session("s", &file).unwrap()),
            vec!["loop", "round"]
        );
    }

    #[test]
    fn drops_injected_user_text() {
        let file = [
            user("u1", "", "\"<system-reminder>be good</system-reminder>\""),
            user(
                "u2",
                "u1",
                "[{\"type\":\"text\",\"text\":\"[Request interrupted by user]\"}]",
            ),
            user(
                "u3",
                "u2",
                "\"<local-command-stdout>ok</local-command-stdout>\"",
            ),
            user("u4", "u3", "\"real prompt\""),
            assistant("a1", "u4", &text("reply")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(texts(&session), vec!["real prompt", "reply"]);
        assert_eq!(
            session
                .records
                .iter()
                .filter(|record| **record == TranscriptRecord::TurnStarted)
                .count(),
            1
        );
        assert_eq!(session.first_prompt, "real prompt");
    }

    #[test]
    fn keeps_slash_command() {
        let command = "\"<command-name>/brainstorming</command-name>\\n<command-message>brainstorming</command-message>\\n<command-args>import</command-args>\"";
        let file = [user("u1", "", command), assistant("a1", "u1", &text("ok"))].concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(texts(&session), vec!["/brainstorming import", "ok"]);
        assert_eq!(session.first_prompt, "/brainstorming import");
        let bare = "\"<command-name>/clear</command-name>\\n<command-args></command-args>\"";
        let file = [user("u1", "", bare), assistant("a1", "u1", &text("ok"))].concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(texts(&session)[0], "/clear");
        assert_eq!(session.first_prompt, "/clear");
    }

    #[test]
    fn images_become_attachments() {
        let content = "[{\"type\":\"text\",\"text\":\"look\"},{\"type\":\"image\",\"source\":{\"type\":\"base64\",\"media_type\":\"image/png\",\"data\":\"iVBO\"}},{\"type\":\"image\",\"source\":{\"type\":\"base64\",\"media_type\":\"image/jpeg\",\"data\":\"/9j/\"}}]";
        let file = [
            user("u1", "", content),
            assistant("a1", "u1", &text("seen")),
        ]
        .concat();
        let session = parse_session("s", &file).unwrap();
        assert_eq!(
            session.images,
            vec![
                ImportedImage {
                    name: "image-1.png".into(),
                    mime: "image/png".into(),
                    base64: "iVBO".into()
                },
                ImportedImage {
                    name: "image-2.jpg".into(),
                    mime: "image/jpeg".into(),
                    base64: "/9j/".into()
                },
            ]
        );
        assert_eq!(
            session.records[..3],
            [
                TranscriptRecord::TurnStarted,
                TranscriptRecord::UserText("look".into()),
                TranscriptRecord::UserAttachments(vec![
                    SentAttachment::Image {
                        name: "image-1.png".into(),
                        copy: "image-1.png".into(),
                        preview: None
                    },
                    SentAttachment::Image {
                        name: "image-2.jpg".into(),
                        copy: "image-2.jpg".into(),
                        preview: None
                    },
                ]),
            ]
        );
    }

    #[test]
    fn an_image_only_prompt_is_not_the_first_prompt() {
        let image =
            "[{\"type\":\"image\",\"source\":{\"media_type\":\"image/png\",\"data\":\"iVBO\"}}]";
        let file = [
            user("u1", "", image),
            assistant("a1", "u1", &text("seen")),
            user("u2", "a1", "\"words\""),
        ]
        .concat();
        assert_eq!(parse_session("s", &file).unwrap().first_prompt, "words");
    }

    #[test]
    fn a_gif_and_a_webp_keep_their_extension() {
        let content = "[{\"type\":\"image\",\"source\":{\"media_type\":\"image/gif\",\"data\":\"R0lG\"}},{\"type\":\"image\",\"source\":{\"media_type\":\"image/webp\",\"data\":\"UklG\"}},{\"type\":\"image\",\"source\":{\"media_type\":\"text/plain\",\"data\":\"x\"}},{\"type\":\"image\"}]";
        let file = [
            user("u1", "", content),
            assistant("a1", "u1", &text("seen")),
        ]
        .concat();
        let names: Vec<_> = parse_session("s", &file)
            .unwrap()
            .images
            .into_iter()
            .map(|image| image.name)
            .collect();
        assert_eq!(names, vec!["image-1.gif", "image-2.webp"]);
    }

    #[test]
    fn skips_sidechain_and_meta_lines() {
        let file = [
            user("u1", "", "\"real\""),
            "{\"type\":\"user\",\"uuid\":\"m1\",\"parentUuid\":\"u1\",\"isMeta\":true,\"message\":{\"content\":\"meta text\"}}\n".to_owned(),
            "{\"type\":\"assistant\",\"uuid\":\"s1\",\"parentUuid\":\"m1\",\"isSidechain\":true,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"side\"}]}}\n".to_owned(),
            assistant("a1", "m1", &text("main")),
        ]
        .concat();
        assert_eq!(
            texts(&parse_session("s", &file).unwrap()),
            vec!["real", "main"]
        );
    }

    #[test]
    fn a_trailing_sidechain_line_does_not_start_the_chain() {
        let file = [
            user("u1", "", "\"real\""),
            assistant("a1", "u1", &text("main")),
            "{\"type\":\"assistant\",\"uuid\":\"s1\",\"parentUuid\":\"zz\",\"isSidechain\":true,\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"side\"}]}}\n".to_owned(),
        ]
        .concat();
        assert_eq!(
            texts(&parse_session("s", &file).unwrap()),
            vec!["real", "main"]
        );
    }

    #[test]
    fn skips_a_truncated_line() {
        let file = format!("{}{{\"type\":\"assistant\",\"mess", basic());
        assert_eq!(
            parse_session("s", &file).unwrap().records,
            parse_session("s", &basic()).unwrap().records
        );
    }

    #[test]
    fn first_cwd_wins() {
        let file = format!(
            "{}{}",
            basic(),
            "{\"type\":\"mode\",\"cwd\":\"/w/p/sub\"}\n"
        );
        assert_eq!(
            parse_session("s", &file).unwrap().cwd,
            PathBuf::from("/w/p")
        );
    }

    #[test]
    fn lines_without_a_timestamp_do_not_count() {
        let file = format!(
            "{{\"type\":\"mode\",\"timestamp\":\"nonsense\"}}\n{}{{\"type\":\"mode\"}}\n",
            basic()
        );
        let session = parse_session("s", &file).unwrap();
        assert_eq!(session.created_at, 1_777_629_600);
        assert_eq!(session.last_activity, 1_777_629_900);
    }

    #[test]
    fn the_latest_titles_win() {
        let file = format!(
            "{}{}{}",
            basic(),
            "{\"type\":\"ai-title\",\"aiTitle\":\"Newer\"}\n",
            "{\"type\":\"custom-title\",\"customTitle\":\"Mine\"}\n"
        );
        let session = parse_session("s", &file).unwrap();
        assert_eq!(session.ai_title.as_deref(), Some("Newer"));
        assert_eq!(session.custom_title.as_deref(), Some("Mine"));
        assert_eq!(
            session.records.last(),
            Some(&TranscriptRecord::Title("Newer".into()))
        );
    }

    #[test]
    fn names_partitur_when_the_text_mentions_its_tools() {
        let file = format!(
            "{}{{\"type\":\"mode\",\"note\":\"mcp__partitur__ask_user\"}}\n",
            basic()
        );
        assert!(parse_session("s", &file).unwrap().names_partitur);
    }

    #[test]
    fn rejects_non_jsonl() {
        assert_eq!(
            parse_session("s", "hello\n[1,2]\n\"x\"\n"),
            Err(ParseError::NotJsonLines)
        );
        assert_eq!(parse_session("s", ""), Err(ParseError::NotJsonLines));
    }

    #[test]
    fn rejects_empty_conversation() {
        let file = "{\"type\":\"mode\",\"mode\":\"x\"}\n{\"type\":\"attachment\"}\n";
        assert_eq!(parse_session("s", file), Err(ParseError::NoConversation));
    }
}
