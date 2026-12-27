// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's MusicalKey.cs. Copyright (c) 2026 Nota DAW Team and contributors.

use serde::{Deserialize, Serialize};

/// The major or minor key stored by Nota as a short name in transport.key.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct ProjectKey {
    tonic: u8,
    minor: bool,
}

impl ProjectKey {
    pub fn from_tonic(tonic: u8, minor: bool) -> Option<Self> {
        (tonic < 12).then_some(Self { tonic, minor })
    }

    pub fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        let letter = value.chars().next()?.to_ascii_uppercase();
        let tonic: i8 = match letter {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => return None,
        };
        let suffix = value.get(1..)?.trim_start();
        let (accidental, mode) = ["sharp", "flat", "#", "♯", "b", "♭"]
            .into_iter()
            .find_map(|name| {
                let prefix = suffix.get(..name.len())?;
                prefix
                    .eq_ignore_ascii_case(name)
                    .then(|| (prefix, &suffix[name.len()..]))
            })
            .unwrap_or(("", suffix));
        let offset = if matches!(accidental, "#" | "♯") || accidental.eq_ignore_ascii_case("sharp")
        {
            1
        } else if matches!(accidental, "b" | "♭") || accidental.eq_ignore_ascii_case("flat") {
            -1
        } else {
            0
        };

        let mode = mode.trim();
        let minor = match mode {
            "m" => true,
            "" | "M" => false,
            _ if mode.eq_ignore_ascii_case("minor") || mode.eq_ignore_ascii_case("min") => true,
            _ if mode.eq_ignore_ascii_case("major") || mode.eq_ignore_ascii_case("maj") => false,
            _ => return None,
        };
        Some(Self {
            tonic: (tonic + offset).rem_euclid(12) as u8,
            minor,
        })
    }

    pub fn tonic(self) -> u8 {
        self.tonic
    }

    pub fn is_minor(self) -> bool {
        self.minor
    }

    pub fn short(self) -> &'static str {
        const MAJOR: [&str; 12] = [
            "C", "Db", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
        ];
        const MINOR: [&str; 12] = [
            "Cm", "C#m", "Dm", "Ebm", "Em", "Fm", "F#m", "Gm", "G#m", "Am", "Bbm", "Bm",
        ];
        let names = if self.minor { MINOR } else { MAJOR };
        names[usize::from(self.tonic)]
    }
}

impl TryFrom<String> for ProjectKey {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        Self::parse(&value).ok_or("Invalid project key")
    }
}

impl From<ProjectKey> for String {
    fn from(key: ProjectKey) -> Self {
        key.short().into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_musical_key_spelling_and_modes() {
        for (input, expected) in [
            ("Am", "Am"),
            (" F # MINOR ", "F#m"),
            ("Eb", "Eb"),
            ("a ♭ MAJ", "Ab"),
            ("D flat minor", "C#m"),
            ("B sharp", "C"),
            ("Bbmin", "Bbm"),
            ("CM", "C"),
            ("Cm", "Cm"),
            ("CB", "C"),
        ] {
            assert_eq!(
                ProjectKey::parse(input).unwrap().short(),
                expected,
                "{input}"
            );
        }
        for input in ["", "a fifth", "C##", "not a key", "Ém"] {
            assert_eq!(ProjectKey::parse(input), None, "{input}");
        }
    }
}
