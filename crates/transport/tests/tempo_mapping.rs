// SPDX-License-Identifier: AGPL-3.0-only

use ndms_transport::TempoMapping;
use serde_json::json;

#[test]
fn boundary_preview_keeps_the_next_anchor_and_clamps_both_tempos() {
    let manifest = json!({"transport":{"bpm":120}});
    let mapping = TempoMapping::new(&manifest, 1.0, 4.0).unwrap();
    let (original, unchanged) = mapping.preview(0.5, 48_000).unwrap();
    assert!(unchanged.is_none());
    assert_eq!(original.seconds, 0.5);
    assert_eq!(original.minimum_seconds, 0.2);
    assert_eq!(original.maximum_seconds, 1.4);

    let (preview, candidate) = mapping.preview(2.0, 48_000).unwrap();
    let map = candidate.unwrap().map;
    assert_eq!(preview.bpm_after, 300.0);
    assert!((preview.seconds - 1.4).abs() < 1.0 / 48_000.0);
    assert!((map.seconds_at(4.0) - 2.0).abs() < 1.0 / 48_000.0);

    let (preview, candidate) = mapping.preview(0.75, 48_000).unwrap();
    let map = candidate.unwrap().map;
    assert_eq!(preview.bpm_before, 80.0);
    assert_eq!(preview.bpm_after, 144.0);
    assert_eq!(map.seconds_at(1.0), 0.75);
    assert_eq!(map.seconds_at(4.0), 2.0);
    assert_eq!(map.bpm_at(4.0), 120.0);
    assert!(mapping.preview(f64::NAN, 48_000).is_none());
    assert!(TempoMapping::new(&manifest, 0.0, 4.0).is_err());
    assert!(TempoMapping::new(&manifest, 4.0, 4.0).is_err());
}
