// SPDX-License-Identifier: AGPL-3.0-only
// SamplerModel.DetectRoot at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

/// The root that a sample's file name gives, such as "Piano_C4". The last note wins.
pub fn detect_root(file_name: &str) -> Option<u8> {
    let name = std::path::Path::new(file_name).file_stem()?.to_str()?;
    let mut result = None;
    let mut previous = None;
    for (position, letter) in name.char_indices() {
        let may_start = previous.is_none_or(|previous: char| !previous.is_ascii_alphanumeric());
        previous = Some(letter);
        if !may_start {
            continue;
        }
        let pitch = match letter.to_ascii_uppercase() {
            'C' => 0,
            'D' => 2,
            'E' => 4,
            'F' => 5,
            'G' => 7,
            'A' => 9,
            'B' => 11,
            _ => continue,
        };
        let mut ending = name[position + letter.len_utf8()..].chars().peekable();
        let accidental = match ending.peek() {
            Some('#' | '♯') => {
                ending.next();
                1
            }
            Some('b' | '♭') => {
                ending.next();
                -1
            }
            _ => 0,
        };
        let sign = if ending.peek() == Some(&'-') {
            ending.next();
            -1
        } else {
            1
        };
        if let Some(octave) = ending.next().and_then(|octave| octave.to_digit(10))
            && ending.peek().is_none_or(|next| !next.is_ascii_digit())
            && let Ok(note) = u8::try_from((sign * octave as i32 + 1) * 12 + pitch + accidental)
            && note <= 127
        {
            result = Some(note);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::detect_root;

    #[test]
    fn file_note_detection_uses_the_last_valid_note_at_a_token_boundary() {
        assert_eq!(detect_root("Pulse-C♯4.wav"), Some(61));
        assert_eq!(detect_root("C4 A-1.flac"), Some(9));
        assert_eq!(detect_root("cycleF3 G12.wav"), None);
        assert_eq!(detect_root("C4 G9.wav"), Some(127));
    }
}
