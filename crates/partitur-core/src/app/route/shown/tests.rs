#![allow(clippy::disallowed_methods)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use crate::machine_path::MachinePath;
use crate::testing::at;
use std::path::PathBuf;
use std::sync::Arc;

use crate::app::test_support::{
    Family, Fixture, answer_files, attached_session, family, fixture_with, saved, select, send,
    settle_store,
};
use crate::backend::{AgentUpdate, ToolKind, ToolStatus};
use crate::drawing::{Drawing, DrawingKind, KeptImage, MAX_DRAWING_BYTES, ToShow};
use crate::files::{FilesEvent, FilesQuery, FilesRequestId};
use crate::ids::{SessionId, ToolCallId};
use crate::session::Scope;
use crate::testing::{MemoryStore, RecordingReply};
use crate::tool_call::{PartiturTool, ToolCall};
use crate::transcript::Entry;

fn drawing(kind: DrawingKind, markup: &str) -> Drawing {
    Drawing {
        kind,
        markup: markup.into(),
    }
}

fn show(fixture: &mut Fixture, session: &SessionId, drawing: Drawing) -> Result<String, String> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: PartiturTool::Show(drawing),
            reply: reply.clone(),
        })
        .unwrap();
    let mut answers = reply.answers();
    assert_eq!(answers.len(), 1);
    answers.pop().unwrap()
}

#[test]
fn a_drawing_from_the_current_session_is_shown() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let answer = show(&mut fixture, &parent, drawing(DrawingKind::Svg, "<svg/>"));

    assert_eq!(answer, Ok("shown to the user".to_owned()));
    assert_eq!(
        fixture.app.take_shown(),
        Some(ToShow::Drawing(drawing(DrawingKind::Svg, "<svg/>")))
    );
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_newer_drawing_replaces_one_nobody_took() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    show(&mut fixture, &parent, drawing(DrawingKind::Svg, "<svg/>")).unwrap();
    show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Html, "<p>hi</p>"),
    )
    .unwrap();

    assert_eq!(
        fixture.app.take_shown(),
        Some(ToShow::Drawing(drawing(DrawingKind::Html, "<p>hi</p>")))
    );
}

#[test]
fn a_drawing_from_another_session_is_kept_not_shown() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let answer = show(&mut fixture, &child, drawing(DrawingKind::Svg, "<svg/>"));

    assert_eq!(
        answer,
        Ok("kept in the session; the user sees it when they open the session".to_owned())
    );
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_drawing_with_no_session_selected_is_kept() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    let answer = show(&mut fixture, &parent, drawing(DrawingKind::Html, "<p/>"));

    assert!(answer.unwrap().starts_with("kept in the session"));
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn an_empty_drawing_is_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    for markup in ["", "  ", " \n\t "] {
        let answer = show(&mut fixture, &parent, drawing(DrawingKind::Svg, markup));

        assert_eq!(answer, Err("the drawing is empty".to_owned()));
        assert_eq!(fixture.app.take_shown(), None);
    }
}

#[test]
fn a_drawing_over_two_megabytes_is_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let over = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Svg, &"a".repeat(MAX_DRAWING_BYTES + 1)),
    );
    let none = fixture.app.take_shown();
    let exact = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Svg, &"a".repeat(MAX_DRAWING_BYTES)),
    );

    assert_eq!(over, Err("the drawing is larger than 2 MB".to_owned()));
    assert_eq!(none, None);
    assert_eq!(exact, Ok("shown to the user".to_owned()));
    assert!(fixture.app.take_shown().is_some());
}

#[test]
fn a_bad_drawing_from_an_unselected_session_is_refused_not_kept() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let blank = show(&mut fixture, &child, drawing(DrawingKind::Svg, "  "));
    let oversized = show(
        &mut fixture,
        &child,
        drawing(DrawingKind::Html, &"a".repeat(MAX_DRAWING_BYTES + 1)),
    );

    assert_eq!(blank, Err("the drawing is empty".to_owned()));
    assert_eq!(oversized, Err("the drawing is larger than 2 MB".to_owned()));
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_drawing_from_an_unknown_session_is_refused() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent);

    let answer = show(
        &mut fixture,
        &SessionId::new(),
        drawing(DrawingKind::Svg, "<svg/>"),
    );

    assert_eq!(answer, Err("unknown session".to_owned()));
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_blank_drawing_is_refused_before_an_oversized_one() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let blank_and_huge = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Svg, &" ".repeat(MAX_DRAWING_BYTES + 1)),
    );

    assert_eq!(blank_and_huge, Err("the drawing is empty".to_owned()));
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_refused_or_kept_drawing_leaves_the_queued_one() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    show(&mut fixture, &parent, drawing(DrawingKind::Svg, "<svg/>")).unwrap();

    let blank = show(&mut fixture, &parent, drawing(DrawingKind::Html, " "));
    let huge = show(
        &mut fixture,
        &parent,
        drawing(DrawingKind::Html, &"a".repeat(MAX_DRAWING_BYTES + 1)),
    );
    let kept = show(&mut fixture, &child, drawing(DrawingKind::Html, "<p/>"));

    assert!(blank.is_err() && huge.is_err() && kept.is_ok());
    assert_eq!(
        fixture.app.take_shown(),
        Some(ToShow::Drawing(drawing(DrawingKind::Svg, "<svg/>")))
    );
}

/// Lets `session` call `show_image` with `path`, and returns where its answer goes.
fn show_image(fixture: &mut Fixture, session: &SessionId, path: &str) -> Arc<RecordingReply> {
    let reply = RecordingReply::new();
    fixture
        .app
        .call_tool(ToolCall {
            session: session.clone(),
            tool: PartiturTool::ShowImage { path: path.into() },
            reply: reply.clone(),
        })
        .unwrap();
    reply
}

/// The copies the files port was asked to make, as the source and the folder of each.
fn copies_asked(fixture: &Fixture) -> Vec<(MachinePath, PathBuf)> {
    fixture
        .files
        .queries()
        .into_iter()
        .filter_map(|query| match query {
            FilesQuery::KeepImage { source, dir } => Some((source, dir)),
            _ => None,
        })
        .collect()
}

/// The pictures the loaded transcript of `session` shows.
fn images(fixture: &Fixture, session: &SessionId) -> Vec<KeptImage> {
    fixture
        .app
        .transcript(session)
        .unwrap()
        .entries()
        .iter()
        .filter_map(|entry| match entry {
            Entry::ShownImage(image) => Some(image.clone()),
            _ => None,
        })
        .collect()
}

fn kept(path: &str, copy: &str) -> KeptImage {
    KeptImage {
        path: path.into(),
        copy: copy.into(),
    }
}

#[test]
fn an_image_is_answered_once_it_is_kept() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.files.add_file("/work/shot.png", "pixels");
    let dir = fixture.app.attachment_dir(&parent).unwrap();

    let reply = show_image(&mut fixture, &parent, "/work/shot.png");

    assert_eq!(reply.answers(), []);
    assert_eq!(fixture.app.take_shown(), None);
    assert_eq!(
        copies_asked(&fixture),
        [(at("/work/shot.png"), dir.clone())]
    );

    answer_files(&mut fixture);

    assert_eq!(reply.answers(), [Ok("shown to the user".to_owned())]);
    assert_eq!(
        fixture.app.take_shown(),
        Some(ToShow::Image(dir.join("1-shot.png")))
    );
    assert_eq!(fixture.app.take_shown(), None);
    assert_eq!(
        images(&fixture, &parent),
        [kept("/work/shot.png", "1-shot.png")]
    );
}

#[test]
fn a_relative_path_counts_from_the_sessions_folder() {
    let Family {
        mut fixture, child, ..
    } = family();
    let cwd = fixture.app.session(&child).unwrap().cwd.clone();

    show_image(&mut fixture, &child, "out/a.png");

    assert_eq!(copies_asked(&fixture)[0].0, cwd.join("out/a.png"));
}

#[test]
fn an_image_of_another_session_is_kept() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, child.clone());
    select(&mut fixture.app, &fixture.store, parent);
    fixture.files.add_file("/work/shot.png", "pixels");

    let reply = show_image(&mut fixture, &child, "/work/shot.png");
    answer_files(&mut fixture);

    assert_eq!(
        reply.answers(),
        [Ok(
            "kept in the session; the user sees it when they open the session".to_owned()
        )]
    );
    assert_eq!(fixture.app.take_shown(), None);
    assert_eq!(
        images(&fixture, &child),
        [kept("/work/shot.png", "1-shot.png")]
    );
}

#[test]
fn an_image_that_cannot_be_kept_is_refused_and_not_recorded() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    let reply = show_image(&mut fixture, &parent, "/work/gone.png");
    answer_files(&mut fixture);

    assert_eq!(
        reply.answers(),
        [Err("cannot show /work/gone.png: no such file".to_owned())]
    );
    assert_eq!(fixture.app.take_shown(), None);
    assert_eq!(images(&fixture, &parent), []);
}

#[test]
fn a_blank_path_is_refused_without_asking() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();

    for blank in ["", "  "] {
        let reply = show_image(&mut fixture, &parent, blank);
        assert_eq!(reply.answers(), [Err("show_image needs a path".to_owned())]);
    }

    assert_eq!(copies_asked(&fixture), []);
}

#[test]
fn an_image_from_an_unknown_session_is_refused() {
    let Family { mut fixture, .. } = family();

    let reply = show_image(&mut fixture, &SessionId::new(), "/work/shot.png");

    assert!(matches!(reply.answers().as_slice(), [Err(_)]));
    assert_eq!(copies_asked(&fixture), []);
}

#[test]
fn two_images_in_flight_each_get_their_answer() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.files.add_file("/work/shot.png", "pixels");

    let first = show_image(&mut fixture, &parent, "/work/shot.png");
    let gone = show_image(&mut fixture, &parent, "/work/gone.png");
    let second = show_image(&mut fixture, &parent, "/work/shot.png");
    answer_files(&mut fixture);

    assert_eq!(first.answers(), [Ok("shown to the user".to_owned())]);
    assert!(gone.answers()[0].is_err());
    assert_eq!(second.answers(), [Ok("shown to the user".to_owned())]);
    assert_eq!(
        images(&fixture, &parent),
        [
            kept("/work/shot.png", "1-shot.png"),
            kept("/work/shot.png", "2-shot.png")
        ]
    );
}

#[test]
fn a_session_deleted_meanwhile_is_told_so() {
    let Family {
        mut fixture,
        project,
        ..
    } = family();
    let session = attached_session(&mut fixture, &project, Scope::Project);
    fixture.files.add_file("/work/shot.png", "pixels");
    let reply = show_image(&mut fixture, &session, "/work/shot.png");

    fixture.app.delete(session.clone(), &[]).unwrap();
    let deleted = (project, session);
    answer_files(&mut fixture);

    assert_eq!(reply.answers(), [Err("the session was deleted".to_owned())]);
    assert_eq!(fixture.app.take_shown(), None);
    // The copy arrived in the folder after the first deletion, so the folder goes again.
    let deletions = fixture.store.deletions();
    assert_eq!(deletions, [deleted.clone(), deleted]);
}

#[test]
fn an_answer_nobody_waits_for_changes_nothing() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    fixture
        .app
        .apply_files_event(FilesEvent::Answered {
            request: FilesRequestId(99_999),
            answers: vec![Ok(crate::files::FilesAnswer::ImageKept(
                "1-shot.png".into(),
            ))],
        })
        .unwrap();

    assert_eq!(fixture.app.take_shown(), None);
    assert_eq!(images(&fixture, &parent), []);
}

/// Lets `session` draw `markup` with `show_svg`: the agent reports its tool call, and the call
/// arrives.
fn draw(fixture: &mut Fixture, session: &SessionId, markup: &str) {
    tool_call(
        fixture,
        session,
        &serde_json::json!({ "svg": markup }).to_string(),
    );
    show(fixture, session, drawing(DrawingKind::Svg, markup)).unwrap();
}

/// Reports a `show_svg` call of `session` with `input`.
fn tool_call(fixture: &mut Fixture, session: &SessionId, input: &str) {
    send(
        fixture,
        session,
        AgentUpdate::ToolCall {
            id: ToolCallId::new(input),
            title: "mcp__partitur__show_svg".into(),
            kind: ToolKind::Other,
            status: ToolStatus::Completed,
            content: Vec::new(),
            locations: Vec::new(),
            raw_input: Some(input.into()),
            call_result: None,
            widget: None,
        },
    );
}

/// What a session that drew `markup` shows.
fn drawn(markup: &str) -> ToShow {
    ToShow::Drawing(drawing(DrawingKind::Svg, markup))
}

/// Whether something `session` showed waits for the user, which the store agrees on.
fn waits(fixture: &Fixture, session: &SessionId) -> bool {
    let held = fixture.app.session(session).unwrap();
    let stored = saved(&fixture.store, &held.project, session);
    assert_eq!(stored.shown_waiting, held.shown_waiting);
    !held.shown_waiting.is_empty()
}

/// A family whose orchestrator is selected and whose child drew `<svg/>` meanwhile, after a
/// restart: no transcript is loaded.
fn restarted_with_a_drawing() -> Family {
    let mut family = family();
    select(
        &mut family.fixture.app,
        &family.fixture.store,
        family.parent.clone(),
    );
    draw(&mut family.fixture, &family.child, "<svg/>");
    let store: MemoryStore = family.fixture.store.clone();
    family.fixture = fixture_with(store);
    assert!(waits(&family.fixture, &family.child));
    family
}

#[test]
fn a_kept_drawing_marks_its_session() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    draw(&mut fixture, &child, "<svg/>");

    assert!(waits(&fixture, &child));
    assert!(!waits(&fixture, &parent));
    let project = fixture.app.session(&child).unwrap().project.clone();
    assert!(saved(&fixture.store, &project, &child).unread);
}

#[test]
fn opening_the_session_shows_the_newest_once() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, child.clone());
    select(&mut fixture.app, &fixture.store, parent.clone());
    fixture.files.add_file("/work/shot.png", "pixels");
    draw(&mut fixture, &child, "<svg/>");
    show_image(&mut fixture, &child, "/work/shot.png");
    answer_files(&mut fixture);
    let dir = fixture.app.attachment_dir(&child).unwrap();

    select(&mut fixture.app, &fixture.store, child.clone());

    assert_eq!(
        fixture.app.take_shown(),
        Some(ToShow::Image(dir.join("1-shot.png")))
    );
    assert!(!waits(&fixture, &child));

    select(&mut fixture.app, &fixture.store, parent);
    select(&mut fixture.app, &fixture.store, child);
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn it_waits_for_the_history_to_load() {
    let Family {
        mut fixture, child, ..
    } = restarted_with_a_drawing();

    fixture.app.select_session(child.clone()).unwrap();
    assert_eq!(fixture.app.take_shown(), None);
    assert!(waits(&fixture, &child));

    settle_store(&mut fixture);
    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg/>")));
    assert!(!waits(&fixture, &child));
}

#[test]
fn leaving_before_the_history_loaded_keeps_the_mark() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = restarted_with_a_drawing();

    fixture.app.select_session(child.clone()).unwrap();
    fixture.app.select_session(parent).unwrap();
    settle_store(&mut fixture);
    assert_eq!(fixture.app.take_shown(), None);
    assert!(waits(&fixture, &child));

    fixture.app.select_session(child.clone()).unwrap();
    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg/>")));
    assert!(!waits(&fixture, &child));
}

#[test]
fn a_history_that_cannot_be_read_keeps_the_mark() {
    let Family {
        mut fixture, child, ..
    } = restarted_with_a_drawing();

    fixture.store.set_corrupt_updates_of(child.clone());
    fixture.app.select_session(child.clone()).unwrap();
    let errors = crate::testing::apply_store(&mut fixture.app, &fixture.store);

    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(fixture.app.take_shown(), None);
    assert!(waits(&fixture, &child));
}

#[test]
fn what_was_shown_in_the_open_session_does_not_wait() {
    let Family {
        mut fixture,
        parent,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent.clone());

    draw(&mut fixture, &parent, "<svg/>");

    assert!(!waits(&fixture, &parent));
    assert!(!fixture.app.session(&parent).unwrap().unread);
}

#[test]
fn an_image_finished_after_the_session_was_opened_is_shown_once() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = family();
    select(&mut fixture.app, &fixture.store, parent);
    fixture.files.add_file("/work/shot.png", "pixels");
    let reply = show_image(&mut fixture, &child, "/work/shot.png");

    select(&mut fixture.app, &fixture.store, child.clone());
    assert_eq!(fixture.app.take_shown(), None);
    answer_files(&mut fixture);

    assert_eq!(reply.answers(), [Ok("shown to the user".to_owned())]);
    assert!(fixture.app.take_shown().is_some());
    assert_eq!(fixture.app.take_shown(), None);
    assert!(!waits(&fixture, &child));
}

/// A family whose child drew `<svg id='seen'/>` while the user looked at it; its orchestrator is
/// selected since.
fn with_a_seen_drawing() -> Family {
    let mut family = family();
    let fixture = &mut family.fixture;
    select(&mut fixture.app, &fixture.store, family.child.clone());
    draw(fixture, &family.child, "<svg id='seen'/>");
    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg id='seen'/>")));
    select(&mut fixture.app, &fixture.store, family.parent.clone());
    family
}

#[test]
fn a_drawing_nobody_can_read_reopens_nothing_already_seen() {
    let Family {
        mut fixture, child, ..
    } = with_a_seen_drawing();
    tool_call(&mut fixture, &child, "not json");
    show(&mut fixture, &child, drawing(DrawingKind::Svg, "<svg/>")).unwrap();

    select(&mut fixture.app, &fixture.store, child.clone());

    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_drawing_nobody_can_read_leaves_the_one_before_it_to_open() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = with_a_seen_drawing();
    draw(&mut fixture, &child, "<svg id='unseen'/>");
    show(&mut fixture, &child, drawing(DrawingKind::Svg, "<svg/>")).unwrap();

    select(&mut fixture.app, &fixture.store, child.clone());
    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg id='unseen'/>")));

    select(&mut fixture.app, &fixture.store, parent);
    select(&mut fixture.app, &fixture.store, child);
    assert_eq!(fixture.app.take_shown(), None);
}

#[test]
fn a_drawing_reported_only_after_its_session_was_opened_opens_then() {
    let Family {
        mut fixture, child, ..
    } = with_a_seen_drawing();
    show(&mut fixture, &child, drawing(DrawingKind::Svg, "<svg/>")).unwrap();
    select(&mut fixture.app, &fixture.store, child.clone());
    assert_eq!(fixture.app.take_shown(), None);
    assert!(waits(&fixture, &child));

    tool_call(&mut fixture, &child, r#"{"svg":"<svg/>"}"#);

    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg/>")));
    assert!(!waits(&fixture, &child));
}

#[test]
fn a_drawing_made_while_the_history_loads_opens_once() {
    let Family {
        mut fixture, child, ..
    } = with_a_seen_drawing();
    draw(&mut fixture, &child, "<svg id='unseen'/>");
    fixture.app.unload(&child);
    fixture.app.select_session(child.clone()).unwrap();

    draw(&mut fixture, &child, "<svg id='new'/>");
    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg id='new'/>")));
    settle_store(&mut fixture);

    assert_eq!(fixture.app.take_shown(), None);
    assert!(!waits(&fixture, &child));
}

#[test]
fn of_two_calls_reported_out_of_order_the_newer_call_opens() {
    let Family {
        mut fixture,
        parent,
        child,
        ..
    } = with_a_seen_drawing();
    for markup in ["<svg id='1'/>", "<svg id='2'/>"] {
        show(&mut fixture, &child, drawing(DrawingKind::Svg, markup)).unwrap();
    }
    for markup in ["<svg id='2'/>", "<svg id='1'/>"] {
        let input = serde_json::json!({ "svg": markup }).to_string();
        tool_call(&mut fixture, &child, &input);
    }

    select(&mut fixture.app, &fixture.store, child.clone());
    assert_eq!(fixture.app.take_shown(), Some(drawn("<svg id='2'/>")));

    select(&mut fixture.app, &fixture.store, parent);
    select(&mut fixture.app, &fixture.store, child);
    assert_eq!(fixture.app.take_shown(), None);
}
