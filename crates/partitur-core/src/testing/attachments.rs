//! An in-memory stand-in for the attachment folders.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::locked;
use crate::app::Prepared;
use crate::attachments::image_mime;
use crate::attachments::{AttachmentError, Attachments, PastedImage};
use crate::backend::PromptContent;
use crate::backend::SentAttachment;

/// The folder in an attachment folder that pasted images are kept in.
const PASTED: &str = "pasted";

#[derive(Debug, Default)]
struct Kept {
    /// The bytes of the files a test said exist, by path.
    sources: BTreeMap<PathBuf, Vec<u8>>,
    /// The files in the attachment folders, by path.
    files: BTreeMap<PathBuf, Vec<u8>>,
    /// How many images were pasted, which names the next one.
    pasted: u64,
}

/// [`Attachments`] kept in memory, as a cheap handle to shared state: keep a clone and hand
/// the other over. It names its files as the disk does: a copy `<n>-<name>` with the smallest
/// free `n` from 1, its preview `<copy>.preview.png`, a pasted image in the folder `pasted`.
/// An image is read from the sources a test gave with [`put`](Self::put); one that was not
/// given cannot be read, as a file that is missing on the disk cannot. A preview holds the
/// image's bytes, since nothing is decoded here.
#[derive(Debug, Clone, Default)]
pub struct MemoryAttachments {
    kept: Arc<Mutex<Kept>>,
}

impl MemoryAttachments {
    /// No file anywhere.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Makes `path` a file holding `bytes`, for [`prepare`](Attachments::prepare) to read.
    pub fn put(&self, path: impl Into<PathBuf>, bytes: impl Into<Vec<u8>>) {
        locked(&self.kept).sources.insert(path.into(), bytes.into());
    }

    /// Every file in the attachment folders, in path order.
    #[must_use]
    pub fn files(&self) -> Vec<PathBuf> {
        locked(&self.kept).files.keys().cloned().collect()
    }

    /// The bytes of the file at `path` in an attachment folder, `None` when there is none.
    #[must_use]
    pub fn read(&self, path: &Path) -> Option<Vec<u8>> {
        locked(&self.kept).files.get(path).cloned()
    }
}

/// The name of `file`, as an attachment is called after it.
fn name_of(file: &Path) -> String {
    file.file_name().map_or_else(
        || file.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

impl Attachments for MemoryAttachments {
    fn prepare(&self, dir: &Path, files: &[PathBuf]) -> Result<Vec<Prepared>, AttachmentError> {
        let mut kept = locked(&self.kept);
        let mut written = Vec::new();
        let mut prepared = Vec::with_capacity(files.len());
        for file in files {
            let name = name_of(file);
            let Some(mime) = image_mime(file) else {
                prepared.push(Prepared {
                    content: PromptContent::FileLink { path: file.clone() },
                    sent: SentAttachment::File {
                        name,
                        path: file.clone(),
                    },
                });
                continue;
            };
            let Some(bytes) = kept.sources.get(file).cloned() else {
                for path in &written {
                    kept.files.remove(path);
                }
                return Err(AttachmentError::Attach {
                    path: file.clone(),
                    reason: "no such file".into(),
                });
            };
            let copy = (1..=u32::MAX)
                .map(|n| format!("{n}-{name}"))
                .find(|copy| !kept.files.contains_key(&dir.join(copy)))
                .unwrap_or_default();
            let preview = format!("{copy}.preview.png");
            for path in [dir.join(&copy), dir.join(&preview)] {
                kept.files.insert(path.clone(), bytes.clone());
                written.push(path);
            }
            prepared.push(Prepared {
                content: PromptContent::image(mime, &bytes),
                sent: SentAttachment::Image {
                    name,
                    copy: PathBuf::from(copy),
                    preview: Some(PathBuf::from(preview)),
                },
            });
        }
        Ok(prepared)
    }

    fn discard(&self, dir: &Path, sent: &[SentAttachment]) {
        let mut kept = locked(&self.kept);
        for attachment in sent {
            if let SentAttachment::Image { copy, preview, .. } = attachment {
                kept.files.remove(&dir.join(copy));
                if let Some(preview) = preview {
                    kept.files.remove(&dir.join(preview));
                }
            }
        }
    }

    fn save_pasted(&self, dir: &Path, image: &PastedImage) -> Result<PathBuf, AttachmentError> {
        let expected = image
            .width
            .checked_mul(image.height)
            .and_then(|pixels| pixels.checked_mul(4));
        if expected != Some(image.rgba.len()) {
            return Err(AttachmentError::Paste(format!(
                "{} bytes do not make a {}×{} image",
                image.rgba.len(),
                image.width,
                image.height
            )));
        }
        let mut kept = locked(&self.kept);
        kept.pasted += 1;
        let path = dir.join(PASTED).join(format!("pasted-{}.png", kept.pasted));
        kept.files.insert(path.clone(), image.rgba.clone());
        Ok(path)
    }

    fn discard_pasted(&self, path: &Path) {
        locked(&self.kept).files.remove(path);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn dir() -> PathBuf {
        PathBuf::from("/data/s/attachments")
    }

    #[test]
    fn an_image_is_copied_with_a_preview_and_any_other_file_is_linked() {
        let attachments = MemoryAttachments::new();
        attachments.put("/work/shot.png", b"png".to_vec());
        let files = [PathBuf::from("/work/notes.txt"), "/work/shot.png".into()];

        let prepared = attachments.prepare(&dir(), &files).unwrap();

        assert_eq!(
            prepared[0].sent,
            SentAttachment::File {
                name: "notes.txt".into(),
                path: "/work/notes.txt".into()
            }
        );
        assert_eq!(
            prepared[1].content,
            PromptContent::image("image/png", b"png")
        );
        assert_eq!(
            prepared[1].sent,
            SentAttachment::Image {
                name: "shot.png".into(),
                copy: "1-shot.png".into(),
                preview: Some("1-shot.png.preview.png".into()),
            }
        );
        assert_eq!(
            attachments.files(),
            [
                dir().join("1-shot.png"),
                dir().join("1-shot.png.preview.png")
            ]
        );
        assert_eq!(
            attachments.read(&dir().join("1-shot.png")),
            Some(b"png".to_vec())
        );
    }

    #[test]
    fn a_second_image_of_the_same_name_gets_the_next_number() {
        let attachments = MemoryAttachments::new();
        attachments.put("/a/shot.png", b"a".to_vec());
        attachments.put("/b/shot.png", b"b".to_vec());

        let prepared = attachments
            .prepare(&dir(), &["/a/shot.png".into(), "/b/shot.png".into()])
            .unwrap();

        assert!(matches!(
            &prepared[1].sent,
            SentAttachment::Image { copy, .. } if copy == Path::new("2-shot.png")
        ));
    }

    #[test]
    fn an_image_that_cannot_be_read_fails_and_leaves_nothing() {
        let attachments = MemoryAttachments::new();
        attachments.put("/a/shot.png", b"a".to_vec());

        let failed = attachments.prepare(&dir(), &["/a/shot.png".into(), "/gone.png".into()]);

        assert_eq!(
            failed,
            Err(AttachmentError::Attach {
                path: "/gone.png".into(),
                reason: "no such file".into()
            })
        );
        assert!(attachments.files().is_empty());
    }

    #[test]
    fn discarding_removes_the_copy_and_its_preview() {
        let attachments = MemoryAttachments::new();
        attachments.put("/a/shot.png", b"a".to_vec());
        let prepared = attachments
            .prepare(&dir(), &["/a/shot.png".into()])
            .unwrap();
        let sent: Vec<_> = prepared.into_iter().map(|one| one.sent).collect();

        attachments.discard(&dir(), &sent);

        assert!(attachments.files().is_empty());
    }

    #[test]
    fn a_pasted_image_is_kept_in_the_pasted_folder_until_it_is_discarded() {
        let attachments = MemoryAttachments::new();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4],
        };

        let first = attachments.save_pasted(&dir(), &image).unwrap();
        let second = attachments.save_pasted(&dir(), &image).unwrap();

        assert_eq!(first.parent(), Some(dir().join("pasted").as_path()));
        assert_ne!(first, second);
        attachments.discard_pasted(&first);
        assert_eq!(attachments.files(), [second]);
    }

    #[test]
    fn pixels_that_do_not_match_the_size_are_refused() {
        let image = PastedImage {
            width: 2,
            height: 2,
            rgba: vec![0; 4],
        };

        let refused = MemoryAttachments::new().save_pasted(&dir(), &image);

        assert_eq!(
            refused,
            Err(AttachmentError::Paste(
                "4 bytes do not make a 2×2 image".into()
            ))
        );
    }
}
