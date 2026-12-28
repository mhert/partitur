//! Folder paths as the interface writes them: with the user's home directory on the path's
//! machine, which the app knows ([`App::home_on`](partitur_core::App::home_on)), shortened to
//! `~`, the way a shell prompt shows them. The `~` is followed by the separator of the path's
//! machine, so a Windows path reads `~\AppData\Local` rather than mixing `/` and `\`. A host is a
//! Linux machine, whose paths have a `/`.

use std::path::{Display, MAIN_SEPARATOR, Path};

use partitur_core::{Machine, MachinePath};

/// `path` as text, with the leading `home` directory replaced by `~`; a path outside
/// `home` or on another machine than it, or any path while the home directory is unknown, is
/// written in full.
pub fn abbreviated(path: &MachinePath, home: Option<&MachinePath>) -> String {
    let rest = home.and_then(|home| path.strip_prefix(home));
    let separator = match path.machine() {
        Machine::Local => MAIN_SEPARATOR,
        Machine::Host(_) => '/',
    };
    shortened(
        rest.as_ref().map(MachinePath::display),
        separator,
        &path.display(),
    )
}

/// `path` as [`abbreviated`] writes it, for a file that is always this computer's, such as
/// Partitur's configuration.
pub(crate) fn abbreviated_file(path: &Path, home: Option<&Path>) -> String {
    let rest = home.and_then(|home| path.strip_prefix(home).ok());
    shortened(rest.map(Path::display), MAIN_SEPARATOR, &path.display())
}

/// `~`, the `separator` and the `rest` that follows the home directory, or the `whole` path without one.
fn shortened(rest: Option<Display<'_>>, separator: char, whole: &Display<'_>) -> String {
    match rest.map(|rest| rest.to_string()) {
        Some(rest) if rest.is_empty() => "~".to_owned(),
        Some(rest) => format!("~{separator}{rest}"),
        None => whole.to_string(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use partitur_core::testing::{at, at_host, open_project};
    use partitur_core::{
        BranchKind, Folder, ProposalId, ProposedChild, RepositoryId, Scope, TranscriptRecord,
    };

    use super::*;
    use crate::app::{Message, State, Tab, update, view};
    use crate::projects_view::ProjectsMessage;
    use crate::session_view::{ProposalMessage, SessionMessage};
    use crate::test_support::{feed, on_host, session_on_host, settle_ports, simulator};

    fn shows(state: &State, text: &str) -> bool {
        simulator(view(state)).find(text.to_owned()).is_ok()
    }

    #[test]
    fn the_tree_shortens_a_path_by_the_home_of_its_machine() {
        let mut on = on_host();
        on.state
            .app
            .connect_host(&partitur_core::testing::host("host"));
        on.connect();
        let roots = [
            at("/home/me/shop"),
            at_host("host", "/home/host/api"),
            at_host("host", "/home/me/web"),
        ];
        for root in roots {
            on.files.add_folder(root.clone());
            open_project(&mut on.state.app, &on.files, root).unwrap();
        }
        on.state.tab = Tab::Projects;

        assert!(shows(&on.state, &format!("~{MAIN_SEPARATOR}shop")));
        assert!(shows(&on.state, "~/api"));
        assert!(shows(&on.state, "/home/me/web"));
    }

    #[test]
    fn the_sheets_and_the_split_shorten_a_hosts_paths_by_its_home() {
        let (mut on, session) = session_on_host(Folder::Worktree);
        let worktree = |name: &str| format!("~/partitur/api-wt/feat/{name}");

        let delete = Message::Projects(ProjectsMessage::Delete(session.clone()));
        let _task = update(&mut on.state, delete);
        let _task = settle_ports(&mut on.state, &on.git, &on.files);
        let label = format!("Remove worktree {}", worktree("x"));
        assert!(shows(&on.state, &label));
        on.state.confirm = None;

        let id = ProposalId::new();
        let proposed = TranscriptRecord::ChildrenProposed {
            id: id.clone(),
            children: vec![ProposedChild {
                suggested: partitur_core::Suggested::default(),
                repository: RepositoryId::try_from("api").unwrap(),
                prompt: "Add the page".into(),
                title: "Web page".into(),
                title_source: partitur_core::TitleSource::Given,
                base: None,
            }],
        };
        feed(&mut on.state, &session, proposed);
        for message in [
            ProposalMessage::OpenRow(0),
            ProposalMessage::SetFolder(0, Folder::Worktree),
            ProposalMessage::SetKind(0, BranchKind::New),
            ProposalMessage::EditBranch(0, "feat/y".into()),
        ] {
            let message = SessionMessage::Proposal(id.clone(), message);
            let _task = update(&mut on.state, Message::Session(message));
            let _task = settle_ports(&mut on.state, &on.git, &on.files);
        }
        assert!(shows(&on.state, &worktree("y")));

        let project = on.state.app.tree().projects.first().unwrap().id.clone();
        let api = Scope::Repository(RepositoryId::try_from("api").unwrap());
        on.state.app.prepare_session(project, api).unwrap();
        let _task = settle_ports(&mut on.state, &on.git, &on.files);
        on.state.app.draft_folder(Folder::Worktree).unwrap();
        on.state.app.draft_kind(BranchKind::New).unwrap();
        on.state.app.draft_branch("feat/z".into()).unwrap();
        assert!(shows(&on.state, &worktree("z")));
    }

    #[test]
    fn a_path_under_the_home_directory_starts_with_a_tilde() {
        let home = &at("/home/me");
        let shop = home.join("Development").join("shop");

        assert_eq!(
            abbreviated(&shop, Some(home)),
            format!("~{MAIN_SEPARATOR}Development{MAIN_SEPARATOR}shop")
        );
        assert_eq!(abbreviated(home, Some(home)), "~");
    }

    #[test]
    fn a_path_elsewhere_is_written_in_full() {
        let home = &at("/home/me");

        assert_eq!(abbreviated(&at("/srv/shop"), Some(home)), "/srv/shop");
        assert_eq!(
            abbreviated(&at("/home/merle/shop"), Some(home)),
            "/home/merle/shop"
        );
        assert_eq!(abbreviated(&at("/home/me/shop"), None), "/home/me/shop");
    }

    #[test]
    fn a_file_of_this_computer_is_shortened_alike() {
        let home = Path::new("/home/me");
        let config = home.join("config.toml");

        assert_eq!(
            abbreviated_file(&config, Some(home)),
            format!("~{MAIN_SEPARATOR}config.toml")
        );
        assert_eq!(
            abbreviated_file(&config, None),
            config.display().to_string()
        );
        assert_eq!(
            abbreviated_file(Path::new("/etc/config.toml"), Some(home)),
            "/etc/config.toml"
        );
    }

    #[test]
    fn the_home_of_another_machine_is_not_shortened() {
        let home = &at("/home/me");

        assert_eq!(
            abbreviated(&at_host("host", "/home/me/a"), Some(home)),
            "/home/me/a"
        );
    }
}
