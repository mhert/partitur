use std::sync::Arc;

use super::*;
use crate::drawing::{Drawing, DrawingKind};

/// An SVG drawing of `markup`.
fn drawing(markup: &str) -> ToShow {
    ToShow::Drawing(Drawing {
        kind: DrawingKind::Svg,
        markup: Arc::from(markup),
    })
}

#[test]
fn nothing_is_queued_at_first() {
    let mut drawings = Drawings::default();

    assert_eq!(drawings.take(), None);
}

#[test]
fn a_drawing_of_the_selected_session_is_shown_and_taken_once() {
    let mut drawings = Drawings::default();

    assert_eq!(drawings.show(drawing("<svg/>"), true), SHOWN);

    assert_eq!(drawings.take(), Some(drawing("<svg/>")));
    assert_eq!(drawings.take(), None);
}

#[test]
fn a_drawing_of_another_session_is_kept_and_queues_nothing() {
    let mut drawings = Drawings::default();

    assert_eq!(drawings.show(drawing("<svg/>"), false), KEPT);

    assert_eq!(drawings.take(), None);
}

#[test]
fn a_newer_drawing_replaces_one_not_taken_yet() {
    let mut drawings = Drawings::default();
    drawings.show(drawing("<svg>old</svg>"), true);

    drawings.show(drawing("<svg>new</svg>"), true);

    assert_eq!(drawings.take(), Some(drawing("<svg>new</svg>")));
}

#[test]
fn a_kept_drawing_leaves_the_queued_one_alone() {
    let mut drawings = Drawings::default();
    drawings.show(drawing("<svg>shown</svg>"), true);

    drawings.show(drawing("<svg>elsewhere</svg>"), false);

    assert_eq!(drawings.take(), Some(drawing("<svg>shown</svg>")));
}
