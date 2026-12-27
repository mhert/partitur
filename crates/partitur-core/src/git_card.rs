//! The Git card of the Env tab: where a repository session works and whether it drifted.
//!
//! A [`GitCardView`] holds the workspace the session was made with, the branch drift is
//! measured against, what the latest background reading of git found, and the files the
//! session's tool calls touched outside its folder. The branch drift compares the live head
//! with the expected branch; the folder drift comes from the transcript alone and needs no git.
//!
//! A touched file counts as outside when its path starts at a root (on Windows with or
//! without a drive letter) and lies in none of the
//! spellings of the session's folder, in none of the ignored folders (such as the temporary
//! folder), in no hidden folder directly in the home folder (where agents keep their own
//! configuration and memory), and is no file the user attached to a prompt. Where the file
//! system ignores letter case, as on Windows, folders are compared ignoring it too.

use std::path::{Component, Components, PathBuf};

use crate::backend::SentAttachment;
use crate::git::Head;
use crate::machine_path::MachinePath;
use crate::session::{Session, Workspace};
use crate::transcript::{Entry, Transcript};

/// How many characters of a detached commit are shown.
const SHORT_SHA: usize = 7;

/// Whether paths name the same file whatever their letter case, as on Windows.
const IGNORE_CASE: bool = cfg!(windows);

/// What the Env tab's Git card shows of a session that runs in a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCardView {
    /// The repository's name.
    pub repository: String,
    /// The workspace the session was made with.
    pub workspace: Workspace,
    /// The branch drift is measured against, `None` while there is none to compare with.
    pub expected: Option<String>,
    /// Whether `expected` is the first branch a reading saw, rather than the one the session
    /// was made on.
    pub expected_seen: bool,
    /// What the latest reading of git found.
    pub live: LiveGit,
    /// The files the session touched outside its folder, each once, in first-touched order.
    pub outside: Vec<MachinePath>,
}

/// The state of the background reading of a session's repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveGit {
    /// No reading was asked for.
    NotChecked,
    /// A reading is in flight.
    Checking,
    /// What the reading found: the session folder's head and its uncommitted entries.
    Read {
        /// What the session's folder has checked out.
        head: Head,
        /// How many entries are uncommitted or untracked.
        uncommitted: usize,
    },
    /// The reading failed, with the reason.
    Failed(String),
}

impl GitCardView {
    /// The head the session is on now, as a label, when it differs from the expected branch:
    /// a branch by its name, a detached commit as `(detached at <short sha>)`. `None` while
    /// nothing was read or there is no expected branch.
    pub fn branch_drift(&self) -> Option<String> {
        let LiveGit::Read { head, .. } = &self.live else {
            return None;
        };
        let expected = self.expected.as_deref()?;
        match head {
            Head::Branch(name) if name == expected => None,
            head => Some(head_label(head)),
        }
    }
}

/// `head` as the card writes it: a branch by its name, a detached commit as
/// `(detached at <short sha>)`.
pub fn head_label(head: &Head) -> String {
    match head {
        Head::Branch(name) => name.clone(),
        Head::Detached(sha) => {
            let short: String = sha.chars().take(SHORT_SHA).collect();
            format!("(detached at {short})")
        }
    }
}

/// Where a session works, for telling which files it touched lie outside its folder.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Boundary {
    /// The session's folder, in every spelling it is known by, such as as it was given and in
    /// its canonical form.
    pub inside: Vec<MachinePath>,
    /// Folders whose files never count as outside, such as the temporary folder and the
    /// session's attachment folder.
    pub ignored: Vec<MachinePath>,
    /// The home folder, whose hidden folders never count as outside.
    pub home: Option<MachinePath>,
}

impl Boundary {
    /// Where `session` works: inside its folder as it is recorded and as a reading of git
    /// resolved it, ignoring the `temp_dirs` of its machine (both forms) and the session's
    /// `attachment_dir` when the store named one, and with the `home` folder of its machine.
    /// Nothing is resolved here, so the view never waits on the file system.
    pub(crate) fn of(
        session: &Session,
        home: Option<&MachinePath>,
        temp_dirs: &[MachinePath],
        attachment_dir: Option<PathBuf>,
    ) -> Self {
        #[expect(
            clippy::disallowed_methods,
            reason = "Partitur keeps the attachments of every session on this computer"
        )]
        let attachments = attachment_dir.map(MachinePath::local);
        let mut ignored = temp_dirs.to_vec();
        ignored.extend(attachments);
        let inside = std::iter::once(session.cwd.clone())
            .chain(session.resolved_cwd.clone())
            .collect();
        Self {
            inside,
            ignored,
            home: home.cloned(),
        }
    }

    /// Whether touching `path` takes the session outside its folder.
    fn leaves(&self, path: &MachinePath) -> bool {
        let inside = |folder: &MachinePath| within(path, folder, IGNORE_CASE);
        path.as_path().has_root()
            && !self.inside.iter().any(inside)
            && !self.ignored.iter().any(inside)
            && !self
                .home
                .as_ref()
                .is_some_and(|home| in_hidden_folder(path, home))
    }
}

/// Whether `path` lies in `folder` or is it, on the same machine, comparing names ignoring
/// letter case when `ignore_case` is set.
fn within(path: &MachinePath, folder: &MachinePath, ignore_case: bool) -> bool {
    remainder(path, folder, ignore_case).is_some()
}

/// What follows `folder` in `path`, when `path` lies in it.
fn remainder<'a>(
    path: &'a MachinePath,
    folder: &MachinePath,
    ignore_case: bool,
) -> Option<Components<'a>> {
    if path.machine() != folder.machine() {
        return None;
    }
    let mut rest = path.as_path().components();
    for part in folder.as_path().components() {
        let next = rest.next()?;
        if !same(next, part, ignore_case) {
            return None;
        }
    }
    Some(rest)
}

/// Whether two parts of a path name the same thing.
fn same(one: Component<'_>, other: Component<'_>, ignore_case: bool) -> bool {
    if ignore_case {
        one.as_os_str().to_string_lossy().to_lowercase()
            == other.as_os_str().to_string_lossy().to_lowercase()
    } else {
        one == other
    }
}

/// Whether `path` lies in a folder directly in `home` whose name starts with a dot.
fn in_hidden_folder(path: &MachinePath, home: &MachinePath) -> bool {
    remainder(path, home, IGNORE_CASE)
        .and_then(|mut rest| rest.next())
        .is_some_and(|first| first.as_os_str().to_string_lossy().starts_with('.'))
}

/// The paths the transcript's tool calls touched outside `boundary`, each once, in the order
/// they were first touched, on the machine of the session's folder; none without a folder. A
/// file the user attached to a prompt, which is on this computer, does not count.
pub(crate) fn outside_paths(transcript: &Transcript, boundary: &Boundary) -> Vec<MachinePath> {
    let Some(folder) = boundary.inside.first() else {
        return Vec::new();
    };
    let attached: Vec<MachinePath> = transcript
        .entries()
        .iter()
        .flat_map(|entry| match entry {
            Entry::User { attachments, .. } => attachments.as_slice(),
            _ => &[],
        })
        .filter_map(|attachment| match attachment {
            #[expect(
                clippy::disallowed_methods,
                reason = "the user attaches files of this computer"
            )]
            SentAttachment::File { path, .. } => Some(MachinePath::local(path)),
            SentAttachment::Image { .. } => None,
        })
        .collect();
    let mut outside: Vec<MachinePath> = Vec::new();
    let touched = transcript.entries().iter().flat_map(|entry| match entry {
        Entry::ToolCall { locations, .. } => locations.as_slice(),
        _ => &[],
    });
    for path in touched.map(|path| folder.beside(path)) {
        if boundary.leaves(&path) && !attached.contains(&path) && !outside.contains(&path) {
            outside.push(path);
        }
    }
    outside
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use crate::app::test_support::{project_at, stored_session};
    use crate::backend::{SentAttachment, ToolKind, ToolStatus};
    use crate::git::Head;
    use crate::ids::ToolCallId;
    use crate::record::TranscriptRecord;
    use crate::session::Workspace;
    use crate::settings::GlobalSettings;
    use crate::testing::{at, at_host};
    use crate::transcript::Transcript;

    /// The global settings with the temporary folders `/tmp` and `/private/tmp` and the home
    /// folder `/home/me`.
    fn global() -> GlobalSettings {
        GlobalSettings {
            temp_dirs: vec![at("/tmp"), at("/private/tmp")],
            home: Some(at("/home/me")),
            ..GlobalSettings::default()
        }
    }

    #[test]
    fn a_session_works_in_both_spellings_of_its_folder_and_ignores_temp_and_attachments() {
        let project = project_at("/p", "p");
        let mut session = stored_session(&project, "api", 1);
        session.cwd = at("/p/api");
        session.resolved_cwd = Some(at("/var/p/api"));
        let global = global();

        let boundary = Boundary::of(
            &session,
            global.home.as_ref(),
            &global.temp_dirs,
            Some(PathBuf::from("/store/att")),
        );

        assert_eq!(
            boundary,
            Boundary {
                inside: vec![at("/p/api"), at("/var/p/api")],
                ignored: vec![at("/tmp"), at("/private/tmp"), at("/store/att"),],
                home: Some(at("/home/me")),
            }
        );
    }

    #[test]
    fn a_session_without_a_resolved_folder_or_an_attachment_folder_has_neither() {
        let project = project_at("/p", "p");
        let mut session = stored_session(&project, "api", 1);
        session.cwd = at("/p/api");
        let global = GlobalSettings::default();

        let boundary = Boundary::of(&session, global.home.as_ref(), &global.temp_dirs, None);

        assert_eq!(
            boundary,
            Boundary {
                inside: vec![at("/p/api")],
                ignored: Vec::new(),
                home: global.home.clone(),
            }
        );
    }

    fn touching(paths: &[&str]) -> Transcript {
        let mut transcript = Transcript::default();
        for (n, path) in paths.iter().enumerate() {
            transcript.apply(&TranscriptRecord::ToolCall {
                id: ToolCallId::new(format!("call-{n}")),
                title: "edit".into(),
                kind: ToolKind::Edit,
                status: ToolStatus::Completed,
                content: Vec::new(),
                locations: vec![PathBuf::from(path)],
                raw_input: None,
                call_result: None,
                widget: None,
            });
        }
        transcript
    }

    /// The boundary of a session in `/p/api`, with no other spelling, nothing ignored and no
    /// home folder.
    fn in_api() -> Boundary {
        Boundary {
            inside: vec![at("/p/api")],
            ignored: Vec::new(),
            home: None,
        }
    }

    #[test]
    fn a_path_in_another_spelling_of_the_folder_is_inside() {
        let transcript = touching(&["/var/home/me/api/a.rs"]);
        let mut boundary = in_api();
        boundary.inside.push(at("/var/home/me/api"));
        assert!(outside_paths(&transcript, &boundary).is_empty());
    }

    #[test]
    fn a_folder_matches_in_another_letter_case_only_where_case_is_ignored() {
        let path = &at("/P/Api/a.rs");
        let folder = &at("/p/api");
        assert!(within(path, folder, true));
        assert!(!within(path, folder, false));
        assert!(within(&at("/p/api/a.rs"), folder, false));
        assert!(!within(&at("/p/api-old/a.rs"), folder, true));
        assert!(!within(&at("/p"), folder, true));
    }

    #[test]
    fn ignored_folders_and_hidden_folders_of_home_do_not_count() {
        let transcript = touching(&[
            "/tmp/scratch.txt",
            "/home/me/.claude/projects/p/memory/MEMORY.md",
            "/home/me/notes/todo.md",
        ]);
        let boundary = Boundary {
            ignored: vec![at("/tmp")],
            home: Some(at("/home/me")),
            ..in_api()
        };
        assert_eq!(
            outside_paths(&transcript, &boundary),
            [at("/home/me/notes/todo.md")]
        );
    }

    #[test]
    fn a_touched_file_is_on_the_sessions_machine() {
        let boundary = Boundary {
            inside: vec![at_host("host", "/w")],
            ..Boundary::default()
        };

        assert_eq!(
            outside_paths(&touching(&["/etc/x", "/w/a.rs"]), &boundary),
            [at_host("host", "/etc/x")]
        );
    }

    #[test]
    fn nothing_lies_outside_an_unknown_folder() {
        assert_eq!(
            outside_paths(&touching(&["/etc/x"]), &Boundary::default()),
            []
        );
    }

    #[test]
    fn the_temporary_folder_of_another_machine_does_not_count() {
        let touched = touching(&["/tmp/x", "/home/me/.claude/y"]);
        let on_the_host = Boundary {
            inside: vec![at_host("host", "/w")],
            ignored: vec![at("/tmp")],
            home: Some(at("/home/me")),
        };
        let its_own = Boundary {
            ignored: vec![at_host("host", "/tmp")],
            home: Some(at_host("host", "/home/me")),
            ..on_the_host.clone()
        };

        assert_eq!(
            outside_paths(&touched, &on_the_host),
            [
                at_host("host", "/tmp/x"),
                at_host("host", "/home/me/.claude/y")
            ]
        );
        assert!(outside_paths(&touched, &its_own).is_empty());
    }

    #[test]
    fn a_file_attached_from_this_computer_does_not_excuse_one_of_the_sessions_machine() {
        let mut transcript = touching(&["/home/me/spec.pdf"]);
        transcript.apply(&TranscriptRecord::UserText("read it".into()));
        transcript.apply(&TranscriptRecord::UserAttachments(vec![
            SentAttachment::File {
                name: "spec.pdf".into(),
                path: PathBuf::from("/home/me/spec.pdf"),
            },
        ]));
        let boundary = Boundary {
            inside: vec![at_host("host", "/w")],
            ..Boundary::default()
        };

        assert_eq!(
            outside_paths(&transcript, &boundary),
            [at_host("host", "/home/me/spec.pdf")]
        );
    }

    #[test]
    fn a_file_the_user_attached_does_not_count() {
        let mut transcript = touching(&["/home/me/spec.pdf", "/home/me/other.pdf"]);
        transcript.apply(&TranscriptRecord::UserText("read it".into()));
        transcript.apply(&TranscriptRecord::UserAttachments(vec![
            SentAttachment::File {
                name: "spec.pdf".into(),
                path: PathBuf::from("/home/me/spec.pdf"),
            },
        ]));
        assert_eq!(
            outside_paths(&transcript, &in_api()),
            [at("/home/me/other.pdf")]
        );
    }

    fn card(expected: Option<&str>, live: LiveGit) -> GitCardView {
        GitCardView {
            repository: "api".into(),
            workspace: Workspace::CheckedOut,
            expected: expected.map(Into::into),
            expected_seen: false,
            live,
            outside: Vec::new(),
        }
    }

    fn read(head: Head) -> LiveGit {
        LiveGit::Read {
            head,
            uncommitted: 0,
        }
    }

    #[test]
    fn outside_paths_keeps_absolute_paths_outside_the_folder_once() {
        let transcript = touching(&[
            "/p/api/a.rs",
            "a.rs",
            "/p/web/b.rs",
            "/p/web/b.rs",
            "/p/api/sub/c.rs",
        ]);
        assert_eq!(outside_paths(&transcript, &in_api()), [at("/p/web/b.rs")]);
    }

    #[test]
    fn a_sibling_folder_with_a_shared_prefix_is_outside() {
        let transcript = touching(&["/p/api-old/x.rs"]);
        assert_eq!(
            outside_paths(&transcript, &in_api()),
            [at("/p/api-old/x.rs")]
        );
    }

    #[test]
    fn branch_drift_names_the_current_head_when_it_differs() {
        let main = card(Some("feat/x"), read(Head::Branch("main".into())));
        assert_eq!(main.branch_drift().as_deref(), Some("main"));
        let same = card(Some("feat/x"), read(Head::Branch("feat/x".into())));
        assert_eq!(same.branch_drift(), None);
        let detached = card(Some("feat/x"), read(Head::Detached("abc1234def".into())));
        assert_eq!(
            detached.branch_drift().as_deref(),
            Some("(detached at abc1234)")
        );
        assert_eq!(
            card(Some("feat/x"), LiveGit::NotChecked).branch_drift(),
            None
        );
        assert_eq!(
            card(None, read(Head::Branch("main".into()))).branch_drift(),
            None
        );
    }
}
