use super::*;

#[test]
fn a_later_point_holds_the_previous_value_until_its_offset() {
    let held = |value, block, offset| Held {
        value,
        block,
        offset,
        queue: None,
    };
    // From an earlier block, or earlier in this block: hold right before the new point.
    assert_eq!(held(0.5, 0, 7).hold_before(64, 10), Some((9, 0.5)));
    assert_eq!(held(0.5, 64, 3).hold_before(64, 10), Some((9, 0.5)));
    // At the start of the block, or with a point already right before or at the offset: none.
    assert_eq!(held(0.5, 0, 7).hold_before(64, 0), None);
    assert_eq!(held(0.5, 64, 9).hold_before(64, 10), None);
    assert_eq!(held(0.5, 64, 10).hold_before(64, 10), None);
    // The processor's value is unknown: a hold would invent one.
    assert_eq!(UNKNOWN.hold_before(64, 10), None);
}

#[test]
fn a_segment_starts_with_its_exact_value_and_ends_without_a_hold_or_a_shared_offset() {
    let earlier = Held {
        value: 0.5,
        block: 0,
        offset: 63,
        queue: None,
    };
    // Running on from the previous block: its exact value at offset 0, then its end.
    assert_eq!(
        earlier.segment(64, 0, 63, 0.25, 0.75),
        [None, Some((0, 0.25)), Some((63, 0.75))]
    );
    // Starting inside the block: the previous value holds until right before it.
    assert_eq!(
        earlier.segment(64, 10, 20, 0.25, 0.75),
        [Some((9, 0.5)), Some((10, 0.25)), Some((20, 0.75))]
    );
    // A segment of one offset, such as a ramp's last sample, is one point.
    assert_eq!(
        earlier.segment(64, 5, 5, 0.75, 0.75),
        [Some((4, 0.5)), Some((5, 0.75)), None]
    );
    assert_eq!(
        UNKNOWN.segment(64, 0, 0, 0.75, 0.75),
        [None, Some((0, 0.75)), None]
    );
}
