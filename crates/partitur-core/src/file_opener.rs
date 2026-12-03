//! What a clicked file or folder is opened with.
//!
//! Without a `file_opener` setting a file or folder goes to the system's default handler
//! (`open` on macOS, `xdg-open` on Linux). The setting is one string, split on whitespace into
//! a program and its arguments. When an argument holds `{path}` or `{line}`, they are replaced
//! by the absolute path and the line the link points at (`1` when it names none) and nothing
//! is appended; otherwise the path is appended as the last argument. No shell is involved and
//! there is no quoting, so `"code -g {path}:{line}"` runs `code` with `-g` and `/w/a.rs:4`.

use std::fmt;
use std::path::Path;

/// How a file or folder is opened: by the system's default handler, or by a configured command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FileOpener {
    /// The system's default handler, used when no level sets `file_opener`.
    #[default]
    System,
    /// A program and its arguments, which may hold `{path}` and `{line}`.
    Command {
        /// The program to run.
        program: String,
        /// The arguments, as configured.
        args: Vec<String>,
    },
}

/// Why a `file_opener` value cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FileOpenerError {
    /// The value holds no program, only whitespace or nothing.
    #[error("file_opener names no program")]
    Empty,
    /// The value has a `{name}` that is neither `{path}` nor `{line}`.
    #[error("unknown placeholder {{{0}}} in file_opener; use {{path}} or {{line}}")]
    UnknownPlaceholder(String),
    /// The value has a `{` without a closing `}`.
    #[error("unclosed {{ in file_opener")]
    Unclosed,
}

/// Checks that every `{...}` in `word` is `{path}` or `{line}`.
fn validate(word: &str) -> Result<(), FileOpenerError> {
    let mut rest = word;
    while let Some(open) = rest.find('{') {
        let after = rest.get(open + 1..).unwrap_or_default();
        let close = after.find('}').ok_or(FileOpenerError::Unclosed)?;
        let name = after.get(..close).unwrap_or_default();
        if name != "path" && name != "line" {
            return Err(FileOpenerError::UnknownPlaceholder(name.to_owned()));
        }
        rest = after.get(close + 1..).unwrap_or_default();
    }
    Ok(())
}

/// `arg` with each `{path}` and `{line}` replaced in one left-to-right scan, so text inserted
/// for one placeholder is never scanned for another.
fn fill(arg: &str, path: &str, line: &str) -> String {
    let mut out = String::with_capacity(arg.len() + path.len());
    let mut rest = arg;
    while let Some(open) = rest.find('{') {
        out.push_str(rest.get(..open).unwrap_or_default());
        let tail = rest.get(open..).unwrap_or_default();
        if let Some(after) = tail.strip_prefix("{path}") {
            out.push_str(path);
            rest = after;
        } else if let Some(after) = tail.strip_prefix("{line}") {
            out.push_str(line);
            rest = after;
        } else {
            out.push('{');
            rest = tail.get(1..).unwrap_or_default();
        }
    }
    out.push_str(rest);
    out
}

impl FileOpener {
    /// Splits `value` on whitespace into a program and its arguments.
    ///
    /// # Errors
    ///
    /// Returns [`FileOpenerError::Empty`] when `value` contains nothing but whitespace,
    /// [`FileOpenerError::UnknownPlaceholder`] for a `{name}` that is not `{path}` or
    /// `{line}` and [`FileOpenerError::Unclosed`] for a `{` without a closing `}`.
    pub fn parse(value: &str) -> Result<Self, FileOpenerError> {
        let mut words = value.split_whitespace();
        let program = words.next().ok_or(FileOpenerError::Empty)?;
        validate(program)?;
        let args = words
            .map(|word| validate(word).map(|()| word.to_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self::Command {
            program: program.to_owned(),
            args,
        })
    }

    /// The arguments for opening `path`, at `line` when the link names one.
    ///
    /// When any configured argument holds `{path}` or `{line}`, each is filled in, `{line}`
    /// being `1` without a line, and nothing is appended; otherwise `path` follows the
    /// configured arguments.
    pub fn args_for(&self, path: &Path, line: Option<u32>) -> Vec<String> {
        let path = path.to_string_lossy();
        let args = match self {
            Self::System => &[][..],
            Self::Command { args, .. } => args,
        };
        if !args
            .iter()
            .any(|arg| arg.contains("{path}") || arg.contains("{line}"))
        {
            let mut args = args.to_vec();
            args.push(path.into_owned());
            return args;
        }
        let line = line.unwrap_or(1).to_string();
        args.iter().map(|arg| fill(arg, &path, &line)).collect()
    }
}

impl fmt::Display for FileOpener {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::System => f.write_str("the system's default handler"),
            Self::Command { program, args } => {
                f.write_str(program)?;
                for arg in args {
                    write!(f, " {arg}")?;
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn without_placeholders_the_path_is_appended() {
        let opener = FileOpener::parse("  code\t-r ").unwrap();
        assert_eq!(
            opener.args_for(Path::new("/w/a.rs"), Some(4)),
            ["-r", "/w/a.rs"]
        );
    }

    #[test]
    fn placeholders_are_filled_and_nothing_is_appended() {
        let opener = FileOpener::parse("kitty nvim +{line} {path}").unwrap();
        assert_eq!(
            opener.args_for(Path::new("/w/a.rs"), Some(42)),
            ["nvim", "+42", "/w/a.rs"]
        );
        let opener = FileOpener::parse("code -g {path}:{line}").unwrap();
        assert_eq!(
            opener.args_for(Path::new("/w/a.rs"), None),
            ["-g", "/w/a.rs:1"]
        );
    }

    #[test]
    fn a_placeholder_inside_the_path_is_not_filled_again() {
        let opener = FileOpener::parse("code -g {path}:{line}").unwrap();
        assert_eq!(
            opener.args_for(Path::new("/w/{line}/a.rs"), Some(4)),
            ["-g", "/w/{line}/a.rs:4"]
        );
    }

    #[test]
    fn the_system_handler_gets_the_path_only() {
        assert_eq!(
            FileOpener::System.args_for(Path::new("/w/a.rs"), Some(3)),
            ["/w/a.rs"]
        );
    }

    #[test]
    fn bad_values_are_errors() {
        assert_eq!(FileOpener::parse(" "), Err(FileOpenerError::Empty));
        assert_eq!(
            FileOpener::parse("code {file}"),
            Err(FileOpenerError::UnknownPlaceholder("file".into()))
        );
        assert_eq!(
            FileOpener::parse("{path} x"),
            Ok(FileOpener::Command {
                program: "{path}".into(),
                args: vec!["x".into()]
            })
        );
        assert_eq!(FileOpener::parse("co{de x"), Err(FileOpenerError::Unclosed));
        assert_eq!(
            FileOpener::parse("code {path"),
            Err(FileOpenerError::Unclosed)
        );
        assert_eq!(
            FileOpener::parse("code {path}:{nope}"),
            Err(FileOpenerError::UnknownPlaceholder("nope".into()))
        );
        assert_eq!(
            FileOpenerError::UnknownPlaceholder("file".into()).to_string(),
            "unknown placeholder {file} in file_opener; use {path} or {line}"
        );
        assert_eq!(
            FileOpenerError::Unclosed.to_string(),
            "unclosed { in file_opener"
        );
        assert_eq!(
            FileOpenerError::Empty.to_string(),
            "file_opener names no program"
        );
    }

    #[test]
    fn the_default_is_the_system_handler() {
        assert_eq!(FileOpener::default(), FileOpener::System);
        assert_eq!(
            FileOpener::System.to_string(),
            "the system's default handler"
        );
        assert_eq!(
            FileOpener::parse("code -g {path}").unwrap().to_string(),
            "code -g {path}"
        );
    }
}
