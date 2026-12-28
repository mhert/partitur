//! A path together with the machine it is on, so that a path of one machine is never used on
//! another.
//!
//! The folders and files of a project are on the [`Machine`] that runs its agents, git and file
//! reads, and the same path may hold something else on another machine. A [`MachinePath`] keeps
//! both. It is joined, compared and shortened as a path is, and the result stays on the same
//! machine; paths of two machines are never equal and never lie in one another.
//!
//! The plain path inside is handed out by [`MachinePath::on`] only, to a caller that names the
//! machine it works on: the adapters that read files and run git and agents there, and what opens
//! files of that machine. The core's own rules read it with [`MachinePath::as_path`], since the
//! core can do no input or output with it. [`MachinePath::display`] gives the text to show, which
//! is not for opening anything.
//!
//! Only Linux is a host, so the text of a host's path is written with `/`, also on Windows, whose
//! own rules would join its parts with `\\`, which no host reads as a separator.
//!
//! Files that are always this computer's, such as the data folder, attachments and the
//! configuration, stay plain paths. So does a path an agent or the user wrote, until it is joined
//! onto the folder it is meant in.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Display, MAIN_SEPARATOR, Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ids::HostId;
use crate::project::placed;

/// A machine that runs agents, git and file reads.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Machine {
    /// The computer Partitur's window runs on.
    Local,
    /// Another machine, by its name.
    Host(HostId),
}

impl fmt::Display for Machine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Local => f.write_str("this computer"),
            Self::Host(host) => host.fmt(f),
        }
    }
}

/// A path was asked for on a machine it is not on.
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[error("{} is on {}, not on {asked}", path.display(), path.machine())]
pub struct WrongMachine {
    /// The path, with the machine it is on.
    #[serde(with = "stored")]
    pub path: MachinePath,
    /// The machine it was asked for on.
    pub asked: Machine,
}

impl WrongMachine {
    /// The error with its path on `machine`, wherever it was; the machine it was asked for
    /// on stays.
    #[must_use]
    pub(crate) fn placed_on(self, machine: &Machine) -> Self {
        let Self { path, asked } = self;
        Self {
            path: placed(&path, machine),
            asked,
        }
    }
}

/// A path on one [`Machine`].
///
/// ```
/// use partitur_core::{HostId, Machine, MachinePath};
///
/// let host = Machine::Host(HostId::try_from("host")?);
/// let folder = MachinePath::new(host.clone(), "/work/shop");
/// let file = folder.join("src/main.rs");
///
/// assert_eq!(file.display().to_string(), "/work/shop/src/main.rs");
/// assert!(file.starts_with(&folder));
/// assert!(file.on(&host).is_ok());
///
/// let refused = file.on(&Machine::Local).unwrap_err();
/// assert_eq!(
///     refused.to_string(),
///     "/work/shop/src/main.rs is on host, not on this computer"
/// );
/// # Ok::<(), partitur_core::InvalidHostId>(())
/// ```
///
/// Nothing reads, runs or opens it without naming the machine:
///
/// ```no_run
/// # use partitur_core::{Machine, MachinePath};
/// # let path = MachinePath::local("/work/shop");
/// let text = std::fs::read(path.on(&Machine::Local)?);
/// # Ok::<(), partitur_core::WrongMachine>(())
/// ```
///
/// ```compile_fail
/// # use partitur_core::{Machine, MachinePath};
/// # let path = MachinePath::local("/work/shop");
/// let text = std::fs::read(&path);
/// # Ok::<(), partitur_core::WrongMachine>(())
/// ```
///
/// ```no_run
/// # use partitur_core::{Machine, MachinePath};
/// # let path = MachinePath::local("/work/shop");
/// std::process::Command::new("ls").arg(path.on(&Machine::Local)?);
/// # Ok::<(), partitur_core::WrongMachine>(())
/// ```
///
/// ```compile_fail
/// # use partitur_core::{Machine, MachinePath};
/// # let path = MachinePath::local("/work/shop");
/// std::process::Command::new("ls").arg(&path);
/// # Ok::<(), partitur_core::WrongMachine>(())
/// ```
///
/// ```no_run
/// # use partitur_core::{Machine, MachinePath};
/// # let path = MachinePath::local("/work/shop");
/// let plain: &std::path::Path = path.on(&Machine::Local)?;
/// # Ok::<(), partitur_core::WrongMachine>(())
/// ```
///
/// ```compile_fail
/// # use partitur_core::{Machine, MachinePath};
/// # let path = MachinePath::local("/work/shop");
/// let plain: &std::path::Path = &path;
/// # Ok::<(), partitur_core::WrongMachine>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MachinePath {
    machine: Machine,
    path: PathBuf,
}

impl MachinePath {
    /// `path` on `machine`.
    pub fn new(machine: Machine, path: impl Into<PathBuf>) -> Self {
        let path = written_there(path.into(), &machine, MAIN_SEPARATOR);
        Self { machine, path }
    }

    /// `path` on this computer.
    pub fn local(path: impl Into<PathBuf>) -> Self {
        Self {
            machine: Machine::Local,
            path: path.into(),
        }
    }

    /// The machine the path is on.
    pub fn machine(&self) -> &Machine {
        &self.machine
    }

    /// The plain path, for use on `machine`.
    ///
    /// # Errors
    ///
    /// Returns [`WrongMachine`] when the path is on another machine.
    pub fn on(&self, machine: &Machine) -> Result<&Path, WrongMachine> {
        if self.machine == *machine {
            Ok(&self.path)
        } else {
            Err(WrongMachine {
                path: self.clone(),
                asked: machine.clone(),
            })
        }
    }

    /// `path` below this one, on the same machine; an absolute `path` replaces this one, as
    /// [`Path::join`] does.
    #[must_use]
    pub fn join(&self, path: impl AsRef<Path>) -> Self {
        self.beside(self.path.join(path))
    }

    /// The folder the path is in, `None` for a root.
    #[must_use]
    pub fn parent(&self) -> Option<Self> {
        self.path.parent().map(|parent| self.beside(parent))
    }

    /// The last part of the path, `None` when it ends in a root or `..`.
    pub fn file_name(&self) -> Option<&OsStr> {
        self.path.file_name()
    }

    /// Whether the path is `base` or lies in it, on the same machine.
    pub fn starts_with(&self, base: &Self) -> bool {
        self.machine == base.machine && self.path.starts_with(&base.path)
    }

    /// What follows this folder in `path`, a path on the same machine as a program there wrote
    /// it, such as an agent; `None` when it does not lie in this folder.
    pub fn below<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        path.strip_prefix(&self.path).ok()
    }

    /// What follows `base` in the path, `None` when the path does not lie in `base` or is on
    /// another machine.
    #[must_use]
    pub fn strip_prefix(&self, base: &Self) -> Option<Self> {
        if self.machine != base.machine {
            return None;
        }
        let rest = self.path.strip_prefix(&base.path).ok()?;
        Some(self.beside(rest))
    }

    /// The path as text to show, as [`Path::display`] gives it.
    pub fn display(&self) -> Display<'_> {
        self.path.display()
    }

    /// The plain path, for the core's own rules about paths, which touch no file. A path they
    /// make from it is put back on this machine with [`beside`](Self::beside).
    pub(crate) fn as_path(&self) -> &Path {
        &self.path
    }

    /// Another `path` on this one's machine.
    pub(crate) fn beside(&self, path: impl Into<PathBuf>) -> Self {
        Self {
            path: written_there(path.into(), &self.machine, MAIN_SEPARATOR),
            machine: self.machine.clone(),
        }
    }
}

/// The folder of `machine` that `text` names, as the user typed it: `~` and what starts with `~/`
/// lie in `home`, the home folder there. `None` when it is not absolute then, as when `home` is not
/// known. A `..` takes back the name before it, as `cd` in a shell does.
///
/// ```
/// use partitur_core::{HostId, Machine, MachinePath, typed_folder};
///
/// let host = Machine::Host(HostId::try_from("host")?);
/// let home = MachinePath::new(host.clone(), "/home/host");
///
/// let folder = typed_folder("~/work/shop/", &host, Some(&home));
/// assert_eq!(folder, Some(MachinePath::new(host.clone(), "/home/host/work/shop")));
/// assert_eq!(typed_folder("work/shop", &host, Some(&home)), None);
/// # Ok::<(), partitur_core::InvalidHostId>(())
/// ```
#[must_use]
pub fn typed_folder(
    text: &str,
    machine: &Machine,
    home: Option<&MachinePath>,
) -> Option<MachinePath> {
    let typed = match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            home?.path.join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(text),
    };
    // Only Linux is a host, and there an absolute path starts with a slash, whatever this computer
    // makes of it.
    let absolute = match machine {
        Machine::Local => typed.is_absolute(),
        Machine::Host(_) => typed.has_root(),
    };
    let mut path = PathBuf::new();
    for part in typed.components() {
        if part == Component::ParentDir {
            path.pop();
        } else {
            path.push(part);
        }
    }
    absolute.then(|| MachinePath {
        path: written_there(path, machine, MAIN_SEPARATOR),
        machine: machine.clone(),
    })
}

/// `path` as `machine` writes it, where this computer puts `separator` between the parts of a
/// path: a host's path gets a `/` for each. A path that is not UTF-8 stays as it is, as does one
/// of this computer.
fn written_there(path: PathBuf, machine: &Machine, separator: char) -> PathBuf {
    match (machine, path.to_str()) {
        (Machine::Host(_), Some(text)) => PathBuf::from(text.replace(separator, "/")),
        _ => path,
    }
}

/// How a [`MachinePath`] is kept and sent, for `#[serde(with = "stored")]`: as its plain text,
/// which is read back as a path on this computer. So a path written on another machine is read
/// as the reading machine's own, and whoever reads it has to place it on the machine it came
/// from. Like `PathBuf`'s own form, it is an error for a path that is not UTF-8, which is never
/// written changed.
///
/// Other crates name it `partitur_core::stored_path`.
pub mod stored {
    use std::path::PathBuf;

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use super::{Machine, MachinePath};

    /// Writes `path` as its plain text.
    ///
    /// # Errors
    ///
    /// Returns the serializer's error, as for a path that is not UTF-8.
    pub fn serialize<S: Serializer>(path: &MachinePath, serializer: S) -> Result<S::Ok, S::Error> {
        path.path.serialize(serializer)
    }

    /// Reads plain text as a path on this computer.
    ///
    /// # Errors
    ///
    /// Returns the deserializer's error when there is no text to read.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<MachinePath, D::Error> {
        PathBuf::deserialize(deserializer).map(read)
    }

    /// The path a stored `path` stands for.
    fn read(path: PathBuf) -> MachinePath {
        MachinePath {
            machine: Machine::Local,
            path,
        }
    }

    /// The same for a path that may be missing.
    pub(crate) mod option {
        use std::path::PathBuf;

        use serde::{Deserialize, Deserializer, Serialize, Serializer};

        use super::super::MachinePath;

        /// Writes the plain text of `path`, or null without one.
        #[expect(
            clippy::ref_option,
            reason = "serde calls it with a reference to the field"
        )]
        pub(crate) fn serialize<S: Serializer>(
            path: &Option<MachinePath>,
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            path.as_ref().map(|path| &path.path).serialize(serializer)
        }

        /// Reads plain text as a path on this computer, and null as none.
        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Option<MachinePath>, D::Error> {
            Ok(Option::<PathBuf>::deserialize(deserializer)?.map(super::read))
        }
    }

    /// The same for a list of paths.
    pub(crate) mod list {
        use std::path::PathBuf;

        use serde::{Deserialize, Deserializer, Serializer};

        use super::super::MachinePath;

        /// Writes the plain text of each of `paths`.
        pub(crate) fn serialize<S: Serializer>(
            paths: &[MachinePath],
            serializer: S,
        ) -> Result<S::Ok, S::Error> {
            serializer.collect_seq(paths.iter().map(|path| &path.path))
        }

        /// Reads each plain text as a path on this computer.
        pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
            deserializer: D,
        ) -> Result<Vec<MachinePath>, D::Error> {
            let paths = Vec::<PathBuf>::deserialize(deserializer)?;
            Ok(paths.into_iter().map(super::read).collect())
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::HashSet;
    use std::fmt;
    use std::path::{Path, PathBuf};

    use serde::{Deserialize, Serialize};

    use super::*;

    use crate::testing::{at, at_host};

    fn the_host() -> Machine {
        Machine::Host(crate::testing::host("host"))
    }

    #[test]
    fn a_path_is_read_on_its_own_machine() {
        assert_eq!(at("/w/a").on(&Machine::Local), Ok(Path::new("/w/a")));
        assert_eq!(
            at_host("host", "/w/a").on(&the_host()),
            Ok(Path::new("/w/a"))
        );
    }

    #[test]
    fn a_path_is_refused_on_another_machine() {
        let error = at_host("host", "/w/a").on(&Machine::Local).unwrap_err();
        assert_eq!(error.to_string(), "/w/a is on host, not on this computer");
        let error = at("/w/a").on(&the_host()).unwrap_err();
        assert_eq!(error.to_string(), "/w/a is on this computer, not on host");
        assert!(
            at_host("host", "/w/a")
                .on(&Machine::Host(crate::testing::host("mac")))
                .is_err()
        );
    }

    #[test]
    fn a_typed_folder_starts_at_the_root_or_at_home() {
        let home = at_host("host", "/home/host");
        let typed = |text| typed_folder(text, &the_host(), Some(&home));

        assert_eq!(typed("~"), Some(home.clone()));
        assert_eq!(typed("~/"), Some(home.clone()));
        assert_eq!(typed("~/a"), Some(at_host("host", "/home/host/a")));
        assert_eq!(typed("~//a/"), Some(at_host("host", "/home/host/a")));
        assert_eq!(typed("/a"), Some(at_host("host", "/a")));
        assert_eq!(typed("/"), Some(at_host("host", "/")));
        for relative in ["a", "", "~a", "./a", "../a"] {
            assert_eq!(typed(relative), None, "{relative}");
        }

        assert_eq!(typed_folder("~", &the_host(), None), None);
        assert_eq!(typed_folder("~/a", &the_host(), None), None);
        assert_eq!(
            typed_folder("/a", &the_host(), None),
            Some(at_host("host", "/a")),
            "no home is needed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_typed_folder_may_be_on_this_computer() {
        let home = at("/home/me");
        let typed = |text| typed_folder(text, &Machine::Local, Some(&home));

        assert_eq!(typed("~/a"), Some(at("/home/me/a")));
        assert_eq!(typed("/a"), Some(at("/a")));
        assert_eq!(typed("a"), None);
    }

    #[test]
    fn two_dots_in_a_typed_folder_take_back_a_name() {
        let home = at_host("host", "/home/host");
        let typed = |text| typed_folder(text, &the_host(), Some(&home));
        let shown = |path: Option<MachinePath>| path.unwrap().display().to_string();

        assert_eq!(typed("~/.."), Some(at_host("host", "/home")));
        assert_eq!(typed("/a/b/../c"), Some(at_host("host", "/a/c")));
        assert_eq!(typed("/.."), Some(at_host("host", "/")));
        assert_eq!(shown(typed("/a/./b/")), "/a/b");
    }

    #[test]
    fn a_hosts_path_is_written_with_slashes_on_every_computer() {
        let shown = |path: MachinePath| path.display().to_string();
        assert_eq!(shown(at_host("host", "/w").join("a").join("b")), "/w/a/b");

        let windows = |machine: &Machine| written_there(r"/w\a\b".into(), machine, '\\');
        assert_eq!(windows(&the_host()).to_str(), Some("/w/a/b"));
        assert_eq!(windows(&Machine::Local).to_str(), Some(r"/w\a\b"));
        // Where `/` separates, a backslash is a letter of a name.
        let linux = written_there(r"/w/a\b".into(), &the_host(), '/');
        assert_eq!(linux.to_str(), Some(r"/w/a\b"));
    }

    #[test]
    fn a_path_names_its_machine() {
        assert_eq!(at("/w").machine(), &Machine::Local);
        assert_eq!(at_host("host", "/w").machine(), &the_host());
    }

    #[test]
    fn the_same_folder_on_two_machines_is_two_paths() {
        assert_ne!(at("/w"), at_host("host", "/w"));
        let both = HashSet::from([at("/w"), at_host("host", "/w"), at("/w")]);
        assert_eq!(both.len(), 2);
    }

    #[test]
    fn joining_keeps_the_machine() {
        assert_eq!(at_host("host", "/w").join("a"), at_host("host", "/w/a"));
        assert_eq!(at_host("host", "/w").join("/b"), at_host("host", "/b"));
    }

    #[test]
    fn what_is_below_a_folder_is_read_from_a_path_written_on_its_machine() {
        let folder = at_host("host", "/w");

        assert_eq!(folder.below(Path::new("/w/a/b")), Some(Path::new("a/b")));
        assert_eq!(folder.below(Path::new("/w")), Some(Path::new("")));
        assert_eq!(folder.below(Path::new("/other")), None);
        assert_eq!(folder.below(Path::new("a")), None);
    }

    #[test]
    fn another_path_beside_one_is_on_its_machine() {
        assert_eq!(at_host("host", "/w").beside("/x"), at_host("host", "/x"));
        assert_eq!(at("/w").beside("x"), at("x"));
    }

    #[test]
    fn the_parent_keeps_the_machine() {
        assert_eq!(
            at_host("host", "/w/a").parent(),
            Some(at_host("host", "/w"))
        );
        assert_eq!(at("/").parent(), None);
    }

    #[test]
    fn a_path_has_the_name_of_its_last_part() {
        assert_eq!(at("/w/a.rs").file_name(), Some("a.rs".as_ref()));
        assert_eq!(at("/").file_name(), None);
    }

    #[test]
    fn a_prefix_counts_only_on_the_same_machine() {
        assert!(at("/w/a").starts_with(&at("/w")));
        assert!(!at("/w/a").starts_with(&at("/x")));
        assert!(!at("/w/a").starts_with(&at_host("host", "/w")));
        let rest = at("/w/a").strip_prefix(&at("/w")).unwrap();
        assert_eq!(rest.display().to_string(), "a");
        assert_eq!(
            at_host("host", "/w/a").strip_prefix(&at_host("host", "/w")),
            Some(at_host("host", "a"))
        );
        assert_eq!(at("/w/a").strip_prefix(&at_host("host", "/w")), None);
        assert_eq!(at("/w/a").strip_prefix(&at("/x")), None);
    }

    #[test]
    fn the_core_reads_a_path_whatever_its_machine() {
        assert_eq!(at_host("host", "/w/a").as_path(), Path::new("/w/a"));
    }

    /// What a stored value with paths looks like.
    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Kept {
        #[serde(with = "stored")]
        path: MachinePath,
        #[serde(with = "stored::option")]
        other: Option<MachinePath>,
        #[serde(with = "stored::list")]
        list: Vec<MachinePath>,
    }

    #[test]
    fn a_stored_path_is_its_plain_text() {
        for (kept, json) in [
            (
                Kept {
                    path: at("/w"),
                    other: None,
                    list: Vec::new(),
                },
                r#"{"path":"/w","other":null,"list":[]}"#,
            ),
            (
                Kept {
                    path: at("/w"),
                    other: Some(at("/x")),
                    list: vec![at("/y"), at("/z")],
                },
                r#"{"path":"/w","other":"/x","list":["/y","/z"]}"#,
            ),
        ] {
            assert_eq!(serde_json::to_string(&kept).unwrap(), json);
            assert_eq!(serde_json::from_str::<Kept>(json).unwrap(), kept);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_is_not_text_is_not_stored_changed() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let odd = at(OsStr::from_bytes(b"/w/a\xff"));
        let path = Kept {
            path: odd.clone(),
            other: None,
            list: Vec::new(),
        };
        assert!(serde_json::to_string(&path).is_err());
        let other = Kept {
            path: at("/w"),
            other: Some(odd.clone()),
            list: Vec::new(),
        };
        assert!(serde_json::to_string(&other).is_err());
        let list = Kept {
            path: at("/w"),
            other: None,
            list: vec![at("/w"), odd],
        };
        assert!(serde_json::to_string(&list).is_err());
    }

    /// Compiles only while [`MachinePath`] implements none of these traits: with one of them,
    /// the `_` is ambiguous.
    #[test]
    fn nothing_reads_a_path_past_its_machine() {
        trait Leaks<Marker> {
            fn check() {}
        }
        impl<T: ?Sized> Leaks<()> for T {}
        struct Paths;
        struct Text;
        struct Derefs;
        struct Plain;
        struct Made;
        struct Written;
        struct Read;
        impl<T: ?Sized + AsRef<Path>> Leaks<Paths> for T {}
        impl<T: ?Sized + fmt::Display> Leaks<Text> for T {}
        impl<T: ?Sized + std::ops::Deref> Leaks<Derefs> for T {}
        impl<T: Into<PathBuf>> Leaks<Plain> for T {}
        impl<T: From<PathBuf>> Leaks<Made> for T {}
        impl<T: ?Sized + Serialize> Leaks<Written> for T {}
        impl<T: serde::de::DeserializeOwned> Leaks<Read> for T {}

        <MachinePath as Leaks<_>>::check();
    }
}
