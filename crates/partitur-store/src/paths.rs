//! Where the store keeps its files.

use std::path::{Path, PathBuf};

use partitur_core::{ProjectId, SessionId};

const PROJECTS_FILE: &str = "projects.json";
const FORMAT_FILE: &str = "format.json";
const UPDATE_FILE: &str = "update.json";
const PROJECTS_DIR: &str = "projects";
const HISTORY_SUFFIX: &str = "_history.jsonl";
const META_SUFFIX: &str = "_meta.json";
const SEARCH_SUFFIX: &str = "_search.txt";
const DRAFT_SUFFIX: &str = "_draft.json";
const LOCK_FILE: &str = "partitur.lock";
const SETTINGS_FILE: &str = "settings.toml";
const INSTRUCTIONS_DIR: &str = "agent-instructions";

/// The file layout under one data directory.
///
/// ```text
/// <dir>/projects.json
/// <dir>/format.json
/// <dir>/update.json
/// <dir>/partitur.lock
/// <dir>/agent-instructions/
/// <dir>/projects/<project-id>/settings.toml
/// <dir>/projects/<project-id>/<session-id>/<session-id>_history.jsonl
/// <dir>/projects/<project-id>/<session-id>/<session-id>_meta.json
/// <dir>/projects/<project-id>/<session-id>/<session-id>_search.txt
/// <dir>/projects/<project-id>/<session-id>/<session-id>_draft.json
/// ```
#[derive(Debug, Clone)]
pub struct StatePaths {
    data_dir: PathBuf,
}

impl StatePaths {
    /// Lays the store out below `data_dir`. Nothing is created until the first write.
    pub fn under(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// The data folder itself.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The file listing the open projects.
    pub fn projects_file(&self) -> PathBuf {
        self.data_dir.join(PROJECTS_FILE)
    }

    /// The file recording the data format of the folder.
    pub fn format_file(&self) -> PathBuf {
        self.data_dir.join(FORMAT_FILE)
    }

    /// The file holding the release version the user dismissed.
    pub fn update_file(&self) -> PathBuf {
        self.data_dir.join(UPDATE_FILE)
    }

    /// The file whose lock marks the data folder as in use.
    pub fn lock_file(&self) -> PathBuf {
        self.data_dir.join(LOCK_FILE)
    }

    /// The file holding the settings of `project`.
    pub fn settings_file(&self, project: &ProjectId) -> PathBuf {
        self.project_dir(project).join(SETTINGS_FILE)
    }

    /// The folder holding everything stored for `session`.
    pub fn session_dir(&self, project: &ProjectId, session: &SessionId) -> PathBuf {
        self.project_dir(project).join(session.to_string())
    }

    /// The JSON-lines file holding the updates of `session`.
    pub fn history_file(&self, project: &ProjectId, session: &SessionId) -> PathBuf {
        self.session_dir(project, session)
            .join(format!("{session}{HISTORY_SUFFIX}"))
    }

    /// The plain-text file the session search reads for `session`, derived from its history.
    pub fn search_file(&self, project: &ProjectId, session: &SessionId) -> PathBuf {
        self.session_dir(project, session)
            .join(format!("{session}{SEARCH_SUFFIX}"))
    }

    /// The JSON file holding the session record of `session`.
    pub fn meta_file(&self, project: &ProjectId, session: &SessionId) -> PathBuf {
        self.session_dir(project, session)
            .join(format!("{session}{META_SUFFIX}"))
    }

    /// The JSON file holding the unsent prompt of `session`, there only while it has one.
    pub fn draft_file(&self, project: &ProjectId, session: &SessionId) -> PathBuf {
        self.session_dir(project, session)
            .join(format!("{session}{DRAFT_SUFFIX}"))
    }

    /// The folder Partitur's tool instructions are written to, for agents that read them from
    /// a folder.
    pub fn instructions_dir(&self) -> PathBuf {
        self.data_dir.join(INSTRUCTIONS_DIR)
    }

    /// The folder that holds one sub-folder per project.
    pub(crate) fn projects_dir(&self) -> PathBuf {
        self.data_dir.join(PROJECTS_DIR)
    }

    /// The folder holding the settings and the session folders of `project`.
    pub(crate) fn project_dir(&self, project: &ProjectId) -> PathBuf {
        self.projects_dir().join(project.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn instructions_dir_is_under_data() {
        assert_eq!(
            StatePaths::under("/data").instructions_dir(),
            Path::new("/data/agent-instructions")
        );
    }

    #[test]
    fn every_file_lives_at_its_documented_place() {
        let paths = StatePaths::under("/data");
        let project = ProjectId::new();
        let session = SessionId::new();

        assert_eq!(paths.projects_file(), Path::new("/data/projects.json"));
        assert_eq!(paths.format_file(), Path::new("/data/format.json"));
        assert_eq!(paths.update_file(), Path::new("/data/update.json"));
        assert_eq!(paths.lock_file(), Path::new("/data/partitur.lock"));
        assert_eq!(
            paths.settings_file(&project),
            Path::new(&format!("/data/projects/{project}/settings.toml"))
        );
        assert_eq!(
            paths.session_dir(&project, &session),
            Path::new(&format!("/data/projects/{project}/{session}"))
        );
        assert_eq!(
            paths.history_file(&project, &session),
            Path::new(&format!(
                "/data/projects/{project}/{session}/{session}_history.jsonl"
            ))
        );
        assert_eq!(
            paths.meta_file(&project, &session),
            Path::new(&format!(
                "/data/projects/{project}/{session}/{session}_meta.json"
            ))
        );
        assert_eq!(
            paths.search_file(&project, &session),
            Path::new(&format!(
                "/data/projects/{project}/{session}/{session}_search.txt"
            ))
        );
        assert_eq!(
            paths.draft_file(&project, &session),
            Path::new(&format!(
                "/data/projects/{project}/{session}/{session}_draft.json"
            ))
        );
    }
}
