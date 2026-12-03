//! The ranking behind the search panel: which sessions of the project tree a search lists, and
//! in what order.
//!
//! [`JumpModel::build`] walks every live session of every project in the tree's order, each
//! followed by the sessions spawned from it, and, when asked, the archived ones the same way
//! after them. A session is listed when the query's characters appear in order in its title,
//! project, repository and parent's title, whatever their case; an empty query lists every
//! session. Live sessions come before archived ones, then sessions waiting for the user, then
//! running ones, then failed, interrupted and idle ones, and done ones and those waiting for
//! their orchestrator last. Among sessions that stand alike a title match comes first, then
//! one elsewhere in one piece, then a scattered one, and equally good ones keep the tree's
//! order. The list holds at most [`JumpModel::ROWS`] entries, cut after the ranking. An entry
//! carries whether its session is unread, which does not change its place.
//!
//! [`SearchModel::build`] adds what the sessions' conversations hold to that list: its `titles`
//! part is the [`JumpModel`]'s entries, each carrying the snippet of its own hit, and its
//! `found` part lists the sessions whose conversation matched but whose title row is not shown,
//! best hit first, the more recently active session first among equal ones, and the tree's
//! order after that, so the result does not depend on the order the hits arrived in. The
//! `found` part holds at most [`SearchModel::FOUND_ROWS`] entries. [`searches_content`] says
//! whether a query is long enough to search conversations and [`search_scopes`] lists the
//! sessions such a search looks through.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use crate::archive::Archived;
use crate::ids::{ProjectId, SessionId};
use crate::search::{HitRank, SearchHit, SearchScope};
use crate::session::Status;
use crate::view_model::{SessionNode, TreeModel, background_shown};

/// A session the search panel can take the user to, with what its row shows and what the query
/// is matched against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpEntry {
    /// The session's identity.
    pub id: SessionId,
    /// The session's title.
    pub title: String,
    /// The name of the session's project.
    pub project: String,
    /// The name of the repository the session works in; empty for a session of the whole
    /// project.
    pub repository: String,
    /// The title of the session this one was spawned from, if it was spawned.
    pub parent: Option<String>,
    /// Where the session stands.
    pub status: Status,
    /// How many background tasks the session's agent runs.
    pub background: usize,
    /// Whether the session waits for its orchestrator, not for the user.
    pub delegated: bool,
    /// Whether the session waits for the user only at the review of its commits.
    pub awaits_review: bool,
    /// Whether the session's agent sent a message since the user last showed it.
    pub unread: bool,
    /// When the session was archived, `None` while it is live.
    pub archived: Option<Archived>,
    /// When the session last did anything, in Unix seconds.
    pub active_at: u64,
    /// A piece of the session's conversation around what the query matched there, if the
    /// query matched it.
    pub snippet: Option<String>,
}

/// The sessions a search lists, best first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpModel {
    /// The listed sessions, at most [`ROWS`](Self::ROWS) of them.
    pub entries: Vec<JumpEntry>,
}

/// How well a session matches a query, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// The title contains the query in one piece.
    Title,
    /// The searchable text contains the query in one piece, outside the title.
    Contiguous,
    /// The searchable text contains the query's characters in order, with others between.
    Scattered,
}

impl JumpModel {
    /// The most sessions a search lists.
    pub const ROWS: usize = 8;

    /// The sessions of `tree` that match `query`, archived ones only when `include_archived`
    /// is set and then after the live ones. Each part is ordered by urgency first, whatever
    /// the query, then the best matches first, and equally good ones keep the tree's order;
    /// the list is cut to [`ROWS`](Self::ROWS) after that. An empty query matches every
    /// session.
    #[must_use]
    pub fn build(tree: &TreeModel, query: &str, include_archived: bool) -> Self {
        let mut ranked: Vec<(Rank, JumpEntry)> = entries(tree, include_archived)
            .into_iter()
            .filter_map(|entry| Some((rank(&entry, query)?, entry)))
            .collect();
        // The sort is stable, so equally urgent, equally good matches keep the tree's order.
        ranked.sort_by_key(|(rank, entry)| {
            (
                entry.archived.is_some(),
                urgency(entry.status, entry.background, entry.delegated),
                *rank,
            )
        });
        Self {
            entries: ranked
                .into_iter()
                .take(Self::ROWS)
                .map(|(_, entry)| entry)
                .collect(),
        }
    }
}

/// The search panel's list when the conversations are searched too: the sessions whose title and
/// context match, and the ones only their conversation matches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchModel {
    /// The sessions [`JumpModel`] lists, each with the snippet of its own hit, if it has one.
    pub titles: Vec<JumpEntry>,
    /// The sessions listed only for their conversation, best hit first, at most
    /// [`FOUND_ROWS`](Self::FOUND_ROWS) of them.
    pub found: Vec<JumpEntry>,
}

impl SearchModel {
    /// The most sessions the `found` part lists.
    pub const FOUND_ROWS: usize = 6;
    /// The fewest characters a query has to hold, once trimmed, to search conversations.
    pub const MIN_QUERY: usize = 3;

    /// The list for `query` over `tree`, given the `hits` of the conversation search, in any
    /// order. A hit for a session the tree does not list (archived ones only count when
    /// `include_archived` is set) is dropped, and of two hits for one session the better counts.
    #[must_use]
    pub fn build(
        tree: &TreeModel,
        query: &str,
        include_archived: bool,
        hits: &[SearchHit],
    ) -> Self {
        let mut best: HashMap<&SessionId, &SearchHit> = HashMap::new();
        for hit in hits {
            let slot = best.entry(&hit.session).or_insert(hit);
            if hit.rank < slot.rank {
                *slot = hit;
            }
        }
        let mut titles = JumpModel::build(tree, query, include_archived).entries;
        for entry in &mut titles {
            entry.snippet = best.get(&entry.id).map(|hit| hit.snippet.clone());
        }
        let shown: HashSet<SessionId> = titles.iter().map(|entry| entry.id.clone()).collect();
        let mut found: Vec<(HitRank, JumpEntry)> = entries(tree, include_archived)
            .into_iter()
            .filter(|entry| !shown.contains(&entry.id))
            .filter_map(|mut entry| {
                let hit = best.get(&entry.id)?;
                entry.snippet = Some(hit.snippet.clone());
                Some((hit.rank, entry))
            })
            .collect();
        // The sort is stable, so equal ones keep the tree's order whatever order the hits came in.
        found.sort_by_key(|(rank, entry)| (*rank, Reverse(entry.active_at)));
        Self {
            titles,
            found: found
                .into_iter()
                .take(Self::FOUND_ROWS)
                .map(|(_, entry)| entry)
                .collect(),
        }
    }

    /// Every entry in the order the highlight walks: the `titles`, then the `found` ones.
    pub fn entries(&self) -> impl Iterator<Item = &JumpEntry> {
        self.titles.iter().chain(&self.found)
    }
}

/// Whether `query` is long enough to search the sessions' conversations.
#[must_use]
pub fn searches_content(query: &str) -> bool {
    query.trim().chars().count() >= SearchModel::MIN_QUERY
}

/// The sessions a conversation search looks through: every live session of every project,
/// children included, and the archived ones when `include_archived` is set.
#[must_use]
pub fn search_scopes(tree: &TreeModel, include_archived: bool) -> Vec<SearchScope> {
    fn walk(sessions: &[SessionNode], project: &ProjectId, scopes: &mut Vec<SearchScope>) {
        for session in sessions {
            scopes.push(SearchScope {
                project: project.clone(),
                session: session.id.clone(),
            });
            walk(&session.children, project, scopes);
        }
    }
    let mut scopes = Vec::new();
    for project in &tree.projects {
        walk(&project.sessions, &project.id, &mut scopes);
        if include_archived {
            walk(&project.archived, &project.id, &mut scopes);
        }
    }
    scopes
}

/// Every live session of every project of `tree` in the tree's order, each followed by the
/// sessions spawned from it, then, when `include_archived` is set, the archived ones in the
/// same way.
fn entries(tree: &TreeModel, include_archived: bool) -> Vec<JumpEntry> {
    let mut found = Vec::new();
    for project in &tree.projects {
        collect(&project.sessions, &project.name, None, &mut found);
    }
    if include_archived {
        for project in &tree.projects {
            collect(&project.archived, &project.name, None, &mut found);
        }
    }
    found
}

/// Appends `sessions` of the project named `project`, spawned from the session titled
/// `parent` if any, to `found`, each followed by the sessions spawned from it.
fn collect(
    sessions: &[SessionNode],
    project: &str,
    parent: Option<&str>,
    found: &mut Vec<JumpEntry>,
) {
    for session in sessions {
        found.push(JumpEntry {
            id: session.id.clone(),
            title: session.title.clone(),
            project: project.to_owned(),
            repository: session.scope_label.clone(),
            parent: parent.map(str::to_owned),
            status: session.status,
            background: session.background,
            delegated: session.delegated,
            awaits_review: session.awaits_review,
            unread: session.unread,
            archived: session.archived,
            active_at: session.active_at,
            snippet: None,
        });
        collect(&session.children, project, Some(&session.title), found);
    }
}

/// How well `entry` matches `query`, or `None` when it does not: the query's characters
/// have to appear in order in the session's title, project, repository and parent title,
/// whatever their case.
fn rank(entry: &JumpEntry, query: &str) -> Option<Rank> {
    let query = query.trim().to_lowercase();
    let title = entry.title.to_lowercase();
    let searchable = [
        title.as_str(),
        &entry.project,
        &entry.repository,
        entry.parent.as_deref().unwrap_or_default(),
    ]
    .join(" ")
    .to_lowercase();
    if title.contains(&query) {
        Some(Rank::Title)
    } else if searchable.contains(&query) {
        Some(Rank::Contiguous)
    } else if appears_in_order(&query, &searchable) {
        Some(Rank::Scattered)
    } else {
        None
    }
}

/// Where a session at `status` running `background` stands in the list, lowest first: a
/// session waiting for the user, then a running one or one whose background tasks run after its
/// turn, then a failed, interrupted or idle one, and a done one or one that is `delegated`,
/// waiting for its orchestrator, last.
fn urgency(status: Status, background: usize, delegated: bool) -> u8 {
    match status {
        _ if delegated => 3,
        Status::WaitingForYou => 0,
        _ if background_shown(status, background) => 1,
        Status::Running => 1,
        Status::Failed | Status::Interrupted | Status::Idle => 2,
        Status::Done => 3,
    }
}

/// Whether the characters of `needle` appear in `haystack` in the same order, with any
/// others between them.
fn appears_in_order(needle: &str, haystack: &str) -> bool {
    let mut rest = haystack.chars();
    needle
        .chars()
        .all(|wanted| rest.any(|candidate| candidate == wanted))
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )]

    use std::path::PathBuf;

    use super::*;
    use crate::search::MatchTier;
    use crate::session::Fold;
    use crate::view_model::ProjectNode;

    /// A session row of a tree, titled `title`, working in `repository` (empty for the whole
    /// project), with the sessions spawned from it.
    fn node(title: &str, repository: &str, children: Vec<SessionNode>) -> SessionNode {
        SessionNode {
            id: SessionId::new(),
            title: title.into(),
            status: Status::Idle,
            background: 0,
            attention: false,
            delegated: false,
            scope_label: repository.into(),
            backend: "claude".into(),
            orchestrator: false,
            usage: None,
            first_prompt: String::new(),
            skill: None,
            active_at: 0,
            expanded: false,
            children,
            archived: None,
            step: None,
            review_waiting: false,
            awaits_review: false,
            unread: false,
        }
    }

    /// A session row of the whole project, titled `title`, that stands at `status`.
    fn with_status(title: &str, status: Status) -> SessionNode {
        SessionNode {
            status,
            ..node(title, "", Vec::new())
        }
    }

    /// A tree with one project per `(name, sessions)`.
    fn tree(projects: Vec<(&str, Vec<SessionNode>)>) -> TreeModel {
        let projects = projects
            .into_iter()
            .map(|(name, sessions)| ProjectNode {
                id: ProjectId::new(),
                name: name.into(),
                root: PathBuf::from("/work").join(name),
                instruction_files: Vec::new(),
                sessions,
                archived: Vec::new(),
                repositories: Vec::new(),
                repository_count: 0,
                cleaning: false,
                fold: Fold::Open,
            })
            .collect();
        TreeModel {
            projects,
            opening: Vec::new(),
        }
    }

    /// The titles a search for `query` lists, top to bottom.
    fn titles(tree: &TreeModel, query: &str) -> Vec<String> {
        JumpModel::build(tree, query, false)
            .entries
            .into_iter()
            .map(|entry| entry.title)
            .collect()
    }

    /// The project `shop-app` with an orchestrator, its two children and the session spawned
    /// from one of them, and the project `taffle` with one session.
    fn shop_and_taffle() -> TreeModel {
        let migration = node("Write the migration", "backend", Vec::new());
        let api = node("Gift card API", "backend", vec![migration]);
        let form = node("Redeem form", "frontend", Vec::new());
        tree(vec![
            (
                "shop-app",
                vec![node("Add gift cards", "", vec![api, form])],
            ),
            ("taffle", vec![node("Rename config keys", "", Vec::new())]),
        ])
    }

    #[test]
    fn an_empty_query_lists_every_session_in_the_trees_order() {
        let tree = shop_and_taffle();

        assert_eq!(
            titles(&tree, ""),
            [
                "Add gift cards",
                "Gift card API",
                "Write the migration",
                "Redeem form",
                "Rename config keys"
            ]
        );
        assert_eq!(titles(&tree, "  "), titles(&tree, ""));
    }

    #[test]
    fn an_entry_knows_its_project_repository_and_parent() {
        let tree = shop_and_taffle();

        let entries = entries(&tree, false);

        let migration = &entries[2];
        assert_eq!(migration.title, "Write the migration");
        assert_eq!(migration.project, "shop-app");
        assert_eq!(migration.repository, "backend");
        assert_eq!(migration.parent.as_deref(), Some("Gift card API"));
        let top = &entries[4];
        assert_eq!(top.project, "taffle");
        assert_eq!(top.parent, None);
    }

    #[test]
    fn an_entry_carries_the_sessions_status_background_unread_and_archive_mark() {
        let mut waiting = with_status("asking", Status::WaitingForYou);
        waiting.background = 2;
        waiting.delegated = true;
        waiting.unread = true;
        let id = waiting.id.clone();
        let mut tree = tree(vec![("work", vec![waiting])]);
        let mut old = with_status("old", Status::Done);
        old.archived = Some(Archived { at: 7 });
        tree.projects[0].archived.push(old);

        let found = JumpModel::build(&tree, "", true).entries;

        assert_eq!(found[0].id, id);
        assert_eq!(found[0].status, Status::WaitingForYou);
        assert_eq!(found[0].background, 2);
        assert!(found[0].delegated);
        assert!(found[0].unread);
        assert_eq!(found[0].archived, None);
        assert_eq!(found[1].archived, Some(Archived { at: 7 }));
        assert!(!found[1].delegated);
        assert!(!found[1].unread);
        assert_eq!(found[1].background, 0);
    }

    #[test]
    fn the_list_holds_at_most_eight_sessions() {
        let sessions = (0..12)
            .map(|number| node(&format!("session {number}"), "", Vec::new()))
            .collect();
        let tree = tree(vec![("work", sessions)]);

        let listed = titles(&tree, "");

        assert_eq!(listed.len(), JumpModel::ROWS);
        assert_eq!(JumpModel::ROWS, 8);
        assert_eq!(listed[0], "session 0");
        assert_eq!(listed[7], "session 7");
        // The cut comes after the ranking: a match further down the tree is still found.
        assert_eq!(titles(&tree, "11"), ["session 11"]);
    }

    #[test]
    fn a_query_matches_its_characters_in_order_whatever_their_case() {
        let tree = shop_and_taffle();

        // The session by its title, then the one spawned from it by its parent's.
        assert_eq!(
            titles(&tree, "GIFT CARD api"),
            ["Gift card API", "Write the migration"]
        );
        assert_eq!(titles(&tree, "rdfm"), ["Redeem form"]);
        // The same words the other way round match nothing.
        assert!(titles(&tree, "form redeem").is_empty());
        assert!(titles(&tree, "zzz").is_empty());
        assert!(appears_in_order("", "anything"));
        assert!(appears_in_order("ace", "abcde"));
        assert!(!appears_in_order("aa", "abc"));
        assert!(!appears_in_order("a", ""));
    }

    #[test]
    fn a_query_also_matches_the_project_the_repository_and_the_parent() {
        let tree = shop_and_taffle();

        assert_eq!(titles(&tree, "taffle"), ["Rename config keys"]);
        assert_eq!(titles(&tree, "frontend"), ["Redeem form"]);
        // The session itself by its title, then the sessions spawned from it.
        assert_eq!(
            titles(&tree, "add gift"),
            ["Add gift cards", "Gift card API", "Redeem form"]
        );
    }

    #[test]
    fn title_matches_come_first_then_other_whole_matches_then_scattered_ones() {
        let tree = tree(vec![
            (
                "gateway",
                vec![
                    node("Add payments interface", "", Vec::new()),
                    node("Rename config", "api", Vec::new()),
                    node("Gift card API", "", Vec::new()),
                    node("Rapid checks", "", Vec::new()),
                    node("Document the api", "", Vec::new()),
                ],
            ),
            ("billing", vec![node("Fix totals", "", Vec::new())]),
        ]);

        assert_eq!(
            titles(&tree, "api"),
            [
                // The title holds the query in one piece; two such keep the tree's order.
                "Gift card API",
                "Rapid checks",
                "Document the api",
                // The repository holds it in one piece.
                "Rename config",
                // Only the letters, in order: "Add pAyments Interface".
                "Add payments interface",
            ]
        );
        let all = entries(&tree, false);
        assert_eq!(
            rank(&all[2], "API"),
            Some(Rank::Title),
            "the case of the query does not count"
        );
        assert_eq!(rank(&all[1], "api"), Some(Rank::Contiguous));
        assert_eq!(rank(&all[0], "api"), Some(Rank::Scattered));
        assert_eq!(rank(&all[5], "api"), None);
    }

    #[test]
    fn waiting_sessions_come_first_then_running_then_the_rest_and_done_last() {
        let tree = tree(vec![(
            "work",
            vec![
                with_status("finished", Status::Done),
                with_status("quiet", Status::Idle),
                with_status("busy", Status::Running),
                with_status("broken", Status::Failed),
                with_status("asking", Status::WaitingForYou),
                with_status("cut off", Status::Interrupted),
            ],
        )]);

        assert_eq!(
            titles(&tree, ""),
            ["asking", "busy", "quiet", "broken", "cut off", "finished"]
        );
    }

    #[test]
    fn status_comes_before_how_well_the_query_matches() {
        // "fix" is in the done session's title, only scattered in the waiting one's.
        let tree = tree(vec![(
            "work",
            vec![
                with_status("fix login", Status::Done),
                with_status("find a box", Status::WaitingForYou),
            ],
        )]);

        assert_eq!(titles(&tree, "fix"), ["find a box", "fix login"]);
    }

    #[test]
    fn a_waiting_session_survives_the_cut_below_many_done_ones() {
        let mut sessions: Vec<SessionNode> = (0..10)
            .map(|number| with_status(&format!("done {number}"), Status::Done))
            .collect();
        sessions.push(with_status("asking", Status::WaitingForYou));
        let tree = tree(vec![("work", sessions)]);

        let listed = titles(&tree, "");

        assert_eq!(listed.len(), JumpModel::ROWS);
        assert_eq!(listed[0], "asking");
    }

    #[test]
    fn archived_sessions_follow_live_ones_whatever_their_status() {
        let mut tree = tree(vec![("work", vec![with_status("finished", Status::Done)])]);
        let mut asking = with_status("asking", Status::WaitingForYou);
        asking.archived = Some(Archived { at: 0 });
        tree.projects[0].archived.push(asking);

        let with: Vec<String> = JumpModel::build(&tree, "", true)
            .entries
            .into_iter()
            .map(|entry| entry.title)
            .collect();

        assert_eq!(with, ["finished", "asking"]);
        assert_eq!(titles(&tree, ""), ["finished"]);
    }

    #[test]
    fn a_done_session_running_background_tasks_lists_with_the_running_ones() {
        let mut working = with_status("working", Status::Done);
        working.background = 1;
        let tree = tree(vec![(
            "work",
            vec![
                with_status("finished", Status::Done),
                working,
                with_status("quiet", Status::Idle),
                with_status("busy", Status::Running),
            ],
        )]);

        assert_eq!(titles(&tree, ""), ["working", "busy", "quiet", "finished"]);
    }

    #[test]
    fn a_session_waiting_for_its_orchestrator_lists_with_the_done_ones() {
        let mut delegated = with_status("deferring", Status::WaitingForYou);
        delegated.delegated = true;
        let mut delegated_running = with_status("deferring busy", Status::Running);
        delegated_running.delegated = true;
        let tree = tree(vec![(
            "work",
            vec![
                delegated,
                delegated_running,
                with_status("finished", Status::Done),
                with_status("quiet", Status::Idle),
            ],
        )]);

        assert_eq!(
            titles(&tree, ""),
            ["quiet", "deferring", "deferring busy", "finished"]
        );
    }

    /// A hit of `tier` for `session` with the snippet `snippet`.
    fn hit(session: &SessionNode, tier: MatchTier, snippet: &str) -> SearchHit {
        SearchHit {
            session: session.id.clone(),
            rank: HitRank {
                tier,
                typos: false,
                in_prompt: false,
            },
            snippet: snippet.into(),
        }
    }

    fn ids(entries: &[JumpEntry]) -> Vec<String> {
        entries.iter().map(|entry| entry.title.clone()).collect()
    }

    #[test]
    fn content_hits_follow_the_title_matches() {
        let a = node("alpha", "", Vec::new());
        let b = node("beta", "", Vec::new());
        let c = node("gamma", "", Vec::new());
        let hits = [
            hit(&c, MatchTier::Spread, "c"),
            hit(&b, MatchTier::Phrase, "b"),
        ];
        let tree = tree(vec![("work", vec![a, b, c])]);

        let model = SearchModel::build(&tree, "alp", false, &hits);

        assert_eq!(ids(&model.titles), ["alpha"]);
        assert_eq!(ids(&model.found), ["beta", "gamma"]);
        assert_eq!(model.found[0].snippet.as_deref(), Some("b"));
        let all: Vec<_> = model.entries().map(|entry| entry.title.as_str()).collect();
        assert_eq!(all, ["alpha", "beta", "gamma"]);
    }

    #[test]
    fn a_visible_title_row_takes_its_hit_snippet_and_leaves_the_found_part() {
        let a = node("alpha", "", Vec::new());
        let b = node("alpine", "", Vec::new());
        let hits = [hit(&b, MatchTier::Phrase, "about alp")];
        let tree = tree(vec![("work", vec![a, b])]);

        let model = SearchModel::build(&tree, "alp", false, &hits);

        assert_eq!(ids(&model.titles), ["alpha", "alpine"]);
        assert_eq!(model.titles[0].snippet, None);
        assert_eq!(model.titles[1].snippet.as_deref(), Some("about alp"));
        assert!(model.found.is_empty());
    }

    #[test]
    fn equal_ranks_list_the_newer_session_first() {
        let mut old = node("old", "", Vec::new());
        old.active_at = 5;
        let mut new = node("new", "", Vec::new());
        new.active_at = 9;
        let hits = [
            hit(&old, MatchTier::Phrase, "o"),
            hit(&new, MatchTier::Phrase, "n"),
        ];
        let tree = tree(vec![("work", vec![old, new])]);

        let model = SearchModel::build(&tree, "zzz", false, &hits);

        assert_eq!(ids(&model.found), ["new", "old"]);
    }

    #[test]
    fn the_order_the_hits_arrive_in_does_not_matter() {
        let a = node("a", "", Vec::new());
        let b = node("b", "", Vec::new());
        let c = node("c", "", Vec::new());
        let hits = [
            hit(&a, MatchTier::Phrase, "a"),
            hit(&b, MatchTier::Phrase, "b"),
            hit(&c, MatchTier::Phrase, "c"),
        ];
        let reversed: Vec<SearchHit> = hits.iter().rev().cloned().collect();
        let tree = tree(vec![("work", vec![a, b, c])]);

        let first = SearchModel::build(&tree, "zzz", false, &hits);
        let second = SearchModel::build(&tree, "zzz", false, &reversed);

        assert_eq!(first, second);
        assert_eq!(ids(&first.found), ["a", "b", "c"]);
    }

    #[test]
    fn two_hits_for_one_session_keep_the_better_rank() {
        let a = node("a", "", Vec::new());
        let b = node("b", "", Vec::new());
        let hits = [
            hit(&a, MatchTier::Spread, "worse"),
            hit(&b, MatchTier::OneMessage, "b"),
            hit(&a, MatchTier::Phrase, "better"),
            hit(&a, MatchTier::OneMessage, "middle"),
            hit(&a, MatchTier::Phrase, "equal"),
        ];
        let tree = tree(vec![("work", vec![a, b])]);

        let model = SearchModel::build(&tree, "zzz", false, &hits);

        assert_eq!(ids(&model.found), ["a", "b"]);
        assert_eq!(model.found[0].snippet.as_deref(), Some("better"));
    }

    #[test]
    fn archived_hits_need_include_archived() {
        let live = node("live", "", Vec::new());
        let mut old = with_status("old", Status::Done);
        old.archived = Some(Archived { at: 1 });
        let hits = [hit(&old, MatchTier::Phrase, "o")];
        let mut tree = tree(vec![("work", vec![live])]);
        tree.projects[0].archived.push(old);

        let without = SearchModel::build(&tree, "zzz", false, &hits);
        let with = SearchModel::build(&tree, "zzz", true, &hits);

        assert!(without.found.is_empty());
        assert_eq!(ids(&with.found), ["old"]);
    }

    #[test]
    fn hits_for_sessions_not_in_the_tree_are_dropped() {
        let stranger = node("stranger", "", Vec::new());
        let hits = [hit(&stranger, MatchTier::Phrase, "s")];
        let tree = tree(vec![("work", vec![node("a", "", Vec::new())])]);

        let model = SearchModel::build(&tree, "zzz", false, &hits);

        assert!(model.found.is_empty());
    }

    #[test]
    fn at_most_six_found_rows() {
        let sessions: Vec<SessionNode> = (0..7)
            .map(|number| node(&format!("s{number}"), "", Vec::new()))
            .collect();
        let hits: Vec<SearchHit> = sessions
            .iter()
            .map(|session| hit(session, MatchTier::Phrase, "x"))
            .collect();
        let tree = tree(vec![("work", sessions)]);

        let seven = SearchModel::build(&tree, "zzz", false, &hits);
        let six = SearchModel::build(&tree, "zzz", false, &hits[..6]);

        assert_eq!(SearchModel::FOUND_ROWS, 6);
        assert_eq!(seven.found.len(), 6);
        assert_eq!(six.found.len(), 6);
        assert_eq!(ids(&seven.found), ["s0", "s1", "s2", "s3", "s4", "s5"]);
    }

    #[test]
    fn content_search_starts_at_three_characters() {
        assert_eq!(SearchModel::MIN_QUERY, 3);
        assert!(!searches_content("ab "));
        assert!(!searches_content(""));
        assert!(searches_content("abc"));
        assert!(searches_content(" äöü "));
    }

    #[test]
    fn scopes_cover_children_and_archived_only_when_asked() {
        let child = node("child", "", Vec::new());
        let parent = node("parent", "", vec![child]);
        let mut old = with_status("old", Status::Done);
        old.archived = Some(Archived { at: 1 });
        let mut tree = tree(vec![("work", vec![parent])]);
        let old_id = old.id.clone();
        tree.projects[0].archived.push(old);
        let project = tree.projects[0].id.clone();

        let without = search_scopes(&tree, false);
        let with = search_scopes(&tree, true);

        assert_eq!(without.len(), 2);
        assert_eq!(with.len(), 3);
        assert!(with.iter().all(|scope| scope.project == project));
        assert_eq!(with[2].session, old_id);
    }

    #[test]
    fn urgency_ranks_each_status() {
        assert_eq!(urgency(Status::WaitingForYou, 0, false), 0);
        assert_eq!(urgency(Status::Running, 0, false), 1);
        assert_eq!(urgency(Status::Idle, 1, false), 1);
        assert_eq!(urgency(Status::Done, 1, false), 1);
        assert_eq!(urgency(Status::Failed, 1, false), 2);
        assert_eq!(urgency(Status::Idle, 0, false), 2);
        assert_eq!(urgency(Status::Failed, 0, false), 2);
        assert_eq!(urgency(Status::Interrupted, 0, false), 2);
        assert_eq!(urgency(Status::Done, 0, false), 3);
        assert_eq!(urgency(Status::WaitingForYou, 0, true), 3);
        assert_eq!(urgency(Status::Running, 2, true), 3);
    }
}
