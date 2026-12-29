// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::{DeviceTarget, FAMILIES, SKILLS, Skill, Targets};

/// A host-verified registry document and the identity from its installation receipt.
/// The host compares semantic versions before offering a replacement.
#[derive(PartialEq, Eq)]
pub struct SkillDocument {
    pub id: String,
    pub version: String,
    pub license: String,
    pub text: String,
}

impl SkillDocument {
    pub fn compatible(&self) -> bool {
        self.parse().is_some()
    }

    pub(super) fn parse(&self) -> Option<Skill<'_>> {
        let skill = Skill::from_document(&self.text, "installed")?;
        let entry = &skill.entry;
        if entry.id != self.id
            || !valid_id(entry.id)
            || entry.version != self.version
            || skill.license != self.license
            || !matches!(skill.license, "CC0-1.0" | "CC-BY-4.0")
            || skill.author.trim().is_empty()
            || entry.summary.trim().is_empty()
            || entry.summary.encode_utf16().count() > 200
            || self
                .text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            || !entry.targets.valid(entry.kind)
        {
            return None;
        }
        if let Some(own) = SKILLS.iter().find(|own| own.entry.id == entry.id)
            && (entry.kind != own.entry.kind
                || entry.targets.device_key() != own.entry.targets.device_key())
        {
            return None;
        }
        Some(skill)
    }
}

fn valid_id(id: &str) -> bool {
    (2..=63).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Targets<'_> {
    fn device_key(&self) -> Option<(&str, i32)> {
        self.device
            .as_ref()
            .map(|target| (target.family, target.kind))
    }

    fn valid(&self, kind: &str) -> bool {
        match (kind, &self.device, &self.plugin, self.genre) {
            ("workflow", None, None, None) | ("plugin", None, Some(_), None) => true,
            ("genre", None, None, Some(id)) => valid_id(id),
            ("device", Some(target), None, None) => target.compatible(),
            _ => false,
        }
    }
}

impl DeviceTarget<'_> {
    fn compatible(&self) -> bool {
        if !FAMILIES.contains(&self.family) || self.kind < 0 || self.version < 0 {
            return false;
        }
        // Nota 0.64.1 has no ProfileRead for Reverb, Delay, Chamber or Fusion.
        if matches!((self.family, self.kind), ("audio", 2 | 3 | 20 | 29)) {
            return true;
        }
        SKILLS
            .iter()
            .filter_map(|own| own.entry.targets.device.as_ref())
            .find(|own| own.family == self.family && own.kind == self.kind)
            .is_none_or(|own| own.version == self.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(id: &str, kind: &str, targets: &str) -> SkillDocument {
        SkillDocument {
            id: id.into(),
            version: "2.0.0".into(),
            license: "CC0-1.0".into(),
            text: format!(
                "---\nname: {id}\nkind: {kind}\ndescription: 'A # fixture'\nversion: 2.0.0\nauthor: Test\nlicense: CC0-1.0\ntargets:\n{targets}\n---\n# Demo\n"
            ),
        }
    }

    #[test]
    fn f1701_replacements_and_additions_must_fit_the_device_profile() {
        for (id, family, kind, version, accepted) in [
            ("nota-eq-8", "audio", 0, 1, true),
            ("nota-eq-8", "audio", 0, 2, false),
            ("nota-eq-8", "audio", 1, 1, false),
            ("nota-eq-8", "midi", 0, 1, false),
            ("other-guide", "midi", 0, 2, false),
            ("other-guide", "instrument", 17, 1, true),
            ("other-guide", "instrument", 17, 2, false),
            ("nota-delay", "audio", 3, 2, true),
            ("unknown-family", "other", 1, 1, false),
            ("negative", "midi", -1, 1, false),
        ] {
            let targets =
                format!("  device: {{family: {family}, kind: {kind}, version: {version}}}");
            assert_eq!(
                document(id, "device", &targets).compatible(),
                accepted,
                "{id} {targets}"
            );
        }
        assert!(!document("nota-eq-8", "workflow", "").compatible());
    }

    #[test]
    fn f1701_rejects_malformed_or_mismatched_reference_metadata() {
        let mut doc = document("fixture", "genre", "  genre: deep-house");
        assert!(doc.compatible());
        let valid = doc.text.clone();
        for (from, to) in [
            ("name: fixture", "name: other"),
            ("version: 2.0.0", "version: 2.0.1"),
            ("author: Test", ""),
            ("license: CC0-1.0", "license: CC-BY-4.0"),
            ("deep-house", "Has Spaces"),
            ("genre: deep-house", "device: {kind: 3, version: 1}"),
            ("genre: deep-house", "genre: deep-house\n  genre: other"),
            ("# Demo", "Bad\0data"),
        ] {
            doc.text = valid.replace(from, to);
            assert!(!doc.compatible(), "{to}");
        }
    }
}
