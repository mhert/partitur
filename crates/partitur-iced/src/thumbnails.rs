//! The small pictures on the chips of attached images.
//!
//! As with the previews of sent images (see `previews`), whether an attachment has a picture
//! to show is decided in the update loop, never while drawing: after every message that is not
//! a stream of frames, [`sync`] looks at the attachments of the current session's composer and
//! starts decoding each image among them (see [`image_mime`]) it has not seen yet, on a thread
//! of its own (`thumbnail-load`). The file is decoded and scaled down to at most twice
//! [`THUMB_SIDE`] on its longer side, so it stays sharp on a high-density screen. The outcome
//! comes back as [`Message::Thumbnail`] and is kept by the file's path, a picture or the fact
//! that the file could not be decoded. Until its picture is there, and for every other file,
//! the chip shows only the file's name.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::Task;
use iced::widget::image::Handle;
use partitur_core::image_mime;

use crate::app::Message;
use crate::background::off_loop;

/// The height of the picture on an image's chip, in logical pixels.
pub(crate) const THUMB_SIDE: u16 = 32;

/// The thumbnails asked for so far, by the path of their file.
#[derive(Debug, Default)]
pub(crate) struct Thumbnails {
    files: HashMap<PathBuf, Thumb>,
}

/// Where the thumbnail of one file stands.
#[derive(Debug)]
enum Thumb {
    /// The file is being decoded.
    Loading,
    /// The decoded picture.
    Ready(Handle),
    /// The file could not be read or decoded.
    Missing,
}

impl Thumbnails {
    /// The thumbnail of the attached file `path`, once there is one.
    pub(crate) fn get(&self, path: &Path) -> Option<&Handle> {
        match self.files.get(path) {
            Some(Thumb::Ready(handle)) => Some(handle),
            Some(Thumb::Loading | Thumb::Missing) | None => None,
        }
    }

    /// Keeps the outcome of decoding `path`: its thumbnail, or `None` when it could not be
    /// decoded. An outcome for a file that was never asked for is dropped.
    pub(crate) fn keep(&mut self, path: PathBuf, picture: Option<Handle>) {
        if let Some(thumb) = self.files.get_mut(&path) {
            *thumb = picture.map_or(Thumb::Missing, Thumb::Ready);
        }
    }
}

/// Has `thumbnails` start decoding every image among `attachments` that was not asked for
/// yet, and returns the work that decodes them.
pub(crate) fn sync(thumbnails: &mut Thumbnails, attachments: &[PathBuf]) -> Task<Message> {
    let loads: Vec<Task<Message>> = attachments
        .iter()
        .filter(|path| image_mime(path).is_some())
        .filter_map(|path| {
            if thumbnails.files.contains_key(path) {
                return None;
            }
            thumbnails.files.insert(path.clone(), Thumb::Loading);
            Some(load(path.clone()))
        })
        .collect();
    Task::batch(loads)
}

/// Decodes the thumbnail of `path` on a thread of its own (`thumbnail-load`) and resolves
/// with [`Message::Thumbnail`].
pub(crate) fn load(path: PathBuf) -> Task<Message> {
    Task::future(off_loop("thumbnail-load", {
        let path = path.clone();
        move || decode(&path)
    }))
    .map(move |done| Message::Thumbnail(path.clone(), done.flatten()))
}

/// The picture in the file `path`, scaled down to at most twice [`THUMB_SIDE`] on its longer
/// side; `None` when it cannot be read or decoded.
fn decode(path: &Path) -> Option<Handle> {
    let side = u32::from(THUMB_SIDE) * 2;
    let rgba = ::image::open(path).ok()?.thumbnail(side, side).into_rgba8();
    Some(Handle::from_rgba(
        rgba.width(),
        rgba.height(),
        rgba.into_raw(),
    ))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]

    use super::*;
    use crate::test_support::{first_output, temp_dir};

    #[test]
    fn an_image_decodes_into_a_thumbnail() {
        let dir = temp_dir();
        let path = dir.path().join("a.png");
        ::image::RgbaImage::new(200, 100).save(&path).unwrap();

        let message = first_output(load(path.clone()));

        let Message::Thumbnail(loaded, Some(Handle::Rgba { width, height, .. })) = &message else {
            panic!("{message:?}");
        };
        assert_eq!(loaded, &path);
        assert_eq!((*width, *height), (64, 32));
    }

    #[test]
    fn a_missing_file_has_no_thumbnail() {
        let dir = temp_dir();
        let path = dir.path().join("gone.png");

        let message = first_output(load(path.clone()));

        assert_eq!(message, Message::Thumbnail(path, None));
    }

    #[test]
    fn sync_asks_only_for_images_once() {
        let mut thumbnails = Thumbnails::default();
        let attachments = [PathBuf::from("/tmp/a.png"), PathBuf::from("/tmp/b.txt")];

        assert_eq!(sync(&mut thumbnails, &attachments).units(), 1);
        assert_eq!(sync(&mut thumbnails, &attachments).units(), 0);
        assert!(thumbnails.get(Path::new("/tmp/a.png")).is_none());

        thumbnails.keep(PathBuf::from("/tmp/a.png"), None);
        assert!(thumbnails.get(Path::new("/tmp/a.png")).is_none());
        let picture = Handle::from_rgba(1, 1, vec![0, 0, 0, 255]);
        thumbnails.keep(PathBuf::from("/tmp/a.png"), Some(picture.clone()));
        assert_eq!(thumbnails.get(Path::new("/tmp/a.png")), Some(&picture));
        thumbnails.keep(PathBuf::from("/tmp/c.png"), Some(picture));
        assert!(thumbnails.get(Path::new("/tmp/c.png")).is_none());
    }
}
