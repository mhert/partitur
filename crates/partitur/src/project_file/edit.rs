//! Editing a project's `settings.toml` in place: one [`ProjectEdit`] applied to the file's
//! text, so that only the changed keys are rewritten and the user's comments, the template
//! text and the sections the edit does not name survive.
//!
//! It works with the helpers of `config.toml`'s editor, so the dotted and the inline form of
//! a section are edited as they are written, a value that stays the same keeps its spelling,
//! and a removed key takes the comment lines right above it with it. A section left empty
//! keeps its header. A section the file lacks is added as a `[header]` table after every
//! other table; the comments a file ends in, as the template does, move into its prefix, so
//! the new section sits below them.

use partitur_core::{ProjectEdit, Scope};
use toml_edit::{DocumentMut, Item, Table, Value};

use crate::config::edit::{EditError, Map, strings};

/// Applies `edit` to the text of `settings.toml` and returns the new text.
///
/// # Errors
///
/// Returns [`EditError::Syntax`] when `text` is not valid TOML.
pub fn apply_project_edit(text: &str, edit: &ProjectEdit) -> Result<String, EditError> {
    let mut doc: DocumentMut = text.parse()?;
    match edit {
        ProjectEdit::Text {
            scope,
            field,
            value,
        } => change(
            &mut doc,
            scope,
            [(field.key(), value.as_deref().map(Value::from))],
        ),
        ProjectEdit::Notify { scope, events } => change(
            &mut doc,
            scope,
            [("notify", events.as_deref().map(strings))],
        ),
        ProjectEdit::Rules { backends, models } => change(
            &mut doc,
            &Scope::Project,
            [
                ("backends", backends.as_deref().map(strings)),
                ("models", models.as_deref().map(strings)),
            ],
        ),
    }
    Ok(doc.to_string())
}

/// Sets each key of the section of `scope` to its value, or removes it for `None`. The
/// section is added when a key is set and the file lacks it.
fn change<const N: usize>(doc: &mut DocumentMut, scope: &Scope, keys: [(&str, Option<Value>); N]) {
    if keys.iter().any(|(_, value)| value.is_some()) {
        ensure_section(doc, scope);
    }
    let mut kept = Vec::new();
    if let Some(mut section) = section(doc.as_table_mut(), scope) {
        for (key, value) in keys {
            match value {
                Some(value) => section.set(key, value),
                None => kept.extend(section.remove(key)),
            }
        }
    }
    for kept in kept {
        kept.give(doc);
    }
}

/// The section of `scope`, if the file has it.
fn section<'a>(root: &'a mut Table, scope: &Scope) -> Option<Map<'a>> {
    match scope {
        Scope::Project => root.get_mut("project").and_then(Map::of),
        Scope::Repository(id) => match root.get_mut("repository")? {
            Item::Table(repositories) => repositories.get_mut(id.as_str()).and_then(Map::of),
            Item::Value(Value::InlineTable(repositories)) => {
                match repositories.get_mut(id.as_str()) {
                    Some(Value::InlineTable(repository)) => Some(Map::Inline(repository)),
                    _ => None,
                }
            }
            _ => None,
        },
    }
}

/// Makes sure the file has the section of `scope`, adding its `[header]` table after every
/// other table when it has none.
fn ensure_section(doc: &mut DocumentMut, scope: &Scope) {
    let trailing = doc.trailing().as_str().unwrap_or_default().to_owned();
    // The comments the file ends in stay above the new section.
    let heading = trailing.contains('#').then(|| format!("{trailing}\n"));
    let position = next_position(doc.as_table());
    let root = doc.as_table_mut();
    let added = match scope {
        Scope::Project => add_header(root, "project", position, heading.as_deref()),
        Scope::Repository(id) => {
            let repositories = root.entry("repository").or_insert_with(|| {
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            });
            match repositories {
                Item::Table(table) if table.is_dotted() => {
                    if !table.contains_key(id.as_str()) {
                        Map::Table(table).insert_entry(id.as_str());
                    }
                    false
                }
                Item::Table(table) => add_header(table, id.as_str(), position, heading.as_deref()),
                other => {
                    if let Some(mut repositories) = Map::of(other)
                        && !repositories.contains(id.as_str())
                    {
                        repositories.insert_entry(id.as_str());
                    }
                    false
                }
            }
        }
    };
    if added && heading.is_some() {
        doc.set_trailing("");
    }
}

/// Gives `parent`'s table `key` a `[header]` at `position`, adding the table when it is
/// missing, and puts `heading` before it. A table that has a header, a dotted one included,
/// is left alone. Returns whether a header was given.
fn add_header(parent: &mut Table, key: &str, position: isize, heading: Option<&str>) -> bool {
    match parent.get_mut(key) {
        // A table only its subtables' headers make exists without a header of its own.
        Some(Item::Table(table)) if table.is_implicit() && !table.is_dotted() => {
            give_header(table, position, heading);
        }
        Some(_) => return false,
        None => {
            let mut table = Table::new();
            give_header(&mut table, position, heading);
            parent.insert(key, Item::Table(table));
        }
    }
    true
}

/// Makes `table` a `[header]` table at `position`, with `heading` before it.
fn give_header(table: &mut Table, position: isize, heading: Option<&str>) {
    table.set_implicit(false);
    table.set_position(Some(position));
    if let Some(heading) = heading {
        table.decor_mut().set_prefix(heading);
    }
}

/// The position after the last table with a `[header]` under `table`.
fn next_position(table: &Table) -> isize {
    table
        .iter()
        .filter_map(|(_, item)| item.as_table())
        .map(|child| {
            let own = child
                .position()
                .map_or(0, |position| position.saturating_add(1));
            own.max(next_position(child))
        })
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests;
