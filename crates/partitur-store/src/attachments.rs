//! The files attached to prompts, kept in a session's attachment folder on the disk.
//!
//! [`DiskAttachments`] is the [`Attachments`] port over the folder the store names for a
//! session ([`StatePaths::attachment_dir`](crate::StatePaths)). Its layout is decided here and
//! nowhere else:
//!
//! ```text
//! <attachments>/<n>-<file name>              the copy of an attached image
//! <attachments>/<copy>.preview.png           its preview
//! <attachments>/pasted/pasted-<time>.png     an image pasted from the clipboard
//! ```
//!
//! Every image among a prompt's files (see [`image_mime`]) is read, copied into the folder and
//! encoded as the inline content the agent is sent, so the transcript can show exactly what
//! was sent even after the original changed or vanished. The copy is named `<n>-<file name>`,
//! with the smallest `n` from 1 that makes it a new file. Next to it a preview of at most
//! 240×240 pixels is saved as `<copy>.preview.png`, or `<copy>.<k>.preview.png` with the
//! smallest `k` from 2 when that name is taken; an image that cannot be previewed is sent all
//! the same, without one. Any other file is only linked and never read. No existing file is
//! ever overwritten. The records keep file names only, so the folder can move with the
//! session.
//!
//! Reading or copying an image is fatal: the whole preparation fails and removes every copy
//! and preview it had written.
//!
//! A pasted image is saved as a PNG, one uniquely named file per paste, in the folder
//! `pasted`. On Unix that folder is created for the user alone, and a folder there that other
//! users can reach, or a link in its place, is refused. Discarding a pasted image removes the
//! folder too once it is empty.

use std::fs::{self, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use image::ImageEncoder;
use image::codecs::png::PngEncoder;
use partitur_core::{
    AttachmentError, Attachments, PastedImage, Prepared, PromptContent, SentAttachment, image_mime,
};

/// The longest side of a preview, in pixels.
const PREVIEW_SIDE: u32 = 240;

/// The folder in an attachment folder that pasted images are saved in.
const PASTED_DIR: &str = "pasted";

/// The [`Attachments`] port on the local disk; see the module documentation.
#[derive(Debug, Clone, Copy, Default)]
pub struct DiskAttachments;

impl Attachments for DiskAttachments {
    fn prepare(&self, dir: &Path, files: &[PathBuf]) -> Result<Vec<Prepared>, AttachmentError> {
        let mut written = Vec::new();
        let mut prepared = Vec::with_capacity(files.len());
        for file in files {
            match prepare_one(dir, file, &mut written) {
                Ok(one) => prepared.push(one),
                Err(error) => {
                    for path in &written {
                        let _ = fs::remove_file(path);
                    }
                    return Err(AttachmentError::Attach {
                        path: file.clone(),
                        reason: error.to_string(),
                    });
                }
            }
        }
        Ok(prepared)
    }

    fn discard(&self, dir: &Path, sent: &[SentAttachment]) {
        for attachment in sent {
            if let SentAttachment::Image { copy, preview, .. } = attachment {
                let _ = fs::remove_file(dir.join(copy));
                if let Some(preview) = preview {
                    let _ = fs::remove_file(dir.join(preview));
                }
            }
        }
    }

    fn save_pasted(&self, dir: &Path, image: &PastedImage) -> Result<PathBuf, AttachmentError> {
        let fail = |error: &dyn std::fmt::Display| AttachmentError::Paste(error.to_string());
        let width = u32::try_from(image.width).map_err(|error| fail(&error))?;
        let height = u32::try_from(image.height).map_err(|error| fail(&error))?;
        let expected = image
            .width
            .checked_mul(image.height)
            .and_then(|n| n.checked_mul(4));
        if expected != Some(image.rgba.len()) {
            return Err(fail(&format!(
                "{} bytes do not make a {}×{} image",
                image.rgba.len(),
                image.width,
                image.height
            )));
        }
        let folder = dir.join(PASTED_DIR);
        private_dir(&folder).map_err(|error| fail(&error))?;
        let (path, file) = new_file(&folder).map_err(|error| fail(&error))?;
        PngEncoder::new(BufWriter::new(file))
            .write_image(&image.rgba, width, height, image::ExtendedColorType::Rgba8)
            .map_err(|error| fail(&error))?;
        Ok(path)
    }

    fn discard_pasted(&self, path: &Path) {
        let _ = fs::remove_file(path);
        if let Some(folder) = path.parent() {
            // Fails, and keeps the folder, while other images are in it.
            let _ = fs::remove_dir(folder);
        }
    }
}

/// Prepares one file; every file it creates is added to `written` first.
fn prepare_one(dir: &Path, file: &Path, written: &mut Vec<PathBuf>) -> io::Result<Prepared> {
    let name = file.file_name().map_or_else(
        || file.display().to_string(),
        |n| n.to_string_lossy().into(),
    );
    let Some(mime) = image_mime(file) else {
        return Ok(Prepared {
            content: PromptContent::FileLink {
                path: file.to_path_buf(),
            },
            sent: SentAttachment::File {
                name,
                path: file.to_path_buf(),
            },
        });
    };
    let bytes = fs::read(file)?;
    fs::create_dir_all(dir)?;
    let (copy, mut copied) = new_copy(dir, &name)?;
    written.push(dir.join(&copy));
    copied.write_all(&bytes)?;
    drop(copied);
    let preview = preview(dir, &copy, &bytes);
    if let Some(preview) = &preview {
        written.push(dir.join(preview));
    }
    Ok(Prepared {
        content: PromptContent::image(mime, &bytes),
        sent: SentAttachment::Image {
            name,
            copy: PathBuf::from(copy),
            preview: preview.map(PathBuf::from),
        },
    })
}

/// A new file in `dir` named `<n>-<name>`, with the smallest `n` from 1 that is free.
fn new_copy(dir: &Path, name: &str) -> io::Result<(String, fs::File)> {
    let mut n = 1_u32;
    loop {
        let copy = format!("{n}-{name}");
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&copy))
        {
            Ok(file) => return Ok((copy, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => n += 1,
            Err(error) => return Err(error),
        }
    }
}

/// Saves the preview of `bytes` next to `copy` and returns its file name; none when the
/// image cannot be decoded or the preview cannot be written.
///
/// The preview is `<copy>.preview.png`, or `<copy>.<k>.preview.png` with the smallest `k`
/// from 2 when that name is taken. It is created as a new file, so no existing file is ever
/// overwritten, and a failed write removes only the file it created.
fn preview(dir: &Path, copy: &str, bytes: &[u8]) -> Option<String> {
    let thumbnail = image::load_from_memory(bytes)
        .ok()?
        .thumbnail(PREVIEW_SIDE, PREVIEW_SIDE);
    let mut k = 1_u32;
    let (name, file) = loop {
        let name = if k == 1 {
            format!("{copy}.preview.png")
        } else {
            format!("{copy}.{k}.preview.png")
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&name))
        {
            Ok(file) => break (name, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => k += 1,
            Err(_) => return None,
        }
    };
    let encoder = image::codecs::png::PngEncoder::new(io::BufWriter::new(file));
    if thumbnail.write_with_encoder(encoder).is_err() {
        let _ = fs::remove_file(dir.join(&name));
        return None;
    }
    Some(name)
}

/// Creates `dir` for the user alone (mode `0700`) unless it exists, and makes sure it is a
/// real folder that no other user can reach, so no one else reads the pasted images or
/// puts the folder there in their place.
#[cfg(unix)]
fn private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let metadata = fs::symlink_metadata(dir)?;
    #[expect(
        clippy::verbose_bit_mask,
        reason = "the group and others permission bits read clearer as a mask"
    )]
    let private = metadata.permissions().mode() & 0o077 == 0;
    if metadata.is_dir() && private {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "{} can be reached by other users",
            dir.display()
        )))
    }
}

/// Creates `dir` unless it exists; the temporary folder is the user's own on this system.
#[cfg(not(unix))]
fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)
}

/// A file in `dir` that did not exist before, named after the time.
fn new_file(dir: &Path) -> io::Result<(PathBuf, fs::File)> {
    let stem = format!("pasted-{}", jiff::Timestamp::now().as_nanosecond());
    let mut attempt = 0_u32;
    loop {
        let name = if attempt == 0 {
            format!("{stem}.png")
        } else {
            format!("{stem}-{attempt}.png")
        };
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => attempt += 1,
            Err(error) => return Err(error),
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

    use super::*;

    fn png(path: &Path, width: u32, height: u32, shade: u8) {
        image::RgbaImage::from_pixel(width, height, image::Rgba([shade, 0, 0, 255]))
            .save(path)
            .unwrap();
    }

    fn files_in(dir: &Path) -> usize {
        fs::read_dir(dir).map_or(0, Iterator::count)
    }

    #[test]
    fn an_image_is_copied_previewed_and_encoded() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("shot.png");
        png(&src, 600, 300, 10);
        let dir = tmp.path().join("out");
        let prepared = DiskAttachments
            .prepare(&dir, std::slice::from_ref(&src))
            .unwrap();
        let bytes = fs::read(&src).unwrap();
        assert_eq!(prepared.len(), 1);
        assert_eq!(
            prepared[0].content,
            PromptContent::image("image/png", &bytes)
        );
        assert_eq!(
            prepared[0].sent,
            SentAttachment::Image {
                name: "shot.png".into(),
                copy: "1-shot.png".into(),
                preview: Some("1-shot.png.preview.png".into()),
            }
        );
        assert_eq!(fs::read(dir.join("1-shot.png")).unwrap(), bytes);
        let preview = image::open(dir.join("1-shot.png.preview.png")).unwrap();
        assert_eq!((preview.width(), preview.height()), (240, 120));
    }

    #[test]
    fn two_images_with_one_name_get_two_copies() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir(tmp.path().join("a")).unwrap();
        fs::create_dir(tmp.path().join("b")).unwrap();
        let (a, b) = (tmp.path().join("a/shot.png"), tmp.path().join("b/shot.png"));
        png(&a, 10, 10, 1);
        png(&b, 10, 10, 2);
        let dir = tmp.path().join("out");
        let prepared = DiskAttachments
            .prepare(&dir, &[a.clone(), b.clone()])
            .unwrap();
        let copies: Vec<_> = prepared
            .iter()
            .map(|p| match &p.sent {
                SentAttachment::Image { copy, .. } => copy.clone(),
                SentAttachment::File { .. } => panic!("not an image"),
            })
            .collect();
        assert_eq!(
            copies,
            [PathBuf::from("1-shot.png"), PathBuf::from("2-shot.png")]
        );
        assert_eq!(
            fs::read(dir.join("1-shot.png")).unwrap(),
            fs::read(&a).unwrap()
        );
        assert_eq!(
            fs::read(dir.join("2-shot.png")).unwrap(),
            fs::read(&b).unwrap()
        );
    }

    #[test]
    fn an_image_without_a_preview_is_still_prepared() {
        let tmp = tempfile::tempdir().unwrap();
        let bad = tmp.path().join("bad.png");
        fs::write(&bad, b"not a png").unwrap();
        let dir = tmp.path().join("out");
        let prepared = DiskAttachments.prepare(&dir, &[bad]).unwrap();
        assert_eq!(
            prepared[0].sent,
            SentAttachment::Image {
                name: "bad.png".into(),
                copy: "1-bad.png".into(),
                preview: None,
            }
        );
        assert_eq!(fs::read(dir.join("1-bad.png")).unwrap(), b"not a png");
        assert_eq!(files_in(&dir), 1);
        assert_eq!(
            prepared[0].content,
            PromptContent::image("image/png", b"not a png")
        );
    }

    #[test]
    fn another_file_is_linked_not_copied() {
        let tmp = tempfile::tempdir().unwrap();
        let notes = tmp.path().join("notes.txt");
        fs::write(&notes, "hi").unwrap();
        let dir = tmp.path().join("out");
        let prepared = DiskAttachments
            .prepare(&dir, std::slice::from_ref(&notes))
            .unwrap();
        assert_eq!(
            prepared[0].content,
            PromptContent::FileLink {
                path: notes.clone()
            }
        );
        assert_eq!(
            prepared[0].sent,
            SentAttachment::File {
                name: "notes.txt".into(),
                path: notes
            }
        );
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn an_unreadable_image_fails_and_leaves_no_copies() {
        let tmp = tempfile::tempdir().unwrap();
        let good = tmp.path().join("good.png");
        png(&good, 10, 10, 1);
        let missing = tmp.path().join("missing.png");
        let dir = tmp.path().join("out");
        let error = DiskAttachments
            .prepare(&dir, &[good, missing.clone()])
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with(&format!("cannot attach {}: ", missing.display())),
            "{error}"
        );
        assert_eq!(files_in(&dir), 0);
    }

    #[test]
    fn files_keep_their_order() {
        let tmp = tempfile::tempdir().unwrap();
        let notes = tmp.path().join("notes.txt");
        fs::write(&notes, "hi").unwrap();
        let shot = tmp.path().join("shot.png");
        png(&shot, 10, 10, 1);
        let prepared = DiskAttachments
            .prepare(&tmp.path().join("out"), &[notes, shot])
            .unwrap();
        assert!(matches!(prepared[0].sent, SentAttachment::File { .. }));
        assert!(matches!(prepared[1].sent, SentAttachment::Image { .. }));
    }

    #[test]
    fn discard_removes_copies_and_previews() {
        let tmp = tempfile::tempdir().unwrap();
        let shot = tmp.path().join("shot.png");
        png(&shot, 10, 10, 1);
        let dir = tmp.path().join("out");
        let sent: Vec<_> = DiskAttachments
            .prepare(&dir, &[shot])
            .unwrap()
            .into_iter()
            .map(|p| p.sent)
            .collect();
        assert_eq!(files_in(&dir), 2);
        DiskAttachments.discard(&dir, &sent);
        assert_eq!(files_in(&dir), 0);
    }

    fn image_of(prepared: &Prepared) -> (PathBuf, Option<PathBuf>) {
        match &prepared.sent {
            SentAttachment::Image { copy, preview, .. } => (copy.clone(), preview.clone()),
            SentAttachment::File { .. } => panic!("not an image"),
        }
    }

    #[test]
    fn two_images_with_one_stem_get_two_previews() {
        let tmp = tempfile::tempdir().unwrap();
        let (jpg, png_path) = (tmp.path().join("a.jpg"), tmp.path().join("a.png"));
        image::RgbImage::from_pixel(400, 100, image::Rgb([200, 0, 0]))
            .save(&jpg)
            .unwrap();
        png(&png_path, 100, 400, 1);
        let dir = tmp.path().join("out");
        let prepared = DiskAttachments.prepare(&dir, &[jpg, png_path]).unwrap();
        let first = image_of(&prepared[0]).1.unwrap();
        let second = image_of(&prepared[1]).1.unwrap();
        assert_ne!(first, second);
        let first = image::open(dir.join(first)).unwrap();
        let second = image::open(dir.join(second)).unwrap();
        assert_eq!((first.width(), first.height()), (240, 60));
        assert_eq!((second.width(), second.height()), (60, 240));
    }

    #[test]
    fn an_existing_file_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("out");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("1-x.png"), b"old copy").unwrap();
        fs::write(dir.join("1-x.preview.png"), b"old preview").unwrap();
        let src = tmp.path().join("x.png");
        png(&src, 10, 10, 1);
        let prepared = DiskAttachments.prepare(&dir, &[src]).unwrap();
        let (copy, preview) = image_of(&prepared[0]);
        assert_ne!(copy, PathBuf::from("1-x.png"));
        assert_ne!(preview.as_deref(), Some(Path::new("1-x.preview.png")));
        assert_eq!(fs::read(dir.join("1-x.png")).unwrap(), b"old copy");
        assert_eq!(
            fs::read(dir.join("1-x.preview.png")).unwrap(),
            b"old preview"
        );
        assert!(dir.join(preview.unwrap()).exists());
    }

    #[test]
    fn a_taken_preview_name_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("out");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("1-x.png.preview.png"), b"old").unwrap();
        let src = tmp.path().join("x.png");
        png(&src, 10, 10, 1);
        let prepared = DiskAttachments.prepare(&dir, &[src]).unwrap();
        let preview = image_of(&prepared[0]).1.unwrap();
        assert_ne!(preview, PathBuf::from("1-x.png.preview.png"));
        assert_eq!(fs::read(dir.join("1-x.png.preview.png")).unwrap(), b"old");
        assert!(image::open(dir.join(preview)).is_ok());
    }

    #[test]
    fn a_pasted_image_writes_a_png_of_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let image = PastedImage {
            width: 2,
            height: 1,
            rgba: vec![255, 0, 0, 255, 0, 0, 255, 255],
        };
        let path = DiskAttachments.save_pasted(dir.path(), &image).unwrap();
        assert_eq!(path.extension().unwrap(), "png");
        let decoded = image::open(&path).unwrap().into_rgba8();
        assert_eq!((decoded.width(), decoded.height()), (2, 1));
        assert_eq!(decoded.into_raw(), image.rgba);
    }

    #[test]
    fn a_pasted_image_gives_each_paste_its_own_file() {
        let dir = tempfile::tempdir().unwrap();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        let first = DiskAttachments.save_pasted(dir.path(), &image).unwrap();
        let second = DiskAttachments.save_pasted(dir.path(), &image).unwrap();
        assert_ne!(first, second);
        assert!(first.exists() && second.exists());
    }

    #[test]
    fn a_pasted_image_refuses_pixels_that_do_not_match_the_size() {
        let dir = tempfile::tempdir().unwrap();
        let image = PastedImage {
            width: 2,
            height: 2,
            rgba: vec![0; 4],
        };
        let error = DiskAttachments.save_pasted(dir.path(), &image).unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cannot save the pasted image"),
            "{error}"
        );
    }

    #[test]
    fn a_pasted_image_reports_a_folder_it_cannot_create() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"").unwrap();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        let error = DiskAttachments
            .save_pasted(&file.join("below"), &image)
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("cannot save the pasted image: "),
            "{error}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_pasted_image_creates_its_folder_for_the_user_alone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        DiskAttachments.save_pasted(dir.path(), &image).unwrap();
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn a_pasted_image_refuses_a_folder_other_users_can_reach() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("pasted");
        std::fs::create_dir(&folder).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        let error = DiskAttachments.save_pasted(dir.path(), &image).unwrap_err();
        assert!(error.to_string().contains("other users"), "{error}");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_pasted_image_refuses_a_link_in_place_of_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        let folder = dir.path().join("pasted");
        std::os::unix::fs::symlink(&target, &folder).unwrap();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        assert!(DiskAttachments.save_pasted(dir.path(), &image).is_err());
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0);
    }

    #[test]
    fn a_pasted_image_is_saved_in_the_pasted_folder() {
        let dir = tempfile::tempdir().unwrap();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };

        let path = DiskAttachments.save_pasted(dir.path(), &image).unwrap();

        assert_eq!(path.parent(), Some(dir.path().join("pasted").as_path()));
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("pasted-"), "{name}");
        assert_eq!(path.extension(), Some(std::ffi::OsStr::new("png")));
    }

    #[test]
    fn discarding_a_pasted_image_removes_it_and_its_folder_once_empty() {
        let dir = tempfile::tempdir().unwrap();
        let image = PastedImage {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        let first = DiskAttachments.save_pasted(dir.path(), &image).unwrap();
        let second = DiskAttachments.save_pasted(dir.path(), &image).unwrap();

        DiskAttachments.discard_pasted(&first);
        assert!(!first.exists() && second.exists());
        DiskAttachments.discard_pasted(&second);

        assert!(!dir.path().join("pasted").exists());
    }
}
