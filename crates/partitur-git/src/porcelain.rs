//! Parsers for the machine-readable output of the git commands the port runs.
//!
//! The parsers are pure and forgiving: a line they do not recognise is skipped rather than
//! failing the whole answer, so a newer git that adds attributes keeps working.

use partitur_core::{
    CommitInfo, Diff, DiffLine, FileDiff, FileStatus, Head, Hunk, LineKind, LocalBranch,
    MachinePath, WorktreeInfo,
};

/// The worktrees in the output of `git worktree list --porcelain -z`, main checkout first.
///
/// Every attribute ends with a NUL and every record with one more. A record names its path
/// with `worktree`, its commit with `HEAD` and its branch with `branch refs/heads/<name>`; a
/// record without a branch is detached. The bare repository's record, which has no commit, is
/// skipped. The paths are on this computer, where git ran. `prunable` marks a worktree git
/// would prune; `locked` and `detached` add nothing.
pub(crate) fn parse_worktrees(z: &str) -> Vec<WorktreeInfo> {
    z.split("\0\0").filter_map(parse_worktree).collect()
}

fn parse_worktree(record: &str) -> Option<WorktreeInfo> {
    let mut path = None;
    let mut commit = None;
    let mut branch = None;
    let mut prunable = false;
    for attribute in record.split('\0') {
        let (key, value) = attribute.split_once(' ').unwrap_or((attribute, ""));
        match key {
            "worktree" => path = Some(MachinePath::local(value)),
            "HEAD" => commit = Some(value),
            "branch" => branch = Some(value.strip_prefix("refs/heads/").unwrap_or(value)),
            "prunable" => prunable = true,
            _ => {}
        }
    }
    let head = match (branch, commit) {
        (Some(branch), _) => Head::Branch(branch.to_owned()),
        (None, Some(commit)) => Head::Detached(commit.to_owned()),
        (None, None) => return None,
    };
    Some(WorktreeInfo {
        path: path?,
        head,
        prunable,
    })
}

/// The local branches in the output of
/// `git for-each-ref --format=%(refname)%00%(upstream:remotename) refs/heads`: one line per
/// branch, its full ref name, a NUL and the remote of its upstream, empty when it has none.
pub(crate) fn parse_branches(z: &str) -> Vec<LocalBranch> {
    z.lines()
        .filter_map(|line| {
            let (refname, remote) = line.split_once('\0')?;
            Some(LocalBranch {
                name: refname.strip_prefix("refs/heads/")?.to_owned(),
                upstream_remote: (!remote.is_empty()).then(|| remote.to_owned()),
            })
        })
        .collect()
}

/// The remote-tracking branches, such as `origin/main`, in the output of
/// `git for-each-ref --format=%(refname) refs/remotes`, without the `<remote>/HEAD` that only
/// points at another of them.
pub(crate) fn parse_remote_branches(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| line.strip_prefix("refs/remotes/"))
        .filter(|name| {
            name.split_once('/')
                .is_some_and(|(_, branch)| branch != "HEAD")
        })
        .map(str::to_owned)
        .collect()
}

/// The commits in the output of
/// `git log --reverse --format=%H%x1f%s%x1f%an%x1f%at%x1f%b%x1e`: records end with the
/// ASCII record separator, their fields (hash, subject, author, Unix time, body) are separated
/// by the unit separator. A record that does not have all five fields, or whose time is not a
/// number, is skipped.
pub(crate) fn parse_log(text: &str) -> Vec<CommitInfo> {
    text.split('\x1e').filter_map(parse_commit).collect()
}

fn parse_commit(record: &str) -> Option<CommitInfo> {
    let mut fields = record.trim_start_matches('\n').splitn(5, '\x1f');
    let sha = fields.next()?;
    let subject = fields.next()?;
    let author = fields.next()?;
    let time = fields.next()?.parse().ok()?;
    let body = fields.next()?;
    Some(CommitInfo {
        sha: sha.to_owned(),
        subject: subject.to_owned(),
        body: body.trim().to_owned(),
        author: author.to_owned(),
        time,
    })
}

/// The files in the output of `git diff -M --no-color --no-ext-diff`, in git's order.
///
/// A `diff --git` line starts a file; `new file mode`, `deleted file mode` and `rename
/// from`/`rename to` set its status and paths, `Binary files … differ` marks it binary, and
/// every `@@` line starts a hunk whose lines run until the next header. Line numbers count up
/// from the hunk header's starts. The `---` and `+++` lines name the paths, but only before a
/// file's first hunk, since inside one they are removed and added lines.
pub(crate) fn parse_diff(text: &str) -> Diff {
    let mut files: Vec<FileDiff> = Vec::new();
    let mut old = 0;
    let mut new = 0;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            files.push(FileDiff {
                path: header_path(rest),
                old_path: None,
                status: FileStatus::Modified,
                binary: false,
                hunks: Vec::new(),
                added: 0,
                removed: 0,
            });
            continue;
        }
        let Some(file) = files.last_mut() else {
            continue;
        };
        if let Some(header) = line.strip_prefix("@@ ") {
            let Some((first_old, first_new)) = hunk_starts(header) else {
                continue;
            };
            (old, new) = (first_old, first_new);
            file.hunks.push(Hunk {
                header: line.to_owned(),
                lines: Vec::new(),
            });
        } else if let Some(hunk) = file.hunks.last_mut() {
            let (kind, text) = match line.split_at_checked(1) {
                Some((" ", text)) => (LineKind::Context, text),
                Some(("+", text)) => (LineKind::Added, text),
                Some(("-", text)) => (LineKind::Removed, text),
                _ => continue,
            };
            let numbers = match kind {
                LineKind::Context => (Some(old), Some(new)),
                LineKind::Added => (None, Some(new)),
                LineKind::Removed => (Some(old), None),
            };
            if numbers.0.is_some() {
                old += 1;
            }
            if numbers.1.is_some() {
                new += 1;
            }
            match kind {
                LineKind::Added => file.added += 1,
                LineKind::Removed => file.removed += 1,
                LineKind::Context => {}
            }
            hunk.lines.push(DiffLine {
                kind,
                old: numbers.0,
                new: numbers.1,
                text: text.to_owned(),
            });
        } else if line.starts_with("new file mode") {
            file.status = FileStatus::Added;
        } else if line.starts_with("deleted file mode") {
            file.status = FileStatus::Deleted;
        } else if let Some(from) = line.strip_prefix("rename from ") {
            file.status = FileStatus::Renamed;
            file.old_path = Some(unquote(from));
        } else if let Some(to) = line.strip_prefix("rename to ") {
            file.path = unquote(to);
        } else if line.starts_with("Binary files ") {
            file.binary = true;
        } else if let Some(path) = line
            .strip_prefix("--- ")
            .and_then(|name| prefixed_name(name, "a/"))
        {
            file.path = path;
        } else if let Some(path) = line
            .strip_prefix("+++ ")
            .and_then(|name| prefixed_name(name, "b/"))
        {
            file.path = path;
        }
    }
    Diff { files }
}

/// The path a `diff --git` line (without its keyword) names, a guess that the `---`, `+++` and
/// `rename` lines after it replace when they come.
///
/// For a file that did not move both names are the same behind their `a/` and `b/`, which
/// splits even a name with spaces at its middle; a quoted name is read by its quotes.
fn header_path(rest: &str) -> String {
    if rest.starts_with('"') {
        let second = quoted_end(rest)
            .and_then(|end| rest.get(end..))
            .unwrap_or("");
        return prefixed_name(second.trim_start(), "b/").unwrap_or_default();
    }
    let middle = rest.len().saturating_sub(1) / 2;
    match (rest.get(..middle), rest.get(middle + 1..)) {
        (Some(old), Some(new)) if old.starts_with("a/") && new.starts_with("b/") => {
            new.get(2..).unwrap_or_default().to_owned()
        }
        _ => rest
            .split_once(" b/")
            .map_or(rest, |(_, path)| path)
            .to_owned(),
    }
}

/// The byte index just after the closing quote of the quoted name `text` starts with.
fn quoted_end(text: &str) -> Option<usize> {
    let mut escaped = false;
    for (index, character) in text.char_indices().skip(1) {
        match (escaped, character) {
            (true, _) => escaped = false,
            (false, '\\') => escaped = true,
            (false, '"') => return Some(index + 1),
            (false, _) => {}
        }
    }
    None
}

/// The name in a `---` or `+++` line without its `prefix`; `None` for `/dev/null` and names
/// without the prefix. Git ends a name that has whitespace with a tab and quotes one with
/// unusual characters.
fn prefixed_name(name: &str, prefix: &str) -> Option<String> {
    unquote(name.trim_end_matches('\t'))
        .strip_prefix(prefix)
        .map(str::to_owned)
}

/// `name` with git's C-style quoting undone: a name in double quotes whose escapes are
/// `\a \b \f \n \r \t \v \\ \"` and three-digit octal bytes; any other name is returned as it is.
fn unquote(name: &str) -> String {
    let Some(inner) = name
        .strip_prefix('"')
        .and_then(|name| name.strip_suffix('"'))
    else {
        return name.to_owned();
    };
    let mut bytes = Vec::new();
    let mut rest = inner.bytes().peekable();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        match rest.next() {
            Some(digit @ b'0'..=b'3') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    match rest.next_if(u8::is_ascii_digit) {
                        Some(next) => value = value * 8 + u32::from(next - b'0'),
                        None => break,
                    }
                }
                bytes.push(u8::try_from(value).unwrap_or(b'?'));
            }
            Some(b'a') => bytes.push(7),
            Some(b'b') => bytes.push(8),
            Some(b'f') => bytes.push(12),
            Some(b'n') => bytes.push(b'\n'),
            Some(b'r') => bytes.push(b'\r'),
            Some(b't') => bytes.push(b'\t'),
            Some(b'v') => bytes.push(11),
            Some(other) => bytes.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// The first old and new line numbers of a hunk header without its leading `@@ `, as in
/// `-10,3 +10,2 @@ context`.
fn hunk_starts(header: &str) -> Option<(u32, u32)> {
    let mut words = header.split(' ');
    let start = |word: Option<&str>, marker| -> Option<u32> {
        let range = word?.strip_prefix(marker)?;
        range.split(',').next()?.parse().ok()
    };
    Some((start(words.next(), '-')?, start(words.next(), '+')?))
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    fn worktree(path: &str, head: Head, prunable: bool) -> WorktreeInfo {
        WorktreeInfo {
            path: MachinePath::local(path),
            head,
            prunable,
        }
    }

    #[test]
    fn worktrees_name_their_branch_or_detached_commit_and_skip_the_bare_repository() {
        let z = concat!(
            "worktree /repo.git\0bare\0\0",
            "worktree /repo\0HEAD abc\0branch refs/heads/main\0\0",
            "worktree /wt/detached\0HEAD def\0detached\0locked why\nnot\0\0",
            "worktree /wt/feat\0HEAD abc\0branch refs/heads/feat/x\0locked\0\0",
            "worktree /wt/gone\0HEAD abc\0branch refs/heads/gone\0prunable gitdir file points to non-existent location\0\0",
            "worktree /wt/bare-prunable\0HEAD abc\0detached\0prunable\0\0",
        );

        assert_eq!(
            parse_worktrees(z),
            [
                worktree("/repo", Head::Branch("main".into()), false),
                worktree("/wt/detached", Head::Detached("def".into()), false),
                worktree("/wt/feat", Head::Branch("feat/x".into()), false),
                worktree("/wt/gone", Head::Branch("gone".into()), true),
                worktree("/wt/bare-prunable", Head::Detached("abc".into()), true),
            ]
        );
    }

    #[test]
    fn a_record_without_a_path_or_any_output_gives_no_worktree() {
        assert_eq!(parse_worktrees(""), []);
        assert_eq!(parse_worktrees("HEAD abc\0branch refs/heads/main\0\0"), []);
    }

    #[test]
    fn branches_carry_the_remote_of_their_upstream() {
        let z = "refs/heads/main\0origin\nrefs/heads/feat/x\0\nrefs/heads/up\0upstream\n";

        assert_eq!(
            parse_branches(z),
            [
                LocalBranch {
                    name: "main".into(),
                    upstream_remote: Some("origin".into()),
                },
                LocalBranch {
                    name: "feat/x".into(),
                    upstream_remote: None,
                },
                LocalBranch {
                    name: "up".into(),
                    upstream_remote: Some("upstream".into()),
                },
            ]
        );
    }

    #[test]
    fn lines_that_are_no_local_branch_are_skipped() {
        assert_eq!(parse_branches(""), []);
        assert_eq!(parse_branches("refs/heads/main\n"), []);
        assert_eq!(parse_branches("refs/tags/v1\0\n"), []);
    }

    #[test]
    fn remote_branches_drop_the_remote_head() {
        let text = "refs/remotes/origin/HEAD\nrefs/remotes/origin/main\nrefs/remotes/origin/feat/HEAD\nrefs/remotes/up/dev\nrefs/heads/main\n";

        assert_eq!(
            parse_remote_branches(text),
            ["origin/main", "origin/feat/HEAD", "up/dev"]
        );
    }

    const MODIFY: &str = "diff --git a/src/lib.rs b/src/lib.rs
index 111..222 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,3 +10,2 @@ fn first() {
 keep
-gone
 tail
@@ -120,2 +119,3 @@ fn second() {
 before
+added one
+added two
";

    #[test]
    fn parse_diff_reads_hunks_and_line_numbers() {
        let diff = parse_diff(MODIFY);

        let [file] = diff.files.as_slice() else {
            panic!("one file, got {diff:?}");
        };
        assert_eq!(file.path, "src/lib.rs");
        assert_eq!(file.old_path, None);
        assert_eq!(file.status, FileStatus::Modified);
        assert!(!file.binary);
        assert_eq!((file.added, file.removed), (2, 1));
        assert_eq!(file.hunks.len(), 2);
        assert_eq!(file.hunks[0].header, "@@ -10,3 +10,2 @@ fn first() {");
        assert_eq!(
            file.hunks[0].lines,
            [
                line(LineKind::Context, Some(10), Some(10), "keep"),
                line(LineKind::Removed, Some(11), None, "gone"),
                line(LineKind::Context, Some(12), Some(11), "tail"),
            ]
        );
        assert_eq!(
            file.hunks[1].lines,
            [
                line(LineKind::Context, Some(120), Some(119), "before"),
                line(LineKind::Added, None, Some(120), "added one"),
                line(LineKind::Added, None, Some(121), "added two"),
            ]
        );
    }

    fn line(kind: LineKind, old: Option<u32>, new: Option<u32>, text: &str) -> DiffLine {
        DiffLine {
            kind,
            old,
            new,
            text: text.into(),
        }
    }

    #[test]
    fn parse_diff_keeps_lines_that_look_like_file_headers_inside_a_hunk() {
        let text = "diff --git a/f b/f
--- a/f
+++ b/f
@@ -1,2 +1,2 @@
--- a/not a header
+++ b/not a header
";

        let diff = parse_diff(text);

        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "f");
        assert_eq!((diff.files[0].added, diff.files[0].removed), (1, 1));
        assert_eq!(diff.files[0].hunks[0].lines[0].text, "-- a/not a header");
        assert_eq!(diff.files[0].hunks[0].lines[1].text, "++ b/not a header");
    }

    #[test]
    fn parse_diff_skips_the_no_newline_marker() {
        let text = "diff --git a/f b/f
--- a/f
+++ b/f
@@ -1 +1 @@
-old
\\ No newline at end of file
+new
";

        let diff = parse_diff(text);

        assert_eq!(diff.files[0].hunks[0].lines.len(), 2);
    }

    #[test]
    fn parse_diff_reads_a_rename() {
        let text = "diff --git a/old name.rs b/new name.rs
similarity index 90%
rename from old name.rs
rename to new name.rs
index 111..222 100644
--- a/old name.rs
+++ b/new name.rs
@@ -1 +1 @@
-a
+b
diff --git a/pure.rs b/moved.rs
similarity index 100%
rename from pure.rs
rename to moved.rs
";

        let diff = parse_diff(text);

        assert_eq!(diff.files.len(), 2);
        assert_eq!(diff.files[0].status, FileStatus::Renamed);
        assert_eq!(diff.files[0].path, "new name.rs");
        assert_eq!(diff.files[0].old_path.as_deref(), Some("old name.rs"));
        assert_eq!((diff.files[0].added, diff.files[0].removed), (1, 1));
        assert_eq!(diff.files[1].status, FileStatus::Renamed);
        assert_eq!(diff.files[1].path, "moved.rs");
        assert_eq!(diff.files[1].old_path.as_deref(), Some("pure.rs"));
        assert!(diff.files[1].hunks.is_empty());
    }

    #[test]
    fn parse_diff_reads_binary() {
        let text = "diff --git a/x b/x
index 111..222 100644
Binary files a/x and b/x differ
diff --git a/y b/y
--- a/y
+++ b/y
@@ -1 +1 @@
-a
+b
";

        let diff = parse_diff(text);

        assert_eq!(diff.files.len(), 2);
        assert_eq!(diff.files[0].path, "x");
        assert!(diff.files[0].binary);
        assert!(diff.files[0].hunks.is_empty());
        assert!(!diff.files[1].binary);
    }

    #[test]
    fn parse_diff_reads_added_and_deleted_files() {
        let text = "diff --git a/new.txt b/new.txt
new file mode 100644
index 000..111
--- /dev/null
+++ b/new.txt
@@ -0,0 +1,2 @@
+one
+two
diff --git a/old.txt b/old.txt
deleted file mode 100644
index 111..000
--- a/old.txt
+++ /dev/null
@@ -1 +0,0 @@
-bye
";

        let diff = parse_diff(text);

        assert_eq!(diff.files.len(), 2);
        assert_eq!(diff.files[0].path, "new.txt");
        assert_eq!(diff.files[0].status, FileStatus::Added);
        assert_eq!((diff.files[0].added, diff.files[0].removed), (2, 0));
        assert_eq!(diff.files[0].hunks[0].lines[1].new, Some(2));
        assert_eq!(diff.files[1].path, "old.txt");
        assert_eq!(diff.files[1].status, FileStatus::Deleted);
        assert_eq!((diff.files[1].added, diff.files[1].removed), (0, 1));
        assert_eq!(diff.files[1].hunks[0].lines[0].old, Some(1));
    }

    #[test]
    fn parse_diff_of_empty_text_is_empty() {
        assert_eq!(parse_diff(""), Diff::default());
        assert_eq!(parse_diff("noise\nmore noise\n"), Diff::default());
    }

    #[test]
    fn parse_log_reads_multiline_bodies() {
        let text = "aaa\x1ffirst\x1fAda\x1f100\x1fbody one\n\nsecond paragraph\n\x1e\n\
                    bbb\x1fsecond\x1fBob\x1f200\x1f\x1e\n";

        assert_eq!(
            parse_log(text),
            [
                CommitInfo {
                    sha: "aaa".into(),
                    subject: "first".into(),
                    body: "body one\n\nsecond paragraph".into(),
                    author: "Ada".into(),
                    time: 100,
                },
                CommitInfo {
                    sha: "bbb".into(),
                    subject: "second".into(),
                    body: String::new(),
                    author: "Bob".into(),
                    time: 200,
                },
            ]
        );
    }

    #[test]
    fn parse_log_skips_records_it_does_not_understand() {
        assert_eq!(parse_log(""), []);
        assert_eq!(
            parse_log("junk\x1e\nccc\x1fs\x1fA\x1fnot a time\x1fb\x1e"),
            []
        );
    }

    #[test]
    fn parse_diff_reads_quoted_non_ascii_paths() {
        let text = "diff --git \"a/\\303\\244.txt\" \"b/\\303\\244.txt\"
index 111..222 100644
Binary files \"a/\\303\\244.txt\" and \"b/\\303\\244.txt\" differ
diff --git \"a/q\\\"t\\t.rs\" \"b/q\\\"t\\t.rs\"
--- \"a/q\\\"t\\t.rs\"
+++ \"b/q\\\"t\\t.rs\"
@@ -1 +1 @@
-a
+b
diff --git \"a/\\303\\244\" \"b/\\303\\244 new\"
similarity index 100%
rename from \"\\303\\244\"
rename to \"\\303\\244 new\"
";

        let diff = parse_diff(text);

        let paths: Vec<_> = diff.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["\u{e4}.txt", "q\"t\t.rs", "\u{e4} new"]);
        assert!(diff.files[0].binary);
        assert_eq!(diff.files[2].old_path.as_deref(), Some("\u{e4}"));
    }

    #[test]
    fn parse_diff_names_files_with_spaces_and_b_slash_in_their_path() {
        let text = "diff --git a/a b/c b/a b/c
--- a/a b/c\t
+++ b/a b/c\t
@@ -1 +1 @@
-x
+y
diff --git a/d b/e b/d b/e
new file mode 100644
--- /dev/null
+++ b/d b/e\t
@@ -0,0 +1 @@
+z
diff --git a/f b/g b/f b/g
deleted file mode 100644
--- a/f b/g\t
+++ /dev/null
@@ -1 +0,0 @@
-w
diff --git a/h b/i b/h b/i
Binary files a/h b/i and b/h b/i differ
";

        let diff = parse_diff(text);

        let paths: Vec<_> = diff.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["a b/c", "d b/e", "f b/g", "h b/i"]);
        assert_eq!(diff.files[1].status, FileStatus::Added);
        assert_eq!(diff.files[2].status, FileStatus::Deleted);
    }

    #[test]
    fn a_header_whose_halves_do_not_both_carry_their_prefix_is_not_split() {
        // A mode-only change has no `---` and `+++` lines, so the header's guess stays.
        let text = "diff --git a/ab c/ab
old mode 100644
new mode 100755
diff --git c/ab b/ab
old mode 100644
new mode 100755
";

        let diff = parse_diff(text);

        let paths: Vec<_> = diff.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["a/ab c/ab", "ab"]);
    }

    #[test]
    fn parse_diff_trusts_the_file_header_lines_over_the_diff_line() {
        let text = "diff --git a/guess b/guess
--- a/real b/path
+++ b/real b/path
@@ -1 +1 @@
-x
+y
diff --git a/guess2 b/guess2
deleted file mode 100644
--- a/gone b/path
+++ /dev/null
@@ -1 +0,0 @@
-w
diff --git a/guess3 b/guess3
new file mode 100644
--- /dev/null
+++ b/new b/path
@@ -0,0 +1 @@
+v
";

        let diff = parse_diff(text);

        let paths: Vec<_> = diff.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, ["real b/path", "gone b/path", "new b/path"]);
    }

    #[test]
    fn unquote_reads_every_escape() {
        assert_eq!(unquote("plain"), "plain");
        assert_eq!(
            unquote("\"\\a\\b\\f\\n\\r\\t\\v\\\\\\\"\\101\""),
            "\u{7}\u{8}\u{c}\n\r\t\u{b}\\\"A"
        );
        assert_eq!(unquote("\"\\101\\102\\303\\244\""), "AB\u{e4}");
        assert_eq!(unquote("\"tail\\\""), "tail");
    }
}
