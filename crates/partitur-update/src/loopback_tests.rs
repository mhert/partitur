//! Drives [`UreqUpdates`] against a one-shot HTTP server on the loopback interface, so no test
//! reaches the internet. Every server binds port 0 and the tests wait on the event channel with
//! a generous bound rather than sleeping.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::{UreqUpdates, start};
use futures::channel::mpsc::{TryRecvError, UnboundedReceiver};
use partitur_core::{Release, Updates, UpdatesEvent, Version};

const URL: &str = "https://github.com/mhert/partitur/releases/tag/v0.7.0";
const WAIT: Duration = Duration::from_secs(10);

fn body(url: &str) -> String {
    format!(r#"{{"tag_name":"v0.7.0","html_url":"{url}","draft":false}}"#)
}

fn response(status: &str, body: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    )
    .into_bytes()
}

fn read_request(stream: &mut impl Read) -> String {
    let mut request = Vec::new();
    let mut byte = [0_u8; 1];
    while !request.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).expect("read request") == 0 {
            break;
        }
        request.push(byte[0]);
    }
    String::from_utf8_lossy(&request).into_owned()
}

/// Answers one connection with `response` and returns the base URL and the request it read.
fn serve(response: Vec<u8>) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let request = read_request(&mut stream);
        // The client may hang up early on an oversized body; that is no failure of the server.
        let _ = stream.write_all(&response);
        request
    });
    (base, handle)
}

fn next(events: &mut UnboundedReceiver<UpdatesEvent>) -> UpdatesEvent {
    let begin = Instant::now();
    loop {
        match events.try_recv() {
            Ok(event) => return event,
            Err(TryRecvError::Closed) => panic!("the channel closed"),
            Err(TryRecvError::Empty) => {
                assert!(begin.elapsed() < WAIT, "no event within {WAIT:?}");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn check_once(response: Vec<u8>) -> UpdatesEvent {
    let (base, server) = serve(response);
    let (mut updates, mut events) = UreqUpdates::start_on(&base, "0.6.0", Duration::from_secs(2));
    updates.check();
    let event = next(&mut events);
    server.join().expect("server");
    event
}

fn assert_failed(event: &UpdatesEvent, cause: &str) {
    assert!(
        matches!(event, UpdatesEvent::Failed(text) if text.contains(cause)),
        "{cause}: {event:?}"
    );
}

#[test]
fn a_release_comes_back_as_latest() {
    let event = check_once(response("200 OK", &body(URL)));
    assert_eq!(
        event,
        UpdatesEvent::Latest(Release {
            version: Version::new(0, 7, 0),
            url: URL.to_owned(),
        })
    );
}

#[test]
fn the_request_names_partitur_and_asks_for_json() {
    let (base, server) = serve(response("200 OK", &body(URL)));
    let (mut updates, mut events) = UreqUpdates::start_on(&base, "0.6.0", Duration::from_secs(2));
    updates.check();
    next(&mut events);
    let request = server.join().expect("server").to_lowercase();
    assert!(
        request.starts_with("get /repos/mhert/partitur/releases/latest"),
        "{request}"
    );
    assert!(request.contains("user-agent: partitur/0.6.0"), "{request}");
    assert!(
        request.contains("accept: application/vnd.github+json"),
        "{request}"
    );
}

#[test]
fn an_error_status_is_a_failure() {
    for status in [
        "403 Forbidden",
        "404 Not Found",
        "500 Internal Server Error",
    ] {
        assert_failed(&check_once(response(status, &body(URL))), &status[..3]);
    }
}

#[test]
fn a_non_200_success_status_is_a_failure() {
    assert_failed(
        &check_once(response("204 No Content", &body(URL))),
        "status 204",
    );
}

#[test]
fn a_redirect_is_a_failure() {
    let redirect = b"HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:1/elsewhere\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec();
    assert_failed(&check_once(redirect), "status 302");
}

#[test]
fn a_malformed_body_is_a_failure() {
    assert_failed(&check_once(response("200 OK", "not json")), "not a release");
}

#[test]
fn the_address_github_names_is_not_the_one_the_release_gets() {
    let event = check_once(response("200 OK", &body("https://example.com/x")));
    assert_eq!(
        event,
        UpdatesEvent::Latest(Release {
            version: Version::new(0, 7, 0),
            url: URL.to_owned(),
        })
    );
}

#[test]
fn a_body_over_the_limit_is_a_failure() {
    let big = format!("{}{}", " ".repeat(2 * 1024 * 1024), body(URL));
    assert_failed(&check_once(response("200 OK", &big)), "could not be read");
}

#[test]
fn a_body_within_the_limit_is_read() {
    let padded = format!("{}{}", " ".repeat(1_048_576 - body(URL).len()), body(URL));
    assert_eq!(padded.len(), 1_048_576);
    assert!(matches!(
        check_once(response("200 OK", &padded)),
        UpdatesEvent::Latest(_)
    ));
}

#[test]
fn a_server_that_never_answers_is_a_failure_after_the_timeout() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let (done, hold) = std::sync::mpsc::channel::<()>();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept");
        let _ = hold.recv();
        drop(stream);
    });
    let (mut updates, mut events) =
        UreqUpdates::start_on(&base, "0.6.0", Duration::from_millis(300));
    updates.check();
    assert_failed(&next(&mut events), "request failed");
    drop(done);
    server.join().expect("server");
}

#[test]
fn no_server_is_a_failure() {
    let address: SocketAddr = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr")
    };
    let (mut updates, mut events) = UreqUpdates::start_on(
        &format!("http://{address}"),
        "0.6.0",
        Duration::from_secs(2),
    );
    updates.check();
    assert_failed(&next(&mut events), "request failed");
}

#[test]
fn a_second_check_answers_too() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let server = thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            read_request(&mut stream);
            stream
                .write_all(&response("200 OK", &body(URL)))
                .expect("write");
        }
    });
    let (mut updates, mut events) = UreqUpdates::start_on(&base, "0.6.0", Duration::from_secs(2));
    updates.check();
    updates.check();
    assert!(matches!(next(&mut events), UpdatesEvent::Latest(_)));
    assert!(matches!(next(&mut events), UpdatesEvent::Latest(_)));
    server.join().expect("server");
}

#[test]
fn dropping_the_checker_closes_the_event_channel() {
    let (updates, mut events) = UreqUpdates::start_on("http://127.0.0.1:1", "0.6.0", WAIT);
    drop(updates);
    let begin = Instant::now();
    loop {
        match events.try_recv() {
            Err(TryRecvError::Closed) => break,
            Ok(event) => panic!("unexpected {event:?}"),
            Err(TryRecvError::Empty) => {
                assert!(begin.elapsed() < WAIT, "the worker did not end");
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

#[test]
fn the_real_endpoint_starts_without_a_request() {
    let (updates, _events) = start("0.6.0");
    drop(updates);
}
