#![allow(clippy::unwrap_used)]

use crate::{SETTINGS_TEMPLATE, parse_settings};
use partitur_core::{ProjectEdit, RepositoryId, Scope, SettingField};

use super::apply_project_edit;

fn id(name: &str) -> RepositoryId {
    RepositoryId::try_from(name).unwrap()
}

fn repo(name: &str) -> Scope {
    Scope::Repository(id(name))
}

fn text(scope: Scope, field: SettingField, value: Option<&str>) -> ProjectEdit {
    ProjectEdit::Text {
        scope,
        field,
        value: value.map(str::to_owned),
    }
}

fn list<const N: usize>(items: Option<[&str; N]>) -> Option<Vec<String>> {
    items.map(|items| items.iter().map(|item| (*item).to_owned()).collect())
}

fn rules<const B: usize, const M: usize>(
    b: Option<[&str; B]>,
    m: Option<[&str; M]>,
) -> ProjectEdit {
    ProjectEdit::Rules {
        backends: list(b),
        models: list(m),
    }
}

fn notify<const N: usize>(scope: Scope, events: Option<[&str; N]>) -> ProjectEdit {
    ProjectEdit::Notify {
        scope,
        events: list(events),
    }
}

#[test]
fn sets_a_project_key_and_keeps_comments() {
    let before = "# mine\n[project] # p\nlink_opener = \"a\" # why\n";
    assert_eq!(
        apply_project_edit(
            before,
            &text(Scope::Project, SettingField::LinkOpener, Some("b"))
        )
        .unwrap(),
        "# mine\n[project] # p\nlink_opener = \"b\" # why\n"
    );
}

#[test]
fn the_check_model_is_written_to_the_project_section() {
    assert_eq!(
        apply_project_edit(
            "[project]\n",
            &text(
                Scope::Project,
                SettingField::CommandCheckModel,
                Some("claude-main/haiku")
            )
        )
        .unwrap(),
        "[project]\ncommand_check_model = \"claude-main/haiku\"\n"
    );
}

#[test]
fn the_first_setting_goes_below_the_template() {
    let out = apply_project_edit(
        SETTINGS_TEMPLATE,
        &text(Scope::Project, SettingField::LinkOpener, Some("firefox")),
    )
    .unwrap();
    assert_eq!(
        out,
        format!("{SETTINGS_TEMPLATE}\n[project]\nlink_opener = \"firefox\"\n")
    );
}

#[test]
fn a_repository_with_only_folder_sections_gets_its_header() {
    let before = "[repository.api.folder.\"src\"] # mine\n";
    let out = apply_project_edit(
        before,
        &text(repo("api"), SettingField::WorktreePath, Some("x/{branch}")),
    )
    .unwrap();
    assert!(out.starts_with(before));
    assert!(out.ends_with("[repository.api]\nworktree_path = \"x/{branch}\"\n"));
    assert!(
        parse_settings(&out)
            .unwrap()
            .repositories
            .get(&id("api"))
            .unwrap()
            .folders
            .contains_key("src")
    );
}

#[test]
fn a_repository_section_is_added_at_the_end() {
    let before = "[project]\nlink_opener = \"a\"\n\n[repository.web]\nfile_opener = \"c\"\n";
    let out = apply_project_edit(
        before,
        &text(repo("api"), SettingField::FileOpener, Some("code")),
    )
    .unwrap();
    assert_eq!(
        out,
        format!("{before}\n[repository.api]\nfile_opener = \"code\"\n")
    );
}

#[test]
fn a_repository_key_is_set_in_its_own_section() {
    let before = "[repository.api]\nfile_opener = \"c\"\n\n[repository.web]\nfile_opener = \"d\"\n";
    let out = apply_project_edit(
        before,
        &text(repo("api"), SettingField::WorktreePath, Some("p")),
    )
    .unwrap();
    assert_eq!(
        out,
        "[repository.api]\nfile_opener = \"c\"\nworktree_path = \"p\"\n\n[repository.web]\nfile_opener = \"d\"\n"
    );
}

#[test]
fn an_emptied_setting_removes_its_key_and_keeps_the_header() {
    let before = "[project]\n# why\nlink_opener = \"a\"\n";
    let out = apply_project_edit(
        before,
        &text(Scope::Project, SettingField::LinkOpener, None),
    )
    .unwrap();
    assert_eq!(out, "[project]\n");
}

#[test]
fn removing_a_key_of_a_missing_section_changes_nothing() {
    let before = "[project]\nlink_opener = \"a\"\n";
    let out =
        apply_project_edit(before, &text(repo("api"), SettingField::LinkOpener, None)).unwrap();
    assert_eq!(out, before);
}

#[test]
fn notify_none_removes_and_empty_writes_an_empty_list() {
    let before = "[project]\nnotify = [\"done\"]\n";
    assert_eq!(
        apply_project_edit(before, &notify(Scope::Project, None::<[&str; 0]>)).unwrap(),
        "[project]\n"
    );
    assert_eq!(
        apply_project_edit(before, &notify(Scope::Project, Some([]))).unwrap(),
        "[project]\nnotify = []\n"
    );
    assert_eq!(
        apply_project_edit(before, &notify(repo("api"), Some(["done", "idle"]))).unwrap(),
        format!("{before}\n[repository.api]\nnotify = [\"done\", \"idle\"]\n")
    );
}

#[test]
fn rules_set_backends_and_models_together() {
    let before = "[project]\nbackends = [\"a\", \"b\"]\nmodels = [\"m\"]\n";
    let out = apply_project_edit(before, &rules(Some(["a"]), None::<[&str; 0]>)).unwrap();
    assert_eq!(out, "[project]\nbackends = [\"a\"]\n");
    let out = apply_project_edit(&out, &rules(Some(["a"]), Some(["x"]))).unwrap();
    assert_eq!(out, "[project]\nbackends = [\"a\"]\nmodels = [\"x\"]\n");
}

#[test]
fn unchanged_rules_keep_their_spelling() {
    let before = "[project]\nbackends = ['a',  'b']\n";
    let out = apply_project_edit(before, &rules(Some(["a", "b"]), None::<[&str; 0]>)).unwrap();
    assert_eq!(out, before);
}

#[test]
fn other_repositories_and_folder_sections_stay_untouched() {
    let tail = "\n[repository.web]\n# keep\nfile_opener = \"c\"   # me\n\n[repository.web.folder.\"src\"]\nlink_opener = 'x'\n";
    let before = format!("[project]\nlink_opener = \"a\"\n{tail}");
    let out = apply_project_edit(
        &before,
        &text(Scope::Project, SettingField::LinkOpener, Some("b")),
    )
    .unwrap();
    assert_eq!(out, format!("[project]\nlink_opener = \"b\"\n{tail}"));
}

#[test]
fn a_dotted_project_key_is_edited_where_it_is() {
    let before = "project.link_opener = \"a\" # why\n";
    let out = apply_project_edit(
        before,
        &text(Scope::Project, SettingField::LinkOpener, Some("b")),
    )
    .unwrap();
    assert_eq!(out, "project.link_opener = \"b\" # why\n");
    let out = apply_project_edit(
        before,
        &text(Scope::Project, SettingField::LinkOpener, None),
    )
    .unwrap();
    assert_eq!(out, "");
}

#[test]
fn a_syntax_error_is_reported() {
    let result = apply_project_edit(
        "[project",
        &text(Scope::Project, SettingField::LinkOpener, Some("a")),
    );
    assert!(matches!(
        result,
        Err(crate::toml_text::EditError::Syntax(_))
    ));
}

#[test]
fn an_inline_repository_is_edited_in_its_form() {
    let before = "repository = { api = { file_opener = \"a\" } }\n";
    let out = apply_project_edit(
        before,
        &text(repo("api"), SettingField::FileOpener, Some("b")),
    )
    .unwrap();
    assert_eq!(out, "repository = { api = { file_opener = \"b\" } }\n");
    let out = apply_project_edit(
        before,
        &text(repo("api"), SettingField::LinkOpener, Some("c")),
    )
    .unwrap();
    assert_eq!(
        out,
        "repository = { api = { file_opener = \"a\", link_opener = \"c\" } }\n"
    );
    let out = apply_project_edit(
        before,
        &text(repo("web"), SettingField::LinkOpener, Some("c")),
    )
    .unwrap();
    assert_eq!(parse_settings(&out).unwrap().repositories.len(), 2, "{out}");
}

#[test]
fn a_dotted_repository_gets_a_new_repository_in_the_same_form() {
    let before = "repository.api.file_opener = \"a\"\n# trailing\n";
    let out = apply_project_edit(
        before,
        &text(repo("web"), SettingField::FileOpener, Some("b")),
    )
    .unwrap();
    assert_eq!(
        out,
        "repository.api.file_opener = \"a\"\nrepository.web.file_opener = \"b\"\n# trailing\n"
    );
}

#[test]
fn a_repository_is_added_to_a_file_with_comments_after_its_tables() {
    let before = "[project]\nlink_opener = \"a\"\n# trailing\n";
    let out = apply_project_edit(
        before,
        &text(repo("api"), SettingField::FileOpener, Some("code")),
    )
    .unwrap();
    assert_eq!(
        out,
        "[project]\nlink_opener = \"a\"\n# trailing\n\n[repository.api]\nfile_opener = \"code\"\n"
    );
}

#[test]
fn a_file_without_tables_gets_the_project_section() {
    let out = apply_project_edit(
        "",
        &text(Scope::Project, SettingField::WorktreePath, Some("p")),
    )
    .unwrap();
    assert_eq!(out, "[project]\nworktree_path = \"p\"\n");
}

#[test]
fn a_comment_above_the_next_table_stays_when_the_last_key_goes() {
    let before = "[project]\nnotify = []\n\n# about api\n\n[repository.api]\nfile_opener = \"a\"\n";
    let out = apply_project_edit(before, &notify(Scope::Project, None::<[&str; 0]>)).unwrap();
    assert_eq!(
        out,
        "[project]\n\n# about api\n\n[repository.api]\nfile_opener = \"a\"\n"
    );
}

#[test]
fn a_comment_set_off_above_a_removed_last_key_goes_to_the_next_table() {
    let before = "[project]\n# note\n\nnotify = []\n\n[repository.api]\nfile_opener = \"a\"\n";
    let out = apply_project_edit(before, &notify(Scope::Project, None::<[&str; 0]>)).unwrap();
    assert_eq!(
        out,
        "[project]\n# note\n\n[repository.api]\nfile_opener = \"a\"\n"
    );
}

#[test]
fn removing_a_key_where_no_repository_table_is_changes_nothing() {
    for before in ["repository = 1\n", "repository = { api = 1 }\n"] {
        let out =
            apply_project_edit(before, &text(repo("api"), SettingField::LinkOpener, None)).unwrap();
        assert_eq!(out, before);
    }
}
