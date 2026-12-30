// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use eframe::egui::{
    DroppedFile, Event, FullOutput, Modifiers, PointerButton, RawInput, Shape, pos2,
};
use ndms_midi::{ArticulationAction, MidiEventKind, MidiTimeline};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;

const KEYSWITCH: &str = r#"<?xml version="1.0"?>
<Music.KeySwitchList name="Winds &amp; Brass">
  <Attributes id="0" name="---"/>
  <Attributes id="2" name="Short" pitch="26" activation="note26.80|note31|unknown"/>
  <Attributes id="2" name="Accent" activation="note40.1"/>
</Music.KeySwitchList>"#;

const EXPRESSION: &str = r#"
<!-- kept provenance -->
<InstrumentMap>
 <string name="name" value="Strings"/>
 <member name="slots"><list>
  <obj class="PSoundSlot" ID="10">
   <member name="name"><string name="s" value="Spiccato"/></member>
   <int name="color" value="7"/>
   <member name="sv"><list><obj class="USlotVisuals">
    <string name="text" value="Spicc"/>
    <int name="group" value="3"/>
   </obj></list></member>
   <obj class="PSlotMidiAction"><int name="channel" value="4"/>
    <member name="midiMessages"><list>
     <obj class="POutputEvent"><int name="status" value="144"/><int name="data1" value="23"/><int name="data2" value="73"/></obj>
     <obj class="POutputEvent"><int name="status" value="177"/><int name="data1" value="0"/><int name="data2" value="4"/></obj>
     <obj class="POutputEvent"><int name="status" value="177"/><int name="data1" value="32"/><int name="data2" value="5"/></obj>
     <obj class="POutputEvent"><int name="status" value="193"/><int name="data1" value="8"/></obj>
     <obj class="POutputEvent"><int name="status" value="225"/><int name="data1" value="7"/><int name="data2" value="9"/></obj>
    </list></member></obj>
  </obj>
 </list></member>
</InstrumentMap>"#;

fn write(dir: &Path, name: &str, bytes: impl AsRef<[u8]>) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn chooses_format_by_content_and_keeps_unsupported_mappings_for_review_and_export() {
    let dir = tempfile::tempdir().unwrap();
    let studio = write(dir.path(), "renamed.bin", KEYSWITCH);
    let preview = import::read(&studio).unwrap();
    let map = preview.map;
    assert_eq!(map["name"], "Winds & Brass");
    assert_eq!(map["articulations"][0]["id"], 2);
    assert_eq!(map["articulations"][1]["id"], 1);
    assert_eq!(
        map["articulations"][0]["actions"],
        json!([
            {"kind":"keyswitch","channel":null,"data1":26,"data2":80},
            {"kind":"keyswitch","channel":null,"data1":31,"data2":127}
        ])
    );
    assert_eq!(
        map["articulations"][0]["metadata"]["source.activation"],
        "note26.80|note31|unknown"
    );
    assert!(
        preview
            .messages
            .iter()
            .any(|message| message.contains("unknown"))
    );
    assert_eq!(std::fs::read_to_string(&studio).unwrap(), KEYSWITCH);

    let cubase = write(dir.path(), "mislabeled.keyswitch", EXPRESSION);
    let preview = import::read(&cubase).unwrap();
    let mut map = preview.map;
    let row = &map["articulations"][0];
    assert_eq!(map["name"], "Strings");
    assert_eq!(row["name"], "Spiccato");
    assert_eq!(row["groupId"], 3);
    assert_eq!(row["sourceColorIndex"], 7);
    assert!(row["colorArgb"].is_null());
    assert_eq!(
        row["actions"],
        json!([
            {"kind":"keyswitch","channel":null,"data1":23,"data2":73},
            {"kind":"bankSelectMsb","channel":2,"data1":0,"data2":4},
            {"kind":"bankSelectLsb","channel":2,"data1":32,"data2":5},
            {"kind":"programChange","channel":2,"data1":8,"data2":0}
        ])
    );
    assert!(
        preview
            .messages
            .iter()
            .any(|message| message.contains("225"))
    );
    assert!(
        preview
            .messages
            .iter()
            .any(|message| message.contains("slot channel 4"))
    );
    assert!(
        map["metadata"]["source.xml"]
            .as_str()
            .unwrap()
            .contains("kept provenance")
    );
    map["unknownVendorData"] = json!({"kept":[1,2,3]});
    map["articulations"][0]["actions"][0]["extra"] = json!("preserved");
    let path = dir.path().join("map.notamap");
    export(&path, &map).unwrap();
    assert_eq!(import::read(&path).unwrap().map, map);

    let mut utf16 = vec![0xff, 0xfe];
    utf16.extend(KEYSWITCH.encode_utf16().flat_map(u16::to_le_bytes));
    let path = write(dir.path(), "utf16.keyswitch", utf16);
    assert_eq!(import::read(&path).unwrap().map["name"], "Winds & Brass");
}

#[test]
fn refuses_unsupported_versions_doctypes_and_unbounded_files() {
    let dir = tempfile::tempdir().unwrap();
    for (name, text, problem) in [
        (
            "version.notamap",
            r#"{"format":"nota-articulation-map","version":2}"#,
            "expected version 1",
        ),
        (
            "invalid.expressionmap",
            "<InstrumentMap><unclosed></InstrumentMap>",
            "expected",
        ),
        (
            "unsupported.soundvariation",
            "<Music.SoundVariation/>",
            "Choose a Studio One Key Switch list",
        ),
        (
            "doctype.keyswitch",
            r#"<!DOCTYPE x [<!ENTITY custom "doctypes are disabled">]><Music.KeySwitchList name="&custom;"/>"#,
            "DTD",
        ),
    ] {
        let path = write(dir.path(), name, text);
        let error = import::read(&path).err().expect("invalid map was accepted");
        assert!(error.contains(problem), "{name}: {error}");
    }
    let large = dir.path().join("large.notamap");
    std::fs::File::create(&large)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    assert!(import::read(&large).err().unwrap().contains("16 MiB"));
    assert!(import::read(dir.path()).is_err());
}

fn document(map: Option<&Value>) -> ProjectDocument {
    let doc = ProjectDocument::new();
    let mut manifest = doc.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"name":"Lead","midiOffsetMs":-10,"articulationMap":map,"futureTrackField":"retained","midiClips":[
            {"name":"Phrase","startBeat":0,"lengthBeats":4,"notes":[
                {"pitch":60,"start":0.5,"length":0.25,"velocity":0.8,"articulation":map.and_then(|map| map["defaultArticulationId"].as_u64())},
                {"pitch":62,"start":1.5,"length":0.25,"velocity":0.8}
            ]}
        ]},
        {"type":1,"name":"Double","articulationMap":map},
        {"type":0,"name":"Audio","futureTrackField":true},
    ]);
    doc.with_manifest(manifest).unwrap()
}

struct UiHarness {
    ctx: Context,
    app: Desktop,
}

impl UiHarness {
    fn new(map: Option<&Value>) -> Self {
        let ctx = Context::default();
        crate::theme::install_offscreen(&ctx, false);
        let mut app = Desktop::empty(None, vec![]);
        app.workspace = Some(crate::Workspace::new(document(map), &ctx, false));
        Self { ctx, app }
    }

    fn session(&self) -> &ProjectSession {
        &self.app.workspace.as_ref().unwrap().session
    }

    fn frame(&mut self, events: Vec<Event>, dropped_files: Vec<DroppedFile>) -> FullOutput {
        self.ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_max(
                    egui::Pos2::ZERO,
                    pos2(1500., 1000.),
                )),
                events,
                dropped_files,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                self.app.draw(ctx, &mut actions);
                for action in actions {
                    self.app.dispatch(action, ctx);
                }
            },
        )
    }

    fn click(&mut self, point: egui::Pos2) -> FullOutput {
        for pressed in [true, false] {
            self.frame(
                vec![
                    Event::PointerMoved(point),
                    Event::PointerButton {
                        pos: point,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ],
                vec![],
            );
        }
        self.frame(vec![], vec![])
    }
}

fn label(output: &FullOutput, text: &str) -> egui::Pos2 {
    output
        .shapes
        .iter()
        .find_map(|entry| {
            let Shape::Text(label) = &entry.shape else {
                return None;
            };
            let center = label.visual_bounding_rect().center();
            (label.galley.text() == text && entry.clip_rect.contains(center)).then_some(center)
        })
        .unwrap_or_else(|| {
            let painted: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(label) => Some(label.galley.text()),
                    _ => None,
                })
                .collect();
            panic!("missing control {text:?}; painted: {painted:?}")
        })
}

/// The first such text inside the manager. The panel behind it can show the same map name.
fn manager_label(ui: &UiHarness, output: &FullOutput, text: &str) -> egui::Pos2 {
    let window = egui::Id::new("Articulation maps");
    let area = ui.ctx.memory(|memory| memory.area_rect(window)).unwrap();
    output
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            Shape::Text(label) if label.galley.text() == text => {
                Some((entry.clip_rect, label.visual_bounding_rect().center()))
            }
            _ => None,
        })
        .find_map(|(clip, center)| {
            (area.contains(center) && clip.contains(center)).then_some(center)
        })
        .unwrap_or_else(|| panic!("missing {text:?} in the manager"))
}

#[test]
fn track_inspector_drop_previews_before_assigning_and_keeps_the_library_copy() {
    let mut ui = UiHarness::new(None);
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), "synthetic.example", KEYSWITCH);
    let initial = ui.frame(vec![], vec![]);
    let target = label(&initial, "Drop one map file here to preview it.");
    let stamp = ui.session().stamp();
    let drop = DroppedFile {
        path: Some(path),
        ..Default::default()
    };
    ui.frame(vec![Event::PointerMoved(target)], vec![drop.clone()]);
    let preview = ui.frame(vec![], vec![]);
    label(&preview, "Short · 2 MIDI actions");
    assert_eq!(ui.session().stamp(), stamp);
    ui.click(label(&preview, "Cancel"));
    assert!(tracks(ui.session())[0]["articulationMap"].is_null());
    assert!(ui.app.articulation.library.is_empty());

    ui.frame(vec![Event::PointerMoved(target)], vec![drop]);
    let preview = ui.frame(vec![], vec![]);
    ui.click(label(&preview, "Import and assign"));
    let assigned = &tracks(ui.session())[0]["articulationMap"];
    assert_eq!(assigned["name"], "Winds & Brass");
    assert_eq!(assigned["articulations"][0]["actions"][1]["data1"], 31);
    assert_eq!(ui.session().stamp().revision, stamp.revision + 1);
    assert!(tracks(ui.session())[1]["articulationMap"].is_null());
    struct MemoryStorage(BTreeMap<String, String>);
    impl eframe::Storage for MemoryStorage {
        fn get_string(&self, key: &str) -> Option<String> {
            self.0.get(key).cloned()
        }
        fn set_string(&mut self, key: &str, value: String) {
            self.0.insert(key.into(), value);
        }
        fn flush(&mut self) {}
    }
    let mut storage = MemoryStorage(BTreeMap::new());
    ui.app.articulation.save(&mut storage);
    let mut reopened = Panel::default();
    reopened.load(Some(&storage));
    assert_eq!(reopened.library.values().next(), Some(assigned));
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert!(tracks(ui.session())[0]["articulationMap"].is_null());
}

#[test]
fn manager_saves_all_users_in_one_undo_and_keeps_retired_note_references() {
    let map = json!({
        "format":FORMAT,"version":1,"name":"Winds","id":"shared","defaultArticulationId":7,
        "futureMapField":{"ext":5},
        "articulations":[{"id":7,"name":"Legato","actions":[]},{"id":4,"name":"Short","actions":[]}]
    });
    let mut ui = UiHarness::new(Some(&map));
    let stamp = ui.session().stamp();
    let view = ui.frame(vec![], vec![]);
    let manager = ui.click(label(&view, "Edit maps…"));
    let after_remove = ui.click(label(&manager, "Remove articulation"));
    let after_copy = ui.click(label(&after_remove, "Copy articulation"));
    label(&after_copy, "Short copy");
    assert_eq!(ui.session().stamp(), stamp);
    assert_eq!(tracks(ui.session())[0]["articulationMap"], map);
    let manager = ui.click(label(&after_copy, "Save map"));
    label(&manager, "Short copy");
    let tracks_after = tracks(ui.session());
    let edited = &tracks_after[0]["articulationMap"];
    assert_eq!(edited, &tracks_after[1]["articulationMap"]);
    assert_eq!(edited["articulations"][1]["id"], 8);
    assert_eq!(edited["futureMapField"], map["futureMapField"]);
    assert_eq!(edited["metadata"]["nota.retiredIds"], "7");
    assert_eq!(
        tracks_after[0]["midiClips"][0]["notes"][0]["articulation"],
        7
    );
    assert!(edited["defaultArticulationId"].is_null());
    assert_eq!(tracks_after[0]["futureTrackField"], "retained");
    assert_eq!(ui.session().stamp().revision, stamp.revision + 1);
    ui.app.dispatch(Action::Undo, &ui.ctx);
    assert_eq!(tracks(ui.session())[0]["articulationMap"], map);
    assert_eq!(tracks(ui.session())[1]["articulationMap"], map);
    assert!(!ui.session().can_undo());
}

#[test]
fn shared_map_save_preserves_different_embedded_extensions_on_conflict() {
    let map = json!({
        "format":FORMAT, "version":1, "name":"Winds", "id":"shared",
        "articulations":[{"id":1,"name":"Legato","actions":[]}],
    });
    let mut ui = UiHarness::new(Some(&map));
    let mut alternate = map.clone();
    alternate["articulations"][0]["futurePlayback"] = json!("keep this");
    let second = ui.session().track_id(1).unwrap();
    let stamp = ui.session().stamp();
    ui.app.dispatch(
        Action::PanelCommands(
            stamp,
            vec![Command::SetTrackArticulationMap {
                track: second,
                map: Some(alternate.clone()),
            }],
        ),
        &ui.ctx,
    );
    let before = ui.session().stamp();
    assert_eq!(tracks(ui.session())[1]["articulationMap"], alternate);
    ui.app.settings.current.show_menu_bar = true;
    let view = ui.frame(vec![], vec![]);
    let menu = ui.click(label(&view, "View"));
    let manager = ui.click(label(&menu, "Articulation maps…"));
    label(&manager, "Tracks hold different copies of this map.");
    ui.click(label(&manager, "Save map"));
    assert_eq!(tracks(ui.session())[0]["articulationMap"], map);
    assert_eq!(tracks(ui.session())[1]["articulationMap"], alternate);
    assert_eq!(ui.session().stamp(), before);
    assert!(ui.app.articulation.library.is_empty());
}

#[test]
fn stale_or_invalid_map_commands_are_atomic_and_playback_survives_bundle_reopen() {
    let mut session = ProjectSession::new(document(None));
    let track = session.track_id(0).unwrap();
    let audio = session.track_id(2).unwrap();
    let stamp = session.stamp();
    let map = json!({
        "format":FORMAT,"version":1,"id":"clip-check","name":"Winds","defaultArticulationId":1,
        "articulations":[{"id":1,"name":"Staccato","trigger":"momentary","noteOffsetMs":-5,"triggerLeadMs":30,"actions":[
            {"kind":"keyswitch","channel":2,"data1":24,"data2":99}
        ]}]
    });
    let set = |track, map| Command::SetTrackArticulationMap {
        track,
        map: Some(map),
    };
    let commands = [
        set(track, map.clone()),
        Command::SetTrackMidiOffset {
            track,
            milliseconds: -10.,
        },
    ];
    let invalid = [commands[0].clone(), set(audio, map.clone())];
    assert!(session.apply(stamp, &invalid).is_err());
    let mut malformed = map.clone();
    malformed["articulations"][0]["actions"][0]["channel"] = json!(17);
    assert!(session.apply(stamp, &[set(track, malformed)]).is_err());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    let after = session.apply(stamp, &commands).unwrap();
    assert_eq!(after.revision, stamp.revision + 1);
    assert!(
        session
            .apply(
                stamp,
                &[Command::SetTrackMidiOffset {
                    track,
                    milliseconds: 0.
                }]
            )
            .is_err()
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("articulations.nota");
    ndms_storage::save_as(session.document(), &path).unwrap();
    let reopened = ProjectDocument::open(&path).unwrap();
    assert_eq!(reopened.manifest()["tracks"][0]["articulationMap"], map);
    assert_eq!(reopened.manifest()["tracks"][0]["midiOffsetMs"], -10.);
    let timeline =
        MidiTimeline::prepare(&reopened, &TempoMap::constant(120.).unwrap(), 1000).unwrap();
    let mut output = Vec::new();
    timeline.arrangement_track_events(0, 0, 500, |event| match event.kind {
        MidiEventKind::ArticulationAction {
            action: ArticulationAction::KeyOn {
                pitch, velocity, ..
            },
            ..
        } => {
            output.push((event.frame_offset, pitch, velocity, event.channel));
        }
        MidiEventKind::NoteOn { pitch, .. } => {
            output.push((event.frame_offset, pitch, 0, event.channel))
        }
        _ => {}
    });
    assert_eq!(output, [(205, 24, 99, 1), (235, 60, 0, 0)]);
}

// ArticulationMapFile.cs:150-237: a partly broken map loads with repairs and warnings.
#[test]
fn a_partly_broken_nota_map_loads_with_its_repairs_listed() {
    let dir = tempfile::tempdir().unwrap();
    let broken = json!({
        "format":FORMAT, "version":0, "id":7, "name":"", "description":3, "metadata":[],
        "futureMapField":{"ext":5}, "defaultArticulationId":99,
        "groups":[{"id":1,"name":"Main"},{"id":1,"name":"Again"},{"id":0},{"name":"No id"},5],
        "articulations":[
            {"id":4,"name":"Legato","groupId":1,"noteOffsetMs":-9000,"triggerLeadMs":-3,"futureField":1,
             "actions":[
                {"kind":"keyswitch","data1":24,"data2":100,"extra":"kept"},
                {"kind":"keyswitch","data1":128,"data2":1},
                {"kind":"unheard","data1":1},
                {"kind":"keyswitch","channel":17,"data1":1},
                {"kind":"keyswitch","channel":0,"data1":1},
                {"kind":"keyswitch","channel":"2","data1":1},
                {"kind":"programChange","channel":2.0,"data1":8,"data2":900},
                {"kind":"bankSelectLsb","data1":-1,"data2":5},
                {"kind":"controlChange"}
             ]},
            {"id":4,"name":"Repeated","trigger":"toggled","groupId":9,"colorArgb":-1,"enabled":"yes"},
            {"id":0,"name":"Staccato marks","trigger":"momentary"},
            {"id":6.0,"name":7,"shortName":"","noteOffsetMs":"5"},
            "not an articulation"
        ]
    });
    let path = write(dir.path(), "Winds.notamap", broken.to_string());
    let preview = import::read(&path).unwrap();
    let map = &preview.map;
    validate_map(map).unwrap();
    assert_eq!(map["name"], "Winds");
    assert_eq!(map["version"], 1);
    assert!(map_id(map).is_some());
    assert_eq!(map["groups"], json!([{"id":1,"name":"Main"}]));
    assert!(map["defaultArticulationId"].is_null());
    assert_eq!(map["futureMapField"], broken["futureMapField"]);
    assert_eq!(
        map["articulations"],
        json!([
            {"id":4,"name":"Legato","shortName":"Legato","groupId":1,"noteOffsetMs":-2000.,
             "triggerLeadMs":0.,"futureField":1,"actions":[
                {"kind":"keyswitch","data1":24,"data2":100,"extra":"kept"},
                {"kind":"programChange","channel":2,"data1":8,"data2":0},
                {"kind":"bankSelectLsb","data1":0,"data2":5},
                {"kind":"controlChange","data1":0,"data2":0}
             ]},
            {"id":7,"name":"Repeated","shortName":"Repeat","trigger":"latching","groupId":0,"actions":[]},
            {"id":8,"name":"Staccato marks","shortName":"Stacca","trigger":"momentary","actions":[]},
            {"id":6,"name":"#6","shortName":"#6","actions":[]}
        ])
    );
    assert_eq!(
        preview.messages,
        [
            "A group with a missing or repeated id was dropped; its articulations are ungrouped.",
            "\"Legato\": an offset or lead time out of range was brought into range.",
            "\"Legato\": an invalid MIDI action was dropped.",
            "\"Repeated\": its id was missing or repeated and is now 7. Notes that used the old id play the default.",
            "\"Repeated\": unknown trigger mode \"toggled\"; it plays as Latching.",
            "\"Staccato marks\": its id was missing or repeated and is now 8. Notes that used the old id play the default.",
            "The default articulation isn't in the map any more; the map has no default now.",
        ]
    );
    // The repaired map reads back unchanged and without a warning.
    let repaired = dir.path().join("repaired.notamap");
    export(&repaired, map).unwrap();
    let again = import::read(&repaired).unwrap();
    assert_eq!(again.map, *map);
    assert!(again.messages.is_empty());
}

#[test]
fn a_repaired_id_stays_in_sixteen_bits() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "ids.notamap",
        json!({"format":FORMAT,"articulations":[
            {"id":65535,"name":"Last"},{"id":70000,"name":"Over"},{"id":1,"name":"First"},{"name":"None"}
        ]})
        .to_string(),
    );
    let map = import::read(&path).unwrap().map;
    let ids: Vec<_> = array(&map["articulations"])
        .iter()
        .map(|entry| entry["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [65535, 2, 1, 3]);
}

fn shared_map() -> Value {
    json!({
        "format":FORMAT, "version":1, "name":"Winds", "id":"shared",
        "articulations":[{"id":1,"name":"Legato","actions":[]},{"id":2,"name":"Short","actions":[]}],
    })
}

/// Opens the manager on the shared map and removes one articulation without saving.
fn edited_manager(ui: &mut UiHarness) -> FullOutput {
    let mut other = shared_map();
    other["id"] = json!("other");
    other["name"] = json!("Brass");
    ui.app.articulation.library.insert("other".into(), other);
    let view = ui.frame(vec![], vec![]);
    let manager = ui.click(label(&view, "Edit maps…"));
    ui.click(label(&manager, "Remove articulation"))
}

// ArticulationMapManager.cs:230-262, 304 and 352: leaving unsaved changes asks first.
#[test]
fn leaving_unsaved_map_changes_asks_before_it_discards_them() {
    const QUESTION: &str = "Discard your unsaved changes to \"Winds\"?";
    let mut ui = UiHarness::new(Some(&shared_map()));
    let manager = edited_manager(&mut ui);
    let edited = ui.app.articulation.draft.as_ref().unwrap().map.clone();
    let draft = |ui: &UiHarness| {
        let draft = ui.app.articulation.draft.as_ref();
        draft.map(|draft| draft.map.clone())
    };
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "synthetic.keyswitch", KEYSWITCH);
    let library = ui.app.articulation.library.clone();
    for control in ["Brass", "New map", "Duplicate map"] {
        let asked = ui.click(label(&manager, control));
        label(&asked, QUESTION);
        ui.click(label(&asked, "Cancel"));
        assert_eq!(draft(&ui).as_ref(), Some(&edited), "{control}");
    }
    let drop = DroppedFile {
        path: Some(file),
        ..Default::default()
    };
    let target = label(&manager, "Map library");
    ui.frame(vec![Event::PointerMoved(target)], vec![drop]);
    let asked = ui.frame(vec![], vec![]);
    label(&asked, QUESTION);
    let preview = ui.click(label(&asked, "Discard"));
    label(&preview, "Import articulation map");
    ui.click(label(&preview, "Cancel"));
    assert_eq!(draft(&ui).as_ref(), Some(&edited));
    assert_eq!(ui.app.articulation.library, library);

    let window = egui::Id::new("Articulation maps");
    let frame = ui.ctx.memory(|memory| memory.area_rect(window)).unwrap();
    let close = pos2(frame.right() - 16., frame.top() + 16.);
    let asked = ui.click(close);
    label(&asked, QUESTION);
    ui.click(label(&asked, "Cancel"));
    assert!(ui.app.articulation.visible);

    // The open map is no other map, so nothing is asked.
    let manager = ui.frame(vec![], vec![]);
    let winds = manager_label(&ui, &manager, "Winds");
    ui.click(winds);
    assert_eq!(draft(&ui).as_ref(), Some(&edited));
    let asked = ui.click(label(&manager, "Brass"));
    ui.click(label(&asked, "Discard"));
    assert_eq!(draft(&ui).unwrap()["name"], "Brass");
    // Without changes, no question.
    let manager = ui.frame(vec![], vec![]);
    ui.click(label(&manager, "New map"));
    assert_eq!(draft(&ui).unwrap()["name"], "New articulation map");
    assert_eq!(ui.app.articulation.library.len(), library.len() + 1);
    let manager = ui.frame(vec![], vec![]);
    let winds = manager_label(&ui, &manager, "Winds");
    ui.click(winds);
    let open = ui.app.articulation.draft.as_ref().unwrap();
    assert_eq!(open.opened, shared_map());
    assert!(!open.dirty());
    ui.click(close);
    assert!(!ui.app.articulation.visible);
    assert!(!ui.session().can_undo());
}

// ArticulationMapManager.cs:793: only the map itself decides whether it can be saved.
#[test]
fn a_map_can_be_saved_after_another_edit_of_the_song() {
    let mut ui = UiHarness::new(Some(&shared_map()));
    edited_manager(&mut ui);
    let (stamp, track) = (ui.session().stamp(), ui.session().track_id(1).unwrap());
    let rename = |name: &str| Command::RenameTrack {
        track,
        name: name.into(),
    };
    ui.app.dispatch(
        Action::PanelCommands(stamp, vec![rename("Doubled")]),
        &ui.ctx,
    );
    let manager = ui.frame(vec![], vec![]);
    ui.click(label(&manager, "Save map"));
    let after = tracks(ui.session());
    assert_eq!(after[1]["name"], "Doubled");
    for row in &after[..2] {
        assert_eq!(array(&row["articulationMap"]["articulations"]).len(), 1);
    }
    assert_eq!(ui.session().stamp().revision, stamp.revision + 2);

    // An Undo changes the map of the project. With nothing unsaved, the manager follows it.
    ui.app.dispatch(Action::Undo, &ui.ctx);
    ui.frame(vec![], vec![]);
    let draft = ui.app.articulation.draft.as_ref().unwrap();
    assert_eq!(draft.opened, shared_map());
    assert!(!draft.dirty());
}
