// SPDX-License-Identifier: AGPL-3.0-only
// Editor key and diagnostic contracts adapted from Nota's EditorKeys and EngineAutomationWrite.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

#[cfg(any(
    test,
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use ndms_engine::Renderer;
use ndms_plugins::{EditorKeyEvent, MAX_EDITOR_KEYS, editor_key_token};
use ndms_project::ProjectDocument;
use serde_json::json;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
use crate::NotaResult;
use crate::{NotaEngine, access, guarded};

#[derive(Default)]
struct Keys {
    claimed: Vec<i32>,
    queue: VecDeque<EditorKeyEvent>,
    reserved: usize,
}

static KEYS: LazyLock<Mutex<Keys>> = LazyLock::new(Default::default);

/// The worker's delivery lease supplies releases even when its process exits unexpectedly.
#[cfg(any(
    test,
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[derive(Default)]
pub(crate) struct EditorLease(BTreeMap<i32, usize>);

#[cfg(any(
    test,
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
impl EditorLease {
    pub(crate) fn deliver(&mut self, events: Vec<EditorKeyEvent>) {
        let Ok(mut keys) = KEYS.lock() else { return };
        for event in events {
            if event.down {
                if keys.queue.len() + keys.reserved + 2 <= MAX_EDITOR_KEYS {
                    *self.0.entry(event.token).or_default() += 1;
                    keys.reserved += 1;
                    keys.queue.push_back(event);
                }
            } else if let Some(count) = self.0.get_mut(&event.token) {
                *count -= 1;
                keys.reserved -= 1;
                if *count == 0 {
                    self.0.remove(&event.token);
                }
                keys.queue.push_back(event);
            }
        }
    }

    pub(crate) fn release(&mut self) {
        if let Ok(mut keys) = KEYS.lock() {
            for (token, count) in std::mem::take(&mut self.0) {
                keys.reserved -= count;
                keys.queue.extend(std::iter::repeat_n(
                    EditorKeyEvent { token, down: false },
                    count,
                ));
            }
        }
    }
}

#[cfg(any(
    test,
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
impl Drop for EditorLease {
    fn drop(&mut self) {
        self.release();
    }
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn claims() -> Vec<i32> {
    KEYS.lock()
        .map_or_else(|_| Vec::new(), |keys| keys.claimed.clone())
}

/// # Safety
/// A non-null aligned pointer must be readable for the first min(count, 256) positive entries.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_editor_keys_set_claimed(codes: *const i32, count: i32) {
    guarded((), || {
        let Ok(mut keys) = KEYS.lock() else { return };
        keys.claimed.clear();
        if count > 0 && !codes.is_null() && codes.is_aligned() {
            let count = (count as usize).min(MAX_EDITOR_KEYS);
            let tokens = unsafe { std::slice::from_raw_parts(codes, count) };
            keys.claimed
                .extend(tokens.iter().copied().map(editor_key_token));
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_editor_keys_push(code: i32, down: i32) {
    guarded((), || {
        if let Ok(mut keys) = KEYS.lock()
            && keys.queue.len() + keys.reserved < MAX_EDITOR_KEYS
        {
            keys.queue.push_back(EditorKeyEvent {
                token: editor_key_token(code),
                down: down != 0,
            });
        }
    });
}

/// # Safety
/// The two outputs must be writable for the returned entries, with no overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_editor_keys_drain(codes: *mut i32, down: *mut u8, max: i32) -> i32 {
    guarded(0, || {
        if max <= 0 || codes.is_null() || down.is_null() || !codes.is_aligned() {
            return 0;
        }
        let Ok(mut keys) = KEYS.lock() else { return 0 };
        let count = (max as usize).min(keys.queue.len());
        for (index, event) in keys.queue.drain(..count).enumerate() {
            unsafe {
                codes.add(index).write(event.token);
                down.add(index).write(u8::from(event.down));
            }
        }
        count as i32
    })
}

#[cfg(target_os = "macos")]
mod native_window;
#[cfg(target_os = "linux")]
#[path = "plugin_editor/x11_window.rs"]
mod native_window;
#[cfg(windows)]
#[path = "plugin_editor/win32_window.rs"]
mod native_window;

#[cfg(target_os = "linux")]
pub(crate) use native_window::pump;

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_pluginhost_open_test_window() -> NotaResult {
    guarded(NotaResult::Unknown, || {
        if native_window::open() {
            NotaResult::Ok
        } else {
            NotaResult::Unknown
        }
    })
}

fn automation_check() -> Option<bool> {
    let manifest = json!({
        "formatVersion":39,
        "transport":{"bpm":120},
        "tracks":[{
            "type":1, "instrument":{"kind":0},
            "midiClips":[{"startBeat":0,"lengthBeats":4,"notes":[
                {"pitch":60,"start":0,"length":4,"velocity":0.7}
            ]}]
        }]
    });
    let plain = ProjectDocument::new()
        .with_manifest(manifest.clone())
        .ok()?;
    let mut manifest = manifest;
    manifest["tracks"][0]["automation"] = json!([{
        "target":3, "deviceIndex":-1, "paramIndex":0, "pluginParamId":"test-param",
        "points":[{"beat":0.0,"value":0.0},{"beat":4.0,"value":1.0}]
    }]);
    let automated = plain.with_manifest(manifest).ok()?;
    let lanes = automated.manifest()["tracks"][0]["automation"].as_array()?;
    let [lane] = lanes.as_slice() else {
        return Some(false);
    };
    if lane["target"].as_i64() != Some(3) || lane["pluginParamId"].as_str() != Some("test-param") {
        return Some(false);
    }
    let render = |doc| {
        let mut renderer = Renderer::prepare(doc, 48_000).ok()?;
        let audio = renderer.render(48_256, 128).ok()?;
        Some(audio.frames[48_000..].to_vec())
    };
    let plain = render(&plain)?;
    let automated = render(&automated)?;
    Some(plain == automated && automated.iter().flatten().any(|sample| sample.abs() > 1e-6))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_plugin_automation_selftest(engine: *mut NotaEngine) -> i32 {
    access(engine, 0, 0, |_| {
        i32::from(automation_check() == Some(true))
    })
}

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
mod sleep;

#[cfg(any(
    target_os = "macos",
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_engine_plugin_editor_sleep_selftest(catalog_index: i32) -> i32 {
    guarded(19, || {
        if catalog_index < 0 {
            1
        } else {
            sleep::run(catalog_index).err().unwrap_or(0)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_automation_noop_is_limited_to_builtin_instruments() {
        assert_eq!(automation_check(), Some(true));
        let lane = json!({
            "target":3, "deviceIndex":-1, "pluginParamId":"test-param",
            "points":[{"beat":0.0,"value":0.0},{"beat":4.0,"value":1.0}]
        });
        // Nota gives a lane without a device no target (EngineAutomation.cpp:122). Only the
        // missing plug-in itself keeps the song from playing here.
        let missing = json!({"type":1,"instrument":{"kind":-1,"pluginId":"vst2:4e444732"},
                             "automation":[lane.clone()]});
        for (track, plays) in [
            (json!({"type":0,"automation":[lane.clone()]}), true),
            (missing, false),
            (
                json!({"type":1,"instrument":{"kind":0},"automation":[{
                    "target":2,"deviceIndex":-1,"paramIndex":0,"points":lane["points"]
                }]}),
                true,
            ),
            (
                json!({"type":1,"instrument":{"kind":0},"automation":[{
                    "target":3,"deviceIndex":-1,"chain":0,"slot":0,
                    "pluginParamId":"test-param","points":lane["points"]
                }]}),
                true,
            ),
        ] {
            let document = ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":[track]}))
                .unwrap();
            let prepared = Renderer::prepare(&document, 48_000);
            assert_eq!(prepared.is_ok(), plays, "{track:?}");
        }
    }

    #[test]
    fn failed_editor_releases_delivered_keys_without_overflowing_global_queue() {
        let mut left = EditorLease::default();
        let mut right = EditorLease::default();
        let press = EditorKeyEvent {
            token: 65,
            down: true,
        };
        left.deliver(vec![press; 127]);
        right.deliver(vec![
            EditorKeyEvent {
                token: 66,
                down: true
            };
            2
        ]);
        nota_editor_keys_push(67, 1);
        left.release();
        right.release();
        let mut keys = [0; MAX_EDITOR_KEYS];
        let mut flags = [0; MAX_EDITOR_KEYS];
        assert_eq!(
            unsafe {
                nota_editor_keys_drain(
                    keys.as_mut_ptr(),
                    flags.as_mut_ptr(),
                    MAX_EDITOR_KEYS as i32,
                )
            },
            MAX_EDITOR_KEYS as i32,
        );
        assert_eq!(keys.iter().filter(|&&key| key == 65).count(), 254);
        assert_eq!(keys.iter().filter(|&&key| key == 66).count(), 2);
        assert_eq!(flags.iter().filter(|&&flag| flag != 0).count(), 128);
    }
}
