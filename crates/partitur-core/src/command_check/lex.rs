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

/// The scanner's state: the characters, the position and the words read so far.
struct Scanner {
    chars: Vec<char>,
    pos: usize,
    parts: Vec<Vec<String>>,
    current: Vec<String>,
    word: String,
    /// A word is in progress (it may be empty, when it is a quoted empty string).
    started: bool,
    /// Part of the word in progress was quoted.
    quoted: bool,
}

impl Scanner {
    fn peek(&self, ahead: usize) -> Option<char> {
        self.chars.get(self.pos + ahead).copied()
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

    /// True when the character at `pos` ends a word and so may follow a redirection.
    fn at_boundary(&self) -> bool {
        self.peek(0)
            .is_none_or(|c| is_blank(c) || matches!(c, ';' | '|' | '&'))
    }

    /// Reads the quoted string that starts at `pos` and appends it to the word.
    fn quoted_string(&mut self, quote: char) -> Option<()> {
        let start = self.pos + 1;
        let mut end = start;
        loop {
            let c = *self.chars.get(end)?;
            if c == quote {
                break;
            }
            if c.is_control() || (quote == '"' && matches!(c, '$' | '`' | '\\')) {
                return None;
            }
            self.word.push(c);
            end += 1;
        }
        self.pos = end + 1;
        self.started = true;
        self.quoted = true;
        Some(())
    }

    /// Reads `/dev/null` (after blanks) and the end of the word after it.
    fn dev_null(&mut self) -> Option<()> {
        while self.peek(0).is_some_and(is_blank) {
            self.pos += 1;
        }
        for expected in "/dev/null".chars() {
            if self.peek(0)? != expected {
                return None;
            }
            self.pos += 1;
        }
        self.at_boundary().then_some(())
    }

    /// Reads a `>` redirection; the `>` is at `pos`.
    fn redirect(&mut self) -> Option<()> {
        let fd_two = if self.started {
            if self.word != "2" || self.quoted {
                return None;
            }
            self.word.clear();
            self.started = false;
            true
        } else {
            false
        };
        self.pos += 1;
        if fd_two && self.peek(0) == Some('&') {
            if self.peek(1) != Some('1') {
                return None;
            }
            self.pos += 2;
            return self.at_boundary().then_some(());
        }
        self.dev_null()
    }

    /// Reads what starts with `&`: `&&` or `&>/dev/null`; a lone `&` is refused.
    fn ampersand(&mut self) -> Option<()> {
        match self.peek(1) {
            Some('&') => {
                self.flush();
                self.pos += 2;
                self.end_part()
            }
            Some('>') => {
                if self.started {
                    return None;
                }
                self.pos += 2;
                self.dev_null()
            }
            _ => None,
        }
    }
}

fn lex(input: &str, mode: Mode) -> Option<Vec<Vec<String>>> {
    let mut s = Scanner {
        chars: input.chars().collect(),
        pos: 0,
        parts: Vec::new(),
        current: Vec::new(),
        word: String::new(),
        started: false,
        quoted: false,
    };
    while let Some(c) = s.peek(0) {
        match c {
            c if is_blank(c) => {
                s.flush();
                s.pos += 1;
            }
            '\'' | '"' => s.quoted_string(c)?,
            '|' => {
                s.flush();
                s.pos += if s.peek(1) == Some('|') { 2 } else { 1 };
                s.end_part()?;
            }
            ';' => {
                s.pos += 1;
                s.end_part()?;
            }
            '&' => s.ampersand()?,
            '>' => s.redirect()?,
            c if is_word_char(c, mode) => {
                s.word.push(c);
                s.started = true;
                s.pos += 1;
            }
            _ => return None,
        }
    }
    s.end_part()?;
    Some(s.parts)
}
