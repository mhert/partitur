//! Reading what the user pastes into the prompt from the system clipboard.
//!
//! A paste looks at the clipboard in a fixed order: a list of copied files first, then an
//! image, then text. Text that is nothing but `file://` URLs, one per line (what some file
//! managers put on the clipboard instead of a file list), counts as copied files too.
//! Anything else is pasted as text. A clipboard that cannot be opened or holds none of these
//! pastes nothing.
//!
//! Neither the read nor the saving of an image runs on the update loop: [`read`] runs the
//! reader on a thread of its own (`clipboard`) and [`save`] hands the image to the
//! [`Attachments`] port on another (`paste-save`), each resolving as a task. The port keeps a
//! pasted image as a file of its own with the attachments of the session pasted into, so a
//! saved draft keeps the image across restarts; where and how is the port's to decide.

use std::path::PathBuf;
use std::sync::Arc;

use iced::Task;
use partitur_core::Attachments;

use crate::background::off_loop;

/// What a paste found on the clipboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pasted {
    /// Copied files, to attach.
    Files(Vec<PathBuf>),
    /// A copied image, to save and attach.
    Image(Image),
    /// Text, to paste into the prompt.
    Text(String),
    /// Nothing that can be pasted.
    Nothing,
}

/// The pixels of a copied image.
pub use partitur_core::PastedImage as Image;

/// Reads the clipboard; blocks, so it runs only through [`read`].
pub(crate) type Reader = fn() -> Pasted;

/// Reads the system clipboard in the order the module describes.
///
/// It blocks on the windowing system, so it must never run on the update loop.
pub(crate) fn system() -> Pasted {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        return Pasted::Nothing;
    };
    if let Ok(files) = clipboard.get().file_list()
        && !files.is_empty()
    {
        return Pasted::Files(files);
    }
    if let Ok(image) = clipboard.get().image() {
        return Pasted::Image(Image {
            width: image.width,
            height: image.height,
            rgba: image.bytes.into_owned(),
        });
    }
    match clipboard.get().text() {
        Ok(text) => file_urls(&text).map_or_else(
            || {
                if text.is_empty() {
                    Pasted::Nothing
                } else {
                    Pasted::Text(text)
                }
            },
            Pasted::Files,
        ),
        Err(_) => Pasted::Nothing,
    }
}

/// The files named by `text` when it is nothing but `file://` URLs, one per line.
///
/// Blank lines and `#` comment lines are skipped, as in a `text/uri-list`. The URLs name no
/// host or `localhost`, and their percent escapes are decoded as UTF-8. Text with any other
/// line, or with no URL at all, names no files.
pub(crate) fn file_urls(text: &str) -> Option<Vec<PathBuf>> {
    let paths = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(partitur_core::file_uri_path)
        .collect::<Option<Vec<_>>>()?;
    (!paths.is_empty()).then_some(paths)
}

/// Runs `reader` on a thread of its own and resolves with what it found; nothing when the
/// thread cannot run.
pub(crate) fn read(reader: Reader) -> Task<Pasted> {
    Task::future(off_loop("clipboard", reader)).map(|found| found.unwrap_or(Pasted::Nothing))
}

/// Removes the saved image `path` through `attachments` on a thread of its own
/// (`paste-discard`).
pub(crate) fn discard(attachments: Arc<dyn Attachments>, path: PathBuf) -> Task<()> {
    Task::future(off_loop("paste-discard", move || {
        attachments.discard_pasted(&path);
    }))
    .discard()
}

/// Saves `image` for the session whose attachment folder is `dir` through `attachments` on a
/// thread of its own (`paste-save`) and resolves with the file, or with why it could not be
/// saved.
pub(crate) fn save(
    attachments: Arc<dyn Attachments>,
    dir: PathBuf,
    image: Image,
) -> Task<Result<PathBuf, String>> {
    Task::future(off_loop("paste-save", move || {
        attachments
            .save_pasted(&dir, &image)
            .map_err(|error| error.to_string())
    }))
    .map(|saved| saved.unwrap_or_else(|| Err("cannot save the pasted image".to_owned())))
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

    use partitur_core::testing::MemoryAttachments;

    use super::{Image, Pasted, discard, file_urls, read, save};
    use crate::test_support::first_output;

    #[test]
    fn file_urls_reads_one_path_per_line() {
        assert_eq!(
            file_urls("file:///work/a.png\r\nfile:///work/b.txt\n"),
            Some(vec![
                PathBuf::from("/work/a.png"),
                PathBuf::from("/work/b.txt")
            ])
        );
    }

    #[test]
    fn file_urls_decodes_percent_escapes() {
        assert_eq!(
            file_urls("file:///home/u/My%20Shots/b%C3%A4r.png"),
            Some(vec![PathBuf::from("/home/u/My Shots/bär.png")])
        );
    }

    #[test]
    fn file_urls_accepts_the_local_host() {
        assert_eq!(
            file_urls("file://localhost/a"),
            Some(vec![PathBuf::from("/a")])
        );
        assert_eq!(file_urls("file://elsewhere/a"), None);
    }

    #[test]
    fn file_urls_skips_comment_lines() {
        // text/uri-list allows `#` comments.
        assert_eq!(
            file_urls("# copied\nfile:///a"),
            Some(vec![PathBuf::from("/a")])
        );
    }

    #[test]
    fn file_urls_refuses_text_that_is_not_only_file_urls() {
        assert_eq!(file_urls("see file:///a"), None);
        assert_eq!(file_urls("file:///a\nhello"), None);
        assert_eq!(file_urls("/work/a.png"), None);
        assert_eq!(file_urls("https://example.com/a.png"), None);
        assert_eq!(file_urls("file:///a%zz"), None);
        assert_eq!(file_urls("file:///a%ff"), None);
        assert_eq!(file_urls(""), None);
        assert_eq!(file_urls("\n\n"), None);
        assert_eq!(file_urls("# only a comment"), None);
    }

    #[cfg(windows)]
    #[test]
    fn file_urls_reads_windows_drive_paths() {
        assert_eq!(
            file_urls("file:///C:/work/a.png"),
            Some(vec![PathBuf::from("C:/work/a.png")])
        );
    }

    #[test]
    fn read_runs_the_reader_off_the_caller() {
        let task = read(|| Pasted::Text("hi".into()));
        assert_eq!(first_output(task), Pasted::Text("hi".into()));
    }

    #[test]
    fn save_hands_the_image_to_the_port_off_the_caller() {
        let attachments = MemoryAttachments::new();
        let dir = PathBuf::from("/data/s/attachments");
        let image = Image {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };

        let path = first_output(save(Arc::new(attachments.clone()), dir.clone(), image)).unwrap();

        assert!(path.starts_with(&dir));
        assert_eq!(attachments.files(), std::slice::from_ref(&path));

        let discarding = discard(Arc::new(attachments.clone()), path);
        let mut actions = iced_test::runtime::task::into_stream(discarding).unwrap();
        while futures::executor::block_on(futures::StreamExt::next(&mut actions)).is_some() {}
        assert!(attachments.files().is_empty());
    }

    #[test]
    fn a_failed_save_resolves_with_the_ports_reason() {
        let image = Image {
            width: 2,
            height: 2,
            rgba: vec![0; 4],
        };

        let failed = first_output(save(
            Arc::new(MemoryAttachments::new()),
            PathBuf::from("/data/s/attachments"),
            image,
        ));

        assert_eq!(
            failed,
            Err("cannot save the pasted image: 4 bytes do not make a 2×2 image".to_owned())
        );
    }
}
