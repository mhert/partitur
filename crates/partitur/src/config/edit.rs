//! Editing `config.toml` in place: one [`ConfigEdit`] applied to the file's text, so that only
//! the changed keys and tables are rewritten and the user's comments, ordering and formatting
//! survive. The helpers that handle the dotted and inline forms and keep comments also serve
//! the editing of a project's `settings.toml`.
//!
//! A value that stays the same keeps its spelling; a value that changes keeps the comment
//! after it. A setting or field that goes back to its default loses its key, together with
//! the comment lines right above it; a comment set off from the key by a blank line stays in
//! the file. A renamed backend keeps its place and its comments, a new one goes after the
//! last backend (as a `[backends.<id>]` table, or as dotted keys or an inline table when
//! `backends` itself is written that way), and an existing `env` is edited in the form it
//! has. A file without `backends` ran on the built-in backend, so the first backend added
//! there goes beside it, and it becomes the default; a backend added beside the only one of a
//! file that names no default makes that one the default. A `window_frame` left from an older
//! version is dropped on every edit.

use std::collections::BTreeMap;

use partitur_backend_acp::ThinkingDisplay;
use partitur_core::{BackendEntry, BackendId, ConfigEdit, Thinking};
use toml_edit::{Array, Decor, DocumentMut, InlineTable, Item, Key, RawString, Table, Value};

use super::{BackendConfig, Config};

/// Why an edit could not be applied.
#[derive(Debug, thiserror::Error)]
pub enum EditError {
    /// The file is not valid TOML.
    #[error(transparent)]
    Syntax(#[from] toml_edit::TomlError),
}

/// Applies `edit` to the text of `config.toml` and returns the new text.
///
/// # Errors
///
/// Returns [`EditError::Syntax`] when `text` is not valid TOML.
pub fn apply_edit(text: &str, edit: &ConfigEdit) -> Result<String, EditError> {
    let mut doc: DocumentMut = text.parse()?;
    set_top(&mut doc, "window_frame", None);
    match edit {
        ConfigEdit::WorktreePath(path) => {
            set_top(&mut doc, "worktree_path", path.as_deref().map(Value::from));
        }
        ConfigEdit::LinkOpener(opener) => {
            set_top(&mut doc, "link_opener", opener.as_deref().map(Value::from));
        }
        ConfigEdit::FileOpener(opener) => {
            set_top(&mut doc, "file_opener", opener.as_deref().map(Value::from));
        }
        ConfigEdit::Notify(events) => {
            set_top(&mut doc, "notify", events.as_deref().map(strings));
        }
        ConfigEdit::UpdateCheck(on) => {
            set_top(&mut doc, "update_check", (!on).then(|| Value::from(false)));
        }
        ConfigEdit::PutBackend {
            previous,
            id,
            entry,
        } => put_backend(&mut doc, previous.as_ref(), id, entry),
        ConfigEdit::RemoveBackend(id) => remove_backend(&mut doc, id),
        ConfigEdit::SetDefault(id) => set_top(&mut doc, "default", Some(Value::from(id.as_str()))),
    }
    Ok(doc.to_string())
}

/// Sets the top-level `key` to `value`, or removes it for `None`.
///
/// The first setting of a file that has none goes below the comment heading the file, and a
/// comment that headed a removed setting is kept for what follows it.
fn set_top(doc: &mut DocumentMut, key: &str, value: Option<Value>) {
    let root = doc.as_table_mut();
    match value {
        Some(value) => {
            let first = !root
                .iter()
                .any(|(_, item)| item.is_value() || item.as_table().is_some_and(Table::is_dotted));
            Map::Table(root).set(key, value);
            if first {
                let heading = take_heading(doc);
                if let Some(mut key) = doc.as_table_mut().key_mut(key) {
                    let decor = key.leaf_decor_mut();
                    decor.set_prefix(prepend(&heading, &prefix(decor)));
                }
            }
        }
        None => {
            if let Some(kept) = Map::Table(root).remove(key) {
                kept.give(doc);
            }
        }
    }
}

/// Adds or replaces a backend, renaming it from `previous` first.
///
/// A file without `backends` runs on the built-in backend, so the first backend added there
/// goes beside the built-in one, which becomes the default. A backend added beside the only
/// one of a file that names no default makes that one the default, so the file stays valid.
fn put_backend(
    doc: &mut DocumentMut,
    previous: Option<&BackendId>,
    id: &BackendId,
    entry: &BackendEntry,
) {
    if !doc.as_table().contains_key("backends") {
        let builtin = Config::builtin();
        for (builtin_id, config) in &builtin.backends {
            put_one(doc, None, builtin_id, &entry_of(config));
        }
        let default = builtin
            .default
            .as_ref()
            .map(|default| default.as_str().into());
        set_top(doc, "default", default);
    }
    if let Some(sole) = sole_undefaulted(doc, previous, id) {
        set_top(doc, "default", Some(Value::from(sole)));
    }
    put_one(doc, previous, id, entry);
}

/// The only backend of a file that names no default, when the backend `id`, renamed from
/// `previous`, is added beside it.
fn sole_undefaulted(
    doc: &DocumentMut,
    previous: Option<&BackendId>,
    id: &BackendId,
) -> Option<String> {
    let root = doc.as_table();
    if root.contains_key("default") {
        return None;
    }
    let backends = root.get("backends")?.as_table_like()?;
    let mut keys = backends.iter().map(|(key, _)| key);
    let (Some(sole), None) = (keys.next(), keys.next()) else {
        return None;
    };
    let added = sole != id.as_str() && previous.is_none_or(|old| old.as_str() != sole);
    added.then(|| sole.to_owned())
}

/// A backend of the configuration as the file spells it.
fn entry_of(config: &BackendConfig) -> BackendEntry {
    BackendEntry {
        command: config.command.display().to_string(),
        args: config.args.clone(),
        env: config.env.clone(),
        thinking: match config.thinking {
            ThinkingDisplay::Summarized => Thinking::Summarized,
            ThinkingDisplay::Omitted => Thinking::Omitted,
        },
    }
}

/// Adds or replaces the backend `id`, renaming it from `previous` first.
fn put_one(
    doc: &mut DocumentMut,
    previous: Option<&BackendId>,
    id: &BackendId,
    entry: &BackendEntry,
) {
    let root = doc.as_table_mut();
    if let Some(old) = previous.filter(|old| *old != id) {
        if root.get("default").and_then(Item::as_str) == Some(old.as_str()) {
            Map::Table(root).set("default", Value::from(id.as_str()));
        }
        if let Some(mut backends) = root.get_mut("backends").and_then(Map::of) {
            backends.rename(old.as_str(), id.as_str());
        }
    }
    let backends = root.entry("backends").or_insert_with(|| {
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    let mut kept = Vec::new();
    if let Some(mut backends) = Map::of(backends) {
        if !backends.contains(id.as_str()) {
            backends.insert_entry(id.as_str());
        }
        if let Some(mut backend) = backends.child(id.as_str()) {
            write_entry(&mut backend, entry, &mut kept);
        }
    }
    for kept in kept {
        kept.give(doc);
    }
}

/// Writes `entry` into an existing backend: its command, its arguments and environment when
/// it has any, and its thinking when that is not the default. The comments of removed keys
/// that are to be kept are added to `kept`.
fn write_entry(backend: &mut Map<'_>, entry: &BackendEntry, kept: &mut Vec<Kept>) {
    backend.set("command", Value::from(entry.command.as_str()));
    match entry.args.as_slice() {
        [] => kept.extend(backend.remove("args")),
        args => backend.set("args", strings(args)),
    }
    write_env(backend, &entry.env, kept);
    match entry.thinking {
        Thinking::Summarized => kept.extend(backend.remove("thinking")),
        Thinking::Omitted => backend.set("thinking", Value::from("omitted")),
    }
}

/// Writes the environment of a backend, editing an existing `env` in the form it has. The
/// comments of removed keys that are to be kept are added to `kept`.
fn write_env(backend: &mut Map<'_>, env: &BTreeMap<String, String>, kept: &mut Vec<Kept>) {
    if env.is_empty() {
        kept.extend(backend.remove("env"));
        return;
    }
    if let Some(mut existing) = backend.child("env") {
        for name in existing.keys() {
            if !env.contains_key(&name) {
                kept.extend(existing.remove(&name));
            }
        }
        for (name, value) in env {
            existing.set(name, Value::from(value.as_str()));
        }
    } else {
        let table: InlineTable = env
            .iter()
            .map(|(name, value)| (name.as_str(), Value::from(value.as_str())))
            .collect();
        backend.set("env", Value::InlineTable(table));
    }
}

/// Removes a backend; a comment set off above its table by a blank line is kept for the
/// table that follows.
fn remove_backend(doc: &mut DocumentMut, id: &BackendId) {
    let kept = doc
        .as_table_mut()
        .get_mut("backends")
        .and_then(Map::of)
        .and_then(|mut backends| backends.remove(id.as_str()));
    if let Some(kept) = kept {
        kept.give(doc);
    }
}

/// A comment set off by a blank line above a removed key, kept for what follows.
pub(crate) struct Kept {
    /// The comment, ending with the blank line.
    comment: String,
    /// The position of a table it goes after; `None` for the first table.
    after: Option<isize>,
}

impl Kept {
    /// Puts the comment before the first table after its position, or at the end of the file.
    pub(crate) fn give(self, doc: &mut DocumentMut) {
        give_after(doc, self.after, &self.comment);
    }
}

/// A list of strings as a TOML array.
pub(crate) fn strings(items: &[String]) -> Value {
    Value::Array(items.iter().map(String::as_str).collect::<Array>())
}

/// A table or an inline table of the document, edited alike.
pub(crate) enum Map<'a> {
    /// A table: a `[header]` table, a dotted one or the root.
    Table(&'a mut Table),
    /// An inline table.
    Inline(&'a mut InlineTable),
}

impl<'a> Map<'a> {
    /// The table `item` is, if it is one.
    pub(crate) fn of(item: &'a mut Item) -> Option<Self> {
        match item {
            Item::Table(table) => Some(Self::Table(table)),
            Item::Value(Value::InlineTable(table)) => Some(Self::Inline(table)),
            _ => None,
        }
    }

    /// The keys, in order.
    fn keys(&self) -> Vec<String> {
        match self {
            Self::Table(table) => table.iter().map(|(key, _)| key.to_owned()).collect(),
            Self::Inline(table) => table.iter().map(|(key, _)| key.to_owned()).collect(),
        }
    }

    /// Whether `key` is there.
    pub(crate) fn contains(&self, key: &str) -> bool {
        match self {
            Self::Table(table) => table.contains_key(key),
            Self::Inline(table) => table.contains_key(key),
        }
    }

    /// The table under `key`, if there is one.
    fn child(&mut self, key: &str) -> Option<Map<'_>> {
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
    pub(crate) fn set(&mut self, key: &str, value: Value) {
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
    pub(crate) fn insert_entry(&mut self, key: &str) {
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
    pub(crate) fn remove(&mut self, key: &str) -> Option<Kept> {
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
    fn rename(&mut self, old: &str, new: &str) {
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
fn prefix(decor: &Decor) -> String {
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
pub(crate) fn prepend(block: &str, text: &str) -> String {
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
fn take_heading(doc: &mut DocumentMut) -> String {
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

#[cfg(test)]
mod tests;
