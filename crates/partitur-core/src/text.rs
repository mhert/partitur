//! The texts core says to an agent, each a file under `prompts/` at the workspace's root that is
//! compiled in.
//!
//! [`text!`] gives the file at a path below `prompts/` as a `&'static str`, without the line
//! break the file ends in, and can stand where a constant is expected. [`fill!`] gives a file
//! whose text has holes (`{name}`) with every hole filled, again without the file's own last line
//! break and nothing else: a value that ends in a line break keeps it. `format!` fills the holes,
//! so a hole without a value and a value without a hole do not compile, and neither does a path
//! that names no file. A literal brace in a file with holes is written twice.

/// The text of the file at `$path` below `prompts/`, without the line break it ends in.
macro_rules! text {
    ($path:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../prompts/",
            $path
        ))
        .trim_ascii_end()
    };
}
pub(crate) use text;

/// The text of the file at `$path` below `prompts/` with each hole `{name}` filled by the value
/// given as `name = value`, without the line break the file ends in.
macro_rules! fill {
    ($path:literal, $($name:ident = $value:expr),+ $(,)?) => {
        $crate::text::without_file_break(format!(
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../prompts/", $path)),
            $($name = $value),+
        ))
    };
}
pub(crate) use fill;

/// `filled` without its last line break, which is the one its file ends in. [`fill!`] calls it.
pub(crate) fn without_file_break(mut filled: String) -> String {
    if filled.ends_with('\n') {
        filled.pop();
    }
    filled
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_is_its_file_without_the_last_line_break() {
        let header = text!("guide/header.md");
        assert!(header.starts_with("The MCP server \"partitur\" gives you these tools."));
        assert!(header.ends_with("first use:"));
    }

    #[test]
    fn filling_keeps_a_values_own_line_break_and_braces() {
        let filled = fill!(
            "check/command.md",
            protected = "/p\n",
            workflow = "",
            folder = "{x}",
            command = "ls"
        );
        assert!(filled.contains("Protected folders:\n/p\n\nWorkflow folders"));
        assert!(filled.contains("do not count):\n\nThe command runs in: {x}\n"));
        assert!(filled.ends_with("\"reason\": \"<one short sentence>\"}"));
    }

    #[test]
    fn only_the_files_own_line_break_is_taken_off() {
        assert_eq!(without_file_break("a\n\n".to_owned()), "a\n");
        assert_eq!(without_file_break("a".to_owned()), "a");
    }
}
