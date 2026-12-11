//! Preparing the files attached to a prompt before it is sent.
//!
//! The files are readied by the [`Attachments`] port, which copies every image among them
//! into the session's attachment folder and encodes it for the agent; how the copies are
//! named and where their previews go is the port's to decide. A preparation that fails says
//! so as `cannot attach <path>: <reason>` and leaves nothing behind.
//!
//! None of this runs on the update loop: [`prepare`] and [`discard`] each run on a thread of
//! their own and resolve as tasks.

use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;
use partitur_core::{Attachments, Prepared, SentAttachment};

use crate::background::off_loop;

/// Readies `files` in the attachment folder `dir` through `attachments` on a thread of its
/// own (`prepare-prompt`) and resolves with one [`Prepared`] per file, in order, or with why
/// they could not be prepared.
pub(crate) fn prepare(
    attachments: Arc<dyn Attachments>,
    dir: PathBuf,
    files: Vec<PathBuf>,
) -> Task<Result<Vec<Prepared>, String>> {
    Task::future(off_loop("prepare-prompt", move || {
        attachments
            .prepare(&dir, &files)
            .map_err(|error| error.to_string())
    }))
    .map(|done| done.unwrap_or_else(|| Err("cannot prepare the attachments".to_owned())))
}

/// Removes the copies and previews of `sent` from the attachment folder `dir` through
/// `attachments` on a thread of its own (`discard-attachments`).
pub(crate) fn discard(
    attachments: Arc<dyn Attachments>,
    dir: PathBuf,
    sent: Vec<SentAttachment>,
) -> Task<()> {
    Task::future(off_loop("discard-attachments", move || {
        attachments.discard(&dir, &sent);
    }))
    .map(|_| ())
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
    use std::sync::Arc;

    use partitur_core::SentAttachment;
    use partitur_core::testing::MemoryAttachments;

    use super::{discard, prepare};
    use crate::test_support::first_output;

    fn dir() -> PathBuf {
        PathBuf::from("/data/s/attachments")
    }

    #[test]
    fn prepare_hands_the_files_to_the_port_off_the_caller() {
        let attachments = MemoryAttachments::new();
        attachments.put("/work/shot.png", b"png".to_vec());
        let files = vec![PathBuf::from("/work/shot.png")];

        let prepared = first_output(prepare(Arc::new(attachments.clone()), dir(), files)).unwrap();

        assert_eq!(
            prepared[0].sent,
            SentAttachment::Image {
                name: "shot.png".into(),
                copy: "1-shot.png".into(),
                preview: Some("1-shot.png.preview.png".into()),
            }
        );
        assert_eq!(attachments.files().len(), 2);
    }

    #[test]
    fn a_failed_preparation_resolves_with_the_ports_reason() {
        let files = vec![PathBuf::from("/gone.png")];

        let failed = first_output(prepare(Arc::new(MemoryAttachments::new()), dir(), files));

        assert_eq!(
            failed,
            Err("cannot attach /gone.png: no such file".to_owned())
        );
    }

    #[test]
    fn discard_removes_the_copies_through_the_port() {
        let attachments = MemoryAttachments::new();
        attachments.put("/work/shot.png", b"png".to_vec());
        let port: Arc<MemoryAttachments> = Arc::new(attachments.clone());
        let files = vec![PathBuf::from("/work/shot.png")];
        let sent = first_output(prepare(port.clone(), dir(), files))
            .unwrap()
            .into_iter()
            .map(|one| one.sent)
            .collect();

        first_output(discard(port, dir(), sent));

        assert!(attachments.files().is_empty());
    }
}
