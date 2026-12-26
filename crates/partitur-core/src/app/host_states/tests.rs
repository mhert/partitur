#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::app::test_support::{backend_id, project_at};
use crate::testing::{at_host, host};

/// The host `name`, reached at `address`.
fn at(name: &str, address: &str) -> HostConfig {
    HostConfig {
        host: host(name),
        address: address.parse().unwrap(),
        file_opener: None,
    }
}

fn pc() -> HostConfig {
    at("pc", "pc.test")
}

/// An open project on the host `name`.
fn project_on(name: &str) -> Project {
    Project {
        root: at_host(name, "/w"),
        ..project_at("/w", "w")
    }
}

fn facts() -> HostFacts {
    HostFacts {
        home: None,
        temp_dirs: Vec::new(),
        backends: Vec::new(),
        default: backend_id("claude"),
        config_error: None,
    }
}

fn connected(link: u64) -> HostEvent {
    HostEvent::Connected {
        host: host("pc"),
        link: HostLinkId(link),
        facts: facts(),
    }
}

fn lost(link: u64, reason: &str) -> HostEvent {
    HostEvent::Lost {
        host: host("pc"),
        link: HostLinkId(link),
        reason: reason.into(),
    }
}

/// The effect that connects `to` under the number `link`.
fn connects(link: u64, to: &HostConfig) -> HostEffect {
    HostEffect::Connect(
        HostLinkId(link),
        HostTarget {
            host: to.host.clone(),
            address: to.address.clone(),
        },
    )
}

fn left() -> HostEffect {
    HostEffect::Left(host("pc"))
}

fn not_connected(reason: Option<&str>) -> HostState {
    HostState::NotConnected {
        reason: reason.map(Into::into),
    }
}

const CONNECTED: HostState = HostState::Connected { config_error: None };

/// The component with the host `pc`, which is not connected.
fn with_pc() -> (HostStates, Ids) {
    let (mut states, mut ids) = (HostStates::default(), Ids::new());
    assert!(states.configure(vec![pc()], &[], &mut ids).is_empty());
    (states, ids)
}

/// The component with the host `pc`, which is connected under the number 1.
fn connected_to_pc() -> (HostStates, Ids) {
    let (mut states, mut ids) = with_pc();
    states.connect(&host("pc"), &mut ids).unwrap();
    states.heard(connected(1), &mut ids);
    assert_eq!(state(&states), CONNECTED);
    (states, ids)
}

/// The state of the one host there is.
fn state(states: &HostStates) -> HostState {
    let mut all = states.all();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].host, host("pc"));
    all.remove(0).state
}

#[test]
fn a_host_is_connected_when_that_is_asked_for() {
    let (mut states, mut ids) = with_pc();
    assert_eq!(state(&states), not_connected(None));

    let asked = states.connect(&host("pc"), &mut ids);
    assert_eq!(asked, Some(connects(1, &pc())));
    assert_eq!(state(&states), HostState::Connecting);

    let effects = states.heard(connected(1), &mut ids);
    assert_eq!(effects, [HostEffect::Arrived(host("pc"), facts())]);
    assert_eq!(state(&states), CONNECTED);
}

#[test]
fn a_broken_configuration_of_the_host_is_kept() {
    let (mut states, mut ids) = with_pc();
    states.connect(&host("pc"), &mut ids).unwrap();
    let facts = HostFacts {
        config_error: Some("no such key".into()),
        ..facts()
    };

    states.heard(
        HostEvent::Connected {
            host: host("pc"),
            link: HostLinkId(1),
            facts,
        },
        &mut ids,
    );

    let config_error = Some("no such key".into());
    assert_eq!(state(&states), HostState::Connected { config_error });
}

#[test]
fn the_reason_of_a_loss_is_kept_until_the_next_try() {
    let (mut states, mut ids) = connected_to_pc();

    assert_eq!(states.heard(lost(1, "gone"), &mut ids), [left()]);
    assert_eq!(state(&states), not_connected(Some("gone")));

    let again = states.connect(&host("pc"), &mut ids);
    assert_eq!(again, Some(connects(2, &pc())));
    assert_eq!(state(&states), HostState::Connecting);

    // One that could not be made ends the same way.
    assert_eq!(states.heard(lost(2, "no answer"), &mut ids), [left()]);
    assert_eq!(state(&states), not_connected(Some("no answer")));
}

#[test]
fn connecting_twice_asks_once() {
    let (mut states, mut ids) = with_pc();
    states.connect(&host("pc"), &mut ids).unwrap();

    assert_eq!(states.connect(&host("pc"), &mut ids), None);
    states.heard(connected(1), &mut ids);
    assert_eq!(states.connect(&host("pc"), &mut ids), None);

    assert_eq!(state(&states), CONNECTED);
}

#[test]
fn a_host_the_configuration_does_not_name_is_not_connected() {
    let (mut states, mut ids) = with_pc();

    assert_eq!(states.connect(&host("server"), &mut ids), None);

    assert_eq!(states.link(&host("server")), None);
}

#[test]
fn a_new_pairing_connects_anew() {
    let (mut states, mut ids) = connected_to_pc();
    let paired = |name| HostEvent::Paired { host: host(name) };

    let effects = states.heard(paired("pc"), &mut ids);

    assert_eq!(effects, [left(), connects(2, &pc())]);
    assert_eq!(state(&states), HostState::Connecting);
    assert!(states.heard(paired("server"), &mut ids).is_empty());
}

#[test]
fn a_failed_pairing_leaves_the_connection_alone() {
    let (mut states, mut ids) = connected_to_pc();

    let effects = states.heard(
        HostEvent::PairingFailed {
            host: host("pc"),
            reason: "wrong code".into(),
        },
        &mut ids,
    );

    assert!(effects.is_empty());
    assert_eq!(state(&states), CONNECTED);
}

#[test]
fn only_the_current_connection_counts() {
    let (mut states, mut ids) = connected_to_pc();
    states.heard(HostEvent::Paired { host: host("pc") }, &mut ids);

    // Of the connection that was replaced, late.
    assert!(states.heard(lost(1, "closed"), &mut ids).is_empty());
    assert!(states.heard(connected(1), &mut ids).is_empty());
    assert_eq!(state(&states), HostState::Connecting);

    states.heard(connected(2), &mut ids);
    assert!(states.heard(lost(1, "closed"), &mut ids).is_empty());
    assert_eq!(state(&states), CONNECTED);
}

#[test]
fn a_removed_host_does_not_come_back() {
    let (mut states, mut ids) = with_pc();
    states.connect(&host("pc"), &mut ids).unwrap();

    let effects = states.configure(Vec::new(), &[project_on("pc")], &mut ids);

    assert_eq!(effects, [left(), HostEffect::Disconnect(host("pc"))]);
    assert!(states.heard(connected(1), &mut ids).is_empty());
    assert!(states.all().is_empty());
}

#[test]
fn a_host_with_an_open_project_is_connected_as_it_is_named() {
    let (mut states, mut ids) = (HostStates::default(), Ids::new());
    let closed = Project {
        closed: true,
        ..project_on("server")
    };
    let projects = [closed, project_on("pc"), project_at("/w", "w")];
    let hosts = || vec![at("other", "10.0.0.9"), pc(), at("server", "10.0.0.7")];

    let effects = states.configure(hosts(), &projects, &mut ids);

    assert_eq!(effects, [connects(1, &pc())]);
    let named: Vec<_> = states.all().into_iter().map(|view| view.host).collect();
    assert_eq!(named, [host("other"), host("pc"), host("server")]);

    // The next configuration does not try again.
    states.heard(lost(1, "gone"), &mut ids);
    assert!(states.configure(hosts(), &projects, &mut ids).is_empty());
}

#[test]
fn a_changed_address_is_for_the_next_connection() {
    let (mut states, mut ids) = connected_to_pc();
    let moved = at("pc", "10.0.0.8:7000");

    let effects = states.configure(vec![moved.clone()], &[project_on("pc")], &mut ids);

    assert!(effects.is_empty());
    assert_eq!(state(&states), CONNECTED);
    states.heard(lost(1, "gone"), &mut ids);
    let next = states.connect(&host("pc"), &mut ids);
    assert_eq!(next, Some(connects(2, &moved)));
}

#[test]
fn a_machine_reads_as_its_host() {
    let (states, _) = connected_to_pc();
    let on = |name| states.on(&Machine::Host(host(name)));

    assert_eq!(states.on(&Machine::Local), None);
    let expected = HostView {
        host: host("pc"),
        state: CONNECTED,
    };
    assert_eq!(on("pc"), Some(expected));
    let expected = HostView {
        host: host("server"),
        state: not_connected(Some(
            "server is not set up on this computer; add it in the settings",
        )),
    };
    assert_eq!(on("server"), Some(expected));
}
