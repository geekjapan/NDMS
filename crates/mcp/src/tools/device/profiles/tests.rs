// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeSet;

use super::{PROFILES, Setter};

/// The described values and the ones a setter writes are the same set. The route and the band
/// texts are written outside the parameters.
#[test]
fn f2211_every_described_value_has_one_write_rule() {
    let check = |setter: &Setter, elsewhere: &[&str]| {
        let units = (setter.units)(0);
        let written: BTreeSet<_> = units.iter().map(|unit| unit.0).collect();
        assert_eq!(written.len(), units.len());
        let described: BTreeSet<_> = setter
            .specs
            .iter()
            .map(|spec| spec.0)
            .filter(|name| !elsewhere.contains(name))
            .collect();
        assert_eq!(written, described);
    };
    for profile in &PROFILES {
        if let Some(set) = &profile.set {
            check(set, &["referenceTrackId"]);
        }
        if let Some(part) = &profile.part {
            check(&part.setter, &["label", "note"]);
        }
    }
}
