//! Parsed Markdown for the agent's answers, kept between frames and fed incrementally.
//!
//! Parsing happens when the transcript changes, never while drawing: the update logic calls
//! [`MarkdownCache::sync`] after every backend event and session switch, and the view only
//! reads [`MarkdownCache::items`]. Before parsing, an answer's bare URLs and existing paths
//! become links ([`linkify`]); whether a path exists is asked off the update loop, through
//! [`MarkdownCache::take_checks`] and [`MarkdownCache::record`], and answered once per
//! session.

use std::collections::HashMap;
use std::path::PathBuf;

use iced::widget::markdown;
use partitur_core::{Entry, MachinePath, SessionId, SessionViewModel, Status, linkify};

/// The parsed Markdown of every agent answer seen so far, by session and entry index.
#[derive(Debug, Default)]
pub struct MarkdownCache {
    sessions: HashMap<SessionId, Session>,
}

/// One session's parsed answers and what is known about the paths they name.
#[derive(Debug, Default)]
struct Session {
    /// The folder relative paths in the answers are read from, once synced.
    cwd: Option<MachinePath>,
    /// The parsed answers by entry index.
    answers: HashMap<usize, Parsed>,
    /// Every path an answer named, as written, with whether it exists once known.
    checks: HashMap<PathBuf, Check>,
    /// The paths seen but not yet handed out by [`MarkdownCache::take_checks`].
    asks: Vec<PathBuf>,
    /// The home folder of the session's machine, as it was last known.
    home: Option<MachinePath>,
    /// Counts the existence answers recorded and the home folders learned, so an answer linked
    /// before the latest one is linked again.
    generation: u64,
}

/// Whether a path exists, as far as the cache knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Check {
    /// The question is out; the path stays text until it is answered.
    Pending,
    /// The answer: whether the path exists.
    Known(bool),
}

/// One answer's Markdown and what it was made from.
#[derive(Debug, Default)]
struct Parsed {
    /// The answer's length, whether it was complete and the session's generation when it was
    /// last linked, or none before the first time.
    seen: Option<(usize, bool, u64)>,
    /// The linked text pushed into `content` so far.
    pushed: String,
    content: markdown::Content,
    /// How often the answer was parsed afresh.
    #[cfg(test)]
    restarts: usize,
}

impl MarkdownCache {
    /// Brings the session's answers up to date with `model`'s entries, `home` standing in
    /// for a leading `~` in the paths they name. The home folder of a host is known once it is
    /// connected, which links the answers again, and is kept after the connection is lost.
    ///
    /// An answer is complete unless it is the last entry of a running session; of an
    /// incomplete one, the word or code span that reaches its end is held back until more
    /// follows, so a link completing never changes text already pushed. An answer is linked again only when its length, its completeness or what is
    /// known about the session's paths changed. When the linked text extends what was
    /// pushed into its Markdown, only the difference is pushed; otherwise it is parsed
    /// afresh. A path whose existence is not known yet stays text and is remembered for
    /// [`MarkdownCache::take_checks`].
    ///
    /// # Examples
    ///
    /// ```
    /// use partitur_core::testing::single_claude;
    /// use partitur_core::{Entry, MachinePath, SessionId, SessionViewModel, Status};
    /// use partitur_iced::bench::MarkdownCache;
    ///
    /// let (backends, backend) = single_claude();
    /// let session = SessionId::new();
    /// let entries = [Entry::Agent("Hello **world**".into())];
    /// let model = SessionViewModel {
    ///     id: session.clone(),
    ///     breadcrumb: Vec::new(),
    ///     status: Status::Running,
    ///     background: 0,
    ///     attention: false,
    ///     delegated: false,
    ///     awaits_review: false,
    ///     orchestrator: false,
    ///     children: Vec::new(),
    ///     repositories: Vec::new(),
    ///     entries: &entries,
    ///     revision: 1,
    ///     usage: None,
    ///     model: None,
    ///     effort: None,
    ///     auto_allow: false,
    ///     resumable: false,
    ///     review: partitur_core::ReviewMode::None,
    ///     backends,
    ///     backend,
    ///     cwd: MachinePath::local("/work"),
    ///     archived: None,
    ///     child_defaults: None,
    ///     siblings: None,
    ///     approval: None,
    ///     workflow: None,
    ///     child_permissions: Vec::new(),
    ///     resolving_permissions: Vec::new(),
    ///     checking_commands: Vec::new(),
    ///     attachment_dir: None,
    ///     away: None,
    ///     loading: false,
    ///     load_failed: false,
    /// };
    ///
    /// let mut cache = MarkdownCache::default();
    /// cache.sync(&model, None);
    /// assert_eq!(cache.items(&session, 0).map(<[_]>::len), Some(1));
    /// ```
    pub fn sync(&mut self, model: &SessionViewModel<'_>, home: Option<&MachinePath>) {
        let session = self.sessions.entry(model.id.clone()).or_default();
        session.cwd = Some(model.cwd.clone());
        if home.is_some() && session.home.as_ref() != home {
            session.home = home.cloned();
            session.generation += 1;
        }
        let Session {
            answers,
            checks,
            asks,
            home,
            generation,
            ..
        } = session;
        let last = model.entries.len().saturating_sub(1);
        for (index, entry) in model.entries.iter().enumerate() {
            let Entry::Agent(text) = entry else {
                continue;
            };
            let complete = index != last || model.status != Status::Running;
            let seen = Some((text.len(), complete, *generation));
            let parsed = answers.entry(index).or_default();
            if parsed.seen == seen {
                continue;
            }
            parsed.seen = seen;
            let linked = linkify(
                text,
                complete,
                home.as_ref(),
                &mut |path| match checks.get(path) {
                    Some(Check::Known(exists)) => Some(*exists),
                    Some(Check::Pending) => None,
                    None => {
                        checks.insert(path.to_path_buf(), Check::Pending);
                        asks.push(path.to_path_buf());
                        None
                    }
                },
            );
            parsed.catch_up(linked);
        }
    }

    /// The paths answers named whose existence nobody was asked about yet, each with its
    /// session and the places to look for it: the path read from the session's folder.
    pub fn take_checks(&mut self) -> Vec<(SessionId, PathBuf, Vec<MachinePath>)> {
        self.sessions
            .iter_mut()
            .flat_map(|(id, session)| {
                let cwd = &session.cwd;
                session.asks.drain(..).map(move |path| {
                    let candidates = cwd.iter().map(|cwd| cwd.join(&path)).collect();
                    (id.clone(), path, candidates)
                })
            })
            .collect()
    }

    /// Records whether `path`, as an answer of `session` wrote it, exists, so the session's
    /// answers are linked again on the next [`MarkdownCache::sync`]. An answer for a session
    /// that was forgotten meanwhile is dropped.
    pub fn record(&mut self, session: &SessionId, path: PathBuf, exists: bool) {
        if let Some(session) = self.sessions.get_mut(session) {
            session.checks.insert(path, Check::Known(exists));
            session.generation += 1;
        }
    }

    /// The parsed answer at `index` in the session's entries, if it was synced.
    pub fn items(&self, session: &SessionId, index: usize) -> Option<&[markdown::Item]> {
        let parsed = self.sessions.get(session)?.answers.get(&index)?;
        Some(parsed.content.items())
    }

    /// Drops everything parsed and known about paths for `session`, for a session that no
    /// longer exists or whose paths are to be checked anew.
    pub fn forget(&mut self, session: &SessionId) {
        self.sessions.remove(session);
    }

    /// How many bytes of linked text the answer at `index` has pushed into its Markdown.
    #[cfg(test)]
    fn pushed_len(&self, session: &SessionId, index: usize) -> Option<usize> {
        Some(
            self.sessions
                .get(session)?
                .answers
                .get(&index)?
                .pushed
                .len(),
        )
    }

    /// How often the answer at `index` was parsed afresh.
    #[cfg(test)]
    fn restarts(&self, session: &SessionId, index: usize) -> Option<usize> {
        Some(self.sessions.get(session)?.answers.get(&index)?.restarts)
    }
}

impl Parsed {
    /// Pushes the part of `linked` after the text already pushed, or starts over when
    /// `linked` does not extend it.
    fn catch_up(&mut self, linked: String) {
        if let Some(rest) = linked.strip_prefix(self.pushed.as_str()) {
            if !rest.is_empty() {
                self.content.push_str(rest);
                self.pushed = linked;
            }
            return;
        }
        self.content = markdown::Content::parse(&linked);
        self.pushed = linked;
        #[cfg(test)]
        {
            self.restarts += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use partitur_core::testing::at;
    use std::path::PathBuf;

    use iced::widget::markdown;
    use partitur_core::testing::single_claude;
    use partitur_core::{Entry, SessionId, SessionViewModel, Status};

    use super::*;
    use crate::{style, theme};

    fn model<'a>(session: &SessionId, entries: &'a [Entry]) -> SessionViewModel<'a> {
        let (backends, backend) = single_claude();
        SessionViewModel {
            id: session.clone(),
            breadcrumb: Vec::new(),
            status: Status::Running,
            background: 0,
            attention: false,
            delegated: false,
            awaits_review: false,
            orchestrator: false,
            children: Vec::new(),
            repositories: Vec::new(),
            entries,
            revision: 0,
            usage: None,
            model: None,
            effort: None,
            auto_allow: false,
            resumable: false,
            review: partitur_core::ReviewMode::None,
            backends,
            backend,
            cwd: at("/work"),
            archived: None,
            child_defaults: None,
            siblings: None,
            approval: None,
            workflow: None,
            child_permissions: Vec::new(),
            resolving_permissions: Vec::new(),
            checking_commands: Vec::new(),
            attachment_dir: None,
            away: None,
            loading: false,
            load_failed: false,
        }
    }

    /// The text of the single paragraph `items` hold.
    fn paragraph(items: &[markdown::Item]) -> String {
        let [markdown::Item::Paragraph(text)] = items else {
            panic!("expected one paragraph, got {items:?}");
        };
        crate::prose::Ink(&theme::DARK)
            .spans(text, style::markdown())
            .iter()
            .map(|span| span.text.as_ref())
            .collect()
    }

    /// The link targets of every paragraph in `items`, in order.
    fn link_targets(items: &[markdown::Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                markdown::Item::Paragraph(text) => Some(text),
                _ => None,
            })
            .flat_map(|text| {
                crate::prose::Ink(&theme::DARK)
                    .spans(text, style::markdown())
                    .iter()
                    .filter_map(|span| span.link.clone())
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    /// The text of every paragraph in `items`, in order.
    fn texts(items: &[markdown::Item]) -> Vec<String> {
        items
            .iter()
            .filter_map(|item| match item {
                markdown::Item::Paragraph(text) => Some(
                    crate::prose::Ink(&theme::DARK)
                        .spans(text, style::markdown())
                        .iter()
                        .map(|span| span.text.as_ref())
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sync_parses_incrementally_and_never_reparses_the_prefix() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();

        cache.sync(
            &model(&session, &[Entry::user("hi"), Entry::Agent("Hel".into())]),
            None,
        );
        // A word that may still grow is held back.
        assert_eq!(cache.pushed_len(&session, 1), Some(0));

        cache.sync(
            &model(
                &session,
                &[Entry::user("hi"), Entry::Agent("Hello **w**\n".into())],
            ),
            None,
        );
        assert_eq!(cache.pushed_len(&session, 1), Some(12));
        assert_eq!(cache.restarts(&session, 1), Some(0));
        assert_eq!(paragraph(cache.items(&session, 1).unwrap()), "Hello w");
        assert!(cache.items(&session, 0).is_none());
    }

    #[test]
    fn sync_with_a_shorter_text_restarts_the_entry() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        cache.sync(
            &model(&session, &[Entry::Agent("Hello world".into())]),
            None,
        );

        cache.sync(&model(&session, &[Entry::Agent("Bye\n".into())]), None);

        assert_eq!(cache.pushed_len(&session, 0), Some(4));
        assert_eq!(cache.restarts(&session, 0), Some(1));
        assert_eq!(paragraph(cache.items(&session, 0).unwrap()), "Bye");
    }

    #[test]
    fn an_unchanged_answer_is_not_linked_again() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        let entries = [Entry::Agent("edit src/a.rs now".into())];
        cache.sync(&model(&session, &entries), None);
        cache.take_checks();
        // Linking the answer again would ask for the path anew once its pending mark is gone.
        cache.sessions.get_mut(&session).unwrap().checks.clear();

        cache.sync(&model(&session, &entries), None);

        assert!(cache.take_checks().is_empty());
    }

    #[test]
    fn forget_drops_only_that_sessions_entries() {
        let (one, two) = (SessionId::new(), SessionId::new());
        let mut cache = MarkdownCache::default();
        cache.sync(&model(&one, &[Entry::Agent("one\n".into())]), None);
        cache.sync(&model(&two, &[Entry::Agent("two\n".into())]), None);

        cache.forget(&one);

        assert!(cache.items(&one, 0).is_none());
        assert_eq!(paragraph(cache.items(&two, 0).unwrap()), "two");
    }

    #[test]
    fn forget_drops_the_sessions_existence_answers() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        let entries = [Entry::Agent("edit src/a.rs now".into())];
        cache.sync(&model(&session, &entries), None);
        cache.take_checks();
        cache.record(&session, PathBuf::from("src/a.rs"), true);

        cache.forget(&session);
        cache.sync(&model(&session, &entries), None);

        assert_eq!(cache.take_checks().len(), 1);
        assert!(link_targets(cache.items(&session, 0).unwrap()).is_empty());
    }

    #[test]
    fn a_bare_url_in_an_answer_is_a_link() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();

        cache.sync(
            &model(&session, &[Entry::Agent("see https://x.com now".into())]),
            None,
        );

        assert_eq!(
            link_targets(cache.items(&session, 0).unwrap()),
            ["https://x.com"]
        );
    }

    #[test]
    fn an_unknown_path_is_asked_for_once_and_linked_when_it_exists() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        let entries = [Entry::Agent("edit src/a.rs now".into())];

        cache.sync(&model(&session, &entries), None);

        assert_eq!(
            cache.take_checks(),
            [(
                session.clone(),
                PathBuf::from("src/a.rs"),
                vec![at("/work/src/a.rs")]
            )]
        );
        assert!(cache.take_checks().is_empty());
        assert!(link_targets(cache.items(&session, 0).unwrap()).is_empty());

        cache.record(&session, PathBuf::from("src/a.rs"), true);
        cache.sync(&model(&session, &entries), None);

        assert_eq!(
            link_targets(cache.items(&session, 0).unwrap()),
            ["src/a.rs"]
        );
        assert!(cache.take_checks().is_empty());
    }

    #[test]
    fn a_path_that_does_not_exist_stays_text() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        let entries = [Entry::Agent("edit src/a.rs now".into())];
        cache.sync(&model(&session, &entries), None);
        cache.take_checks();

        cache.record(&session, PathBuf::from("src/a.rs"), false);
        cache.sync(&model(&session, &entries), None);

        assert!(link_targets(cache.items(&session, 0).unwrap()).is_empty());
        assert!(cache.take_checks().is_empty());
    }

    #[test]
    fn an_answer_is_linked_again_once_the_home_folder_is_known() {
        let session = SessionId::new();
        let entries = [Entry::Agent("see ~/notes.md now".into())];
        let mut cache = MarkdownCache::default();
        cache.sync(&model(&session, &entries), None);
        // Until then the `~` is a folder like any other.
        assert_eq!(cache.take_checks()[0].1, PathBuf::from("~/notes.md"));

        let home = at("/home/me");
        cache.sync(&model(&session, &entries), Some(&home));

        let asked = cache.take_checks();
        assert_eq!(asked.len(), 1);
        let path = asked[0].1.clone();
        assert_eq!(path, PathBuf::from("/home/me").join("notes.md"));
        cache.record(&session, path, true);
        cache.sync(&model(&session, &entries), Some(&home));
        let linked = cache.pushed_len(&session, 0);

        // It stays linked while the machine is away.
        cache.sync(&model(&session, &entries), None);
        assert_eq!(cache.pushed_len(&session, 0), linked);
        assert!(linked.unwrap() > "see ~/notes.md now".len());
    }

    #[test]
    fn an_answer_for_a_forgotten_session_is_dropped() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();

        cache.record(&session, PathBuf::from("src/a.rs"), true);

        assert!(cache.sessions.is_empty());
    }

    #[test]
    fn a_check_landing_after_more_text_reparses_once() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        cache.sync(
            &model(&session, &[Entry::Agent("edit src/a.rs now".into())]),
            None,
        );
        cache.take_checks();
        let grown = [Entry::Agent("edit src/a.rs now\n\nmore\n".into())];
        cache.sync(&model(&session, &grown), None);

        cache.record(&session, PathBuf::from("src/a.rs"), true);
        cache.sync(&model(&session, &grown), None);

        let items = cache.items(&session, 0).unwrap();
        assert_eq!(texts(items), ["edit src/a.rs now", "more"]);
        assert_eq!(link_targets(items), ["src/a.rs"]);
        assert_eq!(cache.restarts(&session, 0), Some(1));
    }

    #[test]
    fn a_url_at_the_end_of_a_running_answer_waits() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        let entries = [Entry::Agent("see https://x.co".into())];
        let mut running = model(&session, &entries);
        running.status = Status::Running;

        cache.sync(&running, None);
        assert!(link_targets(cache.items(&session, 0).unwrap()).is_empty());

        let mut idle = model(&session, &entries);
        idle.status = Status::Idle;
        cache.sync(&idle, None);
        assert_eq!(
            link_targets(cache.items(&session, 0).unwrap()),
            ["https://x.co"]
        );
    }

    #[test]
    fn links_appearing_while_an_answer_streams_never_reparse_it() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();
        cache.sync(&model(&session, &[Entry::Agent(String::new())]), None);
        cache.record(&session, PathBuf::from("src/a.rs"), true);
        let chunks = [
            "se",
            "e htt",
            "ps://x.c",
            "om/a an",
            "d src/a",
            ".r",
            "s or `src/",
            "a.rs:4",
            "` no",
            "w.",
        ];

        let mut text = String::new();
        for chunk in chunks {
            text.push_str(chunk);
            cache.sync(&model(&session, &[Entry::Agent(text.clone())]), None);
        }
        let entries = [Entry::Agent(text)];
        let mut idle = model(&session, &entries);
        idle.status = Status::Idle;
        cache.sync(&idle, None);

        let items = cache.items(&session, 0).unwrap();
        assert_eq!(
            texts(items),
            ["see https://x.com/a and src/a.rs or src/a.rs:4 now."]
        );
        assert_eq!(
            link_targets(items),
            ["https://x.com/a", "src/a.rs", "src/a.rs:4"]
        );
        assert_eq!(cache.restarts(&session, 0), Some(0));
    }

    #[test]
    fn only_the_last_answer_of_a_running_session_is_incomplete() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();

        cache.sync(
            &model(
                &session,
                &[
                    Entry::Agent("see https://x.co".into()),
                    Entry::Agent("see https://y.co".into()),
                ],
            ),
            None,
        );

        assert_eq!(
            link_targets(cache.items(&session, 0).unwrap()),
            ["https://x.co"]
        );
        assert!(link_targets(cache.items(&session, 1).unwrap()).is_empty());
    }

    #[test]
    fn a_home_path_is_asked_for_expanded() {
        let session = SessionId::new();
        let mut cache = MarkdownCache::default();

        cache.sync(
            &model(&session, &[Entry::Agent("see ~/notes.md now".into())]),
            Some(&at("/home/me")),
        );

        assert_eq!(
            cache.take_checks(),
            [(
                session.clone(),
                PathBuf::from("/home/me/notes.md"),
                vec![at("/home/me/notes.md")]
            )]
        );
    }
}
