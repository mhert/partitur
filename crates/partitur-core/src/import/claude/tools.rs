//! Shows a Claude Code tool call the way the `claude-agent-acp` adapter reports it live: the
//! same title, kind, content and locations for each tool its reporters name (read, write, edit,
//! shell, search, web, agent, plan and skill tools), and for any other tool, an MCP tool among
//! them, its name as the title with the kind `Other`. A result completes (or fails) the call and
//! carries its text as the raw output; as live, that text also replaces what the call showed,
//! as terminal output for a shell and as text for other tools, except that a file edit keeps
//! its diff. Where a reporter needs live state that a file
//! does not keep, such as the task list or a background task, the title comes from the input
//! alone.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::backend::{ToolContent, ToolKind, ToolStatus};
use crate::ids::ToolCallId;
use crate::record::TranscriptRecord;

/// What a reporter derives from a tool call's input.
struct Facts {
    title: String,
    kind: ToolKind,
    content: Vec<ToolContent>,
    locations: Vec<PathBuf>,
}

impl Facts {
    fn new(title: impl Into<String>, kind: ToolKind) -> Self {
        Self {
            title: title.into(),
            kind,
            content: Vec::new(),
            locations: Vec::new(),
        }
    }

    fn text(mut self, text: Option<&str>) -> Self {
        self.content
            .extend(text.map(|text| ToolContent::Text(text.to_owned())));
        self
    }

    fn at(mut self, path: Option<&str>) -> Self {
        self.locations.extend(path.map(PathBuf::from));
        self
    }
}

/// The tool call of a `tool_use` block, in progress, with its input as JSON text.
pub(crate) fn tool_call(id: &str, name: &str, input: &Value, cwd: &Path) -> TranscriptRecord {
    let facts = facts(name, input, cwd);
    TranscriptRecord::ToolCall {
        id: ToolCallId::new(id),
        title: facts.title,
        kind: facts.kind,
        status: ToolStatus::InProgress,
        content: facts.content,
        locations: facts.locations,
        raw_input: Some(input.to_string()),
        call_result: None,
        widget: None,
    }
}

/// The update a `tool_result` block makes for a call of the tool `name`: the call is completed
/// or failed and the result's text is its raw output. `content` is a string or an array of
/// blocks. As live, the output replaces what the call showed: a shell's as terminal output,
/// any other tool's as text when it has any. A file edit keeps its diff, so its output is only
/// the raw output.
pub(crate) fn tool_result(
    id: &str,
    name: &str,
    content: &Value,
    is_error: bool,
) -> TranscriptRecord {
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|block| field(block, "type") == Some("text"))
            .filter_map(|block| block.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    let shown = match name {
        "Bash" | "PowerShell" => Some(vec![ToolContent::Terminal(text.clone())]),
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => None,
        _ if text.is_empty() => None,
        _ => Some(vec![ToolContent::Text(text.clone())]),
    };
    TranscriptRecord::ToolCallUpdate {
        id: ToolCallId::new(id),
        title: None,
        kind: None,
        status: Some(if is_error {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed
        }),
        content: shown,
        raw_output: Some(text),
        raw_input: None,
        call_result: None,
        widget: None,
    }
}

/// The update that ends a call no result answered: it failed, with nothing to show.
pub(crate) fn unanswered(id: &str) -> TranscriptRecord {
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

/// A string field, empty or not.
fn field<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    input.get(key).and_then(Value::as_str)
}

/// A non-empty string field, as the adapter's `inputString` reads it.
fn string<'a>(input: &'a Value, key: &str) -> Option<&'a str> {
    field(input, key).filter(|text| !text.is_empty())
}

/// Whether a field is set the way JavaScript's truthiness sees it.
fn truthy(input: &Value, key: &str) -> bool {
    match input.get(key) {
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
        Some(Value::Null) | None => false,
    }
}

/// A field as JavaScript's `String(value)` prints it in a template string; `None` when the
/// field is absent.
fn printed(input: &Value, key: &str) -> Option<String> {
    input.get(key).map(js_string)
}

fn js_string(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        Value::Bool(flag) => flag.to_string(),
        Value::Array(items) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(other),
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// The path as shown: relative to the working directory when under it, else as it is.
fn display_path(path: &str, cwd: &Path) -> String {
    if cwd.as_os_str().is_empty() {
        return path.to_owned();
    }
    Path::new(path)
        .strip_prefix(cwd)
        .map_or_else(|_| path.to_owned(), |rel| rel.display().to_string())
}

fn facts(name: &str, input: &Value, cwd: &Path) -> Facts {
    match name {
        "Agent" | "Task" => agent(input),
        "Bash" | "PowerShell" => shell(input),
        "Read" => read(input, cwd),
        "Write" => write(input, cwd),
        "Edit" => edit(input, cwd),
        "Glob" => glob(input),
        "Grep" => grep(input),
        "WebFetch" => web_fetch(input),
        "WebSearch" => Facts::new(
            string(input, "query").map_or_else(
                || "Web search".to_owned(),
                |query| format!("Search \"{query}\""),
            ),
            ToolKind::Fetch,
        ),
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" => plan(name, input),
        "ReportFindings" => findings(input),
        "EnterPlanMode" => Facts::new("EnterPlanMode", ToolKind::SwitchMode),
        "ExitPlanMode" => {
            Facts::new("Approve Plan", ToolKind::SwitchMode).text(string(input, "plan"))
        }
        "AskUserQuestion" => ask(input),
        "Skill" => Facts::new(
            string(input, "skill").map_or_else(
                || "Load skill".to_owned(),
                |skill| format!("Load skill: {skill}"),
            ),
            ToolKind::Other,
        ),
        "" => Facts::new("Unknown Tool", ToolKind::Other),
        other => Facts::new(other, ToolKind::Other),
    }
}

fn agent(input: &Value) -> Facts {
    let effort = match string(input, "effort") {
        Some(effort) if field(input, "subagent_type") != Some("fork") => {
            format!(" ({effort} effort)")
        }
        _ => String::new(),
    };
    let title = format!("{}{effort}", string(input, "description").unwrap_or("Task"));
    Facts::new(title, ToolKind::Think).text(field(input, "prompt"))
}

fn shell(input: &Value) -> Facts {
    let description = field(input, "description")
        .or_else(|| field(input, "command_description"))
        .filter(|text| !text.is_empty());
    Facts::new(
        string(input, "command").unwrap_or("Terminal"),
        ToolKind::Execute,
    )
    .text(description)
}

fn read(input: &Value, cwd: &Path) -> Facts {
    let offset = input.get("offset").and_then(Value::as_i64);
    let limit = input.get("limit").and_then(Value::as_i64).unwrap_or(0);
    let range = if limit > 0 {
        let from = offset.unwrap_or(1);
        format!(" ({from} - {})", from + limit - 1)
    } else if let Some(offset) = offset.filter(|offset| *offset != 0) {
        format!(" (from line {offset})")
    } else {
        String::new()
    };
    let path = string(input, "file_path");
    let shown = path.map_or_else(|| "File".to_owned(), |path| display_path(path, cwd));
    Facts::new(format!("Read {shown}{range}"), ToolKind::Read).at(path)
}

fn write(input: &Value, cwd: &Path) -> Facts {
    let path = string(input, "file_path").or_else(|| string(input, "path"));
    let content = ["content", "file_text", "file_content"]
        .iter()
        .find_map(|key| field(input, key));
    let title = path.map_or_else(
        || "Preparing file…".to_owned(),
        |path| format!("Write {}", display_path(path, cwd)),
    );
    let mut facts = Facts::new(title, ToolKind::Edit).at(path);
    match path {
        Some(path) => facts.content.push(ToolContent::Diff {
            path: PathBuf::from(path),
            old: None,
            new: content.unwrap_or_default().to_owned(),
        }),
        None => facts = facts.text(content.filter(|text| !text.is_empty())),
    }
    facts
}

fn edit(input: &Value, cwd: &Path) -> Facts {
    let path = string(input, "file_path");
    let old = string(input, "old_string");
    let new = field(input, "new_string");
    let title = path.map_or_else(
        || "Edit".to_owned(),
        |path| format!("Edit {}", display_path(path, cwd)),
    );
    let mut facts = Facts::new(title, ToolKind::Edit).at(path);
    if let Some(path) = path
        && (old.is_some() || new.is_some_and(|text| !text.is_empty()))
    {
        facts.content.push(ToolContent::Diff {
            path: PathBuf::from(path),
            old: old.map(str::to_owned),
            new: new.unwrap_or_default().to_owned(),
        });
    }
    facts
}

fn glob(input: &Value) -> Facts {
    let path = string(input, "path");
    let mut title = "Find".to_owned();
    if let Some(path) = path {
        let _ = write!(title, " `{path}`");
    }
    if let Some(pattern) = string(input, "pattern") {
        let _ = write!(title, " `{pattern}`");
    }
    Facts::new(title, ToolKind::Search).at(path)
}

fn grep(input: &Value) -> Facts {
    let mut title = "grep".to_owned();
    for flag in ["-i", "-n"] {
        if truthy(input, flag) {
            let _ = write!(title, " {flag}");
        }
    }
    for flag in ["-A", "-B", "-C"] {
        if let Some(value) = printed(input, flag) {
            let _ = write!(title, " {flag} {value}");
        }
    }
    let mode = field(input, "output_mode");
    let flagged = |key: &str| input.get(key).is_some_and(|v| v == true || v == "true");
    if mode == Some("files_with_matches") || (mode.is_none() && flagged("-l")) {
        title.push_str(" -l");
    } else if mode == Some("count") || (mode.is_none() && flagged("-c")) {
        title.push_str(" -c");
    }
    if let Some(limit) = printed(input, "head_limit") {
        let _ = write!(title, " | head -{limit}");
    }
    if let Some(glob) = string(input, "glob") {
        let _ = write!(title, " --include=\"{glob}\"");
    }
    if let Some(kind) = string(input, "type") {
        let _ = write!(title, " --type={kind}");
    }
    if truthy(input, "multiline") {
        title.push_str(" -P");
    }
    if let Some(pattern) = string(input, "pattern") {
        let _ = write!(title, " \"{pattern}\"");
    }
    if let Some(path) = field(input, "path").or_else(|| field(input, "file_path"))
        && !path.is_empty()
    {
        let _ = write!(title, " {path}");
    }
    Facts::new(title, ToolKind::Search)
}

fn web_fetch(input: &Value) -> Facts {
    let from = printed(input, "offset")
        .filter(|_| truthy(input, "offset"))
        .map_or_else(String::new, |offset| format!(" (from char {offset})"));
    let title =
        string(input, "url").map_or_else(|| "Fetch".to_owned(), |url| format!("Fetch {url}{from}"));
    Facts::new(title, ToolKind::Fetch).text(string(input, "prompt"))
}

fn plan(name: &str, input: &Value) -> Facts {
    let subject = string(input, "subject");
    let titled = |label: &str| match subject {
        Some(subject) => format!("{label}: {subject}"),
        None => label.to_owned(),
    };
    let title = match name {
        "TodoWrite" => match input.get("todos").and_then(Value::as_array) {
            Some(todos) => {
                let items: Vec<&str> = todos
                    .iter()
                    .map(|todo| field(todo, "content").unwrap_or_default())
                    .collect();
                format!("Update TODOs: {}", items.join(", "))
            }
            None => "Update TODOs".to_owned(),
        },
        "TaskCreate" => titled("Create task"),
        "TaskUpdate" => titled("Update task"),
        "TaskList" => "List tasks".to_owned(),
        _ => "Get task".to_owned(),
    };
    Facts::new(title, ToolKind::Think)
}

fn findings(input: &Value) -> Facts {
    let list: &[Value] = input
        .get("findings")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let title = match list.len() {
        0 => "Report findings: none found".to_owned(),
        1 => "Report 1 finding".to_owned(),
        count => format!("Report {count} findings"),
    };
    let mut facts = Facts::new(title, ToolKind::Think);
    for finding in list {
        let file = field(finding, "file").unwrap_or_default();
        let line = printed(finding, "line")
            .filter(|_| truthy(finding, "line"))
            .map_or_else(String::new, |line| format!(":{line}"));
        let summary = field(finding, "summary").unwrap_or_default();
        facts
            .content
            .push(ToolContent::Text(format!("**{file}{line}** — {summary}")));
    }
    facts
}

fn ask(input: &Value) -> Facts {
    let questions: &[Value] = input
        .get("questions")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let single = match questions {
        [only] => string(only, "question"),
        _ => None,
    };
    let mut facts = Facts::new(single.unwrap_or("Asking for your input"), ToolKind::Other);
    for question in questions {
        facts = facts.text(field(question, "question"));
    }
    facts
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use serde_json::json;

    use super::*;

    type Parts = (String, ToolKind, Vec<ToolContent>, Vec<PathBuf>);

    /// The title, kind, content and locations of a tool call record, `None` for another record.
    fn parts(record: TranscriptRecord) -> Option<Parts> {
        match record {
            TranscriptRecord::ToolCall {
                title,
                kind,
                content,
                locations,
                ..
            } => Some((title, kind, content, locations)),
            _ => None,
        }
    }

    /// The title, kind, content and locations of a call in `/w/p`.
    fn shown(name: &str, input: &Value) -> Parts {
        parts(tool_call("t", name, input, Path::new("/w/p"))).unwrap()
    }

    #[test]
    fn an_update_has_no_call_parts() {
        assert_eq!(parts(unanswered("t")), None);
    }

    fn title(name: &str, input: &Value) -> String {
        shown(name, input).0
    }

    fn text(value: &str) -> Vec<ToolContent> {
        vec![ToolContent::Text(value.into())]
    }

    fn diff(path: &str, old: Option<&str>, new: &str) -> Vec<ToolContent> {
        vec![ToolContent::Diff {
            path: path.into(),
            old: old.map(str::to_owned),
            new: new.into(),
        }]
    }

    #[test]
    fn read_title() {
        let (title, kind, content, locations) =
            shown("Read", &json!({"file_path": "/w/p/src/a.rs"}));
        assert_eq!(title, "Read src/a.rs");
        assert_eq!(kind, ToolKind::Read);
        assert!(content.is_empty());
        assert_eq!(locations, vec![PathBuf::from("/w/p/src/a.rs")]);
        let read = |extra: Value| {
            let mut input = json!({"file_path": "/w/p/src/a.rs"});
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            title_of(&input)
        };
        assert_eq!(
            read(json!({"offset": 10, "limit": 5})),
            "Read src/a.rs (10 - 14)"
        );
        assert_eq!(
            read(json!({"offset": 0, "limit": 5})),
            "Read src/a.rs (0 - 4)"
        );
        assert_eq!(read(json!({"limit": 3})), "Read src/a.rs (1 - 3)");
        assert_eq!(read(json!({"offset": 10})), "Read src/a.rs (from line 10)");
        assert_eq!(
            read(json!({"limit": 0, "offset": 4})),
            "Read src/a.rs (from line 4)"
        );
        assert_eq!(
            title_of(&json!({"file_path": "/etc/hosts"})),
            "Read /etc/hosts"
        );
        let (title, _, _, locations) = shown("Read", &json!({}));
        assert_eq!(title, "Read File");
        assert!(locations.is_empty());
    }

    fn title_of(input: &Value) -> String {
        title("Read", input)
    }

    #[test]
    fn paths_show_relative_only_under_the_working_directory() {
        assert_eq!(
            title("Read", &json!({"file_path": "/w/pq/a"})),
            "Read /w/pq/a"
        );
        assert_eq!(title("Read", &json!({"file_path": "/w/p"})), "Read ");
        let record = tool_call("t", "Read", &json!({"file_path": "/w/p/a"}), Path::new(""));
        assert!(
            matches!(record, TranscriptRecord::ToolCall { title, .. } if title == "Read /w/p/a")
        );
    }

    #[test]
    fn edit_is_a_diff() {
        let (title, kind, content, locations) = shown(
            "Edit",
            &json!({"file_path": "/w/p/a.rs", "old_string": "x", "new_string": "y"}),
        );
        assert_eq!(title, "Edit a.rs");
        assert_eq!(kind, ToolKind::Edit);
        assert_eq!(content, diff("/w/p/a.rs", Some("x"), "y"));
        assert_eq!(locations, vec![PathBuf::from("/w/p/a.rs")]);
    }

    #[test]
    fn edit_edge_cases() {
        let content = |input: Value| shown("Edit", &input).2;
        assert_eq!(
            content(json!({"file_path": "/w/p/a.rs", "old_string": "", "new_string": "y"})),
            diff("/w/p/a.rs", None, "y")
        );
        assert_eq!(
            content(json!({"file_path": "/w/p/a.rs", "old_string": "x"})),
            diff("/w/p/a.rs", Some("x"), "")
        );
        assert!(
            content(json!({"file_path": "/w/p/a.rs", "old_string": "", "new_string": ""}))
                .is_empty()
        );
        let (title, _, content, locations) = shown("Edit", &json!({"old_string": "x"}));
        assert_eq!(title, "Edit");
        assert!(content.is_empty() && locations.is_empty());
    }

    #[test]
    fn write_is_a_new_file_diff() {
        let (title, kind, content, locations) =
            shown("Write", &json!({"file_path": "/w/p/b.rs", "content": "z"}));
        assert_eq!(title, "Write b.rs");
        assert_eq!(kind, ToolKind::Edit);
        assert_eq!(content, diff("/w/p/b.rs", None, "z"));
        assert_eq!(locations, vec![PathBuf::from("/w/p/b.rs")]);
    }

    #[test]
    fn write_reads_the_other_spellings_and_may_lack_a_path() {
        let (title, _, content, _) =
            shown("Write", &json!({"path": "/w/p/c.rs", "file_text": "q"}));
        assert_eq!(title, "Write c.rs");
        assert_eq!(content, diff("/w/p/c.rs", None, "q"));
        let (title, kind, content, locations) = shown("Write", &json!({"file_content": "q"}));
        assert_eq!(title, "Preparing file…");
        assert_eq!(kind, ToolKind::Edit);
        assert_eq!(content, text("q"));
        assert!(locations.is_empty());
        assert!(shown("Write", &json!({"content": ""})).2.is_empty());
        let (_, _, content, _) = shown("Write", &json!({"file_path": "/w/p/d"}));
        assert_eq!(content, diff("/w/p/d", None, ""));
    }

    #[test]
    fn bash_title_is_its_command() {
        let (title, kind, content, _) = shown("Bash", &json!({"command": "ls -la"}));
        assert_eq!((title.as_str(), kind), ("ls -la", ToolKind::Execute));
        assert!(content.is_empty());
        let (title, _, content, _) = shown(
            "PowerShell",
            &json!({"command": "dir", "description": "List"}),
        );
        assert_eq!(title, "dir");
        assert_eq!(content, text("List"));
        let (title, _, content, _) =
            shown("Bash", &json!({"command_description": "Other spelling"}));
        assert_eq!(title, "Terminal");
        assert_eq!(content, text("Other spelling"));
        let (_, _, content, _) = shown(
            "Bash",
            &json!({"command": "x", "description": "Canonical", "command_description": "Other"}),
        );
        assert_eq!(content, text("Canonical"));
        assert!(
            shown("Bash", &json!({"command": "x", "description": ""}))
                .2
                .is_empty()
        );
    }

    #[test]
    fn grep_and_glob() {
        let (title, kind, _, locations) =
            shown("Glob", &json!({"path": "/w/p/src", "pattern": "*.rs"}));
        assert_eq!(title, "Find `/w/p/src` `*.rs`");
        assert_eq!(kind, ToolKind::Search);
        assert_eq!(locations, vec![PathBuf::from("/w/p/src")]);
        let (title, _, _, locations) = shown("Glob", &json!({"pattern": "*.rs"}));
        assert_eq!(title, "Find `*.rs`");
        assert!(locations.is_empty());
        assert_eq!(title_for("Glob", &json!({})), "Find");

        let full = json!({
            "-i": true, "-n": true, "-A": 2, "-B": 3, "-C": 4,
            "output_mode": "files_with_matches", "head_limit": 5, "glob": "*.rs",
            "type": "rust", "multiline": true, "pattern": "fn main", "path": "src"
        });
        let (title, kind, content, locations) = shown("Grep", &full);
        assert_eq!(
            title,
            "grep -i -n -A 2 -B 3 -C 4 -l | head -5 --include=\"*.rs\" --type=rust -P \"fn main\" src"
        );
        assert_eq!(kind, ToolKind::Search);
        assert!(content.is_empty() && locations.is_empty());
        let grep = |input: Value| title_for("Grep", &input);
        assert_eq!(grep(json!({})), "grep");
        assert_eq!(
            grep(json!({"-i": false, "-n": false, "multiline": false})),
            "grep"
        );
        assert_eq!(
            grep(json!({"output_mode": "count", "pattern": "x"})),
            "grep -c \"x\""
        );
        assert_eq!(grep(json!({"-l": true})), "grep -l");
        assert_eq!(grep(json!({"-l": "true"})), "grep -l");
        assert_eq!(grep(json!({"-c": true})), "grep -c");
        assert_eq!(grep(json!({"-c": "true"})), "grep -c");
        assert_eq!(grep(json!({"-l": false})), "grep");
        assert_eq!(grep(json!({"-l": true, "output_mode": "content"})), "grep");
        assert_eq!(grep(json!({"-c": true, "output_mode": "content"})), "grep");
        assert_eq!(grep(json!({"file_path": "a.rs"})), "grep a.rs");
        assert_eq!(grep(json!({"path": "b", "file_path": "a.rs"})), "grep b");
        assert_eq!(grep(json!({"path": ""})), "grep");
        assert_eq!(grep(json!({"-i": ""})), "grep");
        assert_eq!(grep(json!({"-i": "yes"})), "grep -i");
        assert_eq!(grep(json!({"-n": 0})), "grep");
        assert_eq!(grep(json!({"-n": 1})), "grep -n");
        assert_eq!(grep(json!({"-n": null})), "grep");
        assert_eq!(grep(json!({"-A": "3", "-B": true})), "grep -A 3 -B true");
        assert_eq!(
            grep(json!({"-C": null, "head_limit": [1]})),
            "grep -C null | head -1"
        );
        assert_eq!(
            grep(json!({"-A": [1, null, "x", [2, 3]], "-B": {}})),
            "grep -A 1,,x,2,3 -B [object Object]"
        );
        assert_eq!(grep(json!({"multiline": [1]})), "grep -P");
    }

    fn title_for(name: &str, input: &Value) -> String {
        title(name, input)
    }

    #[test]
    fn web_fetch() {
        let (title, kind, content, _) = shown(
            "WebFetch",
            &json!({"url": "https://x", "prompt": "Summarize"}),
        );
        assert_eq!(title, "Fetch https://x");
        assert_eq!(kind, ToolKind::Fetch);
        assert_eq!(content, text("Summarize"));
        assert_eq!(
            title_for("WebFetch", &json!({"url": "https://x", "offset": 500})),
            "Fetch https://x (from char 500)"
        );
        assert_eq!(
            title_for("WebFetch", &json!({"url": "https://x", "offset": 0})),
            "Fetch https://x"
        );
        assert_eq!(title_for("WebFetch", &json!({"offset": 5})), "Fetch");
    }

    #[test]
    fn web_search() {
        let (title, kind, _, _) = shown("WebSearch", &json!({"query": "q"}));
        assert_eq!((title.as_str(), kind), ("Search \"q\"", ToolKind::Fetch));
        assert_eq!(title_for("WebSearch", &json!({})), "Web search");
    }

    #[test]
    fn task() {
        let (title, kind, content, _) = shown(
            "Task",
            &json!({"description": "Explore", "prompt": "Look around"}),
        );
        assert_eq!((title.as_str(), kind), ("Explore", ToolKind::Think));
        assert_eq!(content, text("Look around"));
        assert_eq!(title_for("Agent", &json!({})), "Task");
        assert!(shown("Agent", &json!({})).2.is_empty());
        let agent = |extra: Value| {
            let mut input = json!({"description": "D", "effort": "high"});
            input
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            title_for("Agent", &input)
        };
        assert_eq!(agent(json!({})), "D (high effort)");
        assert_eq!(agent(json!({"subagent_type": "fork"})), "D");
        assert_eq!(agent(json!({"subagent_type": "other"})), "D (high effort)");
    }

    #[test]
    fn todo_write() {
        let (title, kind, _, _) = shown(
            "TodoWrite",
            &json!({"todos": [{"content": "a"}, {"content": "b"}]}),
        );
        assert_eq!(
            (title.as_str(), kind),
            ("Update TODOs: a, b", ToolKind::Think)
        );
        assert_eq!(title_for("TodoWrite", &json!({})), "Update TODOs");
        assert_eq!(
            title_for("TodoWrite", &json!({"todos": [{}]})),
            "Update TODOs: "
        );
    }

    #[test]
    fn task_list_tools() {
        assert_eq!(
            title_for("TaskCreate", &json!({"subject": "S"})),
            "Create task: S"
        );
        assert_eq!(title_for("TaskCreate", &json!({})), "Create task");
        assert_eq!(
            title_for("TaskUpdate", &json!({"subject": "S"})),
            "Update task: S"
        );
        assert_eq!(title_for("TaskUpdate", &json!({})), "Update task");
        let (title, kind, _, _) = shown("TaskList", &json!({}));
        assert_eq!((title.as_str(), kind), ("List tasks", ToolKind::Think));
        assert_eq!(title_for("TaskGet", &json!({})), "Get task");
    }

    #[test]
    fn report_findings() {
        assert_eq!(
            title_for("ReportFindings", &json!({})),
            "Report findings: none found"
        );
        let one = json!({"findings": [{"file": "a.rs", "line": 3, "summary": "Bad"}]});
        let (title, kind, content, _) = shown("ReportFindings", &one);
        assert_eq!(
            (title.as_str(), kind),
            ("Report 1 finding", ToolKind::Think)
        );
        assert_eq!(content, text("**a.rs:3** — Bad"));
        let two = json!({"findings": [
            {"file": "a.rs", "summary": "Bad"}, {"file": "b.rs", "line": 0, "summary": "Worse"}
        ]});
        let (title, _, content, _) = shown("ReportFindings", &two);
        assert_eq!(title, "Report 2 findings");
        assert_eq!(
            content,
            vec![
                ToolContent::Text("**a.rs** — Bad".into()),
                ToolContent::Text("**b.rs** — Worse".into())
            ]
        );
    }

    #[test]
    fn plan_mode_and_questions() {
        let (title, kind, content, _) = shown("ExitPlanMode", &json!({"plan": "Do it"}));
        assert_eq!(
            (title.as_str(), kind),
            ("Approve Plan", ToolKind::SwitchMode)
        );
        assert_eq!(content, text("Do it"));
        assert!(shown("ExitPlanMode", &json!({})).2.is_empty());
        let (title, kind, _, _) = shown("EnterPlanMode", &json!({}));
        assert_eq!(
            (title.as_str(), kind),
            ("EnterPlanMode", ToolKind::SwitchMode)
        );
        let (title, kind, content, _) = shown(
            "AskUserQuestion",
            &json!({"questions": [{"question": "Which?"}]}),
        );
        assert_eq!((title.as_str(), kind), ("Which?", ToolKind::Other));
        assert_eq!(content, text("Which?"));
        let (title, _, content, _) = shown(
            "AskUserQuestion",
            &json!({"questions": [{"question": "A?"}, {"question": "B?"}]}),
        );
        assert_eq!(title, "Asking for your input");
        assert_eq!(
            content,
            vec![
                ToolContent::Text("A?".into()),
                ToolContent::Text("B?".into())
            ]
        );
        assert_eq!(
            title_for("AskUserQuestion", &json!({"questions": [{}]})),
            "Asking for your input"
        );
    }

    #[test]
    fn skill() {
        let (title, kind, _, _) = shown("Skill", &json!({"skill": "brainstorming"}));
        assert_eq!(
            (title.as_str(), kind),
            ("Load skill: brainstorming", ToolKind::Other)
        );
        assert_eq!(title_for("Skill", &json!({})), "Load skill");
    }

    #[test]
    fn mcp_tool() {
        let (title, kind, content, locations) =
            shown("mcp__partitur__ask_user", &json!({"question": "x"}));
        assert_eq!(
            (title.as_str(), kind),
            ("mcp__partitur__ask_user", ToolKind::Other)
        );
        assert!(content.is_empty() && locations.is_empty());
    }

    #[test]
    fn unknown_tool() {
        let (title, kind, _, _) = shown("Foo", &json!({}));
        assert_eq!((title.as_str(), kind), ("Foo", ToolKind::Other));
        assert_eq!(title_for("NotebookEdit", &json!({})), "NotebookEdit");
        assert_eq!(title_for("Monitor", &json!({})), "Monitor");
        assert_eq!(title_for("", &json!({})), "Unknown Tool");
    }

    #[test]
    fn raw_input_is_the_input_json() {
        let input = json!({"command": "ls"});
        assert_eq!(
            tool_call("toolu_1", "Bash", &input, Path::new("/w/p")),
            TranscriptRecord::ToolCall {
                id: ToolCallId::new("toolu_1"),
                title: "ls".into(),
                kind: ToolKind::Execute,
                status: ToolStatus::InProgress,
                content: vec![],
                locations: vec![],
                raw_input: Some("{\"command\":\"ls\"}".into()),
                call_result: None,
                widget: None,
            }
        );
    }

    /// The update a result makes, with `status`, `content` shown and `raw` as raw output.
    fn update(
        status: ToolStatus,
        content: Option<Vec<ToolContent>>,
        raw: &str,
    ) -> TranscriptRecord {
        TranscriptRecord::ToolCallUpdate {
            id: ToolCallId::new("t"),
            title: None,
            kind: None,
            status: Some(status),
            content,
            raw_output: Some(raw.into()),
            raw_input: None,
            call_result: None,
            widget: None,
        }
    }

    #[test]
    fn a_result_shows_as_text() {
        for name in [
            "Agent",
            "Read",
            "WebFetch",
            "AskUserQuestion",
            "mcp__x__y",
            "Foo",
        ] {
            assert_eq!(
                tool_result("t", name, &json!("done"), false),
                update(ToolStatus::Completed, Some(text("done")), "done"),
                "{name}"
            );
        }
    }

    #[test]
    fn a_shell_result_is_terminal_output() {
        for name in ["Bash", "PowerShell"] {
            assert_eq!(
                tool_result("t", name, &json!("files"), false),
                update(
                    ToolStatus::Completed,
                    Some(vec![ToolContent::Terminal("files".into())]),
                    "files"
                ),
                "{name}"
            );
        }
        assert_eq!(
            tool_result("t", "Bash", &json!(""), false),
            update(
                ToolStatus::Completed,
                Some(vec![ToolContent::Terminal(String::new())]),
                ""
            )
        );
    }

    #[test]
    fn a_file_edit_keeps_its_diff() {
        for name in ["Edit", "MultiEdit", "Write", "NotebookEdit"] {
            assert_eq!(
                tool_result("t", name, &json!("updated"), false),
                update(ToolStatus::Completed, None, "updated"),
                "{name}"
            );
        }
    }

    #[test]
    fn an_empty_result_leaves_the_content() {
        assert_eq!(
            tool_result("t", "Agent", &json!(""), false),
            update(ToolStatus::Completed, None, "")
        );
    }

    #[test]
    fn error_result_fails() {
        assert_eq!(
            tool_result("t", "Read", &json!("boom"), true),
            update(ToolStatus::Failed, Some(text("boom")), "boom")
        );
    }

    #[test]
    fn result_text_joins_blocks() {
        let blocks = json!([
            {"type": "text", "text": "one"},
            {"type": "image", "source": {}},
            {"type": "text", "text": "two"}
        ]);
        assert_eq!(
            tool_result("t", "Grep", &blocks, false),
            update(ToolStatus::Completed, Some(text("one\ntwo")), "one\ntwo")
        );
        assert_eq!(
            tool_result("t", "Grep", &json!(null), false),
            update(ToolStatus::Completed, None, "")
        );
    }
}
