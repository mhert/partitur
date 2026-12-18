//! The table of known read-only commands: a simple command passes only when its program is
//! listed and none of its words is one that makes the program write, run another program or
//! change something outside the machine.
//!
//! The table is a `match` on the program name with one function per family of programs. A
//! program, subcommand or flag that is not listed is not allowed: doubt refuses.

/// True when the table allows the simple command `words`.
pub(crate) fn built_in(words: &[String]) -> bool {
    let Some((program, args)) = words.split_first() else {
        return false;
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match program.as_str() {
        "ls" | "cat" | "head" | "tail" | "wc" | "stat" | "pwd" | "realpath" | "basename"
        | "dirname" | "du" | "df" | "grep" | "cut" | "tr" | "jq" | "column" | "diff" | "echo"
        | "printf" => true,
        "file" => file(&args),
        "tree" => tree(&args),
        "rg" => rg(&args),
        "find" => find(&args),
        "fd" => fd(&args),
        "sort" => sort(&args),
        "uniq" => uniq(&args),
        "git" => git(&args),
        "gh" => gh(&args),
        _ => false,
    }
}

/// True when `word` is a long option that `full` starts with, as a program that accepts
/// abbreviated long options would read it (`--out` and `--output=x` for `output`).
fn long_option(word: &str, full: &str) -> bool {
    word.strip_prefix("--")
        .and_then(|rest| rest.split('=').next())
        .is_some_and(|name| !name.is_empty() && full.starts_with(name))
}

/// True when `word` is a cluster of short options (`-ro`) that holds one of `letters`.
fn short_cluster(word: &str, letters: &[char]) -> bool {
    word.strip_prefix('-')
        .is_some_and(|rest| !rest.starts_with('-') && rest.chars().any(|c| letters.contains(&c)))
}

/// `file -C` writes a compiled magic file.
fn file(args: &[&str]) -> bool {
    !args
        .iter()
        .any(|a| short_cluster(a, &['C']) || long_option(a, "compile"))
}

/// `tree` has options that write files (`-o`, `-R`, `-H`) or read a list (`--fromfile`), so
/// only a short list of its display options passes, and the value words of `-L`, `-I`, `-P`.
fn tree(args: &[&str]) -> bool {
    let mut rest = args;
    while let [word, tail @ ..] = rest {
        rest = tail;
        match *word {
            "-L" | "-I" | "-P" => {
                let [_value, tail @ ..] = rest else {
                    return false;
                };
                rest = tail;
            }
            "-a" | "-d" | "-f" | "-i" | "-s" | "-h" | "-D" | "-C" | "-n" | "--dirsfirst"
            | "--noreport" | "--gitignore" => {}
            w if w.starts_with('-') => return false,
            _ => {}
        }
    }
    true
}

/// `rg --pre` and `--hostname-bin` run a program.
fn rg(args: &[&str]) -> bool {
    !args
        .iter()
        .any(|a| long_option(a, "pre") || long_option(a, "hostname-bin"))
}

/// `find` can delete, run programs and write files through these tests and actions.
fn find(args: &[&str]) -> bool {
    !args.iter().any(|a| {
        matches!(*a, "-delete" | "-exec" | "-execdir" | "-ok" | "-okdir")
            || a.starts_with("-fprint")
            || a.starts_with("-fls")
    })
}

/// `fd -x` and `-X` run a program for each match.
fn fd(args: &[&str]) -> bool {
    !args.iter().any(|a| {
        short_cluster(a, &['x', 'X']) || long_option(a, "exec") || long_option(a, "exec-batch")
    })
}

/// `sort -o` writes a file, `--compress-program` runs a program and `-T` chooses where it
/// writes temporary files.
fn sort(args: &[&str]) -> bool {
    !args.iter().any(|a| {
        short_cluster(a, &['o', 'T'])
            || long_option(a, "output")
            || long_option(a, "compress-program")
            || long_option(a, "temporary-directory")
    })
}

/// `uniq` reads an input file and writes to a second file argument, so one file at most.
fn uniq(args: &[&str]) -> bool {
    !args.contains(&"--")
        && args
            .iter()
            .filter(|a| !a.starts_with('-') || **a == "-")
            .count()
            <= 1
}

/// The words of a git command after its leading `--no-pager`, subcommand first. `-C <path>`
/// is not skipped: it could run a repository planted elsewhere with its configured programs.
fn git_subcommand<'a>(mut rest: &'a [&'a str]) -> &'a [&'a str] {
    while let ["--no-pager", tail @ ..] = rest {
        rest = tail;
    }
    rest
}

fn git(args: &[&str]) -> bool {
    let [sub, rest @ ..] = git_subcommand(args) else {
        return false;
    };
    match *sub {
        "status" | "log" | "show" | "diff" | "blame" | "rev-parse" | "ls-files" | "ls-tree"
        | "cat-file" | "describe" | "shortlog" => git_reading(rest),
        "branch" => git_branch(rest),
        "tag" => git_tag(rest),
        "remote" => rest.iter().all(|a| matches!(*a, "-v" | "--verbose")),
        "worktree" => matches!(
            rest,
            ["list", tail @ ..] if tail.iter().all(|a| matches!(*a, "--porcelain" | "-v" | "--verbose" | "-z"))
        ),
        _ => false,
    }
}

/// The read-only subcommands take any arguments but ones that write a file (`--output`) or
/// run a configured program (`--ext-diff`).
fn git_reading(rest: &[&str]) -> bool {
    !rest
        .iter()
        .any(|a| long_option(a, "output") || long_option(a, "ext-diff"))
}

/// `git branch` lists only: known listing flags, and names only as patterns of `--list`.
fn git_branch(rest: &[&str]) -> bool {
    let list = rest.contains(&"--list");
    rest.iter().all(|a| {
        if a.starts_with('-') {
            matches!(
                *a,
                "-a" | "-r"
                    | "-v"
                    | "-vv"
                    | "--all"
                    | "--remotes"
                    | "--verbose"
                    | "--show-current"
                    | "--list"
                    | "--no-color"
                    | "--color"
                    | "--no-column"
                    | "--column"
            ) || a.starts_with("--sort=")
                || a.starts_with("--format=")
        } else {
            list
        }
    })
}

/// `git tag` lists only: known listing flags, and names only as patterns of `-l`/`--list`.
fn git_tag(rest: &[&str]) -> bool {
    let list = rest.iter().any(|a| matches!(*a, "-l" | "--list"));
    rest.iter().all(|a| {
        if a.starts_with('-') {
            matches!(
                *a,
                "-l" | "--list"
                    | "-n"
                    | "-i"
                    | "--ignore-case"
                    | "--no-color"
                    | "--color"
                    | "--no-column"
                    | "--column"
            ) || a
                .strip_prefix("-n")
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
                || a.starts_with("--sort=")
                || a.starts_with("--format=")
        } else {
            list
        }
    })
}

fn gh(args: &[&str]) -> bool {
    match args {
        ["issue", "view" | "list" | "status", ..]
        | ["pr", "view" | "list" | "status" | "diff" | "checks", ..]
        | ["repo", "view", ..]
        | ["release" | "run", "view" | "list", ..] => true,
        ["api", rest @ ..] => gh_api(rest),
        _ => false,
    }
}

/// `gh api` reads: one endpoint and only the flags that keep it a plain GET.
fn gh_api(rest: &[&str]) -> bool {
    let mut endpoints = 0;
    let mut rest = rest;
    while let [word, tail @ ..] = rest {
        rest = tail;
        match *word {
            "--paginate" => {}
            "--jq" | "-q" => {
                let [_expr, tail @ ..] = rest else {
                    return false;
                };
                rest = tail;
            }
            "-H" => {
                let [header, tail @ ..] = rest else {
                    return false;
                };
                if header.to_ascii_lowercase().contains("override") {
                    return false;
                }
                rest = tail;
            }
            "-X" | "--method" => {
                let ["GET", tail @ ..] = rest else {
                    return false;
                };
                rest = tail;
            }
            w if w.starts_with('-') || w == "graphql" => return false,
            _ => endpoints += 1,
        }
    }
    endpoints == 1
}
