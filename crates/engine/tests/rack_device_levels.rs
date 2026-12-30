// SPDX-License-Identifier: AGPL-3.0-only
// Nota ModularView.Global.cs 41-68 at ea4778c2 draws each cable inside a rack from the level of
// the device it leaves, and each detector cable from the signal that reached the detector.

use std::sync::Arc;

use ndms_engine::{
    ActivityStripPlan, NodeId, RackAddress, Renderer, RoutingActivityPlan, RoutingActivityReadback,
    RoutingActivityRequest, RoutingEndpointSerials,
};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, ChainDevice, Child, Payload, RackKind, RackReadback, RackState};
use serde_json::{Value, json};

const RATE: u32 = 48_000;
const BLOCK: usize = 256;
const HALF: f32 = 0.501_187_2; // -6 dB

struct Song {
    renderer: Renderer,
    racks: Vec<(RackAddress, RackReadback)>,
    requested: Arc<RoutingActivityRequest>,
    levels: Arc<RoutingActivityReadback>,
    keyed: Arc<RoutingEndpointSerials>,
}

impl Song {
    fn new(racks: &[RackState], tracks: impl FnOnce(&[String]) -> Value) -> Self {
        let mut document = ProjectDocument::new();
        let mut paths = Vec::new();
        for rack in racks {
            let (next, path) = document.with_plugin_state(&rack.encode().unwrap()).unwrap();
            document = next;
            paths.push(path);
        }
        let tracks = tracks(&paths);
        let count = tracks.as_array().unwrap().len();
        let document = document
            .with_manifest(json!({"formatVersion":39,"bpm":120,"tracks":tracks}))
            .unwrap();
        let mut renderer = Renderer::prepare(&document, RATE).unwrap();
        let racks = renderer
            .observe_racks()
            .into_iter()
            .inspect(|rack| assert_eq!(rack.node, NodeId::Track(0)))
            .map(|rack| (rack.address, rack.readback))
            .collect();
        let requested = Arc::new(RoutingActivityRequest::default());
        let keyed = Arc::new(RoutingEndpointSerials::default());
        let mut plans: Vec<_> = (0..count).map(|_| ActivityStripPlan::default()).collect();
        plans[0].audio = vec![None, Some((1, Arc::clone(&keyed)))];
        let levels = renderer.observe_routing_activity(RoutingActivityPlan {
            requested: Arc::clone(&requested),
            master: ActivityStripPlan::default(),
            tracks: plans,
        });
        Self {
            renderer,
            racks,
            requested,
            levels,
            keyed,
        }
    }

    fn rack(&self, address: RackAddress) -> &RackReadback {
        let rack = self.racks.iter().find(|rack| rack.0 == address);
        &rack.unwrap().1
    }

    fn output(&self, address: RackAddress, chain: usize, device: ChainDevice) -> f32 {
        let block = self.levels.block();
        self.rack(address).output_peak(chain, device, block)
    }

    fn play(&mut self, blocks: usize) -> f32 {
        let mut peak = 0.0_f32;
        let mut frames = [[0.0; 2]; BLOCK];
        for _ in 0..blocks {
            self.renderer.process(&mut frames);
            peak = frames
                .iter()
                .flatten()
                .fold(0.0, |peak, v| v.abs().max(peak));
        }
        peak
    }
}

fn device(kind: i32, params: &[f32]) -> Child {
    Child {
        kind,
        params: params.to_vec(),
        ..Child::default()
    }
}

fn synth(effects: Vec<Child>) -> Chain {
    Chain {
        instrument: device(0, &[]),
        effects,
        ..Chain::default()
    }
}

fn notes(pitch: u8) -> Value {
    json!([{"startBeat":0,"lengthBeats":4,"notes":[
        {"pitch":pitch,"velocity":0.9,"start":0,"length":4}]}])
}

fn near(actual: f32, expected: f32) {
    assert!(
        expected > 0.0 && (actual / expected - 1.0).abs() < 1e-3,
        "{actual} is not {expected}"
    );
}

/// RackInstrument.cpp 574-583 and DrumRack.cpp 151-158.
#[test]
fn an_instrument_rack_measures_every_device_on_its_chains() {
    let bypassed = Child {
        bypassed: true,
        ..device(4, &[-24.0])
    };
    let mut lead = synth(vec![device(4, &[-6.0]), bypassed]);
    lead.midi = vec![device(4, &[]), device(2, &[])];
    let mut muted = synth(vec![device(4, &[-6.0])]);
    muted.mute = true;
    let mut kit = RackState::empty(RackKind::Drum);
    kit.chains = vec![Chain {
        trigger: 60,
        ..synth(vec![device(4, &[-6.0])])
    }];
    let drums = Chain {
        instrument: Child {
            kind: 4,
            payload: Payload::Rack(Box::new(kit)),
            ..Child::default()
        },
        ..Chain::default()
    };
    let mut rack = RackState::empty(RackKind::Instrument);
    rack.chains = vec![lead, muted, drums];
    let mut song = Song::new(
        &[rack],
        |paths| json!([{"type":1,"instrument":{"kind":3,"state":paths[0]},"midiClips":notes(60)}]),
    );
    let (keys, pad) = (RackAddress::Instrument, RackAddress::Drum(2));

    assert!(song.play(4) > 0.0);
    assert_eq!(song.output(keys, 0, ChainDevice::Instrument), 0.0);
    assert_eq!(song.rack(keys).midi_serial(0, 0), 0);

    song.renderer.seek(0);
    song.requested.request();
    song.play(1);
    assert_eq!(song.rack(keys).midi_serial(0, 0), 1);
    assert_eq!(song.rack(keys).midi_serial(0, 1), 1);
    song.requested.request();
    song.play(20);
    // A held note reaches the effects only once.
    assert_eq!(song.rack(keys).midi_serial(0, 0), 1);

    let lead = song.output(keys, 0, ChainDevice::Instrument);
    let gain = song.output(keys, 0, ChainDevice::Audio(0));
    near(gain, lead * HALF);
    assert_eq!(song.output(keys, 0, ChainDevice::Audio(1)), gain);
    assert!(song.output(keys, 1, ChainDevice::Instrument) > 0.0);
    assert_eq!(song.output(keys, 1, ChainDevice::Audio(0)), 0.0);
    let hit = song.output(pad, 0, ChainDevice::Instrument);
    let shaped = song.output(pad, 0, ChainDevice::Audio(0));
    near(shaped, hit * HALF);
    assert_eq!(song.output(keys, 2, ChainDevice::Instrument), shaped);

    // Measuring ends a quarter second after the last request (RenderBlockLoop.cpp 370-377).
    song.play(RATE as usize / 4 / BLOCK + 2);
    assert_eq!(song.levels.block(), 0);
    assert_eq!(song.output(keys, 0, ChainDevice::Instrument), 0.0);
}

/// RackDevice.cpp 239-245 and 284-290, MidiRack.cpp 291, and the detectors of
/// RenderSessionAndMonitor.cpp 477 and RenderMidiAndSynth.cpp 818.
#[test]
fn effect_and_midi_racks_measure_their_devices_and_detectors() {
    let mut midi = RackState::empty(RackKind::Midi);
    midi.chains = vec![
        Chain {
            midi: vec![device(4, &[])],
            ..Chain::default()
        },
        Chain {
            midi: vec![device(4, &[])],
            key: [72, 127],
            ..Chain::default()
        },
    ];
    let mut serial = RackState::empty(RackKind::Audio);
    serial.mode = 1;
    serial.chains = vec![
        Chain {
            effects: vec![device(4, &[-6.0]), device(1, &[]), device(27, &[])],
            ..Chain::default()
        },
        Chain {
            effects: vec![device(4, &[-6.0])],
            mute: true,
            ..Chain::default()
        },
        Chain {
            effects: vec![device(4, &[-6.0])],
            ..Chain::default()
        },
    ];
    let mut song = Song::new(&[midi, serial], |paths| {
        json!([
            {"type":1,"instrument":{"kind":0},"midiClips":notes(48),
             "midiEffects":[{"kind":6,"state":paths[0]}],
             "devices":[{"builtinKind":5,"state":paths[1]},
                        {"builtinKind":30,"sidechainSource":1}],
             "nestedSidechains":[
                {"host":0,"chain":0,"slot":1,"source":1},
                {"host":0,"chain":0,"slot":2,"source":1}]},
            {"type":1,"instrument":{"kind":0},"midiClips":notes(60),"volume":0.25}
        ])
    });
    let (midi, rack) = (RackAddress::Midi(0), RackAddress::Audio(0));
    song.requested.request();
    song.play(1);
    assert_eq!(song.rack(midi).midi_serial(0, 0), 1);
    assert_eq!(song.rack(midi).midi_serial(1, 0), 0);
    let choir = ChainDevice::Audio(2);
    assert_eq!(song.rack(rack).key_serial(0, choir), 1);
    assert_eq!(song.keyed.activity_serial(true), 1);
    song.requested.request();
    song.play(20);
    assert_eq!(song.rack(rack).key_serial(0, choir), 1);

    let block = song.levels.block();
    assert!(song.output(rack, 0, ChainDevice::Audio(0)) > 0.0);
    let key = song.rack(rack).key_peak(0, ChainDevice::Audio(1), block);
    assert!(key > 0.0);
    assert_eq!(
        song.rack(rack).key_peak(0, ChainDevice::Audio(0), block),
        0.0
    );
    assert_eq!(song.output(rack, 1, ChainDevice::Audio(0)), 0.0);
    let last = song.output(rack, 0, ChainDevice::Audio(2));
    near(song.output(rack, 2, ChainDevice::Audio(0)), last * HALF);
}
