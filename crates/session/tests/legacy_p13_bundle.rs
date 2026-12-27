// SPDX-License-Identifier: AGPL-3.0-only

use std::fs;

use ndms_engine::Renderer;
use ndms_instruments::{REGISTRATIONS, read_parameter_values};
use ndms_media::Audio;
use ndms_midi_effects::{MidiChain, MidiEffectKind, parameter_values};
use ndms_project::ProjectDocument;
use ndms_transport::TempoMap;
use serde_json::json;

const RATE: u32 = 48_000;

#[test]
fn v23_save_as_reopens_all_eight_registrations_with_normalized_parameters_and_pcm() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("legacy.nota");
    let destination = temp.path().join("resaved.nota");
    fs::create_dir_all(source.join("plugin-states")).unwrap();
    fs::create_dir_all(source.join("samples")).unwrap();

    let synth_params = [1.0_f32, 0.01, 0.25, 0.75, 0.12, 0.6, 0.1, 0.7];
    let synth_state: Vec<u8> = synth_params
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    fs::write(source.join("plugin-states/synth.bin"), &synth_state).unwrap();
    let mut pcm = vec![[0.0; 2]; 128];
    pcm[32] = [0.25, -0.5];
    pcm[95] = [-0.5, 0.25];
    Audio {
        sample_rate: RATE,
        frames: pcm.clone(),
    }
    .write_wav(&source.join("samples/impulses.wav"))
    .unwrap();

    let sampler_params = [
        0.75_f32, 0.5, 0.5, 0.5, 0.25, 0.75, 0.0, 0.0, 0.0, 1.0, 0.02, 0.35, 0.8, 0.1,
    ];
    let legacy = serde_json::to_vec(&json!({
        "formatVersion":23, "transport":{"bpm":120},
        "tracks":[
            {"type":1, "instrument":{"kind":0, "state":"plugin-states/synth.bin"},
             "midiEffects":[
                {"kind":0,"params":[3]},
                {"kind":1,"params":[0,5,0]},
                {"kind":2,"params":[7,2,-3]},
                {"kind":3,"params":[2,0.9,0,250,100,0,0,0.3]},
                {"kind":4,"params":[0.1,0.75,0,0.8,0,1,0]},
                {"kind":5,"params":[0.75,5,0,0,0,0,0,0,0,1,41]}
             ]},
            {"type":1, "instrument":{"kind":1, "sampler":{
                "sample":"samples/impulses.wav", "rootNote":60, "params":sampler_params
            }}}
        ]
    }))
    .unwrap();
    let manifest_path = source.join("project.json");
    fs::write(&manifest_path, &legacy).unwrap();

    let original = ProjectDocument::open(&source).unwrap();
    assert_eq!(original.original_version(), 23);
    ndms_storage::save_as(&original, &destination).unwrap();
    let saved = ProjectDocument::open(&destination).unwrap();
    assert_eq!(saved.original_version(), 39);
    assert_eq!(fs::read(&manifest_path).unwrap(), legacy);

    let original_tracks = &original.manifest()["tracks"];
    let tracks = &saved.manifest()["tracks"];
    let chain = MidiChain::prepare(&tracks[0], RATE, &TempoMap::constant(120.0).unwrap()).unwrap();
    assert_eq!(tracks[0]["midiEffects"].as_array().unwrap().len(), 6);
    for (index, slug) in [
        "arpeggiator",
        "chord",
        "scale",
        "note-length",
        "velocity",
        "random",
    ]
    .into_iter()
    .enumerate()
    {
        let state = chain.device_state(index).unwrap();
        let kind = chain.kind(index).unwrap();
        assert_eq!(
            MidiEffectKind::from_identity(
                "builtin-midi-effect",
                state["kind"].as_i64().unwrap(),
                slug
            ),
            Some(kind)
        );
        let params = parameter_values(&state).unwrap();
        assert_eq!(
            params,
            parameter_values(&original_tracks[0]["midiEffects"][index]).unwrap()
        );
        match slug {
            "arpeggiator" => assert_eq!(params[0], 3.0),
            "chord" => {
                assert_eq!(&params[..3], &[0.0, 5.0, 0.0]);
                assert_eq!(&params[16..19], &[0.0, 1.0, 0.0]);
            }
            "scale" => assert_eq!(&params[..3], &[7.0, 2.0, -3.0]),
            "note-length" => assert_eq!((params[7], params[11]), (-0.3, 6.0)),
            "velocity" => assert_eq!((params[1], params[3], params[7]), (0.75, 0.8, 1.0)),
            "random" => assert_eq!((params[0], params[9], params[10]), (0.75, 1.0, 41.0)),
            _ => unreachable!(),
        }
    }

    for (index, (slug, prefix)) in [
        ("synth", synth_params.as_slice()),
        ("sampler", sampler_params.as_slice()),
    ]
    .into_iter()
    .enumerate()
    {
        let instrument = &tracks[index]["instrument"];
        assert_eq!(instrument["kind"], index);
        let registration = REGISTRATIONS
            .iter()
            .find(|r| r.kind == index as i32)
            .unwrap();
        assert_eq!(
            (registration.category, registration.slug),
            ("instrument", slug)
        );
        let params = read_parameter_values(&saved, instrument).unwrap();
        assert_eq!(&params[..prefix.len()], prefix);
        assert_eq!(
            params,
            read_parameter_values(&original, &original_tracks[index]["instrument"]).unwrap()
        );
        if slug == "sampler" {
            assert_eq!(&params[53..57], &sampler_params[10..14]);
        }
    }
    assert_eq!(tracks[1]["instrument"]["sampler"]["rootNote"], 60);
    let bundle = destination.canonicalize().unwrap();
    let state = saved
        .resolve_bundle_file(tracks[0]["instrument"]["state"].as_str().unwrap())
        .unwrap();
    assert!(state.starts_with(bundle.join("plugin-states")));
    assert_eq!(fs::read(state).unwrap(), synth_state);
    let sample = saved
        .resolve_sample(
            tracks[1]["instrument"]["sampler"]["sample"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
    assert!(sample.starts_with(bundle.join("samples")));
    let (reopened_pcm, channels) = Audio::read_with_channels(&sample).unwrap();
    assert_eq!((reopened_pcm.sample_rate, channels), (RATE, 2));
    assert_eq!(reopened_pcm.frames, pcm);
    Renderer::prepare(&saved, RATE).unwrap();
}
