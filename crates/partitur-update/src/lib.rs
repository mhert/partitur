//! The update check: the adapter behind core's [`Updates`] port that asks GitHub for the latest
//! release.
//!
//! [`start`] gives the checker and the receiver of its answers as [`UpdatesEvent`]s. One worker
//! thread, `update-check`, takes the requests the checker queues and ends when the checker is
//! dropped, so [`Updates::check`] never blocks the caller. Each request is one
//! `GET /repos/mhert/partitur/releases/latest` on GitHub's API with the headers
//! `Accept: application/vnd.github+json` and `User-Agent: partitur/<version>`, no
//! authentication and an overall timeout of 15 seconds. The body is read up to one MiB; a larger
//! one is a failed check. Nothing about the user, the machine or the installation is sent but
//! the version in the user agent. Every request ends in exactly one event: the latest
//! [`Release`](partitur_core::Release), or a failure naming its cause (a transport error, the
//! timeout, a status other than 200, an oversized body or an answer that is no release).

mod answer;
#[cfg(test)]
mod loopback_tests;

use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use partitur_core::{Updates, UpdatesEvent};

use answer::AnswerError;

/// Partitur's repository on GitHub, as owner and name.
const REPOSITORY: &str = "mhert/partitur";

/// GitHub's API.
const GITHUB: &str = "https://api.github.com";

/// How long one check may take in all.
const TIMEOUT: Duration = Duration::from_secs(15);

/// The most of a body that is read, one MiB.
const BODY_LIMIT: u64 = 1_048_576;

/// Starts the checker against GitHub and returns it with the receiver of its answers.
pub fn start(version: &str) -> (Box<dyn Updates>, UnboundedReceiver<UpdatesEvent>) {
    let (updates, events) = UreqUpdates::start_on(GITHUB, version, TIMEOUT);
    (Box::new(updates), events)
}

/// Why one check failed.
#[derive(Debug, thiserror::Error)]
enum CheckError {
    #[error("the request failed: {0}")]
    Request(#[source] ureq::Error),
    #[error("GitHub answered with status {0}")]
    Status(u16),
    #[error("the answer could not be read: {0}")]
    Body(#[source] ureq::Error),
    #[error("{0}")]
    Answer(#[source] AnswerError),
}

/// An [`Updates`] that asks a GitHub-shaped API over HTTP on a thread of its own.
#[derive(Debug)]
struct UreqUpdates {
    /// Dropping it closes the worker's queue and so ends the worker.
    requests: Sender<()>,
    /// Answers a check that finds no worker to take it.
    events: UnboundedSender<UpdatesEvent>,
}

impl UreqUpdates {
    /// Starts a checker that asks `base` (GitHub's API address, or a stand-in for tests) with
    /// `timeout` as the limit for a whole request, and returns it with the receiver of its
    /// answers.
    fn start_on(
        base: &str,
        version: &str,
        timeout: Duration,
    ) -> (Self, UnboundedReceiver<UpdatesEvent>) {
        Self::start_with(base, version, timeout, |name, work| {
            thread::Builder::new()
                .name(name.to_owned())
                .spawn(work)
                .map(drop)
        })
    }

    /// [`start_on`](Self::start_on) with the way a worker thread is started in `spawn`, which
    /// gets the thread's name and its work.
    fn start_with(
        base: &str,
        version: &str,
        timeout: Duration,
        spawn: impl FnOnce(&str, Box<dyn FnOnce() + Send>) -> io::Result<()>,
    ) -> (Self, UnboundedReceiver<UpdatesEvent>) {
        let (requests, queue) = mpsc::channel();
        let (events, receiver) = futures::channel::mpsc::unbounded();
        let worker = Worker {
            url: format!("{base}/repos/{REPOSITORY}/releases/latest"),
            user_agent: format!("partitur/{version}"),
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(timeout))
                .http_status_as_error(false)
                .max_redirects(0)
                .build()
                .into(),
        };
        let answers = events.clone();
        // A thread the system cannot start drops the queue with the work, and every check then
        // finds no worker and answers for itself.
        let _ = spawn(
            "update-check",
            Box::new(move || worker.run(&queue, &events)),
        );
        (
            Self {
                requests,
                events: answers,
            },
            receiver,
        )
    }
}

impl Updates for UreqUpdates {
    fn check(&mut self) {
        if self.requests.send(()).is_err() {
            // No worker takes the request, but the check still gets its one answer.
            let _ = self.events.unbounded_send(UpdatesEvent::Failed(
                "the update check's thread is not running".to_owned(),
            ));
        }
    }
}

struct Worker {
    url: String,
    user_agent: String,
    agent: ureq::Agent,
}

impl Worker {
    fn run(&self, queue: &Receiver<()>, events: &UnboundedSender<UpdatesEvent>) {
        for () in queue {
            let event = self
                .fetch()
                .map_or_else(|error| failure(&error), UpdatesEvent::Latest);
            // A receiver that is gone has no use for the answer.
            let _ = events.unbounded_send(event);
        }
    }

    fn fetch(&self) -> Result<partitur_core::Release, CheckError> {
        let mut response = self
            .agent
            .get(&self.url)
            .header("Accept", "application/vnd.github+json")
            .header("User-Agent", &self.user_agent)
            .call()
            .map_err(CheckError::Request)?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(CheckError::Status(status));
        }
        let body = response
            .body_mut()
            .with_config()
            .limit(BODY_LIMIT)
            .read_to_string()
            .map_err(CheckError::Body)?;
        answer::parse(&body).map_err(CheckError::Answer)
    }
}

fn failure(error: &CheckError) -> UpdatesEvent {
    UpdatesEvent::Failed(error.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_check_without_a_worker_is_answered_with_the_cause() {
        let (mut updates, mut events) =
            UreqUpdates::start_with("http://127.0.0.1:1", "0.6.0", TIMEOUT, |_, _| {
                Err(io::Error::other("no threads left"))
            });
        updates.check();
        updates.check();
        for _ in 0..2 {
            let event = events.try_recv().expect("an answer");
            assert!(
                matches!(&event, UpdatesEvent::Failed(text) if text.contains("thread is not running")),
                "{event:?}"
            );
        }
        assert!(events.try_recv().is_err());
    }
}
