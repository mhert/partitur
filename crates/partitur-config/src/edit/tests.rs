#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;

use partitur_core::testing::host;
use partitur_core::{BackendEntry, BackendId, ConfigEdit, HostEntry, Thinking};

use super::{EditError, apply_edit};

fn id(name: &str) -> BackendId {
    BackendId::try_from(name).unwrap()
}

/// A backend with only a command: no arguments, no environment, summarized thinking.
fn bare(command: &str) -> BackendEntry {
    BackendEntry {
        command: command.into(),
        args: Vec::new(),
        env: BTreeMap::new(),
        thinking: Thinking::Summarized,
    }
}

fn put_entry(previous: Option<&str>, name: &str, entry: BackendEntry) -> ConfigEdit {
    ConfigEdit::PutBackend {
        previous: previous.map(id),
        id: id(name),
        entry,
    }
}

fn put(previous: Option<&str>, name: &str, command: &str) -> ConfigEdit {
    put_entry(previous, name, bare(command))
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn edit(text: &str, edit: &ConfigEdit) -> String {
    apply_edit(text, edit).unwrap()
}

#[test]
fn keeps_comments_and_inline_env_tables() {
    let text = "# mine\nlink_opener = \"a\" # why\n\n[backends.x] # main\ncommand = \"c\"\nenv = { A = \"1\" }\n";
    let out = apply_edit(text, &ConfigEdit::LinkOpener(Some("firefox".into()))).unwrap();
    assert_eq!(
        out,
        "# mine\nlink_opener = \"firefox\" # why\n\n[backends.x] # main\ncommand = \"c\"\nenv = { A = \"1\" }\n"
    );
}

#[test]
fn a_file_opener_is_set_in_place_and_removed_when_emptied() {
    let text = "# mine\nlink_opener = \"l\" # keep\nfile_opener = \"a\" # why\n";
    assert_eq!(
        edit(
            text,
            &ConfigEdit::FileOpener(Some("code -g {path}:{line}".into()))
        ),
        "# mine\nlink_opener = \"l\" # keep\nfile_opener = \"code -g {path}:{line}\" # why\n"
    );
    assert_eq!(
        edit(text, &ConfigEdit::FileOpener(None)),
        "# mine\nlink_opener = \"l\" # keep\n"
    );
    assert_eq!(
        edit("", &ConfigEdit::FileOpener(Some("code".into()))),
        "file_opener = \"code\"\n"
    );
}

#[test]
fn edits_a_dotted_key_in_place() {
    let out = edit("backends.x.command = \"c\"\n", &put(Some("x"), "x", "d"));
    assert_eq!(out, "backends.x.command = \"d\"\n");
}

#[test]
fn editing_a_missing_file_writes_only_that_key() {
    assert_eq!(
        apply_edit("", &ConfigEdit::LinkOpener(Some("f".into()))).unwrap(),
        "link_opener = \"f\"\n"
    );
}

#[test]
fn every_setting_is_written_under_its_key() {
    assert_eq!(
        edit("", &ConfigEdit::WorktreePath(Some("~/w/{branch}".into()))),
        "worktree_path = \"~/w/{branch}\"\n"
    );
    assert_eq!(
        edit(
            "",
            &ConfigEdit::CommandCheckModel(Some("claude-main/haiku".into()))
        ),
        "command_check_model = \"claude-main/haiku\"\n"
    );
    assert_eq!(
        edit(
            "command_check_model = \"a/b\"\n",
            &ConfigEdit::CommandCheckModel(None)
        ),
        ""
    );
    assert_eq!(
        edit("", &ConfigEdit::UpdateCheck(false)),
        "update_check = false\n"
    );
    assert_eq!(
        edit("", &ConfigEdit::SetDefault(id("a"))),
        "default = \"a\"\n"
    );
}

#[test]
fn an_emptied_field_removes_its_key() {
    let text = "# top\n\n# the pattern\nworktree_path = \"x\"\nlink_opener = \"y\" # keep\n";
    let out = edit(text, &ConfigEdit::WorktreePath(None));
    assert_eq!(out, "# top\n\nlink_opener = \"y\" # keep\n");
    let text = "link_opener = \"y\"\n";
    assert_eq!(edit(text, &ConfigEdit::LinkOpener(None)), "");
}

#[test]
fn a_comment_before_a_blank_line_survives_the_removal_of_the_last_setting() {
    let text = "# top\n\nworktree_path = \"x\"\n\n[backends.a]\ncommand = \"c\"\n";
    let out = edit(text, &ConfigEdit::WorktreePath(None));
    assert_eq!(out, "# top\n\n[backends.a]\ncommand = \"c\"\n");
    let out = edit(
        "# top\n\nworktree_path = \"x\"\n",
        &ConfigEdit::WorktreePath(None),
    );
    assert_eq!(out, "# top\n\n");
    // Blank lines alone are not carried along.
    let text = "a = 1\n\nworktree_path = \"x\"\n\n[backends.a]\ncommand = \"c\"\n";
    let out = edit(text, &ConfigEdit::WorktreePath(None));
    assert_eq!(out, "a = 1\n\n[backends.a]\ncommand = \"c\"\n");
}

#[test]
fn a_kept_comment_keeps_the_indentation_of_what_follows() {
    let text = "# top\n\nworktree_path = \"x\"\n  link_opener = \"y\"\n";
    assert_eq!(
        edit(text, &ConfigEdit::WorktreePath(None)),
        "# top\n\n  link_opener = \"y\"\n"
    );
    let text = "# top\n\nworktree_path = \"x\"\n\n \n# lo\nlink_opener = \"y\"\n";
    assert_eq!(
        edit(text, &ConfigEdit::WorktreePath(None)),
        "# top\n\n# lo\nlink_opener = \"y\"\n"
    );
}

#[test]
fn a_comment_before_a_blank_line_survives_the_removal_of_an_env_table() {
    let text = "[backends.x]\ncommand=\"c\"\n\n# ---- notes ----\n\n[backends.x.env]\nA=\"1\"\n";
    assert_eq!(
        edit(text, &put(Some("x"), "x", "c")),
        "[backends.x]\ncommand=\"c\"\n\n# ---- notes ----\n\n"
    );
    let text = "[backends.x]\ncommand=\"c\"\n\n[backends.x.env]\nA=\"1\"\n";
    assert_eq!(
        edit(text, &put(Some("x"), "x", "c")),
        "[backends.x]\ncommand=\"c\"\n"
    );
}

#[test]
fn a_comment_before_a_blank_line_survives_the_removal_of_the_last_field() {
    let text = "[backends.x]\ncommand = \"c\"\n\n# notes\n\nthinking = \"omitted\"\n\n[z]\nk = 1\n";
    assert_eq!(
        edit(text, &put(Some("x"), "x", "c")),
        "[backends.x]\ncommand = \"c\"\n\n# notes\n\n[z]\nk = 1\n"
    );
}

#[test]
fn a_comment_heading_the_file_stays_above_the_first_setting() {
    let text = "# top\n\n[backends.a]\ncommand = \"c\"\n";
    let out = edit(text, &ConfigEdit::SetDefault(id("a")));
    assert_eq!(
        out,
        "# top\n\ndefault = \"a\"\n\n[backends.a]\ncommand = \"c\"\n"
    );
    let out = edit("# top\n", &ConfigEdit::LinkOpener(Some("f".into())));
    assert_eq!(out, "# top\nlink_opener = \"f\"\n");
    // A comment right above a table belongs to the table.
    let text = "# main\n[backends.a]\ncommand = \"c\"\n";
    let out = edit(text, &ConfigEdit::SetDefault(id("a")));
    assert_eq!(
        out,
        "default = \"a\"\n# main\n[backends.a]\ncommand = \"c\"\n"
    );
    // With settings already there, a new one goes after them.
    let text = "# top\n\nlink_opener = \"f\"\n\n[backends.a]\ncommand = \"c\"\n";
    let out = edit(text, &ConfigEdit::SetDefault(id("a")));
    assert_eq!(
        out,
        "# top\n\nlink_opener = \"f\"\ndefault = \"a\"\n\n[backends.a]\ncommand = \"c\"\n"
    );
}

#[test]
fn dotted_backends_count_as_settings_for_the_heading() {
    let text = "backends.a.command = \"c\"\n\n# about z\n\n[z]\nk = 1\n";
    let out = edit(text, &ConfigEdit::LinkOpener(Some("f".into())));
    assert_eq!(
        out,
        "backends.a.command = \"c\"\nlink_opener = \"f\"\n\n# about z\n\n[z]\nk = 1\n"
    );
}

#[test]
fn the_heading_goes_to_the_table_that_comes_first() {
    let text = "# top\n\n[z]\nk = 1\n\n[backends.a]\ncommand = \"c\"\n";
    let out = edit(text, &ConfigEdit::SetDefault(id("a")));
    assert_eq!(
        out,
        "# top\n\ndefault = \"a\"\n\n[z]\nk = 1\n\n[backends.a]\ncommand = \"c\"\n"
    );
    let text = "# top\n\n[backends.a]\ncommand = \"c\"\n\n[z]\nk = 1\n";
    let out = edit(text, &ConfigEdit::SetDefault(id("a")));
    assert_eq!(
        out,
        "# top\n\ndefault = \"a\"\n\n[backends.a]\ncommand = \"c\"\n\n[z]\nk = 1\n"
    );
}

#[test]
fn notify_none_removes_and_empty_writes_an_empty_list() {
    let text = "notify = [\"gate\"] # few\n";
    assert_eq!(edit(text, &ConfigEdit::Notify(None)), "");
    assert_eq!(
        edit(text, &ConfigEdit::Notify(Some(vec![]))),
        "notify = [] # few\n"
    );
    assert_eq!(
        edit(
            "",
            &ConfigEdit::Notify(Some(vec!["gate".into(), "question".into()]))
        ),
        "notify = [\"gate\", \"question\"]\n"
    );
}

#[test]
fn update_check_on_removes_the_key_and_off_writes_false() {
    let text = "update_check = false # quiet\n";
    assert_eq!(edit(text, &ConfigEdit::UpdateCheck(true)), "");
    assert_eq!(edit(text, &ConfigEdit::UpdateCheck(false)), text);
    assert_eq!(
        edit(
            "update_check = \"no\" # quiet\n",
            &ConfigEdit::UpdateCheck(false)
        ),
        "update_check = false # quiet\n"
    );
}

#[test]
fn set_default_replaces_the_value_and_keeps_its_comment() {
    let text = "default = \"a\" # main\n";
    assert_eq!(
        edit(text, &ConfigEdit::SetDefault(id("b"))),
        "default = \"b\" # main\n"
    );
}

#[test]
fn renaming_the_default_renames_default_too() {
    let text = "default = \"a\"\n[backends.a]\ncommand = \"c\"\n[backends.b]\ncommand = \"c\"\n";
    let out = apply_edit(text, &put(Some("a"), "z", "c")).unwrap();
    assert_eq!(
        out,
        "default = \"z\"\n[backends.z]\ncommand = \"c\"\n[backends.b]\ncommand = \"c\"\n"
    );
}

#[test]
fn renaming_keeps_the_position_and_decor_of_the_table() {
    let text = "default = \"b\"\n\n# first\n[backends.a] # main\ncommand = \"c\"\n\n[backends.b]\ncommand = \"c\"\n";
    let out = edit(text, &put(Some("a"), "z", "d"));
    assert_eq!(
        out,
        "default = \"b\"\n\n# first\n[backends.z] # main\ncommand = \"d\"\n\n[backends.b]\ncommand = \"c\"\n"
    );
}

#[test]
fn renaming_keeps_the_order_of_dotted_and_inline_backends() {
    let text = "backends.a.command = \"c\"\nbackends.b.command = \"c\"\n";
    assert_eq!(
        edit(text, &put(Some("a"), "z", "c")),
        "backends.z.command = \"c\"\nbackends.b.command = \"c\"\n"
    );
    let text = "backends = { a = { command = \"c\" }, b = { command = \"c\" } }\n";
    assert_eq!(
        edit(text, &put(Some("a"), "z", "c")),
        "backends = { z = { command = \"c\" }, b = { command = \"c\" } }\n"
    );
}

#[test]
fn renaming_a_backend_that_is_not_there_adds_it() {
    let text = "default = \"b\"\n[backends.b]\ncommand = \"c\"\n";
    assert_eq!(
        edit(text, &put(Some("a"), "z", "d")),
        "default = \"b\"\n[backends.b]\ncommand = \"c\"\n\n[backends.z]\ncommand = \"d\"\n"
    );
}

#[test]
fn a_new_backend_goes_after_the_last_backend_table() {
    let text = "default = \"a\"\n[backends.a]\ncommand = \"c\"\n\n[other]\nk = 1\n";
    let entry = BackendEntry {
        command: "d".into(),
        args: vec!["--acp".into()],
        env: env(&[("A", "1"), ("B", "2")]),
        thinking: Thinking::Omitted,
    };
    assert_eq!(
        edit(text, &put_entry(None, "b", entry)),
        "default = \"a\"\n[backends.a]\ncommand = \"c\"\n\n[backends.b]\ncommand = \"d\"\nargs = [\"--acp\"]\nenv = { A = \"1\", B = \"2\" }\nthinking = \"omitted\"\n\n[other]\nk = 1\n"
    );
}

#[test]
fn a_new_backend_takes_the_form_of_its_siblings() {
    let entry = BackendEntry {
        env: env(&[("A", "1")]),
        ..bare("d")
    };
    assert_eq!(
        edit(
            "default = \"a\"\nbackends.a.command = \"c\"\n",
            &put_entry(None, "b", entry.clone())
        ),
        "default = \"a\"\nbackends.a.command = \"c\"\nbackends.b.command = \"d\"\nbackends.b.env = { A = \"1\" }\n"
    );
    assert_eq!(
        edit(
            "default = \"a\"\nbackends = { a = { command = \"c\" } }\n",
            &put_entry(None, "b", entry)
        ),
        "default = \"a\"\nbackends = { a = { command = \"c\" }, b = { command = \"d\", env = { A = \"1\" } } }\n"
    );
}

#[test]
fn removing_a_backend_removes_only_its_table() {
    let text =
        "default = \"a\"\n[backends.a]\ncommand = \"c\"\n\n[backends.b] # work\ncommand = \"d\"\n";
    assert_eq!(
        edit(text, &ConfigEdit::RemoveBackend(id("b"))),
        "default = \"a\"\n[backends.a]\ncommand = \"c\"\n"
    );
    assert_eq!(edit(text, &ConfigEdit::RemoveBackend(id("x"))), text);
    let text = "default = \"a\"\n";
    assert_eq!(edit(text, &ConfigEdit::RemoveBackend(id("a"))), text);
    let text = "backends = { a = { command = \"c\" }, b = { command = \"d\" } }\n";
    assert_eq!(
        edit(text, &ConfigEdit::RemoveBackend(id("b"))),
        "backends = { a = { command = \"c\" } }\n"
    );
}

#[test]
fn a_comment_before_a_blank_line_survives_the_removal_of_a_backend() {
    let text = "[backends.a]\ncommand = \"c\"\n\n# --- work ---\n\n# b\n[backends.b]\ncommand = \"d\"\n\n[z]\nk = 1\n";
    assert_eq!(
        edit(text, &ConfigEdit::RemoveBackend(id("b"))),
        "[backends.a]\ncommand = \"c\"\n\n# --- work ---\n\n[z]\nk = 1\n"
    );
    let text = "[backends.a]\ncommand = \"c\"\n\n# --- work ---\n\n[backends.b]\ncommand = \"d\"\n";
    assert_eq!(
        edit(text, &ConfigEdit::RemoveBackend(id("b"))),
        "[backends.a]\ncommand = \"c\"\n\n# --- work ---\n\n"
    );
}

#[test]
fn summarized_thinking_and_empty_args_are_not_written() {
    let text = "[backends.x]\ncommand = \"c\"\nargs = [\"a\"]\nthinking = \"omitted\"\nenv = { A = \"1\" }\nmodel = \"m\" # mine\n";
    assert_eq!(
        edit(text, &put(Some("x"), "x", "c")),
        "[backends.x]\ncommand = \"c\"\nmodel = \"m\" # mine\n"
    );
}

#[test]
fn put_overwrites_an_existing_backend_without_previous() {
    let text = "[backends.x]\ncommand = \"c\" # adapter\nargs = [\"a\"]\n";
    let entry = BackendEntry {
        args: vec!["b".into()],
        thinking: Thinking::Omitted,
        ..bare("d")
    };
    assert_eq!(
        edit(text, &put_entry(None, "x", entry)),
        "[backends.x]\ncommand = \"d\" # adapter\nargs = [\"b\"]\nthinking = \"omitted\"\n"
    );
}

#[test]
fn unchanged_values_keep_their_formatting() {
    let text = "[backends.x]\ncommand = 'c'\nargs = [\n  \"a\",\n]\n";
    let entry = BackendEntry {
        args: vec!["a".into()],
        ..bare("c")
    };
    assert_eq!(edit(text, &put_entry(Some("x"), "x", entry)), text);
    let entry = BackendEntry {
        args: vec!["b".into()],
        ..bare("c")
    };
    assert_eq!(
        edit(text, &put_entry(Some("x"), "x", entry)),
        "[backends.x]\ncommand = 'c'\nargs = [\"b\"]\n"
    );
    let entry = BackendEntry {
        args: vec!["a".into(), "b".into()],
        ..bare("c")
    };
    assert_eq!(
        edit(text, &put_entry(Some("x"), "x", entry)),
        "[backends.x]\ncommand = 'c'\nargs = [\"a\", \"b\"]\n"
    );
}

#[test]
fn an_inline_env_is_edited_inline() {
    let text = "[backends.x]\ncommand = \"c\"\nenv = { A = \"1\", B = \"2\" } # keys\n";
    let entry = BackendEntry {
        env: env(&[("A", "1"), ("C", "3")]),
        ..bare("c")
    };
    assert_eq!(
        edit(text, &put_entry(Some("x"), "x", entry)),
        "[backends.x]\ncommand = \"c\"\nenv = { A = \"1\", C = \"3\" } # keys\n"
    );
    let entry = BackendEntry {
        env: env(&[("A", "0")]),
        ..bare("c")
    };
    assert_eq!(
        edit(text, &put_entry(Some("x"), "x", entry)),
        "[backends.x]\ncommand = \"c\"\nenv = { A = \"0\" } # keys\n"
    );
}

#[test]
fn an_env_table_is_edited_as_a_table() {
    let text = "[backends.x]\ncommand = \"c\"\n\n[backends.x.env]\nA = \"1\" # mine\nB = \"2\"\n";
    let entry = BackendEntry {
        env: env(&[("A", "1"), ("C", "3")]),
        ..bare("c")
    };
    assert_eq!(
        edit(text, &put_entry(Some("x"), "x", entry)),
        "[backends.x]\ncommand = \"c\"\n\n[backends.x.env]\nA = \"1\" # mine\nC = \"3\"\n"
    );
}

#[test]
fn an_env_that_is_not_a_table_is_replaced() {
    let text = "[backends.x]\ncommand = \"c\"\nenv = 3\n";
    let entry = BackendEntry {
        env: env(&[("A", "1")]),
        ..bare("c")
    };
    assert_eq!(
        edit(text, &put_entry(Some("x"), "x", entry)),
        "[backends.x]\ncommand = \"c\"\nenv = { A = \"1\" }\n"
    );
}

#[test]
fn backends_that_are_not_a_table_are_left_alone() {
    let text = "backends = 3\n";
    assert_eq!(edit(text, &put(None, "a", "c")), text);
    assert_eq!(edit(text, &put(Some("b"), "a", "c")), text);
    assert_eq!(edit(text, &ConfigEdit::RemoveBackend(id("a"))), text);
    let text = "backends = { a = 3 }\n";
    assert_eq!(edit(text, &put(None, "a", "c")), text);
}

#[test]
fn an_old_window_frame_is_dropped() {
    let text = "window_frame = \"system\"\nlink_opener = \"a\"\n";
    assert_eq!(
        edit(text, &ConfigEdit::UpdateCheck(false)),
        "link_opener = \"a\"\nupdate_check = false\n"
    );
}

#[test]
fn a_syntax_error_is_reported() {
    assert!(matches!(
        apply_edit("a = ", &ConfigEdit::UpdateCheck(false)),
        Err(EditError::Syntax(_))
    ));
}

/// The backends `text` configures, sorted, and its default, as Partitur loads them.
fn loaded(text: &str) -> (Vec<String>, String) {
    let config = crate::parse(text, std::path::Path::new("config.toml")).unwrap();
    let (infos, default) = crate::listing(&config).unwrap();
    let ids = infos.into_iter().map(|info| info.id.to_string()).collect();
    (ids, default.to_string())
}

#[test]
fn the_first_backend_keeps_the_built_in_one_as_the_default() {
    let builtin = crate::Config::builtin();
    let (claude, adapter) = builtin.backends.iter().next().unwrap();

    let out = edit(
        "# mine\nlink_opener = \"f\"\n",
        &put(None, "codex", "codex-acp"),
    );

    assert_eq!(
        out,
        format!(
            "# mine\nlink_opener = \"f\"\ndefault = \"{claude}\"\n\n[backends.{claude}]\ncommand = \"{}\"\n\n[backends.codex]\ncommand = \"codex-acp\"\n",
            adapter.command.display()
        )
    );
    assert_eq!(
        loaded(&out),
        (
            vec![claude.to_string(), "codex".to_owned()],
            claude.to_string()
        )
    );
    assert_eq!(builtin.default.as_ref(), Some(claude));
}

#[test]
fn a_first_backend_named_like_the_built_in_one_replaces_it() {
    let out = edit("", &put(None, "claude", "mine"));

    assert_eq!(
        out,
        "default = \"claude\"\n\n[backends.claude]\ncommand = \"mine\"\n"
    );
    assert_eq!(
        loaded(&out),
        (vec!["claude".to_owned()], "claude".to_owned())
    );
}

#[test]
fn a_second_backend_makes_the_only_one_the_default() {
    for (text, expected) in [
        (
            "[backends.main]\ncommand = \"c\"\n",
            "default = \"main\"\n[backends.main]\ncommand = \"c\"\n\n[backends.other]\ncommand = \"d\"\n",
        ),
        (
            "backends.main.command = \"c\"\n",
            "backends.main.command = \"c\"\nbackends.other.command = \"d\"\ndefault = \"main\"\n",
        ),
        (
            "backends = { main = { command = \"c\" } }\n",
            "backends = { main = { command = \"c\" }, other = { command = \"d\" } }\ndefault = \"main\"\n",
        ),
    ] {
        let out = edit(text, &put(None, "other", "d"));

        assert_eq!(out, expected);
        assert_eq!(
            loaded(&out),
            (
                vec!["main".to_owned(), "other".to_owned()],
                "main".to_owned()
            )
        );
    }
}

#[test]
fn a_default_is_added_only_beside_a_single_backend_without_one() {
    // A rename or an edit of the only backend keeps it the only one.
    let single = "[backends.main]\ncommand = \"c\"\n";
    assert_eq!(
        edit(single, &put(Some("main"), "work", "c")),
        "[backends.work]\ncommand = \"c\"\n"
    );
    assert_eq!(
        edit(single, &put(Some("main"), "main", "d")),
        "[backends.main]\ncommand = \"d\"\n"
    );
    // A file that names its default, or already has several backends, keeps what it says.
    let named = "default = \"main\"\n\n[backends.main]\ncommand = \"c\"\n";
    assert_eq!(
        edit(named, &put(None, "other", "d")),
        format!("{named}\n[backends.other]\ncommand = \"d\"\n")
    );
    let several = "[backends.a]\ncommand = \"c\"\n\n[backends.b]\ncommand = \"c\"\n";
    assert_eq!(
        edit(several, &put(None, "x", "d")),
        format!("{several}\n[backends.x]\ncommand = \"d\"\n")
    );
    // An empty backends table is left as broken as it is.
    assert_eq!(
        edit("[backends]\n", &put(None, "x", "d")),
        "[backends]\n\n[backends.x]\ncommand = \"d\"\n"
    );
}

#[test]
fn a_configured_backend_is_spelled_as_the_file_has_it() {
    let config = crate::BackendConfig {
        command: "agent".into(),
        args: vec!["--acp".into()],
        env: env(&[("A", "1")]),
        thinking: partitur_backend_acp::ThinkingDisplay::Omitted,
    };

    assert_eq!(
        super::entry_of(&config),
        BackendEntry {
            command: "agent".into(),
            args: vec!["--acp".into()],
            env: env(&[("A", "1")]),
            thinking: Thinking::Omitted,
        }
    );
}

fn put_host(name: &str, address: &str, file_opener: Option<&str>) -> ConfigEdit {
    ConfigEdit::PutHost {
        id: host(name),
        entry: HostEntry {
            address: address.into(),
            file_opener: file_opener.map(str::to_owned),
        },
    }
}

#[test]
fn a_host_goes_below_what_is_there() {
    assert_eq!(
        edit("", &put_host("host", "host:7411", None)),
        "[hosts.host]\naddress = \"host:7411\"\n"
    );
    let text = "# mine\nupdate_check = false\n\n[backends.a] # main\ncommand = \"c\"\n";
    let with_host = edit(text, &put_host("host", "host", Some("code {path}")));
    assert_eq!(
        with_host,
        format!("{text}\n[hosts.host]\naddress = \"host\"\nfile_opener = \"code {{path}}\"\n")
    );
    assert_eq!(
        edit(&with_host, &put_host("a", "10.0.0.7", None)),
        format!("{with_host}\n[hosts.a]\naddress = \"10.0.0.7\"\n")
    );
}

#[test]
fn a_changed_host_keeps_its_comments_and_loses_an_emptied_opener() {
    let text = "[hosts.host] # at home\naddress = \"host\" # wired\nfile_opener = \"code\"\n";

    assert_eq!(
        edit(text, &put_host("host", "10.0.0.7", None)),
        "[hosts.host] # at home\naddress = \"10.0.0.7\" # wired\n"
    );

    let inline = "hosts = { host = { address = \"host\" } }\n";
    assert_eq!(
        edit(inline, &put_host("host", "host:1", None)),
        "hosts = { host = { address = \"host:1\" } }\n"
    );
}

#[test]
fn removing_the_last_host_removes_the_table() {
    let text = "[hosts.a]\naddress = \"a\"\n\n[hosts.b]\naddress = \"b\"\n";
    let left = edit(text, &ConfigEdit::RemoveHost(host("b")));
    assert_eq!(left, "[hosts.a]\naddress = \"a\"\n");
    assert_eq!(edit(&left, &ConfigEdit::RemoveHost(host("b"))), left);
    assert_eq!(edit(&left, &ConfigEdit::RemoveHost(host("a"))), "");

    for text in [
        "[hosts]\n\n[hosts.a]\naddress = \"a\"\n",
        "hosts = { a = { address = \"a\" } }\n",
    ] {
        assert_eq!(edit(text, &ConfigEdit::RemoveHost(host("a"))), "", "{text}");
    }
    let text = "update_check = false\n";
    assert_eq!(edit(text, &ConfigEdit::RemoveHost(host("a"))), text);
}

#[test]
fn a_comment_before_a_blank_line_survives_the_removal_of_a_host() {
    let text = "[hosts.a]\naddress = \"a\"\n\n# --- away ---\n\n# b\n[hosts.b]\naddress = \"b\"\n\n[z]\nk = 1\n";
    assert_eq!(
        edit(text, &ConfigEdit::RemoveHost(host("b"))),
        "[hosts.a]\naddress = \"a\"\n\n# --- away ---\n\n[z]\nk = 1\n"
    );
}

#[test]
fn every_edit_of_a_host_leaves_a_file_that_loads() {
    let path = std::path::Path::new("/c/config.toml");
    for text in [
        "",
        "[serve]\nlisten = \"127.0.0.1:7411\"\n",
        "default = \"a\"\n[backends.a]\ncommand = \"c\"\n",
    ] {
        let added = edit(text, &put_host("host", "host", None));
        assert!(crate::parse(&added, path).is_ok(), "{added}");
        let removed = edit(&added, &ConfigEdit::RemoveHost(host("host")));
        assert_eq!(removed, text);
        assert!(crate::parse(&removed, path).is_ok(), "{removed}");
    }
}
