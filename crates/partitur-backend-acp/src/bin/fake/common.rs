//! The helpers the scripted fake agents share: the line transport over stdin and stdout, the
//! call log, the agent's name, whether it advertises that it takes a system prompt and the log
//! line of one it was sent, the invalid-params error, the title of the fake tool call, and a
//! minimal MCP client that calls a tool of Partitur's loopback tool server over plain HTTP/1.1.
//!
//! Each binary includes this file with `#[path = "fake/common.rs"] mod common;`, so a binary
//! that does not use one of the items would otherwise warn about it.

#![allow(dead_code)]

use std::io::{self, BufRead, Stdout, Write};

use agent_client_protocol::Lines;
use futures::channel::mpsc;
use futures::{Sink, Stream};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The environment variable naming the file the fake appends the methods it served to.
pub const LOG_VAR: &str = "PARTITUR_FAKE_LOG";

/// The environment variable that, set, is the name the fake gives itself in its `initialize`
/// answer, so a test sees what Partitur does with an agent of another name.
pub const AGENT_NAME_VAR: &str = "PARTITUR_FAKE_AGENT_NAME";

/// The name the fake gives itself: the value of [`AGENT_NAME_VAR`], else `default`.
pub fn agent_name(default: &str) -> String {
    std::env::var(AGENT_NAME_VAR).unwrap_or_else(|_| default.to_owned())
}

/// The environment variable that says whether the fake advertises, in its `initialize` answer,
/// that it takes a system prompt in the requests that open a session: `on` or `off`. Any other
/// value, like none at all, leaves that to the fake.
pub const SYSTEM_PROMPT_VAR: &str = "PARTITUR_FAKE_SYSTEM_PROMPT";

/// Whether the fake advertises that it takes a system prompt: what [`SYSTEM_PROMPT_VAR`] says,
/// else `default`.
pub fn advertises_system_prompt(default: bool) -> bool {
    match std::env::var(SYSTEM_PROMPT_VAR).as_deref() {
        Ok("on") => true,
        Ok("off") => false,
        _ => default,
    }
}

/// Appends the standard system prompt a request opened a session with to the log, as
/// `systemPrompt <mode> <texts>`: its mode, then the texts of its content blocks as a JSON
/// array. A request without a system prompt logs nothing.
pub fn log_system_prompt(prompt: Option<&impl Serialize>) {
    let Some(prompt) = prompt else {
        return;
    };
    let prompt = serde_json::to_value(prompt).unwrap_or_default();
    let mode = prompt
        .get("mode")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let texts: Vec<&Value> = prompt
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|block| block.get("text"))
        .collect();
    log_method(&format!("systemPrompt {mode} {}", json!(texts)));
}

/// Stdin and stdout as line streams.
///
/// The crate's own `Stdio` transport does not flush before `connect_with` returns, so a
/// script that exits right after answering could lose that answer; `Lines` writes every
/// accepted line before the connection ends. Stdin is read on its own thread, so a waiting
/// read never stalls the connection's writes.
pub fn stdio() -> io::Result<
    Lines<
        impl Sink<String, Error = io::Error> + Send + 'static,
        impl Stream<Item = io::Result<String>> + Send + 'static,
    >,
> {
    let (lines, incoming) = mpsc::unbounded();
    std::thread::Builder::new()
        .name("stdin".to_owned())
        .spawn(move || {
            // Forwards lines until stdin ends or the connection stops listening.
            let _ = io::stdin()
                .lock()
                .lines()
                .try_for_each(|line| lines.unbounded_send(line));
        })?;
    let outgoing = futures::sink::unfold(
        io::stdout(),
        |mut stdout: Stdout, line: String| async move {
            writeln!(stdout, "{line}")?;
            stdout.flush()?;
            Ok(stdout)
        },
    );
    Ok(Lines::new(outgoing, incoming))
}

/// Appends `method`, or any other line, to the file [`LOG_VAR`] names, if it names one.
pub fn log_method(method: &str) {
    if let Some(path) = std::env::var_os(LOG_VAR) {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
        let _ = file.and_then(|mut file| writeln!(file, "{method}"));
    }
}

/// An invalid-params error explained by `message`.
pub fn invalid_params(message: String) -> agent_client_protocol::Error {
    agent_client_protocol::Error::invalid_params().data(message)
}

/// The title of the fake agents' one tool call.
pub fn tool_title() -> String {
    "Read README.md".to_owned()
}

/// The name of the header a tool server's token comes in.
const AUTHORIZATION: &str = "Authorization";

/// The tool server a session was opened with: its `http://{host}:{port}/{path}` URL and the
/// value of the `Authorization` header its entry carried, if it carried one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tools {
    /// The server's URL.
    pub url: String,
    /// The value of the entry's `Authorization` header.
    pub authorization: Option<String>,
}

impl Tools {
    /// The server at `url` with the header named `Authorization`, in any case, among
    /// `headers`, each a name and its value.
    pub fn new<'h>(url: &str, headers: impl IntoIterator<Item = (&'h str, &'h str)>) -> Self {
        let authorization = headers
            .into_iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(AUTHORIZATION))
            .map(|(_, value)| value.to_owned());
        Self {
            url: url.to_owned(),
            authorization,
        }
    }
}

/// A client of an MCP tool server, which sends the server's `Authorization` header with
/// every call, as an agent does.
pub struct McpClient<'a> {
    tools: &'a Tools,
}

impl<'a> McpClient<'a> {
    /// A client of the tool server `tools`.
    pub fn new(tools: &'a Tools) -> Self {
        Self { tools }
    }

    /// Calls `propose_children`, proposing the children `api` and `web`, and returns the text
    /// of the result.
    ///
    /// # Errors
    ///
    /// Returns what went wrong when the server cannot be reached or its answer has no text.
    pub async fn propose_children(&self) -> std::result::Result<String, String> {
        let arguments = json!({"children": [
            {"repository": "api", "prompt": "Add the endpoint", "title": "API endpoint"},
            {"repository": "web", "prompt": "Add the page", "title": "Web page"},
        ]});
        self.call_tool("propose_children", arguments).await
    }

    /// Calls the tool `name` with `arguments` and returns the text of the result.
    ///
    /// # Errors
    ///
    /// Returns what went wrong when the server cannot be reached or its answer has no text.
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
    ) -> std::result::Result<String, String> {
        let call = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": name, "arguments": arguments},
        });
        let response = post(self.tools, &call.to_string())
            .await
            .map_err(|error| format!("the tool call failed: {error}"))?;
        result_text(&response)
    }
}

/// POSTs `body` as JSON to the URL of `tools`, an `http://` URL, with its `Authorization`
/// header if it has one, and returns the whole raw response.
///
/// # Errors
///
/// Returns the I/O error of the exchange, or an invalid-input error for a URL that is not
/// `http://{host}:{port}/{path}`.
async fn post(tools: &Tools, body: &str) -> io::Result<Vec<u8>> {
    let (host, path) = tools
        .url
        .strip_prefix("http://")
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, tools.url.clone()))?;
    let authorization = tools
        .authorization
        .as_ref()
        .map(|value| format!("{AUTHORIZATION}: {value}\r\n"))
        .unwrap_or_default();
    let request = format!(
        "POST /{path} HTTP/1.1\r\nHost: {host}\r\n{authorization}Content-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(host).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await?;
    Ok(response)
}

/// The text of the first content block of the JSON-RPC result in the raw HTTP `response`.
///
/// # Errors
///
/// Returns what is missing when the response has no body, no JSON or no such text.
fn result_text(response: &[u8]) -> std::result::Result<String, String> {
    let body = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .and_then(|end| response.get(end + 4..))
        .ok_or("the tool server's answer has no body")?;
    let answer: Value = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    answer
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| format!("the tool server's answer has no text: {answer}"))
}

#[cfg(test)]
mod tests {
    use super::result_text;

    #[test]
    fn the_result_text_is_read_from_the_body_of_the_answer() {
        let answer = b"HTTP/1.1 200 OK\r\n\r\n{\"result\":{\"content\":[{\"text\":\"recorded\"}]}}";
        assert_eq!(result_text(answer), Ok("recorded".to_owned()));
        assert_eq!(
            result_text(b"HTTP/1.1 200 OK"),
            Err("the tool server's answer has no body".to_owned())
        );
        assert!(result_text(b"HTTP/1.1 200 OK\r\n\r\n{").is_err());
        assert_eq!(
            result_text(b"HTTP/1.1 200 OK\r\n\r\n{}"),
            Err("the tool server's answer has no text: {}".to_owned())
        );
    }
}
