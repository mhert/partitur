//! The port the files attached to a prompt are kept through, and the vocabulary it speaks.
//!
//! A prompt's attachments live in the session's attachment folder, which the store names
//! ([`Store::attachment_dir`](crate::Store::attachment_dir)) and whose layout is the store's
//! own. [`Attachments`] is how the rest of Partitur puts files there and takes them away
//! again, so no one else writes into that folder or knows how its files are named.
//!
//! [`Attachments::prepare`] readies the files of a prompt that is about to be sent: every image
//! among them (see [`image_mime`]) is copied into the folder, with a small
//! preview beside it, and encoded as the inline content the agent is sent, so the transcript
//! shows exactly what was sent even after the original changed or vanished; any other file is
//! only linked and never read. [`Attachments::discard`] removes the copies of a prompt that
//! was not sent after all. [`Attachments::save_pasted`] keeps an image pasted from the
//! clipboard as a file of its own, so a saved draft keeps it across restarts, and
//! [`Attachments::discard_pasted`] removes one again.
//!
//! Every method blocks on the disk, so none may run on the UI's update loop: the UI calls them
//! on a thread of their own.

use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::app::Prepared;
use crate::backend::SentAttachment;

/// The pixels of an image pasted from the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PastedImage {
    /// The width in pixels.
    pub width: usize,
    /// The height in pixels.
    pub height: usize,
    /// The pixels, row by row, four bytes (red, green, blue, alpha) each.
    pub rgba: Vec<u8>,
}

/// Why an attachment could not be kept.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum AttachmentError {
    /// An image could not be read or copied.
    #[error("cannot attach {}: {reason}", path.display())]
    Attach {
        /// The file that was to be attached.
        path: PathBuf,
        /// What went wrong.
        reason: String,
    },
    /// A pasted image could not be saved, for the reason given.
    #[error("cannot save the pasted image: {0}")]
    Paste(String),
    /// Nothing keeps attachments here.
    #[error("attachments cannot be kept here")]
    Unavailable,
}

/// Keeps the files attached to prompts in a session's attachment folder; see the module
/// documentation. Every method blocks on the disk.
pub trait Attachments: Send + Sync {
    /// Readies `files` for a prompt of the session whose attachment folder is `dir`, one
    /// [`Prepared`] per file, in order.
    ///
    /// # Errors
    ///
    /// Returns [`AttachmentError::Attach`] naming the first image that could not be read or
    /// copied; every copy and preview written before it is removed again.
    fn prepare(&self, dir: &Path, files: &[PathBuf]) -> Result<Vec<Prepared>, AttachmentError>;

    /// Removes the copies and previews of `sent` from the attachment folder `dir`. A file that
    /// is not there, or cannot be removed, is left alone.
    fn discard(&self, dir: &Path, sent: &[SentAttachment]);

    /// Saves `image` as a file of its own for the session whose attachment folder is `dir`,
    /// and returns the file's path.
    ///
    /// # Errors
    ///
    /// Returns [`AttachmentError::Paste`] when the pixels do not match the image's size or
    /// the file cannot be written.
    fn save_pasted(&self, dir: &Path, image: &PastedImage) -> Result<PathBuf, AttachmentError>;

    /// Removes the pasted image saved at `path`. A file that is not there, or cannot be
    /// removed, is left alone.
    fn discard_pasted(&self, path: &Path);
}

/// The [`Attachments`] of a Partitur that keeps none: nothing is prepared or saved, and there
/// is nothing to discard.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoAttachments;

impl Attachments for NoAttachments {
    fn prepare(&self, _dir: &Path, _files: &[PathBuf]) -> Result<Vec<Prepared>, AttachmentError> {
        Err(AttachmentError::Unavailable)
    }

    fn discard(&self, _dir: &Path, _sent: &[SentAttachment]) {}

    fn save_pasted(&self, _dir: &Path, _image: &PastedImage) -> Result<PathBuf, AttachmentError> {
        Err(AttachmentError::Unavailable)
    }

    fn discard_pasted(&self, _path: &Path) {}
}

/// The media type of an image the agent can be sent inline, judged by the file extension.
pub fn image_mime(path: &Path) -> Option<&'static str> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn only_image_extensions_have_a_media_type_in_any_case() {
        let mime = |name: &str| image_mime(Path::new(name));

        assert_eq!(mime("a.PNG"), Some("image/png"));
        assert_eq!(mime("b.jpg"), Some("image/jpeg"));
        assert_eq!(mime("c.Jpeg"), Some("image/jpeg"));
        assert_eq!(mime("d.gif"), Some("image/gif"));
        assert_eq!(mime("e.webp"), Some("image/webp"));
        assert_eq!(mime("notes.txt"), None);
        assert_eq!(mime("png"), None);
    }

    #[test]
    fn the_errors_say_what_could_not_be_kept() {
        let attach = AttachmentError::Attach {
            path: PathBuf::from("/a/shot.png"),
            reason: "gone".into(),
        };
        assert_eq!(attach.to_string(), "cannot attach /a/shot.png: gone");
        assert_eq!(
            AttachmentError::Paste("full".into()).to_string(),
            "cannot save the pasted image: full"
        );
    }

    #[test]
    fn without_a_keeper_nothing_is_prepared_or_saved() {
        let dir = Path::new("/data/s/attachments");
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        assert_eq!(
            NoAttachments.prepare(dir, &[PathBuf::from("/a.txt")]),
            Err(AttachmentError::Unavailable)
        );
        assert_eq!(
            NoAttachments.save_pasted(dir, &image),
            Err(AttachmentError::Unavailable)
        );
        NoAttachments.discard(dir, &[]);
        NoAttachments.discard_pasted(dir);
    }
}
