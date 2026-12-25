// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::{Instrument, REGISTRATIONS};
use ndms_project::ProjectDocument;
use serde_json::json;

#[test]
fn pinned_builtin_catalog_prepares_each_kind_with_its_native_slug() {
    let expected = [
        (0, "synth"),
        (1, "sampler"),
        (2, "physical"),
        (5, "aurora"),
        (6, "volt"),
        (7, "bass"),
        (8, "pendulum"),
        (9, "operator"),
        (10, "grain"),
        (11, "flux"),
        (12, "rhythm"),
        (13, "monolith"),
        (14, "pentad"),
        (15, "consort"),
        (16, "keys"),
        (17, "mosaic"),
        (18, "twin"),
    ];
    let document = ProjectDocument::new();
    assert_eq!(REGISTRATIONS.len(), expected.len());
    for (registration, (kind, slug)) in REGISTRATIONS.iter().zip(expected) {
        assert_eq!(registration.category, "instrument");
        assert_eq!((registration.kind, registration.slug), (kind, slug));
        assert!(
            registration
                .parameters
                .iter()
                .all(|p| (0.0..=1.0).contains(&p.default))
        );
        let instrument = json!({"kind": kind, "slug": slug});
        Instrument::prepare_with_state(&document, &instrument, None, 48000)
            .unwrap_or_else(|error| panic!("{slug}: {error}"));
    }
}
