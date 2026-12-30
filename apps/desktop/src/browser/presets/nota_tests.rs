// SPDX-License-Identifier: AGPL-3.0-only
// The reading rules of Nota's preset files, one by one. Each expected value comes from
// PresetModel.cs, PresetService.cs or SamplerPresetSource.cs at ea4778c2, worked out by hand.

use ndms_effects::EqAnnotations;
use ndms_instruments::{
    aurora_authoring::{self, PresetTable},
    map_mosaic_files,
};
use ndms_media::Audio;
use ndms_midi_effects::MidiEffectKind;
use ndms_plugins::PluginDescriptor;
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, Payload, RackKind, RackState};
use serde_json::json;

use super::*;

mod synthetic_sf2 {
    include!("../../../../../crates/mcp/tests/support/synthetic_sf2.rs");
}

/// A folder for the preset file and its samples.
struct Folder {
    _temp: tempfile::TempDir,
    root: std::path::PathBuf,
}

type Read = Result<(Preset, String), String>;

impl Folder {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        Self { _temp: temp, root }
    }

    fn bytes(&self, file: &[u8]) -> Read {
        let path = self.root.join("File stem.notapreset");
        std::fs::write(&path, file).unwrap();
        let library = self.root.join("Samples");
        let imported = Preset::import(&path, &[library])?;
        let notice = imported.notice();
        Ok((imported.preset, notice))
    }

    fn read(&self, file: &Value) -> Read {
        self.bytes(file.to_string().as_bytes())
    }

    /// Read a file that NDMS takes as it is.
    fn whole(&self, file: &Value) -> Preset {
        let (preset, notice) = self.read(file).unwrap();
        assert_eq!(notice, format!("Imported preset “{}”.", preset.name));
        preset
    }

    /// Read a file that NDMS takes only in part. The notice names the cause.
    fn part(&self, file: &Value, cause: &str) -> Preset {
        let (preset, notice) = self.read(file).unwrap();
        assert!(notice.contains(cause), "{notice}");
        preset
    }

    fn wav(&self, name: &str, level: f32) -> String {
        let path = self.root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, tone(level)).unwrap();
        path.to_str().unwrap().into()
    }
}

fn tone(level: f32) -> Vec<u8> {
    let audio = Audio {
        sample_rate: 48_000,
        frames: (0..480).map(|i| [(i % 96) as f32 * level; 2]).collect(),
    };
    let mut wav = Vec::new();
    audio.write_wav_to(&mut wav, 1).unwrap();
    wav
}

fn base64(bytes: &[u8]) -> Value {
    STANDARD.encode(bytes).into()
}

fn instrument(kind: i32) -> Value {
    json!({"Type": "builtin-instrument", "BuiltinKind": kind})
}

fn effect(kind: i32) -> Value {
    json!({"Type": "builtin-effect", "BuiltinKind": kind})
}

fn with(mut file: Value, members: Value) -> Value {
    let members = members.as_object().unwrap().clone();
    file.as_object_mut().unwrap().extend(members);
    file
}

/// Place the preset like the browser does and return the project.
fn place(preset: &Preset) -> ProjectSession {
    let mut session = ProjectSession::new(ProjectDocument::new());
    let kind = preset.family.kind();
    let mut target = PresetTarget::NewTrack;
    if kind != DeviceKind::Instrument {
        let track = Command::CreateInstrumentTrack { kind: 0 };
        session.apply(session.stamp(), &[track]).unwrap();
        target = PresetTarget::Append(session.track_id(0).unwrap());
    }
    let command = preset.device_command(target).unwrap_or_else(|| {
        let patch = preset.load_patch().unwrap();
        let tag = None;
        Command::ApplyDevicePreset { target, patch, tag }
    });
    session.apply(session.stamp(), &[command]).unwrap();
    session
}

fn named(preset: &Preset) -> BTreeMap<String, f32> {
    preset.load_patch().unwrap().named_values().unwrap()
}

#[test]
fn a_missing_or_null_member_has_the_default_of_its_property() {
    // PresetModel.cs:13-122 and PresetService.cs:284-285.
    let folder = Folder::new();
    // BuiltinKind is -1, which is a Synth (PresetService.cs:479-480). The name comes from the file.
    let bare = folder.whole(&json!({"Type": "builtin-instrument"}));
    assert_eq!((bare.name(), bare.kind), ("File stem", 0));
    let defaults = PresetPatch::from_file(DeviceKind::Instrument, 0, &BTreeMap::new(), &[]);
    assert_eq!(bare.load_patch(), defaults);
    for name in [json!(null), json!(""), json!("  ")] {
        let file = json!({"Type": "builtin-instrument", "DisplayName": name});
        assert_eq!(folder.whole(&file).name(), "File stem");
    }
    // Every member but the numbers accepts `null` as if it were missing.
    let mut nulls = instrument(0);
    for member in [
        "DeviceName",
        "Params",
        "NamedParams",
        "GrainSource",
        "GrainSample",
        "GrainRootNote",
        "RackGrainSamples",
        "MosaicSource",
        "MosaicProgram",
        "AuroraTables",
        "BandText",
        "SamplerSource",
        "CustomScripts",
        "CustomSamples",
        "PluginId",
        "StateBase64",
    ] {
        nulls[member] = Value::Null;
    }
    assert_eq!(folder.whole(&nulls).load_patch(), defaults);
    // Nota never checks the version, and members that it does not know are kept or ignored.
    let other = with(
        nulls,
        json!({"FormatVersion": 7, "Future": {"a": [1]}, "builtinKind": "x", "NdmsBypassed": 5}),
    );
    assert_eq!(folder.whole(&other).load_patch(), defaults);
    // `Type` has no usable default (PresetService.cs:526-527).
    for device in [
        json!({}),
        json!({"Type": null}),
        json!({"Type": "Builtin-Effect"}),
    ] {
        assert!(folder.read(&device).is_err(), "{device}");
    }
}

#[test]
fn a_member_of_another_type_refuses_the_file() {
    // System.Text.Json throws, and the library skips the file (PresetService.cs:281).
    let folder = Folder::new();
    for (member, value) in [
        ("FormatVersion", json!("1")),
        ("FormatVersion", json!(null)),
        ("DisplayName", json!(5)),
        ("Type", json!(5)),
        ("BuiltinKind", json!("0")),
        ("BuiltinKind", json!(0.5)),
        ("BuiltinKind", json!(null)),
        ("BuiltinKind", json!(4_294_967_296_u64)),
        ("Params", json!({"0": 1})),
        ("Params", json!(["1"])),
        ("Params", json!([null])),
        ("NamedParams", json!([1])),
        ("NamedParams", json!({"Gain": "1"})),
        ("NamedParams", json!({"Gain": null})),
        ("GrainRootNote", json!(60.5)),
        ("RackGrainSamples", json!({})),
        ("RackGrainSamples", json!([{"Chain": "0"}])),
        ("AuroraTables", json!([{"UseCustom": 1}])),
        ("AuroraTables", json!([{"Frames": null}])),
        ("BandText", json!([{"Band": "1"}])),
        ("SamplerSource", json!({"Channels": 1.5})),
        ("CustomScripts", json!({"a": 1})),
        ("CustomSamples", json!([])),
        ("PluginId", json!(1)),
        ("StateBase64", json!([])),
    ] {
        let mut file = instrument(0);
        file[member] = value;
        assert!(folder.read(&file).is_err(), "{file}");
    }
    for file in [
        "",
        "null",
        "[]",
        "5",
        "{",
        "{\"Type\":\"builtin-instrument\",}",
    ] {
        assert!(folder.bytes(file.as_bytes()).is_err(), "{file}");
    }
}

#[test]
fn text_and_numbers_follow_the_reader_of_nota() {
    let folder = Folder::new();
    let text = r#"{"Type":"builtin-effect","BuiltinKind":3,"DisplayName":"Älter"}"#;
    // File.ReadAllText (PresetService.cs:292) detects a byte order mark.
    let wide = |unit: fn(u16) -> [u8; 2], mark: [u8; 2]| {
        let units = text.encode_utf16().flat_map(unit);
        mark.into_iter().chain(units).collect::<Vec<_>>()
    };
    for bytes in [
        text.as_bytes().to_vec(),
        [b"\xef\xbb\xbf", text.as_bytes()].concat(),
        wide(u16::to_le_bytes, [0xff, 0xfe]),
        wide(u16::to_be_bytes, [0xfe, 0xff]),
    ] {
        assert_eq!(folder.bytes(&bytes).unwrap().0.name(), "Älter");
    }
    // An invalid byte becomes a replacement character.
    let latin = text.replace('Ä', "#").replace('#', "\u{1}").into_bytes();
    let latin: Vec<_> = latin
        .into_iter()
        .map(|byte| if byte == 1 { 0xc4 } else { byte })
        .collect();
    assert_eq!(folder.bytes(&latin).unwrap().0.name(), "\u{fffd}lter");
    // The last of two members with one name counts.
    let twice = r#"{"Type":"builtin-effect","BuiltinKind":3,"BuiltinKind":2}"#;
    assert_eq!(folder.bytes(twice.as_bytes()).unwrap().0.kind, 2);
    // A number beyond a float is infinite, and the device setter clamps it.
    let controls = ndms_effects::builtin_parameters(8).unwrap();
    let (name, highest) = (controls[0].name, controls[0].maximum);
    let file = with(effect(8), json!({"NamedParams": {name: 1e300}}));
    assert_eq!(named(&folder.whole(&file))[name], highest);
    // Control characters in a name would break the list. Nota has no rule for them.
    let file = with(effect(3), json!({"DisplayName": " a\u{1}b\n"}));
    assert_eq!(folder.whole(&file).name(), "a b");
}

#[test]
fn base64_follows_convert_from_base64_string() {
    // White space is skipped and unused bits are ignored. Padding is required.
    let folder = Folder::new();
    let fusion = |text: &str| with(effect(29), json!({"StateBase64": text}));
    for (text, state) in [
        ("YWJj", "abc"),
        (" YW\r\n\tJj ", "abc"),
        ("YWI=", "ab"),
        ("YWJ=", "ab"),
        // DecodeEffectState (PresetService.cs:914-919) returns null, and the device keeps its state.
        ("YWI", ""),
        ("YW-j", ""),
        ("YWJjZ", ""),
    ] {
        let patch = folder.whole(&fusion(text)).load_patch().unwrap();
        assert_eq!(patch.effect_state(), state.as_bytes(), "{text:?}");
    }
}

#[test]
fn every_device_number_reaches_its_device() {
    let folder = Folder::new();
    for kind in 0..=30 {
        // A script is the only thing that a file cannot leave out without a notice.
        let (preset, _) = folder.read(&effect(kind)).unwrap();
        let session = place(&preset);
        let device = &session.document().manifest()["tracks"][0]["devices"][0];
        assert_eq!(device["builtinKind"], kind);
    }
    for kind in 0..=7 {
        let file = json!({"Type": "builtin-midi-effect", "BuiltinKind": kind});
        let (preset, _) = folder.read(&file).unwrap();
        let session = place(&preset);
        let device = &session.document().manifest()["tracks"][0]["midiEffects"][0];
        assert_eq!(device["kind"], kind);
    }
    // PresetService.cs:479-480: any other number is a Synth.
    for kind in -2..=22 {
        let (preset, _) = folder.read(&instrument(kind)).unwrap();
        let session = place(&preset);
        let device = &session.document().manifest()["tracks"][0]["instrument"];
        let expected = if (1..=20).contains(&kind) { kind } else { 0 };
        assert_eq!(device["kind"], expected, "{kind}");
    }
    for file in [
        effect(-1),
        effect(31),
        json!({"Type": "builtin-midi-effect", "BuiltinKind": -1}),
        json!({"Type": "builtin-midi-effect", "BuiltinKind": 8}),
    ] {
        assert!(folder.read(&file).is_err(), "{file}");
    }
}

#[test]
fn controls_are_read_by_name_and_leave_the_rest_as_nota_does() {
    let folder = Folder::new();
    // PresetService.cs:385-407: names win. Positions set only the first controls of an old file.
    let controls = ndms_effects::builtin_parameters(8).unwrap();
    let old = folder.whole(&with(effect(8), json!({"Params": [controls[0].maximum]})));
    assert_eq!(
        named(&old),
        [(controls[0].name.into(), controls[0].maximum)].into()
    );
    let mut session = place(&old);
    let track = session.track_id(0).unwrap();
    let device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let set = |index, value: f32| Command::SetDeviceParameter {
        device,
        index,
        value: f64::from(value),
    };
    let edits = [set(0, controls[0].minimum), set(1, controls[1].maximum)];
    session.apply(session.stamp(), &edits).unwrap();
    let target = devices(&session, track)
        .into_iter()
        .find(|device| device.family == Family::Audio)
        .unwrap();
    let commands = target.commands(&old).unwrap();
    session.apply(session.stamp(), &commands).unwrap();
    let params = &session.document().manifest()["tracks"][0]["devices"][0]["params"];
    assert_eq!(
        [&params[0], &params[1]].map(|value| value.as_f64().unwrap() as f32),
        [controls[0].maximum, controls[1].maximum]
    );
    // PresetService.cs:849-853: a MIDI effect without names keeps its values.
    for kind in 0..MidiEffectKind::ALL.len() {
        let file = json!({"Type": "builtin-midi-effect", "BuiltinKind": kind});
        assert!(named(&folder.whole(&file)).is_empty(), "{kind}");
    }
    // PresetService.cs:820-821: the regions belong to the loaded samples.
    let rhythm = named(&folder.whole(&instrument(12)));
    assert!(rhythm.contains_key("bank") && !rhythm.contains_key("v0_start"));
    let sampler = named(&folder.whole(&instrument(1)));
    assert!(sampler.contains_key("fattack") && !sampler.contains_key("loopstart"));
}

#[test]
fn eq_bands_take_the_first_label_of_their_number() {
    // PresetService.cs:746-753: bands count from 1, and a file without text clears it.
    let folder = Folder::new();
    for kind in [0, 13] {
        let file = with(
            effect(kind),
            json!({"BandText": [
                {"Band": 2, "Label": " Mud\t", "Note": null},
                {"Band": 2, "Label": "Second"},
                {"Band": 0, "Label": "None"},
                {"Band": 9, "Label": "None"},
                {"Label": "None"},
            ]}),
        );
        let patch = folder.whole(&file).load_patch().unwrap();
        let text = EqAnnotations::parse(Some(patch.effect_state())).unwrap();
        let rows: Vec<_> = text.iter().collect();
        assert_eq!(rows.iter().filter(|row| **row != ("", "")).count(), 1);
        assert_eq!(rows[1], ("Mud", ""));
        let patch = folder.whole(&effect(kind)).load_patch().unwrap();
        assert!(patch.effect_state().is_empty());
    }
    // Other effects have no band text.
    let file = with(effect(3), json!({"BandText": [{"Band": 1, "Label": "x"}]}));
    assert!(folder.whole(&file).effect_state.is_none());
}

#[test]
fn grain_reads_its_sample_file_before_its_factory_sample() {
    // LoadGrainSample (PresetService.cs:538-551).
    let folder = Folder::new();
    let path = folder.wav("grain.wav", 0.01);
    let grain = |members: Value| with(instrument(10), members);
    let read = |file: &Value| folder.whole(file).load_patch().unwrap();
    let both = read(&grain(json!({
        "GrainSample": path, "GrainSource": "choir", "GrainRootNote": 48,
    })));
    let sample = both.grain_sample.unwrap();
    assert_eq!((sample.root_note, &sample.wav[..]), (48, &tone(0.01)[..]));
    // The root note is 60 without a value, and a note is 0 to 127.
    for (root, note) in [(json!(null), 60), (json!(-1), 0), (json!(200), 127)] {
        let file = grain(json!({"GrainSample": path, "GrainRootNote": root}));
        assert_eq!(read(&file).grain_sample.unwrap().root_note, note);
    }
    let factory = GrainSource::SawEnsemble;
    let id = serde_json::to_value(factory).unwrap();
    let patch = read(&grain(json!({"GrainSource": id, "GrainSample": ""})));
    assert_eq!(
        (patch.grain_source, patch.grain_sample),
        (Some(factory), None)
    );
    // A missing file does not fall back to the factory sample.
    let missing = folder.root.join("gone.wav");
    let file = grain(json!({"GrainSample": missing, "GrainSource": id}));
    let patch = folder.part(&file, "gone.wav").load_patch().unwrap();
    assert_eq!((patch.grain_source, patch.grain_sample), (None, None));
    let file = grain(json!({"GrainSource": "no such sample"}));
    let patch = folder.part(&file, "no such sample").load_patch().unwrap();
    assert!(patch.grain_source.is_none() && patch.grain_sample.is_none());
}

#[test]
fn sampler_reads_its_state_with_its_own_audio() {
    // SamplerPresetSource.cs:25-65 and 96-119.
    let folder = Folder::new();
    let sampler = |members: Value| with(instrument(1), members);
    let empty = place(&folder.whole(&instrument(1)));
    let state = preset::SamplerPreset::capture(&empty, empty.track_id(0).unwrap());
    let state = state.unwrap().state;
    let pcm: Vec<u8> = [0.25_f32, -0.5, 0.75, 1.5]
        .iter()
        .flat_map(|sample| sample.to_le_bytes())
        .collect();
    let source = json!({
        "Name": "Synthetic", "RootNote": 200, "SampleRate": 32000, "Channels": 2,
        "PcmBase64": base64(&pcm),
    });
    let file = sampler(json!({"StateBase64": base64(&state), "SamplerSource": source}));
    let preset = folder.whole(&file);
    let PortableSource(audio) = preset.sampler.as_ref().unwrap().source.as_ref().unwrap();
    // A project shows a neutral label in place of a file name.
    assert_eq!((&*audio.name, audio.root_note), ("Sample 1", 127));
    let (audio, channels) = Audio::read_wav_bytes_with_decoded_limit(&audio.wav, 1024).unwrap();
    assert_eq!((audio.sample_rate, channels), (32_000, 2));
    assert_eq!(audio.frames, [[0.25, -0.5], [0.75, 1.5]]);
    place(&preset);
    // Without a source the state is the preset.
    let file = sampler(json!({"StateBase64": base64(&state)}));
    assert!(folder.whole(&file).sampler.unwrap().source.is_none());
    // Without a state, or with a damaged one, only the controls count.
    let controls = json!({"NamedParams": {"fattack": 0.25}});
    let loaded = |preset: &Preset| {
        assert!(preset.sampler.is_none());
        assert_eq!(named(preset)["fattack"], 0.25);
    };
    loaded(&folder.whole(&sampler(controls.clone())));
    for state in [json!("@"), base64(&[1; 23])] {
        let file = with(sampler(json!({"StateBase64": state})), controls.clone());
        loaded(&folder.part(&file, "Sampler"));
    }
    // An invalid source leaves out the state too.
    for (member, value) in [
        ("Channels", json!(0)),
        ("Channels", json!(65)),
        ("SampleRate", json!(0)),
        ("SampleRate", json!(768_001)),
        ("PcmBase64", json!("")),
        ("PcmBase64", json!(null)),
        ("PcmBase64", json!("@")),
        ("PcmBase64", base64(&pcm[..12])),
    ] {
        let mut source = source.clone();
        source[member] = value;
        let members = json!({"StateBase64": base64(&state), "SamplerSource": source});
        let file = with(sampler(members), controls.clone());
        loaded(&folder.part(&file, "Synthetic"));
    }
}

#[test]
fn aurora_reads_one_table_for_each_oscillator() {
    // LoadAuroraTables (PresetService.cs:628-667).
    let folder = Folder::new();
    let data = |level: f32| {
        let samples = (0..PresetTable::FRAME_BYTES / 4).map(|i| (i % 32) as f32 * level);
        base64(&samples.flat_map(f32::to_le_bytes).collect::<Vec<_>>())
    };
    let table = |osc: i32, name: &str, data: Value| json!({"Osc": osc, "Name": name, "Origin": 1, "Frames": 1, "Data": data});
    let aurora = |tables: Value| with(instrument(5), json!({"AuroraTables": tables}));
    let read = |preset: Preset| preset.aurora.unwrap().0.tables();
    // The first table of an oscillator counts. `UseCustom` is true without a value.
    let file = aurora(json!([
        table(1, "Second", data(0.02)),
        table(1, "Later", data(0.01)),
        table(7, "Nowhere", data(0.01)),
    ]));
    let [first, second] = read(folder.whole(&file));
    assert!(first.is_none());
    let second = second.unwrap();
    assert_eq!(
        (&*second.name, second.active, second.origin),
        ("Second", true, 1)
    );
    assert_eq!(base64(&second.bytes), data(0.02));
    for (origin, expected) in [(-5, 0), (9, 2)] {
        let mut row = with(table(0, "A", data(0.01)), json!({"UseCustom": false}));
        row["Origin"] = origin.into();
        let [first, _] = read(folder.whole(&aurora(json!([row]))));
        let first = first.unwrap();
        assert_eq!((first.origin, first.active), (expected, false));
    }
    // A damaged table is left out. The other one still loads.
    for (member, value) in [
        ("Frames", json!(0)),
        ("Frames", json!(2)),
        ("Frames", json!(257)),
        ("Data", json!("@")),
        ("Data", json!("AAAA")),
    ] {
        let mut damaged = table(0, "Broken", data(0.01));
        damaged[member] = value;
        let file = aurora(json!([damaged, table(1, "Whole", data(0.01))]));
        let preset = folder.part(&file, "Broken");
        // The oscillator keeps the table that it has (PresetService.cs:656-661). A new device has
        // none, and the stored preset still knows that a table was there.
        let own = aurora(json!([
            table(0, "Own", data(0.02)),
            table(1, "Own too", data(0.02))
        ]));
        let tables = |session: &ProjectSession| {
            let document = session.document();
            let instrument = &document.manifest()["tracks"][0]["instrument"];
            let tables = aurora_authoring::capture_tables(document, instrument).unwrap();
            tables.tables().map(|table| table.map(|table| table.name))
        };
        assert_eq!(tables(&place(&preset)), [None, Some("Whole".into())]);
        let stored = preset.document(&folder.root).unwrap().unwrap();
        let stored = folder.part(&serde_json::to_value(stored).unwrap(), "Broken");
        for preset in [&preset, &stored] {
            let mut session = place(&folder.whole(&own));
            super::state_tests::apply(&mut session, DeviceKind::Instrument, preset);
            assert_eq!(tables(&session), [Some("Own".into()), Some("Whole".into())]);
            session.undo(session.stamp()).unwrap();
            assert_eq!(
                tables(&session),
                [Some("Own".into()), Some("Own too".into())]
            );
        }
        let [first, second] = read(preset);
        assert!(first.is_none() && second.is_some());
    }
    assert!(
        read(folder.whole(&instrument(5)))
            .iter()
            .all(Option::is_none)
    );
}

#[test]
fn mosaic_reads_a_factory_source_a_program_or_neither() {
    // LoadMosaicProgram (PresetService.cs:678-692).
    let folder = Folder::new();
    let mosaic = |members: Value| with(instrument(17), members);
    let read = |preset: &Preset| preset.mosaic.as_ref().map(|mosaic| mosaic.0.clone());
    let loud = folder.wav("Loud one.wav", 0.01);
    folder.wav("Samples/Pack/kick.wav", 0.005);
    let program = format!(
        "mosaic 1\nname Test\nfile {}\nfile samples:Pack/kick.wav\nfile {}\nzone f=0\nzone f=1\nzone f=2\n",
        loud.replace(' ', "%20"),
        loud.replace(' ', "%20"),
    );
    let preset = folder.whole(&mosaic(json!({"MosaicProgram": program})));
    let loaded = read(&preset).unwrap();
    // MosaicProgram.cs:327-367. Two records of one file share its audio.
    assert_eq!(loaded.samples, [tone(0.01), tone(0.005)]);
    let slots = |program: &str| {
        let mut slots = Vec::new();
        map_mosaic_files(program, |file| {
            slots.push(file.slot);
            Ok::<_, ndms_instruments::InstrumentError>(None)
        })
        .unwrap();
        slots
    };
    assert_eq!(slots(&loaded.program), [Some(0), Some(1), Some(0)]);
    place(&preset);
    // A source wins over a program, and the preset names it.
    let factory = json!({"MosaicSource": "music-box", "MosaicProgram": program});
    let preset = folder.whole(&with(
        mosaic(factory.clone()),
        json!({"DisplayName": "Mine"}),
    ));
    let loaded = read(&preset).unwrap();
    assert!(
        loaded.program.contains("\nname Mine\n"),
        "{}",
        loaded.program
    );
    assert!(loaded.samples.len() > 1 && loaded.is_complete());
    let loaded = read(&folder.whole(&mosaic(factory))).unwrap();
    assert!(loaded.program.contains("\nname Music%20Box\n"));
    let unknown = mosaic(json!({"MosaicSource": "harp", "MosaicProgram": program}));
    assert!(read(&folder.part(&unknown, "harp")).is_none());
    // A program of Nota's own renders names them by `data:`.
    let render = "mosaic 1\nfile data:mosaic-sources/music-box/music-box_c4_mf_rr1.wav\nzone f=0\n";
    let loaded = read(&folder.whole(&mosaic(json!({"MosaicProgram": render})))).unwrap();
    assert_eq!((loaded.samples.len(), loaded.is_complete()), (1, true));
    // A `file` without a path is no record, so the next one is the first (MosaicProgram.cpp:59-63).
    let gap = format!(
        "mosaic 1\nfile\nfile {}\nzone f=0\n",
        loud.replace(' ', "%20")
    );
    let preset = folder.whole(&mosaic(json!({"MosaicProgram": gap})));
    let loaded = read(&preset).unwrap();
    assert_eq!(slots(&loaded.program), [Some(0)]);
    assert_eq!(loaded.samples, [tone(0.01)]);
    place(&preset);
    // Nota takes any text. It needs no header (MosaicProgram.cpp:27-116), and a text without
    // zones is a silent program.
    for (text, zones) in [
        (gap.replacen("mosaic 1\n", "", 1), 1),
        ("not a program".into(), 0),
    ] {
        let preset = folder.whole(&mosaic(json!({"MosaicProgram": text})));
        let session = place(&preset);
        let layout = session.mosaic_layout(session.track_id(0).unwrap()).unwrap();
        assert_eq!(layout.zones.len(), zones);
    }
    // Without either, or with a reference that is no text, the device keeps its own.
    assert!(read(&folder.whole(&instrument(17))).is_none());
    let damaged = mosaic(json!({"MosaicProgram": "file %FF\nzone f=0\n"}));
    assert!(read(&folder.part(&damaged, "Mosaic program")).is_none());
}

#[test]
fn mosaic_keeps_the_zones_of_samples_that_are_missing() {
    let folder = Folder::new();
    for (reference, kept, name) in [
        ("samples:Pack/gone.wav", "samples:Pack/gone.wav", "gone.wav"),
        (
            "/no/such/folder/a%20b.wav",
            "/no/such/folder/a%20b.wav",
            "a b.wav",
        ),
        (
            "data:mosaic-sources/harp/x.wav",
            "data:mosaic-sources/harp/x.wav",
            "x.wav",
        ),
        // NDMS can prepare a project only if each reference names one place.
        ("relative/b.wav", "samples:b.wav", "b.wav"),
        ("samples:../../c.wav", "samples:c.wav", "c.wav"),
        ("bundleSample:3", "samples:bundleSample-3", "bundleSample"),
    ] {
        let program = format!("mosaic 1\nfile {reference}\nzone f=0 klo=0 khi=127\n");
        let file = with(instrument(17), json!({"MosaicProgram": program}));
        let preset = folder.part(&file, name);
        let mosaic = preset.mosaic.as_ref().unwrap().0.clone();
        assert!(mosaic.samples.is_empty() && !mosaic.is_complete());
        assert_eq!(mosaic.program, program.replace(reference, kept));
        let session = place(&preset);
        ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        assert!(
            preset.mcp_complete().is_none(),
            "scripts get whole presets only"
        );
    }
}

#[test]
fn mosaic_finds_a_moved_sound_font_by_its_name() {
    // SoundFontRelink.cs:21-30 looks through the browser's sample folders.
    let folder = Folder::new();
    let font = folder.root.join("Samples/Fonts/Deep/Pulse.SF2");
    std::fs::create_dir_all(font.parent().unwrap()).unwrap();
    std::fs::write(&font, synthetic_sf2::synthetic_sf2()).unwrap();
    let program = |path: &str| {
        let program = format!("mosaic 1\nfile {path} sf2=0 pre=0 post=0\nzone f=0 klo=0 khi=127\n");
        with(instrument(17), json!({"MosaicProgram": program}))
    };
    let direct = folder.whole(&program(font.to_str().unwrap()));
    let moved = folder.whole(&program("/old/computer/pulse.sf2"));
    let [direct, moved] = [direct, moved].map(|preset| preset.mosaic.unwrap().0);
    assert_eq!(direct, moved);
    assert_eq!((direct.samples.len(), direct.is_complete()), (1, true));
    let preset = folder.part(&program("/old/computer/other.sf2"), "other.sf2");
    let kept = &preset.mosaic.as_ref().unwrap().0.program;
    assert!(kept.contains("file /old/computer/other.sf2 sf2=0 pre=0 post=0\n"));
    place(&preset);
}

fn grain_rack() -> RackState {
    let mut state = RackState::empty(RackKind::Instrument);
    let grain = || Chain {
        instrument: Child {
            kind: 10,
            ..Child::default()
        },
        ..Chain::default()
    };
    state.chains = vec![grain(), Chain::default(), grain()];
    state
}

#[test]
fn racks_read_their_state_and_each_grain_sample() {
    // PresetService.cs:497-501 and 574-589.
    let folder = Folder::new();
    let paths = [folder.wav("a.wav", 0.01), folder.wav("b.wav", 0.005)];
    let state = base64(&grain_rack().encode().unwrap());
    let rack = |rows: Value| {
        let members = json!({"StateBase64": state, "RackGrainSamples": rows});
        with(instrument(3), members)
    };
    let read = |preset: &Preset| preset.rack.as_ref().unwrap().0.clone();
    let row = |chain: i32, path: &str| json!({"Chain": chain, "Sample": path});
    let file = rack(json!([
        row(0, &paths[0]),
        with(
            row(2, &paths[1]),
            json!({"RootNote": 300, "DeviceIndex": -1})
        ),
    ]));
    let preset = folder.whole(&file);
    let loaded = read(&preset);
    assert_eq!(loaded.samples, [tone(0.01), tone(0.005)]);
    let rows: Vec<_> = loaded
        .grain_samples
        .iter()
        .map(|row| (row.device_index, row.chain, row.sample, row.root_note))
        .collect();
    assert_eq!(rows, [(-1, 0, 0, 60), (-1, 2, 1, 127)]);
    place(&preset);
    // The last row of a chain wins, and its old audio does not stay behind.
    let file = rack(json!([row(0, &paths[0]), row(0, &paths[1])]));
    let loaded = read(&folder.whole(&file));
    assert_eq!((loaded.samples.len(), loaded.grain_samples.len()), (1, 1));
    assert_eq!(loaded.samples[0], tone(0.005));
    // A missing file or a chain without a Grain is skipped. The others still load.
    for (chain, path, cause) in [
        (0, "/no/such/gone.wav", "gone.wav"),
        (1, paths[0].as_str(), "a.wav"),
        (9, paths[0].as_str(), "a.wav"),
        (-1, paths[0].as_str(), "a.wav"),
    ] {
        let file = rack(json!([row(chain, path), row(2, &paths[1])]));
        let preset = folder.part(&file, cause);
        let loaded = read(&preset);
        assert_eq!((loaded.samples.len(), loaded.grain_samples.len()), (1, 1));
        place(&preset);
    }
}

#[test]
fn racks_without_a_readable_state_take_their_macros() {
    let folder = Folder::new();
    for (file, kind, name) in [
        (instrument(3), RackKind::Instrument, "macro1"),
        (instrument(4), RackKind::Drum, "macro1"),
        (effect(5), RackKind::Audio, "Macro 1"),
        (
            json!({"Type": "builtin-midi-effect", "BuiltinKind": 6}),
            RackKind::Midi,
            "Macro 1",
        ),
    ] {
        let file = with(file, json!({"NamedParams": {name: 0.25}}));
        let damaged = [
            (json!("@"), "damaged"),
            (base64(b"other"), "rack's contents"),
        ];
        let presets = damaged.map(|(state, cause)| {
            let file = with(file.clone(), json!({"StateBase64": state}));
            folder.part(&file, cause)
        });
        for preset in [folder.whole(&file)].iter().chain(&presets) {
            let session = place(preset);
            let track = session.track_id(0).unwrap();
            let rack = preset::capture_rack(&session, track, preset.family.kind(), 0).unwrap();
            let state = RackState::decode(kind, &rack.state).unwrap();
            // Only a new MIDI rack starts with a chain (MidiRack.cpp:36-40, EngineRack.cpp:68-91).
            let chains = usize::from(kind == RackKind::Midi);
            assert_eq!((state.macro_values[0], state.chains.len()), (0.25, chains));
        }
    }
}

#[test]
fn rack_programs_and_scripts_travel_or_stay_missing() {
    let folder = Folder::new();
    folder.wav("Samples/Pack/kick.wav", 0.005);
    let program =
        "mosaic 1\nfile samples:Pack/kick.wav\nzone f=0\nfile samples:gone.wav\nzone f=1\n";
    let source = "export default device({params:{gain:percent(50)},process(l,r){return [l,r];}});";
    let author = custom(DeviceKind::Audio, source);
    let mut state = RackState::empty(RackKind::Instrument);
    let mosaic = ndms_instruments::with_mosaic_program(None, program).unwrap();
    state.chains = vec![Chain {
        instrument: Child {
            kind: 17,
            payload: Payload::Bytes(mosaic),
            ..Child::default()
        },
        effects: vec![Child {
            kind: 28,
            payload: Payload::Bytes(author.state.clone()),
            ..Child::default()
        }],
        ..Chain::default()
    }];
    let state = base64(&state.encode().unwrap());
    let file = with(
        instrument(3),
        json!({"StateBase64": state, "NdmsBypassed": true}),
    );
    let waiting = folder.part(&file, "gone.wav");
    let file = with(file, json!({"CustomScripts": author.scripts}));
    let whole = folder.part(&file, "gone.wav");
    for (preset, scripts) in [(&waiting, 0), (&whole, 1)] {
        let rack = &preset.rack.as_ref().unwrap().0;
        assert_eq!(rack.samples, [tone(0.005)]);
        assert!(rack.bypassed && preset.mcp_complete().is_none());
        let session = place(preset);
        let devices = &session.document().manifest()["scripting"]["devices"];
        assert_eq!(devices.as_array().map_or(0, Vec::len), scripts);
    }
}

fn custom(kind: DeviceKind, source: &str) -> CustomPreset {
    let mut session = ProjectSession::new(ProjectDocument::new());
    if kind != DeviceKind::Instrument {
        let track = Command::CreateInstrumentTrack { kind: 0 };
        session.apply(session.stamp(), &[track]).unwrap();
    }
    let insert = Command::InsertCustomDevice {
        track: session.track_id(0),
        kind,
        index: 0,
        source: source.into(),
        samples: vec![],
    };
    session.apply(session.stamp(), &[insert]).unwrap();
    CustomPreset::capture(&session, session.track_id(0).unwrap(), kind, 0).unwrap()
}

#[test]
fn custom_devices_wait_for_what_the_file_leaves_out() {
    // PresetService.cs:88-104 write no state for an audio effect. PresetService.cs:139-149,
    // 385-407 and 886-905 read the rest.
    let folder = Folder::new();
    let synth = "export default device({kind:'instrument',params:{level:percent(50)},voice:{process(){return [level,level];}}});";
    let midi = "export default device({kind:'midi',params:{up:percent(50)},onNote(n){send(n);}});";
    let audio = "export default device({params:{gain:percent(50)},process(l,r){return [l,r];}});";
    for (kind, source, file) in [
        (DeviceKind::Audio, audio, effect(28)),
        (
            DeviceKind::Midi,
            midi,
            json!({"Type": "builtin-midi-effect", "BuiltinKind": 7}),
        ),
        (DeviceKind::Instrument, synth, instrument(20)),
    ] {
        let author = custom(kind, source);
        let row = |session: &ProjectSession| {
            let track = &session.document().manifest()["tracks"][0];
            let row = match kind {
                DeviceKind::Audio => &track["devices"][0],
                DeviceKind::Midi => &track["midiEffects"][0],
                DeviceKind::Instrument => &track["instrument"],
            };
            row.clone()
        };
        let read = |preset: &Preset| preset.custom.as_ref().unwrap().0.clone();
        let controls = with(file.clone(), json!({"NamedParams": {"Gain": 2.0}}));
        let bare = folder.part(&controls, "no script");
        assert!(read(&bare).state.is_empty() && read(&bare).scripts.is_empty());
        assert!(row(&place(&bare))["state"].is_null());
        for state in [json!("@"), base64(b"damaged")] {
            let file = with(file.clone(), json!({"StateBase64": state}));
            let preset = folder.part(&file, "damaged");
            assert!(read(&preset).state.is_empty());
            place(&preset);
        }
        // A script that is missing, null, or not the one of the state leaves the device off.
        let digest = author.scripts.keys().next().unwrap();
        let state = with(file, json!({"StateBase64": base64(&author.state)}));
        for scripts in [json!(null), json!({digest: null}), json!({digest: "other"})] {
            let file = with(state.clone(), json!({"CustomScripts": scripts}));
            let preset = folder.part(&file, "no script");
            assert_eq!(read(&preset).state, author.state);
            let session = place(&preset);
            assert!(row(&session)["state"].is_string());
            let sources = &session.document().manifest()["scripting"]["devices"];
            assert_eq!(sources.as_array().map_or(0, Vec::len), 0);
            assert!(preset.mcp_complete().is_none());
        }
        // Damaged samples stay missing (PresetService.cs:893-897).
        let whole = with(
            state,
            json!({
                "CustomScripts": author.scripts,
                "CustomSamples": {"a": "@", "b": null, "c": "AAAA"},
            }),
        );
        let preset = folder.whole(&whole);
        assert_eq!(read(&preset).scripts, author.scripts);
        assert_eq!(read(&preset).samples.keys().collect::<Vec<_>>(), ["c"]);
        place(&preset);
    }
}

/// Nota writes a hash of the VST3 class, so these two name one plug-in (SimpleXml.cpp:390-403).
const GAIN: ndms_plugins::PluginId = ndms_plugins::PluginId::Vst3(*b"NDMSTESTGAINV3T1");
const NOTA_GAIN: &str = "VST3-Test-Gain-1a2b-4dbb50c4";

fn plugin(id: ndms_plugins::PluginId, name: &str, instrument: bool) -> PluginDescriptor {
    PluginDescriptor {
        sidechain: None,
        id,
        name: name.into(),
        instrument,
        vendor: None,
        category: None,
        version: 1,
    }
}

fn reopen(preset: &Preset) -> Preset {
    serde_json::from_str(&serde_json::to_string(preset).unwrap()).unwrap()
}

#[test]
fn plug_in_presets_name_their_plug_in() {
    // PresetService.cs:505-525 and 907-912. NDMS also reads its own names.
    use ndms_plugins::PluginId;
    let folder = Folder::new();
    let vst2 = PluginId::Vst2(0x4e44_4732);
    for (device, stage) in [
        ("plugin-effect", DeviceKind::Audio),
        ("plugin-instrument", DeviceKind::Instrument),
    ] {
        for (id, expected) in [
            ("VST2-Echo Box-5f03-4e444732", vst2),
            ("vst2:4e444732", vst2),
            (&GAIN.to_string(), GAIN),
        ] {
            let file = json!({"Type": device, "PluginId": id, "DeviceName": "Echo Box"});
            let state = with(file.clone(), json!({"StateBase64": "AAf/"}));
            let preset = folder.whole(&state);
            assert_eq!(preset.family.kind(), stage);
            let state = preset.plugin_state().unwrap();
            assert_eq!(
                (state.plugin_id(), state.as_bytes()),
                (expected, &[0, 7, 255][..])
            );
            assert_eq!(preset.device_label(), "Echo Box");
            assert!(preset.mcp_complete().is_some());
            // A state that is missing or damaged leaves the plug-in's own settings.
            let damaged = with(file.clone(), json!({"StateBase64": "@"}));
            for preset in [folder.whole(&file), folder.part(&damaged, "damaged")] {
                assert!(preset.plugin_state().is_none());
                let link = reopen(&preset).plugin.unwrap().link;
                assert!(matches!(link, plugin::Link::Plugin(id, None) if id == expected));
            }
        }
    }
    for id in [
        json!(""),
        json!("vst9:1"),
        json!("CLAP-Echo Box-5f03-4e444732"),
        json!("VST3-Echo Box-4e444732"),
        json!(null),
    ] {
        let file = json!({"Type": "plugin-effect", "PluginId": id, "StateBase64": ""});
        assert!(folder.read(&file).is_err(), "{id}");
    }
    // Nota hands the state over whatever its length (PresetService.cs:508-519).
    let large = vec![1; 32 * 1024 + 1];
    let state = STANDARD.encode(&large);
    let file = json!({"Type": "plugin-effect", "PluginId": "vst2:4e444732", "StateBase64": state});
    let preset = reopen(&folder.whole(&file));
    assert_eq!(preset.plugin_state().unwrap().as_bytes(), large);
}

#[test]
fn plug_in_presets_wait_for_the_plug_in_that_nota_named() {
    // PluginCatalogImpl.cpp:186-200 compares the format, the name and the class.
    let folder = Folder::new();
    let au = ndms_plugins::PluginId::AppleLowPass;
    let effect = DeviceKind::Audio;
    for (id, found) in [
        (NOTA_GAIN, plugin(GAIN, "Test-Gain", false)),
        // JUCE keeps the name after the maker, and combines the three codes of the component.
        (
            "AudioUnit-AULowpass-9d1-6c757767",
            plugin(au, "Apple: AULowpass", false),
        ),
    ] {
        let file = json!({"Type": "plugin-effect", "PluginId": id, "StateBase64": "AAf/"});
        let mut preset = reopen(&folder.whole(&file));
        let settled = |preset: &Preset| {
            let state = preset.plugin_state()?;
            assert_eq!(state.as_bytes(), [0, 7, 255]);
            Some(state.plugin_id())
        };
        let renamed = plugin(found.id, "Other", false);
        let instrument = plugin(found.id, &found.name, true);
        let other = plugin(ndms_plugins::PluginId::Vst3([7; 16]), &found.name, false);
        let twice = vec![found.clone(), found.clone()];
        for approved in [vec![], vec![renamed, instrument, other], twice] {
            preset.link_plugins(&approved);
            assert_eq!(settled(&preset), None);
            assert!(preset.partial && preset.mcp_complete().is_none());
            // The file says again what it said, for Nota and for a later link.
            let again = serde_json::to_value(preset.document(&folder.root).unwrap()).unwrap();
            let members = |name: &str| (again[name].clone(), file[name].clone());
            for name in ["Type", "PluginId", "StateBase64"] {
                let (again, first) = members(name);
                assert_eq!(again, first);
            }
        }
        preset.link_plugins(std::slice::from_ref(&found));
        assert_eq!(settled(&reopen(&preset)), Some(found.id));
        assert!(!preset.partial && preset.mcp_complete().is_some());
        assert_eq!(preset.family.kind(), effect);
    }
}

#[test]
fn racks_keep_the_plug_ins_that_nota_named() {
    // RackState.cpp:84 and 110 write the names, 228-233 and 263-273 look them up.
    let folder = Folder::new();
    let hosted = |id: &str, state: &[u8]| Child {
        plugin_id: id.into(),
        payload: Payload::Bytes(state.to_vec()),
        ..Child::default()
    };
    let mut drum = RackState::empty(RackKind::Drum);
    drum.chains = vec![Chain {
        instrument: hosted("VST3-Test-Gain-ff-4dbb50c4", b"pad"),
        ..Chain::default()
    }];
    let nested = Child {
        kind: 4,
        payload: Payload::Rack(Box::new(drum)),
        ..Child::default()
    };
    let mut state = RackState::empty(RackKind::Instrument);
    state.chains = vec![Chain {
        instrument: nested,
        effects: vec![
            hosted(NOTA_GAIN, b"gain"),
            hosted("VST2-Echo Box-5f03-4e444732", b"echo"),
            hosted("VST3-Absent-1-2", b"kept"),
            hosted("VST3-Absent-1-2", &[1; 32 * 1024 + 1]),
        ],
        ..Chain::default()
    }];
    let file = |state: &RackState| {
        let state = base64(&state.encode().unwrap());
        with(instrument(3), json!({"StateBase64": state}))
    };
    let mut preset = folder.whole(&file(&state));
    let children = |state: &RackState| {
        let chain = &state.chains[0];
        let pad = &chain.instrument.payload.rack().unwrap().chains[0].instrument;
        std::iter::once(pad)
            .chain(&chain.effects)
            .map(|child| {
                let state = child.payload.bytes().unwrap().to_vec();
                (child.plugin_id.clone(), state, child.bypassed)
            })
            .collect::<Vec<_>>()
    };
    let read = |preset: &Preset| {
        let state = &preset.rack.as_ref().unwrap().0.state;
        children(&RackState::decode(RackKind::Instrument, state).unwrap())
    };
    let row = |id: &str, state: &[u8], bypassed| (id.to_owned(), state.to_vec(), bypassed);
    let vst2 = "vst2:4e444732";
    let waiting = [
        row("VST3-Test-Gain-ff-4dbb50c4", b"pad", false),
        row(NOTA_GAIN, b"gain", true),
        row(vst2, b"echo", true),
        row("VST3-Absent-1-2", b"kept", true),
        row("VST3-Absent-1-2", &[1; 32 * 1024 + 1], true),
    ];
    assert_eq!(read(&preset), waiting);
    let approved = [
        plugin(GAIN, "Test-Gain", true),
        plugin(GAIN, "Test-Gain", false),
    ];
    let placed = |preset: &Preset| {
        assert!(preset.partial && preset.mcp_complete().is_none());
        let session = place(preset);
        let track = session.track_id(0).unwrap();
        let device = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
        // The song plays on without the plug-ins, and none of them is approved.
        ndms_engine::Renderer::prepare_with_loading_hosted_sources(
            session.document(),
            48_000,
            vec![],
            &Default::default(),
            Default::default(),
        )
        .unwrap();
        children(&session.rack_state(device).unwrap())
    };
    assert_eq!(placed(&reopen(&preset)), waiting);
    preset.link_plugins(&approved);
    let gain = GAIN.to_string();
    let mut linked = waiting.clone();
    (linked[0].0, linked[1].0) = (gain.clone(), gain);
    assert_eq!(read(&preset), linked);
    assert_eq!(placed(&reopen(&preset)), linked);
    // With every plug-in known, the preset is whole.
    state.chains[0].effects.truncate(2);
    let mut preset = folder.whole(&file(&state));
    preset.link_plugins(&approved);
    assert!(!preset.partial && preset.mcp_complete().is_some());
}

#[test]
fn an_imported_plug_in_preset_is_offered_once_its_plug_in_is_approved() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut browser = super::super::BrowserState::default();
    browser.configure(Some(root.join("state")));
    browser.link_plugin_presets(|| panic!("no preset waits"));
    let file = json!({"Type": "plugin-effect", "PluginId": NOTA_GAIN, "StateBase64": "AAf/"});
    let path = root.join("Loud.notapreset");
    std::fs::write(&path, file.to_string()).unwrap();
    browser.import_preset(&path).unwrap();
    let count = |browser: &super::super::BrowserState| {
        browser.plugin_presets(GAIN, DeviceKind::Audio).count()
    };
    let approved = || vec![plugin(GAIN, "Test-Gain", false)];
    browser.link_plugin_presets(Vec::new);
    browser.link_plugin_presets(Vec::new);
    assert_eq!(count(&browser), 0);
    browser.link_plugin_presets(approved);
    assert_eq!(count(&browser), 1);
    browser.link_plugin_presets(|| panic!("no preset waits"));
    // The stored preset keeps the name from the file until the next save.
    let mut reopened = super::super::BrowserState::default();
    reopened.configure(Some(root.join("state")));
    assert_eq!(count(&reopened), 0);
    reopened.link_plugin_presets(approved);
    assert_eq!(count(&reopened), 1);
}

/// The state that the VST3 host saves for a plug-in: its identity and both parts of the state.
fn vst3_state(component: &[u8], controller: &[u8]) -> Vec<u8> {
    let field = |bytes: &[u8]| [&(bytes.len() as u64).to_le_bytes()[..], bytes].concat();
    let ndms_plugins::PluginId::Vst3(class) = GAIN else {
        unreachable!()
    };
    let class: String = class.iter().map(|byte| format!("{byte:02X}")).collect();
    let mut identity = vec![1];
    for text in [class.as_bytes(), b"Test-Gain", b"NDMS", b"1"] {
        identity.extend(field(text));
    }
    let sections = [
        (b"IDEN", identity.as_slice()),
        (b"COMP", component),
        (b"CONT", controller),
    ];
    let sections: Vec<u8> = sections
        .iter()
        .flat_map(|(tag, bytes)| [&tag[..], &field(bytes)].concat())
        .collect();
    [&b"PHST\x01\0\0\0"[..], &field(&sections)].concat()
}

/// JUCE's form of the same state, as Nota keeps it. The text holds the bytes 1 2 3 and 9.
fn nota_state() -> Vec<u8> {
    let xml = "<?xml version=\"1.0\" encoding=\"UTF-8\"?> <VST3PluginState>\
        <IComponent>3.AHv.</IComponent><IEditController>1.I.</IEditController></VST3PluginState>";
    let size = (xml.len() as u32).to_le_bytes();
    [b"VC2!", &size[..], xml.as_bytes(), &[0]].concat()
}

#[test]
fn plug_in_presets_are_files_that_nota_reads() {
    // PresetService.cs:33-39 and 106-109 write them, 505-525 and 858-864 apply them.
    use ndms_plugins::{PluginId, PluginState};
    let folder = Folder::new();
    let settings = folder.root.join("settings/ui.json");
    let mut browser = super::super::BrowserState::default();
    browser.configure(settings.parent().map(Into::into));
    let own = vst3_state(&[1, 2, 3], &[9]);
    let vst2 = PluginId::Vst2(0x4e44_4732);
    let large = [&b"NDP2\x01"[..], &[1; 40]].concat();
    let saves = [
        ("Loud", GAIN, "Test-Gain", own.clone()),
        ("Echo", vst2, "Echo Box", b"NV2S".to_vec()),
        ("Nameless", GAIN, "Plug-in", own.clone()),
        ("Bank", vst2, "Echo Box", large),
    ];
    for (name, id, plugin, state) in saves {
        let state = PluginState::from_bytes(id, state).unwrap();
        browser
            .save_plugin_preset(name, DeviceKind::Audio, plugin.into(), state)
            .unwrap();
    }
    let presets = browser.settings_path().unwrap().with_file_name("presets");
    let text = |name: &str| std::fs::read_to_string(presets.join(name)).unwrap();
    // Nota cannot find a plug-in without its name, or read a bank that only NDMS keeps.
    for name in ["Nameless.json", "Bank.json"] {
        assert!(text(name).contains("stateBase64"));
    }
    let echo: Value = serde_json::from_str(&text("Echo.notapreset")).unwrap();
    assert_eq!(echo["PluginId"], "VST2-Echo Box-0-4e444732");
    assert_eq!(echo["StateBase64"], base64(b"NV2S"));
    let file: Value = serde_json::from_str(&text("Loud.notapreset")).unwrap();
    assert_eq!(
        [&file["Type"], &file["PluginId"], &file["DeviceName"]],
        ["plugin-effect", "VST3-Test-Gain-0-4dbb50c4", "Test-Gain"]
    );
    assert_eq!(file["BuiltinKind"], -1);
    assert_eq!(file["StateBase64"], base64(&nota_state()));

    // NDMS gets its own plug-in and state back, bit for bit, without a list of plug-ins.
    let state = |preset: &Preset| {
        let state = preset.plugin_state()?;
        Some((state.plugin_id(), state.as_bytes().to_vec()))
    };
    let preset = folder.whole(&file);
    assert_eq!(state(&preset), Some((GAIN, own)));
    let again = serde_json::to_value(preset.document(&folder.root).unwrap()).unwrap();
    assert_eq!(again, file);
    // Nota's members win when they no longer say the same.
    let changed = with(file.clone(), json!({"StateBase64": "AAf/"}));
    assert_eq!(
        state(&folder.whole(&changed)),
        Some((GAIN, vec![0, 7, 255]))
    );
    let renamed = with(file.clone(), json!({"PluginId": "VST3-Other-0-1"}));
    assert!(folder.whole(&renamed).plugin.unwrap().is_waiting());
    for own in [json!(null), json!("text"), json!([{"Id": 1}])] {
        let mut preset = folder.whole(&with(file.clone(), json!({"NdmsPlugins": own})));
        assert!(preset.partial);
        preset.link_plugins(&[plugin(GAIN, "Test-Gain", false)]);
        assert_eq!(state(&preset), Some((GAIN, nota_state())));
    }
}

#[test]
fn rack_presets_name_their_plug_ins_for_nota() {
    // RackState.cpp:84 and 110 write the names, 228-233 and 263-273 look them up.
    let folder = Folder::new();
    let own = vst3_state(&[1, 2, 3], &[9]);
    let hosted = |id: &ndms_plugins::PluginId, state: &[u8]| Child {
        plugin_id: id.to_string(),
        payload: Payload::Bytes(state.to_vec()),
        bypassed: true,
        ..Child::default()
    };
    let unknown = ndms_plugins::PluginId::Vst3([7; 16]);
    let mut state = RackState::empty(RackKind::Audio);
    state.chains = vec![Chain {
        effects: vec![
            hosted(&GAIN, &own),
            hosted(&unknown, &own),
            hosted(&GAIN, b""),
        ],
        ..Chain::default()
    }];
    let bytes = state.encode().unwrap();
    let scripts = Default::default();
    let mut keep = |program: &str| Ok(program.to_owned());
    let kind = DeviceKind::Audio;
    let (rack, _) = RackPreset::from_state(kind, 5, &bytes, &scripts, &mut keep).unwrap();
    let mut preset = Preset::new("Rack".into(), Family::Audio, 5);
    preset.rack = Some(PortableRack(Arc::new(rack)));
    preset.name_plugins(&[plugin(GAIN, "Test-Gain", false)]);
    let file = serde_json::to_value(preset.document(&folder.root).unwrap()).unwrap();
    let read = |file: &Value| {
        let bytes = STANDARD
            .decode(file["StateBase64"].as_str().unwrap())
            .unwrap();
        let state = RackState::decode(RackKind::Audio, &bytes).unwrap();
        let effects = state.chains[0].effects.iter();
        effects
            .map(|child| {
                (
                    child.plugin_id.clone(),
                    child.payload.bytes().unwrap().to_vec(),
                )
            })
            .collect::<Vec<_>>()
    };
    let nota = "VST3-Test-Gain-0-4dbb50c4";
    assert_eq!(
        read(&file),
        [
            (nota.to_owned(), nota_state()),
            // Nobody approved this one here, so its name is not known.
            (unknown.to_string(), own.clone()),
            (nota.to_owned(), vec![]),
        ]
    );
    let again = folder.whole(&file);
    let state = |preset: &Preset| preset.rack.as_ref().unwrap().0.state.clone();
    assert_eq!(state(&again), state(&preset));
    let copy = serde_json::to_value(again.document(&folder.root).unwrap()).unwrap();
    assert_eq!(copy, file);
}

#[test]
fn a_preset_file_from_nota_stays_the_same_file_after_its_plug_ins_are_found() {
    let folder = Folder::new();
    let mut state = RackState::empty(RackKind::Audio);
    let hosted = |id: &str| Child {
        plugin_id: id.into(),
        payload: Payload::Bytes(nota_state()),
        ..Child::default()
    };
    state.chains = vec![Chain {
        effects: vec![hosted(NOTA_GAIN), hosted("VST2-Echo Box-5f03-4e444732")],
        ..Chain::default()
    }];
    let rack = json!({"Type": "builtin-effect", "BuiltinKind": 5,
        "StateBase64": base64(&state.encode().unwrap())});
    let single = json!({"Type": "plugin-effect", "PluginId": NOTA_GAIN,
        "StateBase64": base64(&nota_state())});
    let mut browser = super::super::BrowserState::default();
    browser.configure(Some(folder.root.join("state")));
    for (name, file) in [("Rack", rack), ("Single", single)] {
        let path = folder.root.join(format!("{name}.notapreset"));
        std::fs::write(&path, file.to_string()).unwrap();
        browser.import_preset(&path).unwrap();
    }
    let settings = browser.settings_path().unwrap();
    let check = |browser: &super::super::BrowserState| {
        for preset in &browser.preferences.presets {
            preset.checked_preset_file(&settings, false).unwrap();
        }
    };
    check(&browser);
    browser.link_plugin_presets(|| vec![plugin(GAIN, "Test-Gain", false)]);
    assert!(
        browser
            .preferences
            .presets
            .iter()
            .all(|preset| !preset.partial)
    );
    check(&browser);
    let mut reopened = super::super::BrowserState::default();
    reopened.configure(Some(folder.root.join("state")));
    check(&reopened);
}
