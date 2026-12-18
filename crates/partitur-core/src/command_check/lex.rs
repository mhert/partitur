//! The shell lexer: it splits a command into the words of its simple commands and refuses
//! everything it does not fully understand.
//!
//! It accepts unquoted words of plain characters, single-quoted and double-quoted strings
//! (the latter without `$`, a backtick or `\`), the operators `|`, `&&`, `||` and `;`, and
//! the redirections of output to `/dev/null` (which it drops). Anything else, such as
//! substitutions, other redirections, globs, subshells, comments, newlines, a lone `&`, an
//! unclosed quote or an empty simple command, makes the whole command unreadable (`None`).
//! A first word with `=` is an assignment and is refused too.
//!
//! The same scanner reads the user's patterns in a mode where `*` is also a word character.

use std::str::Chars;

/// What the scanner counts as a plain word character besides the fixed set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// A command to check: `*` is a glob and refused.
    Command,
    /// A pattern the user wrote: `*` is an ordinary character of a word.
    Pattern,
}

/// The words of each simple command of `command`, in order, or `None` when the lexer meets
/// anything it refuses.
pub(crate) fn simple_commands(command: &str) -> Option<Vec<Vec<String>>> {
    lex(command, Mode::Command)
}

/// The words of each simple command of a user's `pattern`, read like a command except that
/// `*` is a word character.
pub(crate) fn pattern_words(pattern: &str) -> Option<Vec<Vec<String>>> {
    lex(pattern, Mode::Pattern)
}

fn is_word_char(c: char, mode: Mode) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '_' | '.' | '/' | ':' | '=' | ',' | '@' | '%' | '+' | '-')
        || (mode == Mode::Pattern && c == '*')
}

fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// The scanner's state: the characters still to read and the words read so far. Every step of
/// the scan takes characters off the front, so it always ends.
struct Scanner<'a> {
    chars: Chars<'a>,
    parts: Vec<Vec<String>>,
    current: Vec<String>,
    word: String,
    /// A word is in progress (it may be empty, when it is a quoted empty string).
    started: bool,
    /// Part of the word in progress was quoted.
    quoted: bool,
}

impl Scanner<'_> {
    /// Takes `prefix` off the front when the rest starts with it.
    fn eat(&mut self, prefix: &str) -> bool {
        match self.chars.as_str().strip_prefix(prefix) {
            Some(rest) => {
                self.chars = rest.chars();
                true
            }
            None => false,
        }
    }

    fn flush(&mut self) {
        if self.started {
            self.current.push(std::mem::take(&mut self.word));
            self.started = false;
            self.quoted = false;
        }
    }

    /// Ends a simple command; an empty one or an assignment is refused.
    fn end_part(&mut self) -> Option<()> {
        self.flush();
        let part = std::mem::take(&mut self.current);
        if part.first()?.contains('=') {
            return None;
        }
        self.parts.push(part);
        Some(())
    }

    /// True when the rest is empty or starts with what ends a word, so a redirection may end.
    fn at_boundary(&self) -> bool {
        self.chars
            .as_str()
            .chars()
            .next()
            .is_none_or(|c| is_blank(c) || matches!(c, ';' | '|' | '&'))
    }

    /// Reads the quoted string whose opening `quote` was just taken and appends it to the word.
    fn quoted_string(&mut self, quote: char) -> Option<()> {
        loop {
            let c = self.chars.next()?;
            if c == quote {
                break;
            }
            if c.is_control() || (quote == '"' && matches!(c, '$' | '`' | '\\')) {
                return None;
            }
            self.word.push(c);
        }
        self.started = true;
        self.quoted = true;
        Some(())
    }

    /// Reads `/dev/null` (after blanks) and the end of the word after it.
    fn dev_null(&mut self) -> Option<()> {
        self.chars = self.chars.as_str().trim_start_matches(is_blank).chars();
        (self.eat("/dev/null") && self.at_boundary()).then_some(())
    }

    /// Reads a `>` redirection whose `>` was just taken.
    fn redirect(&mut self) -> Option<()> {
        let fd_two = self.started;
        if fd_two {
            if self.word != "2" || self.quoted {
                return None;
            }
            self.word.clear();
            self.started = false;
        }
        if fd_two && self.eat("&1") {
            return self.at_boundary().then_some(());
        }
        self.dev_null()
    }

    /// Reads what follows an `&`: `&&` or `&>/dev/null`; a lone `&` is refused.
    fn ampersand(&mut self) -> Option<()> {
        if self.eat("&") {
            self.end_part()
        } else if self.eat(">") {
            if self.started {
                return None;
            }
            self.dev_null()
        } else {
            None
        }
    }
}

fn lex(input: &str, mode: Mode) -> Option<Vec<Vec<String>>> {
    let mut s = Scanner {
        chars: input.chars(),
        parts: Vec::new(),
        current: Vec::new(),
        word: String::new(),
        started: false,
        quoted: false,
    };
    while let Some(c) = s.chars.next() {
        match c {
            c if is_blank(c) => s.flush(),
            '\'' | '"' => s.quoted_string(c)?,
            '|' => {
                s.eat("|");
                s.end_part()?;
            }
            ';' => s.end_part()?,
            '&' => s.ampersand()?,
            '>' => s.redirect()?,
            c if is_word_char(c, mode) => {
                s.word.push(c);
                s.started = true;
            }
            _ => return None,
        }
    }
    s.end_part()?;
    Some(s.parts)
}
