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
//! has. The same holds for the hosts, and the last one takes the `hosts` table with it. A file
//! without `backends` ran on the built-in backend, so the first backend added
//! there goes beside it, and it becomes the default; a backend added beside the only one of a
//! file that names no default makes that one the default. A `window_frame` left from an older
//! version is dropped on every edit.

use std::collections::BTreeMap;

use partitur_backend_acp::ThinkingDisplay;
use partitur_core::{BackendEntry, BackendId, ConfigEdit, HostEntry, HostId, Thinking};
use partitur_store::toml_text::{EditError, Kept, Map, prefix, prepend, strings, take_heading};
use toml_edit::{DocumentMut, InlineTable, Item, Table, Value};

use super::{BackendConfig, Config};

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
        ConfigEdit::CommandCheckModel(model) => {
            set_top(
                &mut doc,
                "command_check_model",
                model.as_deref().map(Value::from),
            );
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
        ConfigEdit::PutHost { id, entry } => put_host(&mut doc, id, entry),
        ConfigEdit::RemoveHost(id) => remove_host(&mut doc, id),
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
    write_in(doc, "backends", id.as_str(), |backend, kept| {
        write_entry(backend, entry, kept);
    });
}

/// Lets `write` fill the entry `name` of the table `table`, both made when they are missing. The
/// comments of removed keys that `write` hands back are kept.
fn write_in(
    doc: &mut DocumentMut,
    table: &str,
    name: &str,
    write: impl FnOnce(&mut Map<'_>, &mut Vec<Kept>),
) {
    let entries = doc.as_table_mut().entry(table).or_insert_with(|| {
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    let mut kept = Vec::new();
    if let Some(mut entries) = Map::of(entries) {
        if !entries.contains(name) {
            entries.insert_entry(name);
        }
        if let Some(mut entry) = entries.child(name) {
            write(&mut entry, &mut kept);
        }
    }
    for kept in kept {
        kept.give(doc);
    }
}

/// Adds or replaces the host `id`.
fn put_host(doc: &mut DocumentMut, id: &HostId, entry: &HostEntry) {
    write_in(doc, "hosts", id.as_str(), |host, kept| {
        host.set("address", Value::from(entry.address.as_str()));
        match &entry.file_opener {
            Some(opener) => host.set("file_opener", Value::from(opener.as_str())),
            None => kept.extend(host.remove("file_opener")),
        }
    });
}

/// Removes a host, keeping the same comments as [`remove_backend`], and the `hosts` table with the
/// last one.
fn remove_host(doc: &mut DocumentMut, id: &HostId) {
    let Some(mut hosts) = doc.as_table_mut().get_mut("hosts").and_then(Map::of) else {
        return;
    };
    let kept = hosts.remove(id.as_str());
    let last = hosts.keys().is_empty();
    if let Some(kept) = kept {
        kept.give(doc);
    }
    if last {
        set_top(doc, "hosts", None);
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

#[cfg(test)]
mod tests;
