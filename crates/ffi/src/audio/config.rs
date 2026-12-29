// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Settings format follows AudioConfigStore.cpp in Nota ea4778c2.

use std::io;
use std::path::Path;

use serde_json::{Value, json};

use super::AudioState;
use crate::settings::{atomic_text, data_directory, read_text};

const FILE: &str = "audio.json";

pub(super) fn read(directory: &Path, file: &str) -> io::Result<Value> {
    let Some(text) = read_text(directory, file)? else {
        return Ok(json!({}));
    };
    let data: Value = serde_json::from_str(&text)?;
    if !data.is_object() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(data)
}

impl AudioState {
    pub(crate) fn configured() -> Self {
        let Some(dir) = data_directory() else {
            return Self::default();
        };
        let mut state = read(&dir, FILE)
            .map(|data| Self::from_preferences(&data))
            .unwrap_or_default();
        state.midi.load_preferences(&dir);
        state
    }

    fn from_preferences(data: &Value) -> Self {
        let number = |key: &str| {
            data[key]
                .as_f64()
                .or_else(|| data[key].as_bool().map(|b| f64::from(u8::from(b))))
                .unwrap_or_default()
        };
        let name = |key: &str| {
            data[key]
                .as_str()
                .filter(|s| !s.contains('\0'))
                .unwrap_or_default()
                .to_owned()
        };
        let integer = |key: &str| number(key).max(0.0) as i32;
        let rate = number("sampleRate");
        Self {
            output_uid: name("outputDeviceUid"),
            input_uid: name("inputDeviceUid"),
            sample_rate: if crate::sample_rate(rate).is_ok() {
                rate
            } else {
                0.0
            },
            buffer_frames: integer("bufferFrames"),
            exclusive: number("wasapiExclusive") != 0.0,
            #[cfg(all(windows, target_pointer_width = "64"))]
            asio: super::asio::Settings {
                selected: data["audioSystem"] == "asio",
                id: name("asioDriver"),
                input: integer("asioInputPair"),
                output: integer("asioOutputPair"),
                ..Default::default()
            },
            ..Self::default()
        }
    }

    fn write_preferences(&self, directory: &Path) -> io::Result<()> {
        let mut data = read(directory, FILE)?;
        data["outputDeviceUid"] = json!(self.output_uid);
        data["inputDeviceUid"] = json!(self.input_uid);
        data["sampleRate"] = json!(self.sample_rate);
        data["bufferFrames"] = json!(self.buffer_frames);
        data["wasapiExclusive"] = json!(self.exclusive);
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            data["audioSystem"] = json!(if self.asio.selected { "asio" } else { "wasapi" });
            if let Some(active) = &self.asio.active {
                data["asioDriverName"] = json!(active.config.driver_name);
            } else if data["asioDriver"] != self.asio.id {
                data["asioDriverName"] = json!("");
            }
            data["asioDriver"] = json!(self.asio.id);
            data["asioInputPair"] = json!(self.asio.input);
            data["asioOutputPair"] = json!(self.asio.output);
        }
        let mut text = serde_json::to_string_pretty(&data)?;
        text.push('\n');
        atomic_text(directory, FILE, &text)
    }

    pub(super) fn persist_preferences(&mut self) {
        if let Some(directory) = data_directory()
            && self.write_preferences(&directory).is_err()
        {
            if !self.output_error.is_empty() {
                self.output_error.push(' ');
            }
            self.output_error
                .push_str("Audio settings could not be saved.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn reads_legacy_preferences_without_opening_devices_and_preserves_other_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        fs::write(
            &file,
            r#"{"outputDeviceUid":"test:out","inputDeviceUid":"test:in",
            "sampleRate":48000,"bufferFrames":128.0,"wasapiExclusive":1,"future":[7],
            "audioSystem":"asio","asioDriver":"test-driver","asioOutputPair":2,"asioInputPair":4}"#,
        )
        .unwrap();
        let mut state = AudioState::from_preferences(&read(dir.path(), FILE).unwrap());
        assert!(state.output.is_none());
        assert_eq!(state.input_uid, "test:in");
        assert_eq!(state.output_uid, "test:out");
        assert_eq!(state.sample_rate, 48_000.0);
        assert_eq!(state.buffer_frames, 128);
        assert!(state.exclusive);
        #[cfg(all(windows, target_pointer_width = "64"))]
        {
            assert!(state.asio.selected && state.asio.active.is_none());
            assert_eq!(state.asio.id, "test-driver");
            assert_eq!((state.asio.output, state.asio.input), (2, 4));
        }
        state.buffer_frames = 256;
        state.write_preferences(dir.path()).unwrap();
        let updated = read(dir.path(), FILE).unwrap();
        assert_eq!(updated["future"], json!([7]));
        assert_eq!(updated["asioDriver"], "test-driver");
        assert_eq!(updated["bufferFrames"], 256);
        for bad in ["{", "[]", "null"] {
            fs::write(&file, bad).unwrap();
            assert!(state.write_preferences(dir.path()).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), bad);
        }
    }

    #[cfg(unix)]
    #[test]
    fn never_follows_a_link_for_audio_preferences() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("other.json");
        fs::write(&target, "{}").unwrap();
        std::os::unix::fs::symlink(&target, dir.path().join(FILE)).unwrap();
        assert!(read(dir.path(), FILE).is_err());
        assert!(AudioState::default().write_preferences(dir.path()).is_err());
        assert_eq!(fs::read_to_string(target).unwrap(), "{}");
    }
}
