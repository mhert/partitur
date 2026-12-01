//! The [`Search`] command port over the sessions' search files.
//!
//! [`DiskSearch`] runs every query on one worker thread, named `search`, in the order the
//! queries came, so the caller never waits on the disk. Each query reads the search file of
//! every session it names and sends one [`SearchEvent::Found`] with a hit for each session
//! whose file matches, ranked and with a snippet as [`best_match`] finds them; when the
//! receiver [`DiskSearch::start`] returned is gone the event is dropped. A missing or
//! unreadable search file is skipped, and a query without a word is answered with no hits.
//!
//! A query goes over the files twice. The first pass matches the words of the query only at
//! word starts. Typos are what make matching slow, so the second pass, which also allows
//! them, runs only when the first found fewer than [`TYPO_PASS_BELOW`] sessions, and only
//! over the files the first did not find. A session the first pass found keeps the rank it
//! found there, even where a typo would have ranked a line of it higher.
//!
//! Only the newest query matters: a query whose id is below that of the newest one queued is
//! dropped unanswered, before it starts and between two files. A query that the worker cannot
//! take, because its thread did not start or has ended, is answered at once with no hits.
//! Dropping [`DiskSearch`] lets the worker finish the query it runs and joins it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use partitur_core::{Search, SearchEvent, SearchHit, SearchRequestId, SearchScope};

use crate::StatePaths;
use crate::search_match::{Query, best_match};

/// How many sessions the exact pass of a query must find for its typo pass to be left out.
pub const TYPO_PASS_BELOW: usize = 6;

/// The [`Search`] port, reading the sessions' search files on one worker thread.
#[derive(Debug)]
pub struct DiskSearch {
    latest: Arc<AtomicU64>,
    requests: Option<Sender<Request>>,
    events: UnboundedSender<SearchEvent>,
    worker: Option<JoinHandle<()>>,
}

/// A query queued for the worker.
struct Request {
    id: SearchRequestId,
    query: String,
    sessions: Vec<SearchScope>,
}

/// The work of the worker thread, handed to whatever starts that thread.
type Work = Box<dyn FnOnce() + Send>;

impl DiskSearch {
    /// Starts the port over the search files under `paths`; every outcome arrives on the
    /// returned receiver.
    pub fn start(paths: StatePaths) -> (Self, UnboundedReceiver<SearchEvent>) {
        Self::start_with(paths, |work| {
            std::thread::Builder::new()
                .name("search".to_owned())
                .spawn(work)
        })
    }

    /// Starts the port with its worker on the thread `spawn` starts.
    fn start_with(
        paths: StatePaths,
        spawn: impl FnOnce(Work) -> io::Result<JoinHandle<()>>,
    ) -> (Self, UnboundedReceiver<SearchEvent>) {
        let (events, receiver) = unbounded();
        let latest = Arc::new(AtomicU64::new(0));
        let (requests, queue) = channel();
        let work = {
            let latest = Arc::clone(&latest);
            let events = events.clone();
            Box::new(move || run(&paths, &latest, &queue, &events))
        };
        let (requests, worker) = match spawn(work) {
            Ok(worker) => (Some(requests), Some(worker)),
            Err(error) => {
                tracing::warn!(%error, "the session search did not start");
                (None, None)
            }
        };
        let port = Self {
            latest,
            requests,
            events,
            worker,
        };
        (port, receiver)
    }
}

impl Search for DiskSearch {
    fn search(&self, request: SearchRequestId, query: String, sessions: Vec<SearchScope>) {
        self.latest.fetch_max(request.0, Ordering::SeqCst);
        let queued = Request {
            id: request,
            query,
            sessions,
        };
        let taken = self
            .requests
            .as_ref()
            .is_some_and(|requests| requests.send(queued).is_ok());
        if !taken {
            // A receiver that is gone wants no more outcomes.
            let _ = self.events.unbounded_send(SearchEvent::Found {
                request,
                hits: Vec::new(),
            });
        }
    }
}

impl Drop for DiskSearch {
    fn drop(&mut self) {
        self.requests = None;
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::warn!("the session search ended in a panic");
        }
    }
}

/// The worker: answers each request `queue` brings until every sender is gone, leaving out
/// those superseded by a newer one.
fn run(
    paths: &StatePaths,
    latest: &AtomicU64,
    queue: &Receiver<Request>,
    events: &UnboundedSender<SearchEvent>,
) {
    for request in queue {
        let current = || request.id.0 >= latest.load(Ordering::SeqCst);
        if let Some(hits) = search_files(paths, &request.query, &request.sessions, current) {
            // A receiver that is gone wants no more outcomes.
            let _ = events.unbounded_send(SearchEvent::Found {
                request: request.id,
                hits,
            });
        }
    }
}

/// The hits of the query `raw` among the search files of `sessions`, or `None` once
/// `current` tells, before the search starts or between two files, that it is superseded. The
/// typo pass reads again only the files without a match in the exact pass, and only while that
/// found fewer than [`TYPO_PASS_BELOW`] sessions.
fn search_files(
    paths: &StatePaths,
    raw: &str,
    sessions: &[SearchScope],
    current: impl Fn() -> bool,
) -> Option<Vec<SearchHit>> {
    if !current() {
        return None;
    }
    let Some(query) = Query::parse(raw) else {
        return Some(Vec::new());
    };
    let mut hits = Vec::new();
    let mut rest = Vec::new();
    for scope in sessions {
        if !current() {
            return None;
        }
        match hit(paths, scope, &query, false) {
            Some(hit) => hits.push(hit),
            None => rest.push(scope),
        }
    }
    if hits.len() >= TYPO_PASS_BELOW {
        return Some(hits);
    }
    for scope in rest {
        if !current() {
            return None;
        }
        hits.extend(hit(paths, scope, &query, true));
    }
    Some(hits)
}

/// The hit of the session `scope` for `query`, with typos only where `typos` is set; `None`
/// when its search file does not match or cannot be read.
fn hit(paths: &StatePaths, scope: &SearchScope, query: &Query, typos: bool) -> Option<SearchHit> {
    let file = std::fs::read_to_string(paths.search_file(&scope.project, &scope.session)).ok()?;
    let (rank, snippet) = best_match(query, &file, typos)?;
    Some(SearchHit {
        session: scope.session.clone(),
        rank,
        snippet,
    })
}

#[cfg(test)]
mod disk_search {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::fs;
    use std::path::Path;
    use std::time::{Duration, Instant};

    use futures::StreamExt;
    use futures::executor::block_on;
    use partitur_core::{HitRank, MatchTier, ProjectId, SessionId};

    use super::*;
    use crate::SEARCH_HEADER;

    /// The next event `events` brings, failing the test once none came for ten seconds.
    fn next_event(events: &mut UnboundedReceiver<SearchEvent>) -> SearchEvent {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            assert!(Instant::now() < deadline, "no answer came");
            if let Ok(event) = events.try_recv() {
                return event;
            }
        }
    }

    /// A session of `project` whose search file holds `lines` under the header.
    fn session(data: &Path, project: &ProjectId, lines: &str) -> SearchScope {
        let scope = SearchScope {
            project: project.clone(),
            session: SessionId::new(),
        };
        let path = StatePaths::under(data).search_file(project, &scope.session);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, format!("{SEARCH_HEADER}\n{lines}")).unwrap();
        scope
    }

    /// The hits of one query of `query` over `sessions`, as the port sends them.
    fn hits(data: &Path, query: &str, sessions: Vec<SearchScope>) -> Vec<SearchHit> {
        let (search, mut events) = DiskSearch::start(StatePaths::under(data));
        search.search(SearchRequestId(3), query.to_owned(), sessions);
        let SearchEvent::Found { request, hits } = next_event(&mut events);
        assert_eq!(request, SearchRequestId(3));
        hits
    }

    #[test]
    fn finds_sessions_whose_file_matches() {
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let other = session(data.path(), &project, "U set up nginx\nA done");
        let found = session(
            data.path(),
            &project,
            "U fix cors\nA the cors headers are set",
        );

        let hits = hits(data.path(), "Cors headers", vec![other, found.clone()]);

        assert_eq!(
            hits,
            [SearchHit {
                session: found.session,
                rank: HitRank {
                    tier: MatchTier::Phrase,
                    typos: false,
                    in_prompt: false,
                },
                snippet: "the cors headers are set".into(),
            }]
        );
    }

    #[test]
    fn every_matching_session_is_a_hit() {
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let first = session(data.path(), &project, "U cors");
        let second = session(data.path(), &ProjectId::new(), "A cors");

        let mut found: Vec<SessionId> =
            hits(data.path(), "cors", vec![first.clone(), second.clone()])
                .into_iter()
                .map(|hit| hit.session)
                .collect();

        found.sort_by_key(ToString::to_string);
        let mut expected = vec![first.session, second.session];
        expected.sort_by_key(ToString::to_string);
        assert_eq!(found, expected);
    }

    #[test]
    fn typos_are_searched_while_few_sessions_match_exactly() {
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let mut sessions: Vec<SearchScope> = (0..TYPO_PASS_BELOW - 1)
            .map(|_| session(data.path(), &project, "A nginx"))
            .collect();
        let typo = session(data.path(), &project, "A nginz");
        sessions.push(typo.clone());

        let hits = hits(data.path(), "nginx", sessions);

        assert_eq!(hits.len(), TYPO_PASS_BELOW);
        let typos: Vec<&SearchHit> = hits.iter().filter(|hit| hit.rank.typos).collect();
        assert_eq!(typos.len(), 1);
        assert_eq!(typos[0].session, typo.session);
    }

    #[test]
    fn typos_are_left_out_once_enough_sessions_match_exactly() {
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let mut sessions: Vec<SearchScope> = (0..TYPO_PASS_BELOW)
            .map(|_| session(data.path(), &project, "A nginx"))
            .collect();
        sessions.push(session(data.path(), &project, "A nginz"));

        let hits = hits(data.path(), "nginx", sessions);

        assert_eq!(hits.len(), TYPO_PASS_BELOW);
        assert!(hits.iter().all(|hit| !hit.rank.typos));
    }

    #[test]
    fn a_session_found_exactly_keeps_its_exact_rank() {
        let data = tempfile::tempdir().unwrap();
        let scope = session(
            data.path(),
            &ProjectId::new(),
            "A cors\nA nginx\nA cosr nginx",
        );

        let hits = hits(data.path(), "cors nginx", vec![scope]);

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].rank.tier, MatchTier::Spread);
        assert!(!hits[0].rank.typos);
    }

    #[test]
    fn a_missing_file_is_skipped() {
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let missing = SearchScope {
            project: project.clone(),
            session: SessionId::new(),
        };
        let found = session(data.path(), &project, "A cors");
        // A folder where the file should be cannot be read.
        let unreadable = SearchScope {
            project: project.clone(),
            session: SessionId::new(),
        };
        fs::create_dir_all(
            StatePaths::under(data.path()).search_file(&project, &unreadable.session),
        )
        .unwrap();

        let hits = hits(
            data.path(),
            "cors",
            vec![missing, unreadable, found.clone()],
        );

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session, found.session);
    }

    #[test]
    fn a_query_without_words_answers_no_hits() {
        let data = tempfile::tempdir().unwrap();
        let scope = session(data.path(), &ProjectId::new(), "A -- cors --");

        assert_eq!(hits(data.path(), " -- ", vec![scope]), []);
    }

    #[test]
    fn a_newer_request_supersedes_an_older_one() {
        let data = tempfile::tempdir().unwrap();
        let scope = session(data.path(), &ProjectId::new(), "A cors");
        let (gate, held) = channel::<()>();
        let (search, mut events) = DiskSearch::start_with(StatePaths::under(data.path()), |work| {
            std::thread::Builder::new().spawn(move || {
                held.recv().unwrap();
                work();
            })
        });

        search.search(SearchRequestId(1), "cors".into(), vec![scope.clone()]);
        search.search(SearchRequestId(2), "cors".into(), vec![scope]);
        gate.send(()).unwrap();
        drop(search);

        let SearchEvent::Found { request, hits } = next_event(&mut events);
        assert_eq!(request, SearchRequestId(2));
        assert_eq!(hits.len(), 1);
        assert!(block_on(events.next()).is_none());
    }

    #[test]
    fn a_request_superseded_between_files_is_dropped() {
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let sessions = vec![
            session(data.path(), &project, "A cors"),
            session(data.path(), &project, "A cors"),
        ];
        let paths = StatePaths::under(data.path());
        let checks = std::cell::Cell::new(0);
        let current = || {
            checks.set(checks.get() + 1);
            checks.get() < 3
        };

        assert_eq!(search_files(&paths, "cors", &sessions, current), None);
        assert_eq!(checks.get(), 3);

        // Between two files of the typo pass too.
        let typos = vec![
            session(data.path(), &project, "A cosr"),
            session(data.path(), &project, "A cosr"),
        ];
        checks.set(0);
        let current = || {
            checks.set(checks.get() + 1);
            checks.get() < 5
        };
        assert_eq!(search_files(&paths, "cors", &typos, current), None);
        assert_eq!(checks.get(), 5);
        assert_eq!(
            search_files(&paths, "cors", &typos, || true).map(|hits| hits.len()),
            Some(2)
        );
        assert_eq!(
            search_files(&paths, "cors", &sessions, || true).map(|hits| hits.len()),
            Some(2)
        );
    }

    #[test]
    fn a_request_the_worker_cannot_take_answers_no_hits() {
        let data = tempfile::tempdir().unwrap();
        let scope = session(data.path(), &ProjectId::new(), "A cors");
        let (search, mut events) = DiskSearch::start_with(StatePaths::under(data.path()), |_| {
            Err(io::Error::other("no threads"))
        });

        search.search(SearchRequestId(5), "cors".into(), vec![scope]);

        assert_eq!(
            next_event(&mut events),
            SearchEvent::Found {
                request: SearchRequestId(5),
                hits: Vec::new(),
            }
        );
    }

    #[test]
    fn an_answer_nobody_waits_for_is_dropped() {
        let data = tempfile::tempdir().unwrap();
        let scope = session(data.path(), &ProjectId::new(), "A cors");
        let (search, events) = DiskSearch::start(StatePaths::under(data.path()));
        drop(events);

        search.search(SearchRequestId(1), "cors".into(), vec![scope]);
        drop(search);
    }

    #[test]
    fn dropping_joins_the_worker() {
        let data = tempfile::tempdir().unwrap();
        let (finished, done) = channel::<()>();
        let (search, _events) = DiskSearch::start_with(StatePaths::under(data.path()), |work| {
            std::thread::Builder::new().spawn(move || {
                work();
                std::thread::sleep(Duration::from_millis(50));
                finished.send(()).unwrap();
            })
        });

        drop(search);

        assert_eq!(done.try_recv(), Ok(()));
    }

    #[test]
    fn a_worker_that_panicked_is_joined_all_the_same() {
        let data = tempfile::tempdir().unwrap();
        let (search, mut events) = DiskSearch::start_with(StatePaths::under(data.path()), |_| {
            std::thread::Builder::new().spawn(|| panic!("the worker broke"))
        });
        while !search.worker.as_ref().unwrap().is_finished() {
            std::thread::sleep(Duration::from_millis(1));
        }

        search.search(SearchRequestId(6), "cors".into(), Vec::new());
        drop(search);

        assert_eq!(
            next_event(&mut events),
            SearchEvent::Found {
                request: SearchRequestId(6),
                hits: Vec::new(),
            }
        );
    }

    /// A pseudo-random number generator that is the same on every run.
    struct Lcg(u64);

    impl Lcg {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(self.0 >> 33).unwrap() % bound
        }
    }

    /// Times a search over 50 MB in 1000 files with `PARTITUR_SEARCH_SPEED=1` (run it with
    /// `--release`), and otherwise runs the same over a small corpus.
    #[test]
    fn search_speed_over_50_mb() {
        let measured = std::env::var_os("PARTITUR_SEARCH_SPEED").is_some();
        // Files, bytes per file and words: a small corpus, and the measured one.
        let scales: [(usize, usize, usize); 2] = [(20, 2_000, 40), (1000, 50_000, 4000)];
        let (files, size, words) = scales[usize::from(measured)];
        let data = tempfile::tempdir().unwrap();
        let project = ProjectId::new();
        let mut random = Lcg(7);
        let vocabulary: Vec<String> = (0..words)
            .map(|_| {
                let length = 2 + random.below(10);
                (0..length)
                    .map(|_| char::from(b'a' + u8::try_from(random.below(26)).unwrap()))
                    .collect()
            })
            .collect();
        let (common, other) = (&vocabulary[17], &vocabulary[21]);
        let mut sessions = Vec::new();
        let mut total = 0;
        for file in 0..files {
            let mut lines = String::new();
            while lines.len() < size {
                let kind = if random.below(3) == 0 { 'U' } else { 'A' };
                let target = 50 + random.below(350);
                let mut line = format!("{kind} ");
                // A rare word: in the first line of every 200th file.
                line.push_str(if file % 200 == 0 && lines.is_empty() {
                    "kubernetes "
                } else {
                    ""
                });
                while line.len() < target {
                    line.push_str(&vocabulary[random.below(vocabulary.len())]);
                    line.push(if random.below(12) == 0 { ',' } else { ' ' });
                }
                lines.push_str(line.trim_end());
                lines.push('\n');
            }
            total += lines.len();
            sessions.push(session(data.path(), &project, &lines));
        }
        let (search, mut events) = DiskSearch::start(StatePaths::under(data.path()));
        let mut round_trip = |request: u64, query: String| {
            let started = Instant::now();
            search.search(SearchRequestId(request), query.clone(), sessions.clone());
            let SearchEvent::Found { hits, .. } = next_event(&mut events);
            let took = started.elapsed();
            eprintln!(
                "searched {total} bytes in {files} files for {query:?}: {} hits in {took:?}",
                hits.len()
            );
            (hits.len(), took)
        };

        // A rare word with a typo, which the exact pass finds nowhere.
        let (rare_hits, rare_took) = round_trip(1, format!("{common} kubrenetes"));
        // Two common words, which leave the typo pass out.
        let (common_hits, common_took) = round_trip(2, format!("{common} {other}"));

        assert!(rare_hits > 0, "no hits");
        assert!(common_hits >= TYPO_PASS_BELOW, "{common_hits} hits");
        assert!(rare_took < Duration::from_millis(200), "took {rare_took:?}");
        assert!(
            common_took < Duration::from_millis(200),
            "took {common_took:?}"
        );
    }
}
