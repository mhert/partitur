//! What a request of git or of the files is answered when no port answers it.
//!
//! Every request gets exactly one answer, whatever happens to it: one that a port does not take,
//! one that is not for a host to answer, one whose answer cannot be sent and one whose host is
//! gone each get an error for every query, so that nothing in the app waits for good. Both sides
//! make their errors here, so a request fails in the same way on either.

use std::error::Error as _;

use partitur_core::{
    FilesError, FilesEvent, FilesQuery, FilesRequestId, GitError, GitEvent, GitRequestId,
};

use crate::frame::{FrameError, encode};
use crate::message::Answer;

/// What the laptop is told in place of an answer over the limit.
const TOO_LARGE: &str = "the answer is too large to send";

/// What the laptop is told when it asks for what is kept on the computer with the window.
const NOT_HERE: &str = "the projects' settings and the kept pictures are not on a host";

/// The answer to `count` queries git did not take, because of `error`.
pub(crate) fn git_refused(request: GitRequestId, count: usize, error: &GitError) -> GitEvent {
    GitEvent::Answered {
        request,
        answers: vec![Err(error.clone()); count],
    }
}

/// The answer to steps git did not take, because of `error`: none was run.
pub(crate) fn git_not_run(request: GitRequestId, error: GitError) -> GitEvent {
    GitEvent::Ran {
        request,
        done: 0,
        result: Err(error),
    }
}

/// The answer to `queries` when one of them is about what the laptop keeps itself, the settings
/// of its projects and the pictures of its sessions; `None` when all are the host's to answer.
/// Such a request is refused as a whole: the laptop does not send one, and a host that gets one
/// all the same does not run it.
pub(crate) fn files_refused(request: FilesRequestId, queries: &[FilesQuery]) -> Option<FilesEvent> {
    queries
        .iter()
        .any(is_the_laptops)
        .then(|| files_failed(request, queries.len(), &unavailable(NOT_HERE)))
}

fn is_the_laptops(query: &FilesQuery) -> bool {
    match query {
        FilesQuery::Settings(_) | FilesQuery::KeepImage { .. } | FilesQuery::StoreImage { .. } => {
            true
        }
        FilesQuery::Scan(_)
        | FilesQuery::Read(_)
        | FilesQuery::Folders(_)
        | FilesQuery::Resolve(_)
        | FilesQuery::ReadImage(_) => false,
    }
}

/// The answer to `count` queries of the files that did not run, because of `error`.
pub(crate) fn files_failed(
    request: FilesRequestId,
    count: usize,
    error: &FilesError,
) -> FilesEvent {
    FilesEvent::Answered {
        request,
        answers: vec![Err(error.clone()); count],
    }
}

fn unavailable(why: &str) -> FilesError {
    FilesError::Unavailable(why.to_owned())
}

/// `answer` as it goes over its stream. One with more than `limit` bytes, or that is not text, as
/// a listing with a file name that is not, is replaced by one that says so for each query.
///
/// # Errors
///
/// Returns the [`FrameError`] of the replacement when that cannot be sent either.
pub(crate) fn framed(answer: &Answer, limit: u32) -> Result<Vec<u8>, FrameError> {
    encode(answer, limit).or_else(|error| {
        let why = match error {
            FrameError::TooLarge { .. } => TOO_LARGE.to_owned(),
            other => format!(
                "the answer cannot be sent: {}",
                other.source().unwrap_or(&other)
            ),
        };
        encode(&failed(answer, &why), limit)
    })
}

/// The answer to the same request as `answer` that fails each of its queries.
fn failed(answer: &Answer, why: &str) -> Answer {
    match answer {
        Answer::Git(GitEvent::Answered { request, answers }) => Answer::Git(git_refused(
            *request,
            answers.len(),
            &GitError::Unavailable(why.to_owned()),
        )),
        Answer::Git(GitEvent::Ran { request, done, .. }) => Answer::Git(GitEvent::Ran {
            request: *request,
            done: *done,
            result: Err(GitError::Unavailable(why.to_owned())),
        }),
        Answer::Files(FilesEvent::Answered { request, answers }) => {
            Answer::Files(files_failed(*request, answers.len(), &unavailable(why)))
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use partitur_core::testing::at;
    use partitur_core::{FilesAnswer, GitAnswer, PictureBytes, ProjectId};

    use super::*;
    use crate::frame::{MAX_MESSAGE, read};

    /// What the laptop reads when the host answers `answer` with at most `limit` bytes.
    async fn sent(answer: &Answer, limit: u32) -> Answer {
        let frame = framed(answer, limit).unwrap();
        read(&mut frame.as_slice(), MAX_MESSAGE)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn an_answer_that_is_too_large_is_an_error_for_each_query() {
        let long = "x".repeat(1000);
        let too_large = || GitError::Unavailable("the answer is too large to send".into());

        let queries = Answer::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![
                Ok(GitAnswer::Commit(long.clone())),
                Ok(GitAnswer::Changes(0)),
            ],
        });
        assert_eq!(sent(&queries, MAX_MESSAGE).await, queries);
        assert_eq!(
            sent(&queries, 500).await,
            Answer::Git(GitEvent::Answered {
                request: GitRequestId(1),
                answers: vec![Err(too_large()), Err(too_large())],
            })
        );

        let steps = Answer::Git(GitEvent::Ran {
            request: GitRequestId(2),
            done: 3,
            result: Err(GitError::Failed {
                command: "fetch".into(),
                stderr: long.clone(),
            }),
        });
        assert_eq!(
            sent(&steps, 500).await,
            Answer::Git(GitEvent::Ran {
                request: GitRequestId(2),
                done: 3,
                result: Err(too_large()),
            })
        );

        let files = Answer::Files(FilesEvent::Answered {
            request: FilesRequestId(3),
            answers: vec![Ok(FilesAnswer::Read(Some(long)))],
        });
        assert_eq!(
            sent(&files, 500).await,
            Answer::Files(FilesEvent::Answered {
                request: FilesRequestId(3),
                answers: vec![Err(FilesError::Unavailable(
                    "the answer is too large to send".into()
                ))],
            })
        );
    }

    #[test]
    fn an_answer_whose_error_is_too_large_as_well_cannot_be_sent() {
        let answer = Answer::Git(GitEvent::Ran {
            request: GitRequestId(1),
            done: 1,
            result: Ok(()),
        });

        assert!(matches!(
            framed(&answer, 10),
            Err(FrameError::TooLarge { limit: 10, .. })
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_answer_with_a_name_that_is_not_text_is_an_error() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let answer = Answer::Git(GitEvent::Answered {
            request: GitRequestId(1),
            answers: vec![Ok(GitAnswer::Folder(at(OsStr::from_bytes(b"/w/\xff"))))],
        });

        assert_eq!(
            sent(&answer, MAX_MESSAGE).await,
            Answer::Git(GitEvent::Answered {
                request: GitRequestId(1),
                answers: vec![Err(GitError::Unavailable(
                    "the answer cannot be sent: path contains invalid UTF-8 characters".into()
                ))],
            })
        );
    }

    #[test]
    fn a_request_for_the_laptops_own_files_is_refused_as_a_whole() {
        let source = at("/w/a.png");
        let request = FilesRequestId(1);
        let refused = || {
            Err(FilesError::Unavailable(
                "the projects' settings and the kept pictures are not on a host".into(),
            ))
        };

        for theirs in [
            FilesQuery::Settings(ProjectId::new()),
            FilesQuery::KeepImage {
                source: source.clone(),
                dir: "/kept".into(),
            },
            FilesQuery::StoreImage {
                source: source.clone(),
                dir: "/kept".into(),
                picture: PictureBytes::new(vec![1]),
            },
        ] {
            assert_eq!(
                files_refused(request, &[FilesQuery::Read(at("/w/a")), theirs]),
                Some(FilesEvent::Answered {
                    request,
                    answers: vec![refused(), refused()],
                })
            );
        }
        assert_eq!(
            files_refused(
                request,
                &[
                    FilesQuery::Scan(at("/w")),
                    FilesQuery::Read(at("/w/a")),
                    FilesQuery::Folders(at("/w")),
                    FilesQuery::Resolve(vec![at("/w/a")]),
                    FilesQuery::ReadImage(source),
                ]
            ),
            None
        );
    }
}
