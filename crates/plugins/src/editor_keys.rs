// SPDX-License-Identifier: AGPL-3.0-only
// Window-scoped key routing follows Nota's EditorKeys and PluginEditorWindow contracts.

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

pub const MAX_EDITOR_KEYS: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorKeyEvent {
    pub token: i32,
    pub down: bool,
}

pub const fn editor_key_token(token: i32) -> i32 {
    match token {
        97..=122 => token - 32,
        _ => token,
    }
}

/// Own one router per native window. A consumed press reserves room for its release.
pub struct EditorKeyRouter {
    claimed: Vec<i32>,
    held: [Option<i32>; MAX_EDITOR_KEYS],
    queue: VecDeque<EditorKeyEvent>,
    held_count: usize,
}

impl Default for EditorKeyRouter {
    fn default() -> Self {
        Self {
            claimed: Vec::new(),
            held: [None; MAX_EDITOR_KEYS],
            queue: VecDeque::new(),
            held_count: 0,
        }
    }
}

impl EditorKeyRouter {
    pub fn set_claimed(&mut self, claimed: &[i32]) {
        self.claimed.clear();
        self.claimed.extend(
            claimed
                .iter()
                .take(MAX_EDITOR_KEYS)
                .copied()
                .map(editor_key_token),
        );
    }

    /// Returns true only when the key belongs to the main app rather than the editor.
    pub fn route(
        &mut self,
        key_code: u16,
        token: i32,
        down: bool,
        modifiers: bool,
        typing: bool,
    ) -> bool {
        let Some(key) = self.held.get_mut(usize::from(key_code)) else {
            return false;
        };
        if !down {
            let Some(token) = key.take() else {
                return false;
            };
            self.queue.push_back(EditorKeyEvent { token, down: false });
            self.held_count -= 1;
            return true;
        }
        if modifiers || typing {
            return false;
        }
        if key.is_some() {
            return true;
        }
        let token = editor_key_token(token);
        if token <= 0
            || !self.claimed.contains(&token)
            || self.queue.len() + self.held_count + 2 > MAX_EDITOR_KEYS
        {
            return false;
        }
        *key = Some(token);
        self.held_count += 1;
        self.queue.push_back(EditorKeyEvent { token, down: true });
        true
    }

    /// A native repeat can only belong to a press already sent to the app.
    pub fn owns_press(&self, key_code: u16) -> bool {
        self.held
            .get(usize::from(key_code))
            .is_some_and(Option::is_some)
    }

    pub fn release_all(&mut self) {
        for key in &mut self.held {
            if let Some(token) = key.take() {
                self.queue.push_back(EditorKeyEvent { token, down: false });
            }
        }
        self.held_count = 0;
    }

    pub fn drain(&mut self) -> Vec<EditorKeyEvent> {
        self.queue.drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_window_keys_release_after_claim_changes_and_on_close() {
        let mut router = EditorKeyRouter::default();
        router.set_claimed(&[i32::from(b'a'), 0xf700]);
        assert!(!router.route(0, 97, true, true, false));
        assert!(!router.route(0, 97, true, false, true));
        assert!(!router.route(1, 98, true, false, false));
        assert!(router.route(0, 97, true, false, false));
        assert!(router.route(0, 97, true, false, false));
        assert!(router.route(126, 0xf700, true, false, false));
        router.set_claimed(&[]);
        assert!(router.route(0, 0, false, true, true));
        router.release_all();
        let events = router.drain();
        assert_eq!(
            events,
            [
                EditorKeyEvent {
                    token: 65,
                    down: true
                },
                EditorKeyEvent {
                    token: 0xf700,
                    down: true
                },
                EditorKeyEvent {
                    token: 65,
                    down: false
                },
                EditorKeyEvent {
                    token: 0xf700,
                    down: false
                },
            ],
        );
        assert!(router.drain().is_empty());
    }

    #[test]
    fn bounded_queue_always_fits_matching_releases() {
        let mut router = EditorKeyRouter::default();
        router.set_claimed(&[65]);
        for key in 0..128 {
            assert!(router.route(key, 65, true, false, false));
        }
        assert!(!router.route(128, 65, true, false, false));
        router.release_all();
        let events = router.drain();
        assert_eq!(events.len(), MAX_EDITOR_KEYS);
        assert_eq!(events.iter().filter(|event| event.down).count(), 128);
    }
}
