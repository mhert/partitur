#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;
use crate::app::test_support::{project_at, stored_session};
use crate::files::FilesError;
use crate::testing::RecordingReply;

const DIR: &str = "/data/attachments";

/// A component one call waits in, with the session that made it and the call's request.
fn waiting() -> (ShownImages, SessionId, FilesRequestId) {
    let session = stored_session(&project_at("/work", "work"), "shower", 1);
    let mut images = ShownImages::default();
    let reply: Arc<dyn ToolReply> = RecordingReply::new();
    let ask = images
        .keep(
            &session,
            Path::new("shot.png"),
            DIR.into(),
            &reply,
            &mut Ids::new(),
        )
        .unwrap();
    (images, session.id, ask.request)
}

#[test]
fn an_answer_without_a_copy_is_told_as_such() {
    for answers in [Vec::new(), vec![Ok(FilesAnswer::Read(None))]] {
        let (mut images, _, request) = waiting();

        let Some(ImageEffect::Reply { answer, .. }) = images.answered(request, answers) else {
            panic!("a refusal");
        };

        assert_eq!(answer, Err("the file system gave no answer".to_owned()));
    }
}

#[test]
fn an_answer_is_taken_once() {
    let (mut images, session, request) = waiting();
    let kept = || vec![Ok(FilesAnswer::ImageKept("1-shot.png".into()))];

    let Some(ImageEffect::Record {
        session: of,
        image,
        shown,
        ..
    }) = images.answered(request, kept())
    else {
        panic!("a record");
    };

    assert_eq!(of, session);
    assert_eq!(image.path, Path::new("/work/shot.png"));
    assert_eq!(image.copy, Path::new("1-shot.png"));
    assert_eq!(shown, ToShow::Image(Path::new(DIR).join("1-shot.png")));
    assert!(images.answered(request, kept()).is_none());
}

#[test]
fn a_port_that_is_gone_is_told_in_its_words() {
    let (mut images, _, request) = waiting();
    let gone = FilesError::Unavailable("no threads".into());

    let Some(ImageEffect::Reply { answer, .. }) = images.answered(request, vec![Err(gone)]) else {
        panic!("a refusal");
    };

    assert_eq!(
        answer,
        Err("the file system is unavailable: no threads".to_owned())
    );
}
