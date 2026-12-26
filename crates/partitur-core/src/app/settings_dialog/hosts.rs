//! The host rows of the settings dialog: a host of the file, or a new one, as it is being edited,
//! and what the dialog does with them.
//!
//! A new host is paired first, with the code it shows, then written to the file, and connected once
//! it is there. A code works once, so what a pairing gave is not thrown away: a row whose write was
//! refused is written again without a new code, as long as its name and address stay, and a pairing
//! whose dialog was closed meanwhile is written all the same. Only a row the user discards is
//! forgotten, with its certificate, also when its pairing is still under way. What goes wrong
//! without a dialog to show it goes to the error bar.
//!
//! A host of the file is written whenever its address or file opener is committed. It can be paired
//! again, which keeps the entry. It never changes its name, since its projects name it, and it is
//! not removed while it has any. Its certificate is forgotten once the file does not name it.

use super::{
    ConfigEffect, EditTarget, Held, SettingsEditor, Waiting, editable, held, shown, typed,
};
use crate::app::ids::Ids;
use crate::config_file::{ConfigEdit, ConfigValues, HostEntry};
use crate::file_opener::FileOpener;
use crate::host_links::{HostTarget, TypedCode};
use crate::ids::HostId;
use crate::net_address::NetAddress;

/// The mark of a host that is to be paired without a code.
const NO_CODE: &str = "enter the code that \"partitur pair\" shows on that computer";

/// A part of a host draft that [`App::edit_host`] changes.
///
/// [`App::edit_host`]: crate::App::edit_host
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostPart {
    /// What the host is called. Only a new one can be named.
    Name,
    /// Where it is reached.
    Address,
    /// The command its files are opened with here.
    FileOpener,
}

/// How far the pairing of a host draft is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pairing {
    /// None is under way.
    None,
    /// The host is being asked.
    Running,
    /// It failed, and why.
    Failed(String),
    /// The new host is paired at the address of its row, and only has to be saved.
    Done,
}

/// One host row of the dialog: a host of the file, or a new one, as it is being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDraft {
    /// The host of the file this row edits, and what the file says for it.
    original: Option<(HostId, HostEntry)>,
    /// What it is called.
    pub name: String,
    /// Where it is reached.
    pub address: String,
    /// The command its files are opened with here; empty for none.
    pub file_opener: String,
    /// The code it shows.
    pub code: TypedCode,
    /// How far its pairing is.
    pub pairing: Pairing,
    /// Why the row is not saved or not paired, when something typed cannot be used or its write was
    /// refused.
    pub error: Option<String>,
    /// The name a new host was paired under, whose certificate is kept without an entry in the
    /// file.
    paired_as: Option<HostId>,
}

impl HostDraft {
    /// A new, empty row.
    fn blank() -> Self {
        Self {
            original: None,
            name: String::new(),
            address: String::new(),
            file_opener: String::new(),
            code: TypedCode::default(),
            pairing: Pairing::None,
            error: None,
            paired_as: None,
        }
    }

    /// The row of the file's host `id`.
    fn of(id: &HostId, entry: &HostEntry) -> Self {
        Self {
            original: Some((id.clone(), entry.clone())),
            name: id.to_string(),
            address: entry.address.clone(),
            file_opener: entry.file_opener.clone().unwrap_or_default(),
            ..Self::blank()
        }
    }

    /// The host of the file this row edits; `None` for a new one.
    #[must_use]
    pub fn original(&self) -> Option<&HostId> {
        self.original.as_ref().map(|(id, _)| id)
    }

    /// Whether the row says something the file does not: it is new, or differs from its host.
    #[must_use]
    pub fn changed(&self) -> bool {
        self.original
            .as_ref()
            .is_none_or(|(_, entry)| *entry != self.entry())
    }

    /// Whether the host is being paired.
    #[must_use]
    pub fn running(&self) -> bool {
        self.pairing == Pairing::Running
    }

    /// The host as the file would spell it.
    fn entry(&self) -> HostEntry {
        HostEntry {
            address: self.address.clone(),
            file_opener: typed(&self.file_opener),
        }
    }

    /// The name and the address, or why they cannot be used.
    fn target(&self) -> Result<HostTarget, String> {
        let host = HostId::try_from(self.name.as_str()).map_err(|error| error.to_string())?;
        let address = self.address.parse::<NetAddress>();
        let address = address.map_err(|error| error.to_string())?;
        Ok(HostTarget { host, address })
    }

    /// The edit that writes the row, or why it cannot be written.
    fn put(&self) -> Result<ConfigEdit, String> {
        let HostTarget { host: id, .. } = self.target()?;
        let entry = self.entry();
        if let Some(opener) = &entry.file_opener {
            FileOpener::parse(opener).map_err(|error| error.to_string())?;
        }
        Ok(ConfigEdit::PutHost { id, entry })
    }

    /// The row once the file names its host `id` as `entry`: what was typed stays when it differs
    /// from what the file said before, and everything else is as the file says.
    fn filed(self, id: &HostId, entry: &HostEntry) -> Self {
        let kept = self.changed() && self.entry() != *entry;
        let pairing = match self.pairing {
            Pairing::Done => Pairing::None,
            pairing => pairing,
        };
        if kept {
            Self {
                original: Some((id.clone(), entry.clone())),
                pairing,
                paired_as: None,
                ..self
            }
        } else {
            Self {
                code: self.code,
                pairing,
                ..Self::of(id, entry)
            }
        }
    }
}

/// The rows after a read of `values`, which were `rows` before: one per host of the file, in its
/// order, then the new ones. A new one that is paired becomes the row of its host. The row of a
/// host that the file does not name any more is gone.
pub(super) fn rows_of(values: &ConfigValues, mut rows: Vec<HostDraft>) -> Vec<HostDraft> {
    let mut all: Vec<HostDraft> = Vec::new();
    for (id, entry) in &values.hosts {
        let of_host = |row: &HostDraft| row.original().or(row.paired_as.as_ref()) == Some(id);
        all.push(match rows.iter().position(of_host) {
            Some(index) => rows.remove(index).filed(id, entry),
            None => HostDraft::of(id, entry),
        });
    }
    all.extend(rows.into_iter().filter(|row| row.original.is_none()));
    all
}

/// Why a host with `projects` cannot be removed, `None` when it has none.
fn kept_by(host: &HostId, projects: &[String]) -> Option<String> {
    (!projects.is_empty()).then(|| format!("{host} still has projects: {}", projects.join(", ")))
}

impl SettingsEditor {
    /// Adds a new, empty host row, while the dialog shows.
    pub(in crate::app) fn add_host(&mut self) {
        if let Some(dialog) = shown(&mut self.dialog) {
            dialog.hosts.push(HostDraft::blank());
        }
    }

    /// Changes `part` of the host row at `index` to `value`, without validating it. The name of a
    /// host of the file does not change, nor does anything of a row that is being paired or of a
    /// new one that is being written. A new name or address of a paired row needs a new pairing,
    /// and what was paired under the old name is forgotten.
    pub(in crate::app) fn edit_host(
        &mut self,
        index: usize,
        part: HostPart,
        value: String,
    ) -> Vec<ConfigEffect> {
        let Some(row) = self.free_host(index) else {
            return Vec::new();
        };
        match part {
            HostPart::Name if row.original.is_some() => return Vec::new(),
            HostPart::Name => row.name = value,
            HostPart::Address => row.address = value,
            HostPart::FileOpener => {
                row.file_opener = value;
                return Vec::new();
            }
        }
        row.pairing = Pairing::None;
        let forgotten = match part {
            HostPart::Name => row.paired_as.take(),
            HostPart::Address | HostPart::FileOpener => None,
        };
        forgotten
            .map(ConfigEffect::ForgetHost)
            .into_iter()
            .collect()
    }

    /// Stores `code` as the one the host of the row at `index` shows.
    pub(in crate::app) fn type_host_code(&mut self, index: usize, code: TypedCode) {
        if let Some(row) = self.free_host(index) {
            row.code = code;
        }
    }

    /// The host row at `index`, unless it is being paired, or is new and its write is out or waits.
    fn free_host(&mut self, index: usize) -> Option<&mut HostDraft> {
        let dialog = shown(&mut self.dialog)?;
        let row = dialog.hosts.get(index)?;
        let writing = row.original.is_none()
            && dialog.writes.newest_first().any(|waiting| {
                matches!(&waiting.edit, ConfigEdit::PutHost { id, .. } if id.as_str() == row.name)
            });
        if row.running() || writing {
            return None;
        }
        dialog.hosts.get_mut(index)
    }

    /// Validates the host row at `index` and queues it when it says something the file does not,
    /// then sends the next waiting edit. A new row is written only once it is paired.
    pub(in crate::app) fn commit_host(&mut self, index: usize, ids: &mut Ids) -> Vec<ConfigEffect> {
        let Some(dialog) = editable(&mut self.dialog, EditTarget::Hosts) else {
            return Vec::new();
        };
        let Some(row) = dialog.hosts.get_mut(index) else {
            return Vec::new();
        };
        if row.original.is_none() && row.pairing != Pairing::Done {
            return Vec::new();
        }
        let entry = row.entry();
        let pending = dialog
            .writes
            .newest_first()
            .find_map(|waiting| match &waiting.edit {
                ConfigEdit::PutHost { id, entry: written } if id.as_str() == row.name => {
                    Some(*written == entry)
                }
                _ => None,
            });
        row.error = None;
        if held(pending, !row.changed()) != Held::Nowhere {
            return Vec::new();
        }
        match row.put() {
            Ok(edit) => dialog.writes.push(Waiting::new(edit)),
            Err(reason) => row.error = Some(reason),
        }
        self.pump(ids).into_iter().collect()
    }

    /// Pairs with the host of the row at `index`, where the typed code was shown. A new host that
    /// is paired already is only written. A host of the file is written before when its row says
    /// something else than the file. What cannot be used marks the row, and nothing is asked then.
    pub(in crate::app) fn pair_host(&mut self, index: usize, ids: &mut Ids) -> Vec<ConfigEffect> {
        let Some(dialog) = editable(&mut self.dialog, EditTarget::Hosts) else {
            return Vec::new();
        };
        let Some(row) = dialog.hosts.get(index) else {
            return Vec::new();
        };
        if row.running() {
            return Vec::new();
        }
        if row.pairing == Pairing::Done {
            return self.commit_host(index, ids);
        }
        let taken = row.original.is_none() && dialog.names(&row.name, index);
        let asked = match row.target() {
            Ok(to) if taken => Err(format!("a host named {} already exists", to.host)),
            Ok(_) if row.code.as_str().trim().is_empty() => Err(NO_CODE.to_owned()),
            other => other,
        };
        let to = match asked {
            Ok(to) => to,
            Err(reason) => {
                dialog.mark(index, Some(reason));
                return Vec::new();
            }
        };
        dialog.mark(index, None);
        let mut effects = self.commit_host(index, ids);
        if let Some(row) = self.free_host(index).filter(|row| row.error.is_none()) {
            row.pairing = Pairing::Running;
            effects.push(ConfigEffect::PairHost(to, row.code.clone()));
        }
        effects
    }

    /// Drops the new host row at `index` and forgets what was paired for it. One that is being
    /// paired is forgotten as soon as that is over.
    pub(in crate::app) fn discard_host(&mut self, index: usize) -> Vec<ConfigEffect> {
        let Some(dialog) = shown(&mut self.dialog) else {
            return Vec::new();
        };
        let row = dialog.hosts.get(index);
        let Some(row) = row.filter(|row| row.original.is_none()) else {
            return Vec::new();
        };
        if row.running() {
            let host = HostId::try_from(row.name.as_str());
            dialog.discarded.extend(host);
            dialog.hosts.remove(index);
            return Vec::new();
        }
        if self.free_host(index).is_none() {
            return Vec::new();
        }
        let row = shown(&mut self.dialog).map(|dialog| dialog.hosts.remove(index));
        let forgotten = row.and_then(|row| row.paired_as);
        forgotten
            .map(ConfigEffect::ForgetHost)
            .into_iter()
            .collect()
    }

    /// Queues removing `host`, unless `projects` are on it; then its row names them instead. Then
    /// sends the next waiting edit.
    pub(in crate::app) fn remove_host(
        &mut self,
        host: &HostId,
        projects: &[String],
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        let Some(dialog) = editable(&mut self.dialog, EditTarget::Hosts) else {
            return Vec::new();
        };
        let mut rows = dialog.hosts.iter_mut();
        let Some(row) = rows.find(|row| row.original() == Some(host)) else {
            return Vec::new();
        };
        row.error = kept_by(host, projects);
        if row.error.is_none() {
            let edit = ConfigEdit::RemoveHost(host.clone());
            dialog.writes.push(Waiting::new(edit));
        }
        self.pump(ids).into_iter().collect()
    }

    /// Takes up that `host` was paired: a new host is written, one of the file keeps its entry, and
    /// one whose row was discarded meanwhile is forgotten.
    pub(in crate::app) fn host_paired(
        &mut self,
        host: &HostId,
        ids: &mut Ids,
    ) -> Vec<ConfigEffect> {
        if self.was_discarded(host) {
            self.forget_closed_dialog();
            return vec![ConfigEffect::ForgetHost(host.clone())];
        }
        let Some(dialog) = &mut self.dialog else {
            return Vec::new();
        };
        let Some(index) = dialog.running(host) else {
            return Vec::new();
        };
        let mut row = dialog.hosts.remove(index);
        row.code = TypedCode::default();
        if row.original.is_some() {
            row.pairing = Pairing::None;
        } else {
            row.pairing = Pairing::Done;
            row.paired_as = Some(host.clone());
        }
        if dialog.open {
            dialog.hosts.insert(index, row);
            return self.commit_host(index, ids);
        }
        if row.original.is_none()
            && let Ok(edit) = row.put()
        {
            dialog.writes.push(Waiting {
                edit,
                redone: false,
            });
        }
        let effect = self.pump(ids);
        self.forget_closed_dialog();
        effect.into_iter().collect()
    }

    /// Takes up that `host` was not paired because of `reason`. The code is spent, so it is
    /// cleared.
    pub(in crate::app) fn host_not_paired(&mut self, host: &HostId, reason: String) {
        if !self.was_discarded(host)
            && let Some(dialog) = &mut self.dialog
            && let Some(index) = dialog.running(host)
        {
            if dialog.open {
                if let Some(row) = dialog.hosts.get_mut(index) {
                    row.code = TypedCode::default();
                    row.pairing = Pairing::Failed(reason);
                }
            } else {
                dialog.hosts.remove(index);
                self.config_error = Some(format!("{host} was not paired: {reason}"));
            }
        }
        self.forget_closed_dialog();
    }

    /// Whether the row of `host` was discarded while it was being paired, which is told once.
    fn was_discarded(&mut self, host: &HostId) -> bool {
        let Some(dialog) = &mut self.dialog else {
            return false;
        };
        let at = dialog.discarded.iter().position(|gone| gone == host);
        at.is_some_and(|at| {
            dialog.discarded.remove(at);
            true
        })
    }
}

impl super::SettingsDialog {
    /// The host rows.
    #[must_use]
    pub fn host_drafts(&self) -> &[HostDraft] {
        &self.hosts
    }

    /// The position of the row whose pairing with `host` is under way.
    fn running(&self, host: &HostId) -> Option<usize> {
        let mut rows = self.hosts.iter();
        rows.position(|row| row.running() && row.name == host.as_str())
    }

    /// Notes `error` as why the row at `index` cannot be used, or that nothing is wrong with it.
    fn mark(&mut self, index: usize, error: Option<String>) {
        if let Some(row) = self.hosts.get_mut(index) {
            row.error = error;
        }
    }

    /// Whether a host other than the row at `index` is called `name`: one of the file, one that is
    /// or was being paired, or one whose row was discarded during its pairing.
    fn names(&self, name: &str, index: usize) -> bool {
        let filed = self.values().is_some_and(|values| {
            let mut hosts = values.hosts.iter();
            hosts.any(|(id, _)| id.as_str() == name)
        });
        let mut others = self.hosts.iter().enumerate();
        filed
            || self.discarded.iter().any(|gone| gone.as_str() == name)
            || others.any(|(at, row)| {
                at != index
                    && row.name == name
                    && matches!(row.pairing, Pairing::Running | Pairing::Done)
            })
    }
}
