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

pub mod answer;

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender};
use partitur_core::{Updates, UpdatesEvent};

use answer::AnswerError;

/// GitHub's API.
pub const GITHUB: &str = "https://api.github.com";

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
pub struct UreqUpdates {
    /// Dropping it closes the worker's queue and so ends the worker.
    requests: Sender<()>,
}

impl UreqUpdates {
    /// Starts a checker that asks `base` (GitHub's API address, or a stand-in for tests) with
    /// `timeout` as the limit for a whole request, and returns it with the receiver of its
    /// answers.
    pub fn start_on(
        base: &str,
        version: &str,
        timeout: Duration,
    ) -> (Self, UnboundedReceiver<UpdatesEvent>) {
        let (requests, queue) = mpsc::channel();
        let (events, receiver) = futures::channel::mpsc::unbounded();
        let worker = Worker {
            url: format!("{base}/repos/mhert/partitur/releases/latest"),
            user_agent: format!("partitur/{version}"),
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(timeout))
                .http_status_as_error(false)
                .build()
                .into(),
        };
        // A thread the system cannot start leaves a checker that never answers, like core's
        // `NoUpdates`; a failed lookup of the latest release costs the user nothing.
        let _ = thread::Builder::new()
            .name("update-check".to_owned())
            .spawn(move || worker.run(&queue, &events));
        (Self { requests }, receiver)
    }
}

impl Updates for UreqUpdates {
    fn check(&mut self) {
        // A worker that is gone has nobody left to ask.
        let _ = self.requests.send(());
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
