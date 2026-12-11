//! Editing the text of a TOML settings file in place, as `config.toml` and each project's
//! `settings.toml` are edited: only the keys an edit names change, and the comments, the
//! order and the formatting of the rest stay as the user wrote them.
//!
//! [`Map`] edits a table or an inline table alike. A comment set off by a blank line above a
//! key that is removed is [`Kept`] for what follows. [`fingerprint`] tells whether a file
//! changed since it was read, [`read_text`] reads one, and [`syntax`] says where a text stops
//! being TOML.

use std::hash::{DefaultHasher, Hasher};
use std::io;
use std::path::Path;

use partitur_core::{ConfigFileError, Fingerprint};
use toml_edit::{Array, Decor, DocumentMut, InlineTable, Item, Key, RawString, Table, Value};

/// Why an edit could not be applied.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    /// The file is not valid TOML.
    #[error(transparent)]
    Syntax(#[from] toml_edit::TomlError),
}

/// The fingerprint of the file's `bytes`: [`Fingerprint::MISSING`] for `None`, a file that does
/// not exist; otherwise a 64-bit hash of the bytes that is never zero, the same for the same
/// bytes.
#[must_use]
pub fn fingerprint(bytes: Option<&[u8]>) -> Fingerprint {
    bytes.map_or(Fingerprint::MISSING, |bytes| {
        let mut hasher = DefaultHasher::new();
        hasher.write(bytes);
        Fingerprint(hasher.finish().max(1))
    })
}

/// The syntax error `error` of `text`, at the line and column its span starts at.
#[must_use]
pub fn syntax(text: &str, error: &toml_edit::TomlError) -> ConfigFileError {
    let start = error.span().map_or(0, |span| span.start);
    let before = text.get(..start).unwrap_or(text);
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    let column = before
        .get(line_start..)
        .map_or(0, |line| line.chars().count());
    ConfigFileError::Syntax {
        message: error.message().to_owned(),
        line: before.matches('\n').count() + 1,
        column: column + 1,
    }
}

/// The text of the file at `path`, `None` when it does not exist; a file that is not UTF-8
/// fails with the conversion's own message.
///
/// # Errors
///
/// Returns the error of the read, or one of kind `InvalidData` for a file that is not UTF-8.
pub fn read_text(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// A comment set off by a blank line above a removed key, kept for what follows.
pub struct Kept {
    /// The comment, ending with the blank line.
    comment: String,
    /// The position of a table it goes after; `None` for the first table.
    after: Option<isize>,
}

impl Kept {
    /// Puts the comment before the first table after its position, or at the end of the file.
    pub fn give(self, doc: &mut DocumentMut) {
        give_after(doc, self.after, &self.comment);
    }
}

/// A list of strings as a TOML array.
pub fn strings(items: &[String]) -> Value {
    Value::Array(items.iter().map(String::as_str).collect::<Array>())
}

/// A table or an inline table of the document, edited alike.
pub enum Map<'a> {
    /// A table: a `[header]` table, a dotted one or the root.
    Table(&'a mut Table),
    /// An inline table.
    Inline(&'a mut InlineTable),
}

impl<'a> Map<'a> {
    /// The table `item` is, if it is one.
    pub fn of(item: &'a mut Item) -> Option<Self> {
        match item {
            Item::Table(table) => Some(Self::Table(table)),
            Item::Value(Value::InlineTable(table)) => Some(Self::Inline(table)),
            _ => None,
        }
    }

    /// The keys, in order.
    pub fn keys(&self) -> Vec<String> {
        match self {
            Self::Table(table) => table.iter().map(|(key, _)| key.to_owned()).collect(),
            Self::Inline(table) => table.iter().map(|(key, _)| key.to_owned()).collect(),
        }
    }

    /// Whether `key` is there.
    pub fn contains(&self, key: &str) -> bool {
        match self {
            Self::Table(table) => table.contains_key(key),
            Self::Inline(table) => table.contains_key(key),
        }
    }

    /// The table under `key`, if there is one.
    pub fn child(&mut self, key: &str) -> Option<Map<'_>> {
        match self {
            Self::Table(table) => table.get_mut(key).and_then(Map::of),
            Self::Inline(table) => match table.get_mut(key) {
                Some(Value::InlineTable(child)) => Some(Map::Inline(child)),
                _ => None,
            },
        }
    }

    /// Sets `key` to `value`. A value that is already there keeps its spelling when it is the
    /// same and its comments when it changes.
    pub fn set(&mut self, key: &str, value: Value) {
        let existing = match self {
            Self::Table(table) => table.get_mut(key).and_then(Item::as_value_mut),
            Self::Inline(table) => table.get_mut(key),
        };
        match existing {
            Some(existing) => replace(existing, value),
            None => self.insert(key, value),
        }
    }

    /// Adds `value` under `key` after the other entries.
    fn insert(&mut self, key: &str, value: Value) {
        match self {
            Self::Table(table) => drop(table.insert(key, Item::Value(value))),
            Self::Inline(table) => {
                // The space before the closing brace moves on to the new last value.
                let closing = table.iter_mut().last().and_then(|(_, last)| {
                    let suffix = last.decor().suffix().cloned()?;
                    last.decor_mut().set_suffix("");
                    Some(suffix)
                });
                table.insert(key, value);
                if let (Some(closing), Some(added)) = (closing, table.get_mut(key)) {
                    added.decor_mut().set_suffix(closing);
                }
            }
        }
    }

    /// Adds an empty table under `key` after the other entries: dotted keys in a dotted
    /// table, an inline table in an inline table, and a `[header]` table otherwise.
    pub fn insert_entry(&mut self, key: &str) {
        match self {
            Self::Table(table) => {
                let mut entry = Table::new();
                entry.set_dotted(table.is_dotted());
                table.insert(key, Item::Table(entry));
            }
            Self::Inline(_) => self.insert(key, Value::InlineTable(InlineTable::new())),
        }
    }

    /// Removes `key` with what it holds.
    fn remove_entry(&mut self, key: &str) -> Option<(Key, Item)> {
        match self {
            Self::Table(table) => table.remove_entry(key),
            Self::Inline(table) => {
                let was_last = table.iter().last().is_some_and(|(last, _)| last == key);
                let (key, value) = table.remove_entry(key)?;
                // The space before the closing brace moves on to the new last value.
                if was_last
                    && let (Some(closing), Some((_, last))) =
                        (value.decor().suffix().cloned(), table.iter_mut().last())
                {
                    last.decor_mut().set_suffix(closing);
                }
                Some((key, Item::Value(value)))
            }
        }
    }

    /// Removes `key` and the comment lines right above it. A comment set off from it by a
    /// blank line goes to the next value; it is returned when there is none, or when `key`
    /// is a `[header]` table, for the table that follows.
    pub fn remove(&mut self, key: &str) -> Option<Kept> {
        let keys = self.keys();
        let (removed, item) = self.remove_entry(key)?;
        let Self::Table(table) = self else {
            return None;
        };
        // A table keeps the comments above it in its own decor; only one with a `[header]`
        // has any there.
        if let Item::Table(child) = &item {
            return Some(Kept {
                comment: detached_comment(child.decor())?,
                after: child.position(),
            });
        }
        let detached = detached_comment(removed.leaf_decor())?;
        let next = keys
            .iter()
            .skip_while(|name| name.as_str() != key)
            .skip(1)
            .find(|name| table.get(name).is_some_and(Item::is_value));
        match next.and_then(|name| table.key_mut(name)) {
            Some(mut next) => {
                let decor = next.leaf_decor_mut();
                decor.set_prefix(prepend(&detached, &prefix(decor)));
                None
            }
            None => Some(Kept {
                comment: detached,
                after: table.position(),
            }),
        }
    }

    /// Renames `old` to `new`, keeping its place and its comments.
    pub fn rename(&mut self, old: &str, new: &str) {
        if !self.contains(old) {
            return;
        }
        let renamed = |key: Key| {
            if key.get() == old {
                Key::new(new)
                    .with_leaf_decor(key.leaf_decor().clone())
                    .with_dotted_decor(key.dotted_decor().clone())
            } else {
                key
            }
        };
        // Every entry is taken out and put back in order, the renamed one under its new key.
        for name in self.keys() {
            match self {
                Self::Table(table) => {
                    if let Some((key, item)) = table.remove_entry(&name) {
                        table.insert_formatted(&renamed(key), item);
                    }
                }
                Self::Inline(table) => {
                    if let Some((key, value)) = table.remove_entry(&name) {
                        table.insert_formatted(&renamed(key), value);
                    }
                }
            }
        }
    }
}

/// Puts `new` in place of `existing`, keeping its comments; the same value keeps its
/// spelling.
fn replace(existing: &mut Value, new: Value) {
    if same(existing, &new) {
        return;
    }
    let decor = existing.decor().clone();
    *existing = new;
    *existing.decor_mut() = decor;
}

/// Whether two values are equal, however they are spelled.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::String(a), Value::String(b)) => a.value() == b.value(),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same(a, b))
        }
        _ => false,
    }
}

/// The text before an item.
#[must_use]
pub fn prefix(decor: &Decor) -> String {
    decor
        .prefix()
        .and_then(RawString::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Splits the text before an item at its last blank line: what comes before is set off from
/// the item, what comes after belongs to it.
fn split(text: &str) -> (&str, &str) {
    let mut end = 0;
    let mut cut = 0;
    for line in text.split_inclusive('\n') {
        end += line.len();
        if line.trim().is_empty() {
            cut = end;
        }
    }
    text.split_at_checked(cut).unwrap_or(("", text))
}

/// The comment set off by a blank line before an item, if there is one.
fn detached_comment(decor: &Decor) -> Option<String> {
    let text = prefix(decor);
    let (detached, _) = split(&text);
    detached.contains('#').then(|| detached.to_owned())
}

/// `block` put before `text`, without the blank lines `text` starts with, since `block` ends
/// with one.
pub fn prepend(block: &str, text: &str) -> String {
    if block.is_empty() {
        return text.to_owned();
    }
    let mut rest = text;
    while let Some((line, after)) = rest.split_once('\n')
        && line.trim().is_empty()
    {
        rest = after;
    }
    format!("{block}{rest}")
}

/// Takes the comment heading the file from where it sits while the file has no settings: the
/// part of the first table's prefix set off by a blank line, or the whole of a file without
/// tables.
pub fn take_heading(doc: &mut DocumentMut) -> String {
    if let Some(table) = next_table(doc.as_table_mut(), None) {
        let text = prefix(table.decor());
        let (detached, attached) = split(&text);
        if !detached.contains('#') {
            return String::new();
        }
        let heading = detached.to_owned();
        table.decor_mut().set_prefix(format!("\n{attached}"));
        heading
    } else {
        let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
        if !trailing.contains('#') {
            return String::new();
        }
        doc.set_trailing("");
        trailing
    }
}

/// Puts `block` before the first table after `position`, or at the end of the file when
/// there is none.
fn give_after(doc: &mut DocumentMut, position: Option<isize>, block: &str) {
    if let Some(table) = next_table(doc.as_table_mut(), position) {
        let text = prepend(block, &prefix(table.decor()));
        table.decor_mut().set_prefix(text);
    } else {
        let text = prepend(block, doc.trailing().as_str().unwrap_or_default());
        doc.set_trailing(text);
    }
}

/// The table with a header that comes first after `position`, or first of all for `None`.
fn next_table(root: &mut Table, position: Option<isize>) -> Option<&mut Table> {
    let after = position.unwrap_or(isize::MIN);
    let first = first_position(root, after)?;
    table_at(root, first)
}

/// The smallest position after `after` of a table under `table`; only tables with a
/// `[header]` have a position.
fn first_position(table: &Table, after: isize) -> Option<isize> {
    table
        .iter()
        .filter_map(|(_, item)| item.as_table())
        .filter_map(|child| {
            let own = child.position().filter(|position| *position > after);
            own.into_iter().chain(first_position(child, after)).min()
        })
        .min()
}

/// The table with a header at `position` under `table`.
fn table_at(table: &mut Table, position: isize) -> Option<&mut Table> {
    for (_, item) in table.iter_mut() {
        if let Item::Table(child) = item {
            if child.position() == Some(position) {
                return Some(child);
            }
            if let Some(found) = table_at(child, position) {
                return Some(found);
            }
        }
    }
    None
}
