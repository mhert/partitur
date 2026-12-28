//! The ids of the requests the app sends to its ports, drawn from one place.
//!
//! Each kind of request has its own sequence, so an id is unique among the requests of its kind.
//! The value is plain data: whoever needs an id is handed `&mut Ids`. A files request id and a git
//! request id also record who asked them, so the answer can be handed to that owner alone.

use std::collections::HashMap;

use crate::config_file::ConfigRequestId;
use crate::files::FilesRequestId;
use crate::ids::{
    GitRequestId, HostLinkId, ProjectId, ProposalId, QuestionId, RequestId, ReviewId, SessionId,
};
use crate::store::LoadId;

/// Who asked a request to the files port, and so takes its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FilesOwner {
    /// The read of a session's context.
    Context,
    /// The resolution of the paths a permission request names.
    Paths,
    /// The read of the configuration files that name the free folders the checker of an
    /// orchestrator's command is told.
    CheckFolders,
    /// The resolution of the worktrees a cleanup sheet lists.
    Cleanup,
    /// The question whether a folder exists.
    Folders,
    /// A question the user interface asked.
    Lookups,
    /// The scan of a folder being opened, or the read of its settings.
    Opening,
    /// The copy of a picture a `show_image` call asked for.
    Images,
}

/// Who asked a git request, and so takes what comes of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GitOwner {
    /// A hold: repositories kept busy with no request at the port.
    Hold,
    /// The reading a `report_workspace` call asked for.
    Reports,
    /// The reading of the commit a launched session starts from.
    StartCommit,
    /// A reading a `request_review` call asked for.
    ReviewRequest,
    /// The load of the Review tab's commits and diff.
    ReviewLoad,
    /// The reading of the repositories the branch box of the new-session sheet applies to.
    DraftInspect,
    /// The fresh reading of the repository a Create of the new-session sheet asks for.
    DraftCheck,
    /// The git work of a Create of the new-session sheet.
    DraftCreate,
    /// The reading of the repositories of a proposed split's children for its approval card.
    SplitInspect,
    /// The fresh reading of the repositories an approval of a proposed split asks for.
    ApprovalCheck,
    /// The git work of an approval of a proposed split.
    Approve,
    /// The undo of what a create or an approval made.
    Undo,
    /// The reading of what a delete sheet offers to remove.
    CleanupCheck,
    /// The fresh reading of a repository a delete removes something in.
    RemoveCheck,
    /// The removal of what a delete removes in one repository.
    Remove,
    /// The reading of a session's repository for the Env tab's Git card.
    EnvCheck,
}

/// The last id drawn of each kind of request, and the owners of the files and git requests not
/// yet answered.
#[derive(Debug, Default)]
pub(super) struct Ids {
    /// The last [`RequestId`] drawn.
    request: u64,
    /// The last [`LoadId`] drawn.
    load: u64,
    /// The last [`FilesRequestId`] drawn.
    files: u64,
    /// The owner of each [`FilesRequestId`] drawn whose answer has not been routed yet. An entry
    /// stays until its answer arrives; the port answers every request.
    files_owners: HashMap<FilesRequestId, FilesOwner>,
    /// The last [`ConfigRequestId`] drawn.
    config: u64,
    /// The last [`HostLinkId`] drawn.
    host_link: u64,
    /// The last [`GitRequestId`] drawn.
    git: u64,
    /// The owner of each [`GitRequestId`] drawn that was neither answered nor forgotten. An entry
    /// leaves when [`git_owner`](Self::git_owner) takes it, or when
    /// [`forget_git`](Self::forget_git) drops it for a request the port refused or a hold that
    /// was released.
    git_owners: HashMap<GitRequestId, GitOwner>,
}

impl Ids {
    /// Ids none of which has been drawn yet: each kind starts at 1.
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// The next id of a request to a session's backend.
    pub(super) fn request(&mut self) -> RequestId {
        self.request = self.request.saturating_add(1);
        RequestId(self.request)
    }

    /// The id of a new session. Session ids are random, so this draws from no sequence.
    #[expect(
        clippy::unused_self,
        reason = "session ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn session(&mut self) -> SessionId {
        SessionId::new()
    }

    /// The id of a new project. Project ids are random, so this draws from no sequence.
    #[expect(
        clippy::unused_self,
        reason = "project ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn project(&mut self) -> ProjectId {
        ProjectId::new()
    }

    /// The id of a new review. Review ids are random, so this draws from no sequence.
    #[expect(
        clippy::unused_self,
        reason = "review ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn review(&mut self) -> ReviewId {
        ReviewId::new()
    }

    /// The id of a new proposal. Proposal ids are random, so this draws from no sequence.
    #[expect(
        clippy::unused_self,
        reason = "proposal ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn proposal(&mut self) -> ProposalId {
        ProposalId::new()
    }

    /// The id of a new question. Question ids are random, so this draws from no sequence.
    #[expect(
        clippy::unused_self,
        reason = "question ids come from `Ids` like every other id, so a test can stand in"
    )]
    pub(super) fn question(&mut self) -> QuestionId {
        QuestionId::new()
    }

    /// The next id of a load of a session's records.
    pub(super) fn load(&mut self) -> LoadId {
        self.load = self.load.saturating_add(1);
        LoadId(self.load)
    }

    /// The next id of a request to the files port, which `owner` asks; the owner is kept
    /// until [`files_owner`](Self::files_owner) takes it.
    pub(super) fn files(&mut self, owner: FilesOwner) -> FilesRequestId {
        self.files += 1;
        let request = FilesRequestId(self.files);
        self.files_owners.insert(request, owner);
        request
    }

    /// Takes the owner of the files request `request`; `None` when the id was never drawn or
    /// its owner was taken already.
    pub(super) fn files_owner(&mut self, request: FilesRequestId) -> Option<FilesOwner> {
        self.files_owners.remove(&request)
    }

    /// The next id of a request to the config file.
    pub(super) fn config(&mut self) -> ConfigRequestId {
        self.config = self.config.saturating_add(1);
        ConfigRequestId(self.config)
    }

    /// The next number of a connection to a host.
    pub(super) fn host_link(&mut self) -> HostLinkId {
        self.host_link = self.host_link.saturating_add(1);
        HostLinkId(self.host_link)
    }

    /// The next id of a request to git, which `owner` asks; the owner is kept until
    /// [`git_owner`](Self::git_owner) takes it or [`forget_git`](Self::forget_git) drops it.
    pub(super) fn git(&mut self, owner: GitOwner) -> GitRequestId {
        self.git += 1;
        let request = GitRequestId(self.git);
        self.git_owners.insert(request, owner);
        request
    }

    /// Takes the owner of the git request `request`; `None` when the id was never drawn or its
    /// owner was taken or forgotten already.
    pub(super) fn git_owner(&mut self, request: GitRequestId) -> Option<GitOwner> {
        self.git_owners.remove(&request)
    }

    /// Drops the owner of the git request `request`, which no answer will come for.
    pub(super) fn forget_git(&mut self, request: GitRequestId) {
        self.git_owners.remove(&request);
    }

    /// Whether no git request has an owner recorded.
    #[cfg(test)]
    pub(super) fn owns_no_git(&self) -> bool {
        self.git_owners.is_empty()
    }
}

#[cfg(test)]
mod tests;
