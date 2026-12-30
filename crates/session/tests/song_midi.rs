// SPDX-License-Identifier: AGPL-3.0-only

use ndms_project::ProjectDocument;
use ndms_session::{
    Command, ControllerTarget, DeviceKind, LaunchMapping, LaunchSource, ProjectSession,
    SongMidiTarget,
};
use ndms_storage::save_as;
use serde_json::json;

fn project() -> ProjectSession {
    let mut doc=ProjectDocument::new().with_manifest(json!({"formatVersion":39,"tracks":[
        {"type":1,"name":"A","devices":[{"builtinKind":4},{"builtinKind":0}],"midiEffects":[{"kind":2},{"kind":1}]},
        {"type":1,"name":"B"}]})).unwrap();
    doc.edit_midi_map().unwrap().extend([
        json!({"Kind":4,"TrackIndex":0,"Number":9,"Future":{"name":"opaque"}}),
        json!({"Kind":4,"TrackIndex":0,"Number":72,"ScopeTrackIndex":0,"SourceKind":3}),
        json!({"Kind":30,"Key":"tool","Number":11}),
        // Kind 17 is Loop (MidiLearn.cs:87), which MIDI Learn cannot target here, so this row
        // stays as it is. Record (kind 10) is a target now.
        json!({"Kind":17,"SourceKind":1,"Number":60}),
    ]);
    ProjectSession::new(doc)
}

fn mapping(target: SongMidiTarget, n: u8) -> Command {
    Command::SetSongMidiMapping {
        target,
        mapping: Some(LaunchMapping {
            source: LaunchSource::Cc {
                channel: 1,
                number: n,
            },
            min: 0.2,
            max: 0.9,
            invert: true,
        }),
        name: "Parameter".into(),
    }
}

#[test]
fn range_edits_preserve_extensions_and_leave_scoped_controls_tools_and_transport_alone() {
    let mut session = project();
    assert_eq!(session.song_midi_mappings().count(), 1);
    let target = SongMidiTarget::Mixer(ControllerTarget::Pan(session.track_id(0).unwrap()));
    let prior = session.document().midi_map_rows().to_owned();
    session
        .apply_manual(session.stamp(), &[mapping(target, 17)])
        .unwrap();
    assert_eq!(
        session.document().midi_map_rows()[0]["Future"],
        prior[0]["Future"]
    );
    assert_eq!(&session.document().midi_map_rows()[1..], &prior[1..]);
    let temp = tempfile::tempdir().unwrap();
    let doc = save_as(session.document(), &temp.path().join("mapped.nota")).unwrap();
    session.mark_saved_as(doc.clone()).unwrap();
    let mut reopened = ProjectSession::new(doc);
    let learned = reopened.song_midi_mappings().next().unwrap();
    let control = learned.mapping;
    let address = learned.target;
    let name = learned.name.as_str();
    assert_eq!(
        (control.min, control.max, control.invert, name),
        (0.2, 0.9, true, "Parameter")
    );
    reopened
        .apply_manual(
            reopened.stamp(),
            &[Command::SetSongMidiMapping {
                target: address,
                mapping: None,
                name: String::new(),
            }],
        )
        .unwrap();
    assert_eq!(reopened.document().midi_map_rows(), &prior[1..]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().midi_map_rows(), prior);
    session.redo(session.stamp()).unwrap();
    assert_eq!(
        session.song_midi_mappings().next().unwrap().mapping,
        control
    );
}

#[test]
fn audio_and_midi_mappings_follow_device_moves_and_are_removed_with_their_owner() {
    for stage in [DeviceKind::Audio, DeviceKind::Midi] {
        let mut song = project();
        let a = song.track_id(0).unwrap();
        let b = song.track_id(1).unwrap();
        let device = song.device_id(a, stage, 0).unwrap();
        let target = SongMidiTarget::Device {
            device,
            parameter: 0,
            custom: None,
        };
        song.apply_manual(
            song.stamp(),
            &[
                mapping(target, 18),
                Command::MoveDevice { device, index: 1 },
            ],
        )
        .unwrap();
        assert_eq!(song.document().midi_map_rows()[4]["DeviceIndex"], 1);
        song.apply_manual(
            song.stamp(),
            &[Command::MoveDeviceToTrack {
                device,
                track: b,
                index: 0,
                copy: false,
            }],
        )
        .unwrap();
        assert_eq!(song.document().midi_map_rows()[4]["TrackIndex"], 1);
        assert_eq!(song.document().midi_map_rows()[4]["DeviceIndex"], 0);
        assert_eq!(song.song_midi_mappings().last().unwrap().target, target);
        song.apply_manual(song.stamp(), &[Command::RemoveDevice { device }])
            .unwrap();
        assert_eq!(song.song_midi_mappings().count(), 1);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.song_midi_mappings().last().unwrap().target, target);
    }
}

#[test]
fn relearning_replaces_only_duplicate_rows_for_that_target_and_undo_restores_them() {
    let mut doc = project().document().clone();
    let other = json!({"Kind":3, "TrackIndex":0, "Channel":1, "Number":17});
    doc.edit_midi_map().unwrap().extend([
        json!({"Kind":4, "TrackIndex":0, "Number":50, "SourceKind":1}),
        other.clone(),
    ]);
    let original = doc.midi_map_rows().to_vec();
    let mut session = ProjectSession::new(doc);
    let pan = SongMidiTarget::Mixer(ControllerTarget::Pan(session.track_id(0).unwrap()));
    session
        .apply_manual(session.stamp(), &[mapping(pan, 17)])
        .unwrap();
    let rows = session.document().midi_map_rows();
    assert_eq!(rows.len(), original.len() - 1);
    assert_eq!(rows.last().unwrap()["Future"], original[0]["Future"]);
    assert_eq!(rows[rows.len() - 2], other);
    let learned = session.song_midi_mappings().collect::<Vec<_>>();
    assert_eq!(learned.len(), 2);
    assert_eq!(learned[0].mapping.source, learned[1].mapping.source);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().midi_map_rows(), original);
}

#[test]
fn relearning_onto_an_occupied_source_preserves_its_first_feedback_target() {
    let mut song = project();
    let id = song.track_id(0).unwrap();
    let gain = SongMidiTarget::Mixer(ControllerTarget::Gain(id));
    let pan = SongMidiTarget::Mixer(ControllerTarget::Pan(id));
    song.apply_manual(song.stamp(), &[mapping(gain, 17), mapping(pan, 17)])
        .unwrap();
    let order = |p: &ProjectSession| p.song_midi_mappings().map(|m| m.target).collect::<Vec<_>>();
    assert_eq!(order(&song), [gain, pan]);
    let mut range = mapping(gain, 17);
    if let Command::SetSongMidiMapping {
        mapping: Some(binding),
        ..
    } = &mut range
    {
        binding.min = 0.4;
    }
    song.apply_manual(song.stamp(), &[range]).unwrap();
    assert_eq!(order(&song), [gain, pan]);
    song.undo(song.stamp()).unwrap();
    song.undo(song.stamp()).unwrap();
    assert_eq!(order(&song), [pan]);
    song.redo(song.stamp()).unwrap();
    assert_eq!(order(&song), [gain, pan]);
}

#[test]
fn f0772_restore_skips_invalid_phone_controls_without_promoting_missing_scopes() {
    let mut doc = project().document().clone();
    let row = |number, scope| {
        json!({
            "Kind":3, "TrackIndex":1, "Channel":0, "SourceKind":3,
            "Number":number, "ScopeTrackIndex":scope, "DisplayName":"Gain"
        })
    };
    doc.edit_midi_map().unwrap().extend([
        row(1, -1),
        row(20, 0),
        row(21, -1),
        row(30, 1),
        row(9, -1),
        row(21, 4),
        row(31, -2),
        row(8, 0),
    ]);
    let song = ProjectSession::new(doc);
    assert_eq!(
        song.song_midi_mappings()
            .filter(|m| m.name == "Gain")
            .count(),
        4
    );
    assert_eq!(song.launch_mappings().count(), 0);
}

// Nota phone sources share the song MIDI map. Only XY and tilt use a source track.
#[test]
fn f0772_scoped_axes_follow_the_phone_track_after_reorder_save_and_undo() {
    let mut song = project();
    let first = song.track_id(0).unwrap();
    let second = song.track_id(1).unwrap();
    let original = song.document().midi_map_rows().to_vec();
    let phone = |number, scope, target| Command::SetSongMidiMapping {
        target: SongMidiTarget::Mixer(target),
        mapping: Some(LaunchMapping {
            source: LaunchSource::Phone { number, scope },
            min: 0.25,
            max: 0.75,
            invert: true,
        }),
        name: "Level".into(),
    };
    song.apply_manual(
        song.stamp(),
        &[
            phone(20, Some(first), ControllerTarget::Gain(second)),
            phone(31, Some(first), ControllerTarget::Pan(second)),
            phone(8, None, ControllerTarget::Master),
            Command::MoveTrack {
                track: first,
                index: 1,
            },
        ],
    )
    .unwrap();
    let saved = song.document().midi_map_rows().to_vec();
    for (row, n) in saved[4..].iter().zip([20, 31, 8]) {
        assert_eq!(row["SourceKind"], 3);
        assert_eq!(row["Number"], n);
        assert_eq!(row["ScopeTrackIndex"], if n == 8 { -1 } else { 1 });
        assert_eq!(row["Channel"], 0);
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("axes.nota");
    save_as(song.document(), &path).unwrap();
    let mut opened = ProjectSession::new(ProjectDocument::open(&path).unwrap());
    let scope = opened.track_id(1).unwrap();
    let rows = opened.song_midi_mappings().collect::<Vec<_>>();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows[1].mapping.source,
        LaunchSource::Phone {
            number: 20,
            scope: Some(scope)
        }
    );
    assert_eq!(
        rows[1].target,
        SongMidiTarget::Mixer(ControllerTarget::Gain(opened.track_id(0).unwrap()))
    );
    assert_eq!(rows[2].mapping.min, 0.25);
    assert_eq!(rows[2].mapping.max, 0.75);
    assert!(rows[2].mapping.invert);
    assert_eq!(
        rows[3].mapping.source,
        LaunchSource::Phone {
            number: 8,
            scope: None
        }
    );
    opened
        .apply_manual(opened.stamp(), &[Command::DeleteTrack { track: scope }])
        .unwrap();
    let remaining = opened.song_midi_mappings().collect::<Vec<_>>();
    assert_eq!(remaining.len(), 1);
    assert_eq!(
        remaining[0].target,
        SongMidiTarget::Mixer(ControllerTarget::Master)
    );
    opened.undo(opened.stamp()).unwrap();
    assert_eq!(opened.document().midi_map_rows(), saved);
    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().midi_map_rows(), original);
    song.redo(song.stamp()).unwrap();
    assert_eq!(song.document().midi_map_rows(), saved);
}

#[test]
fn f0772_only_valid_phone_rows_can_replace_a_binding_and_midi_can_reclaim_it() {
    let mut song = project();
    let first = song.track_id(0).unwrap();
    let pan = SongMidiTarget::Mixer(ControllerTarget::Pan(first));
    let original = song.document().midi_map_rows().to_vec();
    let phone = |number, scope| Command::SetSongMidiMapping {
        target: pan,
        name: "Balance".into(),
        mapping: Some(LaunchMapping::new(LaunchSource::Phone { number, scope })),
    };
    for edit in [
        phone(1, Some(first)),
        phone(22, None),
        phone(31, Some(ndms_session::TrackId::MASTER)),
    ] {
        assert!(song.apply_manual(song.stamp(), &[edit]).is_err());
        assert_eq!(song.document().midi_map_rows(), original);
    }
    song.apply_manual(song.stamp(), &[phone(20, Some(first))])
        .unwrap();
    assert_eq!(song.document().midi_map_rows()[0]["ScopeTrackIndex"], 0);
    song.apply_manual(song.stamp(), &[mapping(pan, 17)])
        .unwrap();
    let rows = song.document().midi_map_rows();
    assert_eq!(rows[0]["SourceKind"], 0);
    assert!(rows[0].get("ScopeTrackIndex").is_none());
    assert_eq!(rows[0]["Future"], original[0]["Future"]);
    assert_eq!(&rows[1..], &original[1..]);
}

#[test]
fn a_built_in_instrument_control_keeps_its_nota_id_and_refuses_an_unknown_one() {
    let mut session = ProjectSession::new(
        ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[
                {"type":1,"name":"Keys","instrument":{"kind":16}}]}))
            .unwrap(),
    );
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let target = |parameter| SongMidiTarget::Device {
        device,
        parameter,
        custom: None,
    };
    let stamp = session.stamp();
    assert!(session.apply(stamp, &[mapping(target(9999), 17)]).is_err());
    assert_eq!(session.stamp(), stamp);
    session.apply(stamp, &[mapping(target(1), 17)]).unwrap();

    let temp = tempfile::tempdir().unwrap();
    let mut doc = save_as(session.document(), &temp.path().join("keys.nota")).unwrap();
    let row = doc.midi_map_rows()[0].clone();
    assert_eq!(
        [&row["Kind"], &row["DeviceIndex"], &row["ParamIndex"]],
        [&json!(1), &json!(-1), &json!(1)]
    );
    assert_eq!(row["ParamId"], "hard");
    for (id, index, expected) in [
        ("hard", 5, Some(1)),
        ("gone", 1, None),
        ("", 2, Some(2)),
        ("", 9999, None),
    ] {
        let row = &mut doc.edit_midi_map().unwrap()[0];
        row["ParamId"] = json!(id);
        row["ParamIndex"] = json!(index);
        let reopened = ProjectSession::new(doc.clone());
        let read = reopened
            .song_midi_mappings()
            .next()
            .map(|learned| match learned.target {
                SongMidiTarget::Device { parameter, .. } => parameter,
                _ => panic!("an instrument control"),
            });
        assert_eq!(read, expected, "{id:?} at {index}");
    }
}

#[test]
fn f1037_gamepad_controls_and_transport_buttons_travel_with_the_song() {
    let mut document = project().document().clone();
    let record = json!({"Kind":10,"SourceKind":1,"Number":60});
    document.edit_midi_map().unwrap().push(record);
    let mut song = ProjectSession::new(document);
    let untouched = song.document().midi_map_rows().to_vec();
    let pan = SongMidiTarget::Mixer(ControllerTarget::Pan(song.track_id(1).unwrap()));
    let learn = |target, source| Command::SetSongMidiMapping {
        target,
        mapping: Some(LaunchMapping::new(source)),
        name: "Learned".into(),
    };
    let learned = [
        (pan, LaunchSource::Gamepad(-2003)),
        (
            SongMidiTarget::Mixer(ControllerTarget::Play),
            LaunchSource::Gamepad(9),
        ),
        (
            SongMidiTarget::Mixer(ControllerTarget::Stop),
            LaunchSource::Note {
                channel: 9,
                number: 37,
            },
        ),
    ];
    song.apply_manual(
        song.stamp(),
        &learned.map(|(target, source)| learn(target, source)),
    )
    .unwrap();
    let rows = song.document().midi_map_rows();
    assert_eq!(rows[..untouched.len()], untouched);
    // The field values MidiLearnService.cs reads: gamepad source 2, Play 8 and Stop 9.
    let fields = ["Kind", "TrackIndex", "SourceKind", "Channel", "Number"];
    let written: Vec<_> = rows[untouched.len()..]
        .iter()
        .map(|row| fields.map(|field| row[field].as_i64().unwrap()))
        .collect();
    assert_eq!(
        written,
        [[4, 1, 2, 0, -2003], [8, -1, 2, 0, 9], [9, -1, 1, 9, 37]]
    );

    let temp = tempfile::tempdir().unwrap();
    let saved = save_as(song.document(), &temp.path().join("pads.nota")).unwrap();
    let reopened = ProjectSession::new(ProjectDocument::open(saved.root()).unwrap());
    let read = |session: &ProjectSession| {
        session
            .song_midi_mappings()
            .map(|row| (row.target, row.mapping.source))
            .collect::<Vec<_>>()
    };
    let copy = SongMidiTarget::Mixer(ControllerTarget::Pan(reopened.track_id(1).unwrap()));
    assert_eq!(
        read(&reopened)[2..],
        [(copy, learned[0].1), learned[1], learned[2]]
    );
    assert_eq!(
        read(&reopened)[1].0,
        SongMidiTarget::Mixer(ControllerTarget::Record)
    );

    song.undo(song.stamp()).unwrap();
    assert_eq!(song.document().midi_map_rows(), untouched);
    song.redo(song.stamp()).unwrap();
    assert_eq!(read(&song)[2..], learned);
    let mut bad = song.stamp();
    for number in [0, -2006, 65536] {
        let command = learn(pan, LaunchSource::Gamepad(number));
        assert!(song.apply_manual(bad, &[command]).is_err());
        bad = song.stamp();
    }
}

/// IRackAccess.cs:143,392 name a macro by the rack's own index: PluginParam with the macro's ID for
/// an instrument (-1) or an audio rack, and MidiDeviceParam without one for a MIDI rack.
#[test]
fn f1037_rack_macros_keep_the_pinned_rows_through_moves_reopening_and_removal() {
    for (stage, code, kind, slot, id) in [
        (DeviceKind::Instrument, 3, 1, -1, json!("macro3")),
        (DeviceKind::Instrument, 4, 1, -1, json!("macro3")),
        (DeviceKind::Audio, 5, 1, 0, json!("macro3")),
        (DeviceKind::Midi, 6, 2, 0, json!(null)),
    ] {
        let mut song = project();
        let track = song.track_id(0).unwrap();
        song.apply_manual(
            song.stamp(),
            &[Command::InsertDevice {
                track,
                kind: stage,
                builtin_kind: code,
                index: 0,
            }],
        )
        .unwrap();
        let device = song.device_id(track, stage, 0).unwrap();
        let target = |parameter| SongMidiTarget::Device {
            device,
            parameter,
            custom: None,
        };
        let stamp = song.stamp();
        assert!(song.apply(stamp, &[mapping(target(8), 18)]).is_err());
        song.apply_manual(stamp, &[mapping(target(2), 18)]).unwrap();
        let row = |song: &ProjectSession| song.document().midi_map_rows()[4].clone();
        let saved = row(&song);
        assert_eq!(saved["Kind"], kind, "{stage:?} {code}");
        assert_eq!(saved["DeviceIndex"], slot);
        assert_eq!(saved["ParamIndex"], 2);
        assert_eq!(saved["ParamId"], id);
        assert_eq!(song.song_midi_mappings().last().unwrap().target, target(2));

        if stage != DeviceKind::Instrument {
            song.apply_manual(song.stamp(), &[Command::MoveDevice { device, index: 1 }])
                .unwrap();
            assert_eq!(row(&song)["DeviceIndex"], 1);
            assert_eq!(song.song_midi_mappings().last().unwrap().target, target(2));
        }
        let temp = tempfile::tempdir().unwrap();
        let reopened = save_as(song.document(), &temp.path().join("rack.nota")).unwrap();
        let reopened = ProjectSession::new(reopened);
        let read = reopened.song_midi_mappings().last().unwrap();
        assert!(matches!(
            read.target,
            SongMidiTarget::Device { parameter: 2, .. }
        ));

        song.apply_manual(song.stamp(), &[Command::RemoveDevice { device }])
            .unwrap();
        assert_eq!(song.song_midi_mappings().count(), 1);
        song.undo(song.stamp()).unwrap();
        assert_eq!(song.song_midi_mappings().last().unwrap().target, target(2));
    }
}

#[test]
fn f1037_legacy_kind0_audio_rack_mapping_reloads_updates_and_removes() {
    let mut song = project();
    let track = song.track_id(0).unwrap();
    song.apply_manual(
        song.stamp(),
        &[
            Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 5,
                index: 0,
            },
            Command::InsertDevice {
                track,
                kind: DeviceKind::Audio,
                builtin_kind: 0,
                index: 1,
            },
        ],
    )
    .unwrap();
    let mut doc = song.document().clone();
    doc.edit_midi_map().unwrap().extend([
        // Baseline NDMS saved Audio Effect Rack (builtinKind=5) rows with Kind=0 and NdmsBuiltin=5.
        json!({
            "Kind": 0,
            "TrackIndex": 0,
            "DeviceIndex": 0,
            "ParamIndex": 2,
            "NdmsBuiltin": 5,
            "SourceKind": 0,
            "Channel": 0,
            "Number": 21,
            "RangeMin": 0.0,
            "RangeMax": 1.0,
            "Invert": false,
            "DisplayName": "Macro 3"
        }),
        // Non-rack audio effects must still reject Kind=1 rows.
        json!({
            "Kind": 1,
            "TrackIndex": 0,
            "DeviceIndex": 1,
            "ParamIndex": 0,
            "NdmsBuiltin": 0,
            "SourceKind": 0,
            "Channel": 0,
            "Number": 22,
            "RangeMin": 0.0,
            "RangeMax": 1.0,
            "Invert": false,
            "DisplayName": "Invalid"
        }),
    ]);

    let temp = tempfile::tempdir().unwrap();
    let saved = save_as(&doc, &temp.path().join("legacy-rack.nota")).unwrap();
    let mut reopened = ProjectSession::new(ProjectDocument::open(saved.root()).unwrap());
    let track = reopened.track_id(0).unwrap();
    let rack = reopened.device_id(track, DeviceKind::Audio, 0).unwrap();
    let macro3 = SongMidiTarget::Device {
        device: rack,
        parameter: 2,
        custom: None,
    };

    let device_mappings: Vec<_> = reopened
        .song_midi_mappings()
        .filter(|m| matches!(m.target, SongMidiTarget::Device { .. }))
        .collect();
    assert_eq!(device_mappings.len(), 1);
    assert_eq!(device_mappings[0].target, macro3);
    assert_eq!(
        device_mappings[0].mapping.source,
        LaunchSource::Cc {
            channel: 0,
            number: 21
        }
    );

    // Updating the legacy Kind=0 row migrates it in place without leaving a duplicate row.
    let mut updated = LaunchMapping::new(LaunchSource::Cc {
        channel: 0,
        number: 21,
    });
    updated.min = 0.25;
    reopened
        .apply_manual(
            reopened.stamp(),
            &[Command::SetSongMidiMapping {
                target: macro3,
                mapping: Some(updated),
                name: "Macro 3".into(),
            }],
        )
        .unwrap();
    let rack_rows: Vec<_> = reopened
        .document()
        .midi_map_rows()
        .iter()
        .filter(|r| r["TrackIndex"] == 0 && r["DeviceIndex"] == 0 && r["NdmsBuiltin"] == 5)
        .collect();
    assert_eq!(rack_rows.len(), 1);
    assert_eq!(rack_rows[0]["Kind"], 1);
    assert_eq!(rack_rows[0]["ParamIndex"], 2);
    assert_eq!(rack_rows[0]["ParamId"], "macro3");
    assert_eq!(rack_rows[0]["RangeMin"], 0.25);

    // Removing the original legacy Kind=0 row directly also removes it cleanly.
    let mut reopened2 = ProjectSession::new(ProjectDocument::open(saved.root()).unwrap());
    let track2 = reopened2.track_id(0).unwrap();
    let rack2 = reopened2.device_id(track2, DeviceKind::Audio, 0).unwrap();
    reopened2
        .apply_manual(
            reopened2.stamp(),
            &[Command::SetSongMidiMapping {
                target: SongMidiTarget::Device {
                    device: rack2,
                    parameter: 2,
                    custom: None,
                },
                mapping: None,
                name: "Macro 3".into(),
            }],
        )
        .unwrap();
    assert!(
        reopened2
            .song_midi_mappings()
            .all(|m| !matches!(m.target, SongMidiTarget::Device { .. }))
    );
    assert!(
        reopened2
            .document()
            .midi_map_rows()
            .iter()
            .all(|r| !(r["TrackIndex"] == 0 && r["DeviceIndex"] == 0 && r["NdmsBuiltin"] == 5))
    );
}

#[test]
fn f1037_param_id_takes_precedence_for_removal_and_updates_without_clobbering_stale_index() {
    let mut song = project();
    let track = song.track_id(0).unwrap();
    song.apply_manual(
        song.stamp(),
        &[Command::InsertDevice {
            track,
            kind: DeviceKind::Audio,
            builtin_kind: 5,
            index: 0,
        }],
    )
    .unwrap();
    let mut doc = song.document().clone();
    // Row resolves to Macro 3 via ParamId="macro3" even though ParamIndex is stale (0).
    doc.edit_midi_map().unwrap().push(json!({
        "Kind": 1,
        "TrackIndex": 0,
        "DeviceIndex": 0,
        "ParamIndex": 0,
        "ParamId": "macro3",
        "NdmsBuiltin": 5,
        "SourceKind": 0,
        "Channel": 0,
        "Number": 24,
        "RangeMin": 0.0,
        "RangeMax": 1.0,
        "Invert": false,
        "DisplayName": "Macro 3"
    }));
    let mut session = ProjectSession::new(doc);
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let target = |parameter| SongMidiTarget::Device {
        device: rack,
        parameter,
        custom: None,
    };

    assert_eq!(
        session.song_midi_mappings().last().unwrap().target,
        target(2)
    );

    // Removing Macro 1 (index 0) must NOT delete the ParamId="macro3" row.
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetSongMidiMapping {
                target: target(0),
                mapping: None,
                name: "Macro 1".into(),
            }],
        )
        .unwrap();
    assert_eq!(
        session.song_midi_mappings().last().unwrap().target,
        target(2)
    );

    // Adding Macro 1 (index 0) must keep Macro 3 intact alongside Macro 1.
    session
        .apply_manual(session.stamp(), &[mapping(target(0), 25)])
        .unwrap();
    let targets: Vec<_> = session
        .song_midi_mappings()
        .filter_map(|m| match m.target {
            SongMidiTarget::Device { parameter, .. } => Some(parameter),
            _ => None,
        })
        .collect();
    assert_eq!(targets, [2, 0]);

    // Removing Macro 3 (index 2) must remove the ParamId="macro3" row and leave Macro 1 intact.
    session
        .apply_manual(
            session.stamp(),
            &[Command::SetSongMidiMapping {
                target: target(2),
                mapping: None,
                name: "Macro 3".into(),
            }],
        )
        .unwrap();
    let remaining: Vec<_> = session
        .song_midi_mappings()
        .filter_map(|m| match m.target {
            SongMidiTarget::Device { parameter, .. } => Some(parameter),
            _ => None,
        })
        .collect();
    assert_eq!(remaining, [0]);
}
