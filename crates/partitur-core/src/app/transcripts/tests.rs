#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use std::sync::{Arc, LazyLock};

use super::*;
use crate::backend::{OrchestratorTool, StopReason};
use crate::testing::RecordingReply;
use crate::tool_call::PartiturTool;
use crate::transcript::Entry;

/// The project of every session of the tests.
static PROJECT: LazyLock<ProjectId> = LazyLock::new(ProjectId::new);

/// A new session id.
fn session() -> SessionId {
    SessionId::new()
}

/// The project of every session of the tests.
fn project() -> ProjectId {
    PROJECT.clone()
}

/// The record of the user's prompt `text`.
fn prompt(text: &str) -> TranscriptRecord {
    TranscriptRecord::UserText(text.to_owned())
}

/// The delivery of a wake-up `text`.
fn deliver(text: &str) -> AfterLoad {
    AfterLoad::Deliver(Generated::Wake(text.to_owned()))
}

/// The report of a turn that ended, with `seen` set as given.
fn report(seen: usize) -> AfterLoad {
    AfterLoad::Report {
        outcome: ChildOutcome::Ended(StopReason::EndTurn),
        origin: TurnOrigin::User,
        seen,
    }
}

/// A tool call of `session` answered through `reply`.
fn tool(session: &SessionId, reply: &Arc<RecordingReply>) -> AfterLoad {
    AfterLoad::Tool(ToolCall {
        session: session.clone(),
        tool: PartiturTool::Orchestrator(OrchestratorTool::ListChildren),
        reply: Arc::clone(reply) as Arc<dyn crate::tool_call::ToolReply>,
    })
}

/// `transcripts` with `session` loading under the next id of `ids`, and that id.
fn loading(transcripts: &mut Transcripts, ids: &mut Ids, session: &SessionId) -> LoadId {
    transcripts.need(session, project(), ids).unwrap().request
}

/// What `transcripts` says about `session`: loaded, loading, failed, opened.
fn says(transcripts: &Transcripts, session: &SessionId) -> (bool, bool, bool, bool) {
    (
        transcripts.get(session).is_some(),
        transcripts.loading(session),
        transcripts.failed(session),
        transcripts.opened(session),
    )
}

#[test]
fn an_unknown_session_is_not_opened() {
    let transcripts = Transcripts::default();

    assert_eq!(says(&transcripts, &session()), (false, false, false, false));
}

#[test]
fn need_asks_once_and_not_again_while_loading_or_loaded() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();

    let ask = transcripts.need(&a, project(), &mut ids);

    assert_eq!(
        ask,
        Some(LoadAsk {
            request: LoadId(1),
            project: project(),
            session: a.clone(),
        })
    );
    assert_eq!(says(&transcripts, &a), (false, true, false, true));
    assert_eq!(transcripts.need(&a, project(), &mut ids), None);
    transcripts.loaded(&a, Transcript::default());
    assert_eq!(transcripts.need(&a, project(), &mut ids), None);
    assert_eq!(ids.load(), LoadId(2));
}

#[test]
fn need_asks_again_after_a_failure_and_after_unload() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    loading(&mut transcripts, &mut ids, &a);
    transcripts.failed_load(&a);

    assert_eq!(loading(&mut transcripts, &mut ids, &a), LoadId(2));
    transcripts.unload(&a);
    assert_eq!(loading(&mut transcripts, &mut ids, &a), LoadId(3));
}

#[test]
fn need_draws_the_ids_in_order_across_sessions() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let b = session();

    assert_eq!(loading(&mut transcripts, &mut ids, &session()), LoadId(1));
    assert_eq!(loading(&mut transcripts, &mut ids, &b), LoadId(2));
}

#[test]
fn start_empty_makes_an_empty_loaded_transcript() {
    let mut transcripts = Transcripts::default();
    let a = session();

    transcripts.start_empty(&a);

    assert_eq!(transcripts.get(&a), Some(&Transcript::default()));
    assert_eq!(says(&transcripts, &a), (true, false, false, true));
}

#[test]
fn a_record_to_a_loaded_transcript_is_applied() {
    let mut transcripts = Transcripts::default();
    let a = session();
    transcripts.start_empty(&a);

    transcripts.record(&a, &prompt("hi"));

    assert_eq!(transcripts.get(&a).unwrap().entries(), [Entry::user("hi")]);
}

#[test]
fn a_record_while_loading_is_kept_aside_for_after_the_load() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let request = loading(&mut transcripts, &mut ids, &a);

    transcripts.record(&a, &prompt("hi"));

    let arrived = transcripts.arrived(request, &a).unwrap();
    assert_eq!(arrived.later, [prompt("hi")]);
}

#[test]
fn a_record_to_a_failed_or_unknown_session_changes_nothing() {
    let mut transcripts = Transcripts::default();
    let a = session();
    let b = session();
    transcripts.failed_load(&a);

    transcripts.record(&a, &prompt("hi"));
    transcripts.record(&b, &prompt("hi"));

    assert_eq!(says(&transcripts, &a), (false, false, true, true));
    assert_eq!(says(&transcripts, &b), (false, false, false, false));
}

#[test]
fn wait_keeps_the_order_and_a_report_sees_the_records_kept_aside_so_far() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let request = loading(&mut transcripts, &mut ids, &a);

    transcripts.wait(&a, deliver("first"));
    transcripts.record(&a, &prompt("one"));
    transcripts.record(&a, &prompt("two"));
    transcripts.wait(&a, report(7));
    transcripts.wait(&a, deliver("last"));

    let arrived = transcripts.arrived(request, &a).unwrap();
    assert_eq!(
        arrived.waiting,
        [deliver("first"), report(2), deliver("last")]
    );
}

#[test]
fn wait_on_a_session_not_loading_keeps_nothing() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    transcripts.wait(&a, deliver("unknown"));
    transcripts.start_empty(&a);
    transcripts.wait(&a, deliver("loaded"));
    transcripts.failed_load(&a);
    transcripts.wait(&a, deliver("failed"));
    let request = loading(&mut transcripts, &mut ids, &a);

    let arrived = transcripts.arrived(request, &a).unwrap();

    assert!(arrived.waiting.is_empty());
}

#[test]
fn the_awaited_load_hands_back_what_waited_and_leaves_the_session_unloaded() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let reply = RecordingReply::new();
    let request = loading(&mut transcripts, &mut ids, &a);
    transcripts.record(&a, &prompt("hi"));
    transcripts.wait(&a, tool(&a, &reply));

    let arrived = transcripts.arrived(request, &a);

    assert_eq!(
        arrived,
        Some(Arrived {
            later: vec![prompt("hi")],
            waiting: VecDeque::from([tool(&a, &reply)]),
        })
    );
    assert_eq!(says(&transcripts, &a), (false, false, false, false));
    assert_eq!(transcripts.arrived(request, &a), None);
}

#[test]
fn another_load_changes_nothing() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let request = loading(&mut transcripts, &mut ids, &a);
    transcripts.wait(&a, deliver("kept"));

    assert_eq!(transcripts.arrived(LoadId(9), &a), None);

    assert_eq!(says(&transcripts, &a), (false, true, false, true));
    let arrived = transcripts.arrived(request, &a).unwrap();
    assert_eq!(arrived.waiting, [deliver("kept")]);
}

#[test]
fn a_load_for_a_loaded_failed_or_unknown_session_changes_nothing() {
    let mut transcripts = Transcripts::default();
    let a = session();
    let b = session();
    let c = session();
    transcripts.start_empty(&a);
    transcripts.failed_load(&b);

    assert_eq!(transcripts.arrived(LoadId(1), &a), None);
    assert_eq!(transcripts.arrived(LoadId(1), &b), None);
    assert_eq!(transcripts.arrived(LoadId(1), &c), None);

    assert_eq!(says(&transcripts, &a), (true, false, false, true));
    assert_eq!(says(&transcripts, &b), (false, false, true, true));
    assert_eq!(says(&transcripts, &c), (false, false, false, false));
}

#[test]
fn loaded_and_failed_load_set_what_the_reads_say() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let request = loading(&mut transcripts, &mut ids, &a);
    transcripts.arrived(request, &a).unwrap();
    let built = Transcript::from_updates(&[prompt("hi")]);

    transcripts.loaded(&a, built.clone());
    assert_eq!(transcripts.get(&a), Some(&built));
    assert_eq!(says(&transcripts, &a), (true, false, false, true));

    transcripts.failed_load(&a);
    assert_eq!(says(&transcripts, &a), (false, false, true, true));
}

#[test]
fn forget_hands_back_what_waited_and_leaves_nothing() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let b = session();
    let reply = RecordingReply::new();
    loading(&mut transcripts, &mut ids, &a);
    transcripts.wait(&a, tool(&a, &reply));
    transcripts.wait(&a, deliver("then"));
    transcripts.start_empty(&b);

    assert_eq!(transcripts.forget(&a), [tool(&a, &reply), deliver("then")]);
    assert!(transcripts.forget(&b).is_empty());
    assert!(transcripts.forget(&a).is_empty());

    assert!(!transcripts.opened(&a));
    assert!(!transcripts.opened(&b));
    assert!(transcripts.stranded().is_empty());
}

#[test]
fn stranded_names_the_sessions_loading_with_something_waiting() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let b = session();
    loading(&mut transcripts, &mut ids, &a);
    loading(&mut transcripts, &mut ids, &b);

    transcripts.wait(&a, deliver("then"));

    assert_eq!(transcripts.stranded(), [&a]);
}

#[test]
fn the_loaded_transcripts_are_read_through_the_view_models_trait() {
    let mut transcripts = Transcripts::default();
    let a = session();
    transcripts.start_empty(&a);
    let read: &dyn LoadedTranscripts = &transcripts;

    assert_eq!(read.transcript(&a), Some(&Transcript::default()));
    assert_eq!(read.transcript(&session()), None);
}

#[test]
fn as_seen_reads_the_loaded_records_and_the_ones_seen_after() {
    let records = [prompt("one"), prompt("two"), prompt("three")];

    assert_eq!(
        as_seen(&records, 1, 0),
        Some(Transcript::from_updates(&records[..1]))
    );
    assert_eq!(
        as_seen(&records, 1, 2),
        Some(Transcript::from_updates(&records))
    );
    assert_eq!(as_seen(&records, 2, 2), None);
}

#[test]
fn the_records_got_while_loading_follow_the_loaded_ones() {
    let joined = joined(vec![prompt("one"), prompt("two")], vec![prompt("three")]);

    assert_eq!(
        joined,
        Joined {
            records: vec![prompt("one"), prompt("two"), prompt("three")],
            loaded: 2,
        }
    );
}

#[test]
fn a_load_with_nothing_got_meanwhile_is_its_records_alone() {
    assert_eq!(
        joined(Vec::new(), Vec::new()),
        Joined {
            records: Vec::new(),
            loaded: 0,
        }
    );
}

#[test]
fn only_the_tool_calls_among_what_waited_are_taken_in_order() {
    let (first, second) = (session(), session());
    let reply = RecordingReply::new();
    let waiting = VecDeque::from([
        deliver("wake"),
        tool(&first, &reply),
        report(0),
        tool(&second, &reply),
    ]);

    let calls: Vec<SessionId> = tool_calls(waiting).map(|call| call.session).collect();

    assert_eq!(calls, [first, second]);
}

/// A read of a session titled `title`, answered through `reply`.
fn peer_read(title: &str, reply: &Arc<RecordingReply>) -> PeerRead {
    PeerRead::for_test(
        title,
        Arc::clone(reply) as Arc<dyn crate::tool_call::ToolReply>,
    )
}

/// The title of the read `answered` hands back, `None` when it is not a read.
fn read_title(answered: Answered) -> Option<String> {
    match answered {
        Answered::Read(read) => Some(read.title().to_owned()),
        Answered::Transcript(_) | Answered::Stale => None,
    }
}

/// Puts a session in the state a case starts from.
type Setup = fn(&mut Transcripts, &mut Ids, &SessionId);

#[test]
fn a_read_is_answered_once_under_its_id_and_leaves_the_state_as_it_was() {
    let reply = RecordingReply::new();
    let cases: [(&str, Setup); 3] = [
        ("unloaded", |_, _, _| {}),
        ("loading", |transcripts, ids, a| {
            loading(transcripts, ids, a);
        }),
        ("failed", |transcripts, _, a| transcripts.failed_load(a)),
    ];
    for (name, setup) in cases {
        let mut transcripts = Transcripts::default();
        let mut ids = Ids::new();
        let a = session();
        setup(&mut transcripts, &mut ids, &a);
        let before = says(&transcripts, &a);

        let ask = transcripts.read(a.clone(), project(), peer_read("a", &reply), &mut ids);

        assert_eq!((ask.project, ask.session.clone()), (project(), a.clone()));
        assert_eq!(says(&transcripts, &a), before, "{name}");
        assert_eq!(
            read_title(transcripts.answered(ask.request, &a)),
            Some("a".to_owned())
        );
        assert!(matches!(
            transcripts.answered(ask.request, &a),
            Answered::Stale
        ));
        assert_eq!(says(&transcripts, &a), before);
    }
}

#[test]
fn a_read_and_a_transcript_load_of_one_session_are_told_apart_by_id() {
    let reply = RecordingReply::new();
    for read_first in [true, false] {
        let mut transcripts = Transcripts::default();
        let mut ids = Ids::new();
        let a = session();
        let load = loading(&mut transcripts, &mut ids, &a);
        transcripts.wait(&a, deliver("kept"));
        let ask = transcripts.read(a.clone(), project(), peer_read("a", &reply), &mut ids);
        assert_ne!(load, ask.request);

        let answers = if read_first {
            [ask.request, load]
        } else {
            [load, ask.request]
        };
        let mut told = Vec::new();
        for request in answers {
            told.push(match transcripts.answered(request, &a) {
                Answered::Read(read) => format!("read {}", read.title()),
                Answered::Transcript(arrived) => format!("transcript {}", arrived.waiting.len()),
                Answered::Stale => "stale".to_owned(),
            });
        }
        let expected = if read_first {
            ["read a", "transcript 1"]
        } else {
            ["transcript 1", "read a"]
        };
        assert_eq!(told, expected);
        assert_eq!(says(&transcripts, &a), (false, false, false, false));
    }
}

#[test]
fn forget_keeps_the_reads() {
    let reply = RecordingReply::new();
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let ask = transcripts.read(a.clone(), project(), peer_read("a", &reply), &mut ids);

    assert!(transcripts.forget(&a).is_empty());

    assert_eq!(
        read_title(transcripts.answered(ask.request, &a)),
        Some("a".to_owned())
    );
}

#[test]
fn an_id_nothing_waits_for_is_stale() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let a = session();
    let request = loading(&mut transcripts, &mut ids, &a);

    assert!(matches!(
        transcripts.answered(LoadId(99), &a),
        Answered::Stale
    ));
    assert!(matches!(
        transcripts.answered(request, &session()),
        Answered::Stale
    ));
    assert_eq!(says(&transcripts, &a), (false, true, false, true));
}

#[test]
fn the_shown_transcript_is_the_loaded_one() {
    let mut transcripts = Transcripts::default();
    let a = session();
    transcripts.start_empty(&a);
    transcripts.record(&a, &prompt("hello"));

    let shown = transcripts.shown(&a).unwrap();

    assert_eq!(shown.entries(), transcripts.get(&a).unwrap().entries());
    assert_eq!(shown.entries().len(), 1);
}

#[test]
fn the_shown_transcript_is_empty_while_loading_and_after_a_failed_load() {
    let mut transcripts = Transcripts::default();
    let mut ids = Ids::new();
    let (loading_one, failed) = (session(), session());
    loading(&mut transcripts, &mut ids, &loading_one);
    transcripts.record(&loading_one, &prompt("kept aside"));
    transcripts.failed_load(&failed);

    for session in [&loading_one, &failed] {
        let shown = transcripts.shown(session).unwrap();
        assert!(shown.entries().is_empty());
        assert_eq!(shown.revision(), Transcript::default().revision());
    }
}

#[test]
fn a_transcript_never_asked_for_is_not_shown() {
    let transcripts = Transcripts::default();

    assert!(transcripts.shown(&session()).is_none());
}

#[test]
fn the_search_is_indexed_only_once_the_store_said_so() {
    let mut transcripts = Transcripts::default();
    assert!(!transcripts.search_indexed());

    transcripts.indexed();

    assert!(transcripts.search_indexed());
    transcripts.indexed();
    assert!(transcripts.search_indexed());
}
