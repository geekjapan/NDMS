// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SetupFunctions and RoleRouter. Copyright (c) 2026 Nota DAW Team and contributors.

use super::{ProfileAction as Action, Role};
use serde_json::Value;

#[derive(Clone, Copy)]
pub(super) struct Function {
    pub id: &'static str,
    pub title: &'static str,
    pub category: &'static str,
    pub role: Role,
}

impl Function {
    pub fn is_command(self) -> bool {
        self.id.contains('.')
    }

    pub fn write(self, entry: &mut Value, left: bool) {
        let key = if left { "roleLeft" } else { "role" };
        if self.is_command() {
            entry[if left { "commandLeft" } else { "command" }] = self.id.into();
            if !left {
                entry[key] = "command".into();
            }
        } else {
            entry[key] = self.id.into();
        }
    }
}

const fn button(
    id: &'static str,
    title: &'static str,
    category: &'static str,
    action: Action,
) -> Function {
    Function {
        id,
        title,
        category,
        role: Role::Action(action),
    }
}

use Action::*;

pub(super) const FUNCTIONS: &[Function] = &[
    button("play", "Play", "Transport", Play),
    button("stop", "Stop", "Transport", Stop),
    button("record", "Record", "Transport", Record),
    button("loop", "Loop", "Transport", Loop),
    button("rewind", "Rewind", "Transport", Bar(-1)),
    button("forward", "Forward", "Transport", Bar(1)),
    button("track-prev", "Previous track", "Navigation", Track(-1)),
    button("track-next", "Next track", "Navigation", Track(1)),
    Function {
        id: "bank-prev",
        title: "Previous bank",
        category: "Navigation",
        role: Role::Bank(-8),
    },
    Function {
        id: "bank-next",
        title: "Next bank",
        category: "Navigation",
        role: Role::Bank(8),
    },
    button("page-prev", "Previous page", "Navigation", Page(-1)),
    button("page-next", "Next page", "Navigation", Page(1)),
    button(
        "device.focusPrevious",
        "Previous device",
        "Device",
        Device(-1),
    ),
    button("device.focusNext", "Next device", "Device", Device(1)),
    button("session.selectUp", "Previous scene", "Session", Scene(-1)),
    button("session.selectDown", "Next scene", "Session", Scene(1)),
    button(
        "session.selectLeft",
        "Previous Session track",
        "Session",
        SessionTrack(-1),
    ),
    button(
        "session.selectRight",
        "Next Session track",
        "Session",
        SessionTrack(1),
    ),
    button(
        "session.toggleSlot",
        "Launch or stop slot",
        "Session",
        ToggleSlot,
    ),
    button("session.stopTrack", "Stop track", "Session", StopTrack),
    button(
        "session.launchScene",
        "Launch scene",
        "Session",
        LaunchScene,
    ),
    button("session.stopAll", "Stop all clips", "Session", StopAll),
    button("edit.undo", "Undo", "Edit", Undo),
    button("edit.redo", "Redo", "Edit", Redo),
    button("transport.tempoDown", "Tempo down", "Transport", Tempo(-1)),
    button("transport.tempoUp", "Tempo up", "Transport", Tempo(1)),
    button("transport.metronome", "Metronome", "Transport", Metronome),
    button("file.save", "Save project", "File", Save),
    button("transport.tapTempo", "Tap tempo", "Transport", TapTempo),
    button("jog", "Jog wheel", "Navigation", Jog(0)),
];

/// Every command a button can run. The rest of the palette follows the controller's own table.
pub(super) fn commands() -> impl Iterator<Item = Function> {
    let own = || FUNCTIONS.iter().copied().filter(|f| f.is_command());
    let palette = crate::palette::commands::CATALOG
        .iter()
        .map(|&(command, title, category, id, _)| button(id, title, category, Palette(command)));
    own().chain(palette.filter(move |f| !own().any(|known| known.id == f.id)))
}

pub(super) fn function(role: Role) -> Option<Function> {
    let known = FUNCTIONS.iter().copied().find(|f| f.role == role);
    known.or_else(|| commands().find(|f| f.role == role))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pair {
    Wind,
    Tracks,
    Banks,
    Pages,
    Devices,
    Scenes,
    SessionTracks,
    History,
    Tempo,
}

impl Pair {
    pub(super) const ALL: [Self; 9] = [
        Self::Wind,
        Self::Tracks,
        Self::Banks,
        Self::Pages,
        Self::Devices,
        Self::Scenes,
        Self::SessionTracks,
        Self::History,
        Self::Tempo,
    ];

    pub(super) fn roles(self) -> [Role; 2] {
        let actions = match self {
            Self::Wind => [Bar(-1), Bar(1)],
            Self::Tracks => [Track(-1), Track(1)],
            Self::Banks => return [Role::Bank(-8), Role::Bank(8)],
            Self::Pages => [Page(-1), Page(1)],
            Self::Devices => [Device(-1), Device(1)],
            Self::Scenes => [Scene(-1), Scene(1)],
            Self::SessionTracks => [SessionTrack(-1), SessionTrack(1)],
            Self::History => [Undo, Redo],
            Self::Tempo => [Tempo(-1), Tempo(1)],
        };
        actions.map(Role::Action)
    }

    pub(in crate::midi_monitor) fn action(self, steps: i8) -> Option<Action> {
        match self.roles()[usize::from(steps > 0)] {
            Role::Action(action) => Some(action),
            _ => None,
        }
    }
}

pub(super) fn read(entry: &Value) -> Option<Role> {
    let lookup = |role: &str, command: &str| {
        let id = if role == "command" {
            entry[command].as_str()?
        } else {
            role
        };
        let found = if role == "command" {
            commands().find(|f| f.id == id)
        } else {
            FUNCTIONS
                .iter()
                .copied()
                .find(|f| f.id == id && !f.is_command())
        };
        found.map(|f| f.role)
    };
    let role = entry["role"].as_str()?;
    let right = lookup(role, "command")?;
    if entry.get("roleLeft").is_none() && entry.get("commandLeft").is_none() {
        return Some(right);
    }
    let left = lookup(
        entry["roleLeft"].as_str().unwrap_or("command"),
        "commandLeft",
    )?;
    Pair::ALL
        .into_iter()
        .find(|pair| pair.roles() == [left, right])
        .map(Role::Pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::midi_monitor::{
        keylab_for_test,
        mapping::{Control, Kind, Signal},
        profiles::{Catalog, Runtime, parse},
    };
    use serde_json::json;

    impl crate::Desktop {
        /// Press a button that a controller profile puts a command on.
        pub(crate) fn press_controller_command(&mut self, id: &str, ctx: &eframe::egui::Context) {
            let entry = json!({"role":"command", "command":id});
            let Some(Role::Action(action)) = read(&entry) else {
                panic!("a profile cannot use {id}")
            };
            self.dispatch_profile_action(ctx, action, false);
        }
    }

    #[test]
    fn f1055_a_button_can_hold_every_palette_command() {
        let mut ids = std::collections::BTreeSet::new();
        for command in commands() {
            assert!(ids.insert(command.id), "{} is listed twice", command.id);
            let mut entry = json!({});
            command.write(&mut entry, false);
            assert!(read(&entry) == Some(command.role), "{}", command.id);
            assert_eq!(function(command.role).unwrap().id, command.id);
        }
        for (_, _, _, id, _) in crate::palette::commands::CATALOG {
            assert!(ids.contains(id), "{id} is missing");
        }
        assert!(read(&json!({"role":"command", "command":"roll.unknown"})).is_none());
    }

    #[test]
    fn f1055_controller_palette_views_obey_desktop_focus_and_leave_history_untouched() {
        let (mut app, ctx) = keylab_for_test(json!({"formatVersion":39,"tracks":[{"type":0}]}));
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        for (id, expected) in [
            ("view.session", crate::View::Session),
            ("view.arrangement", crate::View::Arrangement),
        ] {
            let entry = json!({"role":"command", "command":id});
            let Some(Role::Action(action)) = read(&entry) else {
                panic!("missing {id}")
            };
            let before = app.view;
            for focused in [false, true] {
                let _ = ctx.run(
                    eframe::egui::RawInput {
                        focused,
                        ..Default::default()
                    },
                    |ctx| {
                        app.dispatch_profile_action(ctx, action, false);
                    },
                );
                assert_eq!(app.view, if focused { expected } else { before });
                assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
            }
        }
    }

    #[test]
    fn f1055_paired_encoder_handles_deltas_limits_and_untrusted_profiles() {
        let mut entries =
            vec![json!({"message":"cc","number":71,"channel":1,"role":"knob","index":1})];
        for (n, pair) in Pair::ALL.into_iter().enumerate() {
            let mut entry = json!({"message":"cc","channel":1,"number":n});
            let [left, right] = pair.roles().map(|role| function(role).unwrap());
            left.write(&mut entry, true);
            right.write(&mut entry, false);
            assert!(read(&entry) == Some(Role::Pair(pair)));
            entries.push(entry);
        }
        let value = json!({"name":"Test","id":"test","format":1,"source":"Synthetic test",
            "match":{"portNames":["Test"]},"controls":entries})
        .to_string();
        let folder = parse(value.as_bytes(), true, "local".into(), false, &mut |_| {}).unwrap();
        assert_eq!(folder.controls.len(), 1);
        let profile = parse(
            value.as_bytes(),
            false,
            "shipped".into(),
            false,
            &mut |msg| panic!("{msg}"),
        )
        .unwrap();
        let mut runtime = Runtime::default();
        let mut catalog = Catalog::default();
        catalog.profiles.push(std::sync::Arc::new(profile));
        assert!(runtime.rematch(&catalog, "Test", true));
        let mut turn = |value| {
            runtime
                .decode(
                    Signal {
                        control: Control {
                            kind: Kind::Cc,
                            channel: 0,
                            number: 1,
                        },
                        value: f64::from(value) / 127.0,
                    },
                    false,
                    |_| false,
                )
                .and_then(|input| input.action())
        };
        assert_eq!(turn(99), None);
        assert_eq!(turn(98), Some(Track(-1)));
        assert_eq!(turn(98), None);
        assert_eq!(turn(127), Some(Steps(Pair::Tracks, 8)));
        let (mut app, ctx) = keylab_for_test(
            json!({"formatVersion":39,"tracks":[{"type":0},{"type":0},{"type":0}]}),
        );
        app.dispatch_profile_action(&ctx, turn(125).unwrap(), false);
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), workspace.session.track_id(0));
        app.dispatch_profile_action(&ctx, turn(127).unwrap(), false);
        let workspace = app.workspace.as_ref().unwrap();
        assert_eq!(workspace.selected_track(), workspace.session.track_id(2));
        // Tempo steps reach a running take. Track steps wait for it.
        for (action, available) in [
            (Tempo(1), true),
            (Steps(Pair::Tempo, 2), true),
            (Steps(Pair::Tracks, 2), false),
        ] {
            assert_eq!(action.available_while_recording(), available);
        }
        app.dispatch_profile_action(&ctx, Tempo(1), false);
        assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 121.0);
        app.dispatch_profile_action(&ctx, Undo, false);
        assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 120.0);
        app.dispatch_profile_action(&ctx, Redo, false);
        assert_eq!(app.workspace.as_ref().unwrap().song.base_bpm, 121.0);
    }
}
