// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex};

use ndms_plugins::{BLOCK_FRAMES, MidiEvent, PluginError};
use ndms_racks::{HostedInstrument, HostedInstrumentAddress};
use ndms_transport::TempoMap;

use super::{
    EffectId, Host, HostedClock, HostedInsertError, HostedInserts, HostedProcessor, NodeId,
    automation,
};

#[derive(Clone, Default)]
pub(crate) struct TraceSink {
    midi: Arc<Mutex<Vec<Vec<MidiEvent>>>>,
    #[cfg(test)]
    pub(super) plugin_info: Option<ndms_plugins::PluginInfo>,
    #[cfg(test)]
    pub(super) parameters: Arc<Mutex<Vec<Vec<ndms_plugins::ParameterEvent>>>>,
}

impl TraceSink {
    pub(super) fn submit(&self, messages: &[MidiEvent]) {
        if let Ok(mut blocks) = self.midi.lock() {
            blocks.push(messages.to_vec());
        }
    }

    pub(crate) fn blocks(&self) -> Option<Vec<Vec<MidiEvent>>> {
        Some(self.midi.lock().ok()?.clone())
    }
}

fn processor(rate: u32) -> Result<(HostedProcessor, TraceSink), HostedInsertError> {
    let rate = f64::from(rate);
    let sink = TraceSink::default();
    let tempo =
        TempoMap::constant(120.0).map_err(|_| PluginError::InvalidRequest("diagnostic BPM"))?;
    let processor = HostedProcessor::new(
        Host::Trace(sink.clone()),
        BLOCK_FRAMES,
        Arc::new(HostedClock {
            tempo,
            meter: ndms_transport::MeterMap::default(),
            rate,
            loop_region: None,
            budget: super::budget::WorkerBudget::new(),
            stopped_at: u64::MAX.into(),
            sample_phase: 0.into(),
            scene_meter: 0.into(),
        }),
        automation::AutomationLanes::empty(rate),
    )?;
    Ok((processor, sink))
}

pub(crate) fn instrument(rate: u32) -> Result<(HostedInserts, TraceSink), HostedInsertError> {
    let (processor, sink) = processor(rate)?;
    let mut inserts = HostedInserts::default();
    inserts.processors.insert(
        EffectId {
            node: NodeId::Track(0),
            slot: None,
        },
        processor,
    );
    Ok((inserts, sink))
}

struct TraceRackInstrument {
    identifier: &'static str,
    processor: HostedProcessor,
}

impl HostedInstrument for TraceRackInstrument {
    fn identifier(&self) -> &str {
        self.identifier
    }

    fn process(
        &mut self,
        output: &mut [[f32; 2]],
        events: &[ndms_midi::MidiEvent],
        context: ndms_effects::ProcessContext<'_>,
    ) {
        self.process_with_routes(output, events, context, None);
    }

    fn process_with_routes(
        &mut self,
        output: &mut [[f32; 2]],
        events: &[ndms_midi::MidiEvent],
        context: ndms_effects::ProcessContext<'_>,
        timeline: Option<&ndms_midi::MidiTimeline>,
    ) {
        self.processor
            .process_instrument(output, context.start_frame, events, timeline);
    }

    fn latency_frames(&self) -> usize {
        self.processor.latency_frames()
    }

    fn reset(&mut self) {
        self.processor.reset();
    }
}

pub(crate) fn rack_instrument(
    rate: u32,
    identifier: &'static str,
    drum: Option<usize>,
) -> Result<(HostedInserts, TraceSink), HostedInsertError> {
    let (processor, sink) = processor(rate)?;
    let mut inserts = HostedInserts::default();
    let owner = EffectId {
        node: NodeId::Track(0),
        slot: None,
    };
    inserts.racks.entry(owner).or_default().instruments.insert(
        HostedInstrumentAddress { drum, chain: 0 },
        Box::new(TraceRackInstrument {
            identifier,
            processor,
        }),
    );
    Ok((inserts, sink))
}

pub(crate) fn trailing_release(events: &[ndms_midi::MidiEvent]) -> bool {
    let Ok((mut processor, sink)) = processor(48_000) else {
        return false;
    };
    processor.process(&mut [[0.0; 2]; BLOCK_FRAMES], 0, events);
    sink.blocks().is_some_and(|blocks| {
        blocks.len() == 1 && blocks[0].len() == 1 && blocks[0][0].data == [0x90, 60, 127]
    }) && processor.midi.as_deref().is_some_and(|midi| {
        let pending = midi.messages();
        pending.len() == 1 && pending[0].frame_offset == 0 && pending[0].data == [0x80, 60, 0]
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_midi::{ArticulationAction, MidiEvent as Event, MidiEventKind};
    use ndms_plugins::wire::MAX_MIDI_EVENTS;

    fn event(frame_offset: u32, kind: MidiEventKind) -> Event {
        Event {
            frame_offset,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        }
    }

    #[test]
    fn hosted_rack_first_attach_preserves_ringing_dsp() {
        assert_hosted_rack_attach_preserves_tail(false, true);
    }

    #[test]
    fn hosted_rack_attach_preserves_tail_and_compatible_compensation_with_existing_worker() {
        assert_hosted_rack_attach_preserves_tail(true, true);
    }

    #[test]
    fn hosted_rack_attach_preserves_queued_delay_when_enabling_observation() {
        assert_hosted_rack_attach_preserves_tail(true, false);
    }

    fn assert_hosted_rack_attach_preserves_tail(already_hosted: bool, observed_before: bool) {
        use crate::{RackAddress, Renderer, StreamingPolicy};
        use ndms_media::Audio;
        use ndms_plugins::{ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
        use ndms_project::ProjectDocument;
        use ndms_racks::{Chain, Child, HostedEffectAddress, RackKind, RackState};
        use serde_json::json;

        use crate::hosted::{
            Binding,
            rack::{Target, bind_realtime},
        };

        const RATE: u32 = 48_000;
        let id = PluginId::Vst2(42);
        let temp = tempfile::tempdir().unwrap();
        let mut input = vec![[0.0; 2]; 1024];
        input[128] = [0.25, -0.125];
        input[240] = [-0.25, 0.5];
        Audio {
            sample_rate: RATE,
            frames: input,
        }
        .write_wav(&temp.path().join("impulse.wav"))
        .unwrap();
        std::fs::write(temp.path().join("project.json"), r#"{"formatVersion":39}"#).unwrap();
        let project = ProjectDocument::open(temp.path()).unwrap();
        let info = Arc::new(PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                id,
                name: "Synthetic effect".into(),
                vendor: None,
                category: None,
                instrument: false,
                version: 1,
            },
            sample_rate: f64::from(RATE),
            latency_frames: 0,
            parameter_timing: ParameterTiming::SampleOffset,
            supports_offline_info: false,
            instrument: false,
            parameters: vec![],
        });
        let owner = EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        };
        let mut rack = RackState::empty(RackKind::Audio);
        rack.dry_wet = 0.75;
        rack.pdc = already_hosted;
        rack.chains = vec![
            Chain {
                effects: vec![Child {
                    kind: 3,
                    params: vec![0.0, 0.002, 0.002],
                    ..Child::default()
                }],
                ..Chain::default()
            },
            Chain {
                effects: vec![Child {
                    kind: 2,
                    ..Child::default()
                }],
                ..Chain::default()
            },
        ];
        rack.chains.extend((0..3).map(|_| Chain {
            gain: 0.0,
            effects: vec![Child {
                plugin_id: id.to_string(),
                ..Child::default()
            }],
            ..Chain::default()
        }));
        let (doc, state) = project.with_plugin_state(&rack.encode().unwrap()).unwrap();
        let doc = doc
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{
                    "type":0,
                    "audioClips":[{"sample":"impulse.wav","startBeat":0}],
                    "devices":[{"builtinKind":5,"state":state}]
                }]
            }))
            .unwrap();
        let clock = Arc::new(HostedClock::prepare(&doc, f64::from(RATE)).unwrap());
        let identities: [Arc<()>; 3] = std::array::from_fn(|_| Arc::new(()));
        let workers: [TraceSink; 3] = std::array::from_fn(|_| TraceSink {
            plugin_info: Some((*info).clone()),
            ..TraceSink::default()
        });
        let bind = |inserts: &mut HostedInserts, index, host| {
            bind_realtime(
                inserts,
                &doc,
                &clock,
                Binding {
                    insert: owner,
                    plugin: id,
                    rate: f64::from(RATE),
                    latency: BLOCK_FRAMES,
                },
                Target::Effect(HostedEffectAddress {
                    drum: None,
                    chain: index + 2,
                    slot: 0,
                }),
                host,
                Some(Arc::clone(&identities[index])),
            )
            .unwrap();
        };
        let prepare = |hosts| {
            Renderer::prepare_hosted(
                &doc,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let mut old_hosts = HostedInserts::default();
        let mut reference_hosts = HostedInserts::default();
        let mut new_hosts = HostedInserts::default();
        if already_hosted {
            bind(&mut old_hosts, 0, Host::Trace(workers[0].clone()));
            bind(
                &mut reference_hosts,
                0,
                Host::Trace(TraceSink {
                    plugin_info: Some((*info).clone()),
                    ..TraceSink::default()
                }),
            );
            bind(&mut new_hosts, 0, Host::Pending(Arc::clone(&info)));
        } else {
            bind(&mut new_hosts, 0, Host::Trace(workers[0].clone()));
        }
        for (index, worker) in workers.iter().enumerate().skip(1) {
            bind(&mut new_hosts, index, Host::Trace(worker.clone()));
        }
        let mut previous = prepare(old_hosts);
        let mut reference = prepare(reference_hosts);
        let mut next = prepare(new_hosts);
        let readback = if observed_before {
            previous.observe_racks().pop().unwrap().readback
        } else {
            assert!(
                previous
                    .rack_readback(owner.node, RackAddress::Audio(0))
                    .is_none()
            );
            next.observe_racks().pop().unwrap().readback
        };
        if already_hosted && observed_before {
            next.enable_rack_observation();
        }

        previous.process(&mut [[0.0; 2]; 256]);
        if observed_before {
            assert!(readback.chain_level(0).unwrap() > 0.0);
        } else {
            assert_eq!(readback.chain_level(0), Some(0.0));
            assert_eq!(
                readback.effect(1, 0).unwrap().read_scope(&mut [0.0; 32]),
                11
            );
        }
        reference.process(&mut [[0.0; 2]; 256]);
        if !already_hosted {
            let mut ringing = [[0.0; 2]; 16];
            previous.process_live_preview(&mut ringing, None);
            reference.process_live_preview(&mut ringing, None);
        }
        let level = readback.chain_level(0);
        let worker_blocks = workers[0].blocks().unwrap().len();
        assert!(next.continue_hosted_attach_from(&mut previous, false));
        assert_eq!(next.position(), 256);
        let active_readback = next
            .rack_readback(owner.node, RackAddress::Audio(0))
            .unwrap()
            .clone();
        let continued_level = active_readback.chain_level(0);

        let mut expected = [[0.0; 2]; 2048];
        reference.process_live_preview(&mut expected, None);
        assert!(expected.iter().flatten().any(|sample| sample.abs() > 1e-4));
        let mut actual = [[0.0; 2]; 2048];
        next.process_live_preview(&mut actual, None);
        let difference = actual
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
            .map(|(actual, expected)| (actual - expected).abs())
            .fold(0.0, f32::max);
        assert!(
            difference < 1e-6,
            "tail waveform error {difference}, existing host {already_hosted}"
        );
        assert_eq!(continued_level, level);
        assert_eq!(active_readback.chain_level(0), readback.chain_level(0));
        if !observed_before {
            let mut scope = [0.0; 11];
            let effect = readback.effect(0, 0).unwrap();
            assert_eq!(effect.read_scope(&mut scope), scope.len());
            assert!(scope[0] > 0.0, "the prepared observer saw the queued echo");
            // Reverb.cpp:370-383 always answers from the running reverb.
            let mut scope = [0.0; 32];
            assert_eq!(readback.effect(1, 0).unwrap().read_scope(&mut scope), 11);
            assert!(scope[0] > 0.0, "the prepared observer saw the reverb tail");
        }
        assert!(workers[0].blocks().unwrap().len() > worker_blocks);
        assert!(
            workers[1..]
                .iter()
                .all(|worker| !worker.blocks().unwrap().is_empty())
        );
    }

    #[test]
    fn hosted_rack_attach_keeps_new_observer_and_resets_changed_dry_delay() {
        use crate::{RackAddress, Renderer, StreamingPolicy};
        use ndms_media::Audio;
        use ndms_plugins::{ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
        use ndms_project::ProjectDocument;
        use ndms_racks::{Chain, Child, HostedEffectAddress, RackKind, RackState};
        use serde_json::json;

        use crate::hosted::{
            Binding,
            rack::{Target, bind_realtime},
        };

        const RATE: u32 = 48_000;
        let id = PluginId::Vst2(42);
        let temp = tempfile::tempdir().unwrap();
        let mut input = vec![[0.0; 2]; 256];
        input[63] = [0.25, -0.125];
        input[64] = [-0.125, 0.25];
        Audio {
            sample_rate: RATE,
            frames: input,
        }
        .write_wav(&temp.path().join("impulse.wav"))
        .unwrap();
        std::fs::write(temp.path().join("project.json"), r#"{"formatVersion":39}"#).unwrap();
        let project = ProjectDocument::open(temp.path()).unwrap();
        let mut rack = RackState::empty(RackKind::Audio);
        rack.selector = 0.625;
        rack.dry_wet = 0.0;
        rack.pdc = true;
        rack.chains = (0..2)
            .map(|_| Chain {
                effects: vec![Child {
                    plugin_id: id.to_string(),
                    ..Child::default()
                }],
                ..Chain::default()
            })
            .collect();
        rack.chains[0].effects.push(Child {
            kind: 4,
            ..Child::default()
        });
        let (project, state) = project.with_plugin_state(&rack.encode().unwrap()).unwrap();
        let document = project
            .with_manifest(json!({
                "formatVersion":39,
                "tracks":[{
                    "type":0,
                    "audioClips":[{"sample":"impulse.wav","startBeat":0}],
                    "devices":[{"builtinKind":5,"state":state}]
                }]
            }))
            .unwrap();
        let clock = Arc::new(HostedClock::prepare(&document, f64::from(RATE)).unwrap());
        let owner = EffectId {
            node: NodeId::Track(0),
            slot: Some(0),
        };
        let info = Arc::new(PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                id,
                name: "Synthetic effect".into(),
                vendor: None,
                category: None,
                instrument: false,
                version: 1,
            },
            sample_rate: f64::from(RATE),
            latency_frames: 0,
            parameter_timing: ParameterTiming::SampleOffset,
            supports_offline_info: false,
            instrument: false,
            parameters: vec![],
        });
        let trace = || {
            Host::Trace(TraceSink {
                plugin_info: Some((*info).clone()),
                ..TraceSink::default()
            })
        };
        let continued = Arc::new(());
        let prepare = |live, attach| {
            let mut hosts = HostedInserts::default();
            let mut bind = |chain, latency, host, identity| {
                bind_realtime(
                    &mut hosts,
                    &document,
                    &clock,
                    Binding {
                        insert: owner,
                        plugin: id,
                        rate: f64::from(RATE),
                        latency,
                    },
                    Target::Effect(HostedEffectAddress {
                        drum: None,
                        chain,
                        slot: 0,
                    }),
                    host,
                    Some(identity),
                )
                .unwrap();
            };
            bind(
                0,
                64,
                if live {
                    trace()
                } else {
                    Host::Pending(info.clone())
                },
                continued.clone(),
            );
            if attach {
                bind(1, 128, trace(), Arc::new(()));
            }
            Renderer::prepare_hosted(
                &document,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };

        let mut previous = prepare(true, false);
        let address = RackAddress::Audio(0);
        assert!(previous.rack_readback(owner.node, address).is_none());
        assert_eq!(previous.strip_latency(owner.node), Some(64));
        let mut before = [[0.0; 2]; 64];
        previous.process(&mut before);
        assert_eq!(before, [[0.0; 2]; 64]);

        let mut next = prepare(false, true);
        let observed = next.observe_racks().pop().unwrap();
        assert_eq!((observed.node, observed.address), (owner.node, address));
        assert!(next.continue_hosted_attach_from(&mut previous, true));
        assert_eq!(next.strip_latency(owner.node), Some(128));
        assert_eq!(next.position(), 64);
        let mut after = [[0.0; 2]; 130];
        next.process(&mut after);

        let mut replacement = prepare(true, true);
        let installed = replacement.observe_racks().pop().unwrap();
        replacement.seek_for_graph_install(64);
        let mut expected = [[0.0; 2]; 130];
        replacement.process(&mut expected);

        // Nota invalidates the old delay when its length changes.
        assert!(expected[..128].iter().all(|frame| *frame == [0.0; 2]));
        assert!(expected[128][0] < 0.0 && expected[128][1] > 0.0);
        assert_eq!(expected[129], [0.0; 2]);
        assert!(
            after
                .iter()
                .zip(expected)
                .all(|(actual, expected)| *actual == expected)
        );
        assert_eq!(installed.readback.selector(), 0.625);
        assert_eq!(observed.readback.selector(), 0.625);
        assert!(observed.readback.chain_level(0).unwrap() > 0.0);
        let mut scope = [0.0; 33];
        let effect = observed.readback.effect(0, 1).unwrap();
        assert_eq!(effect.read_scope(&mut scope), scope.len());
        assert!(scope[0] > 0.0 && scope[1] > 0.0);
    }

    #[test]
    fn hosted_attach_releases_rolled_back_midi_preview_on_the_continued_worker() {
        use crate::{MidiPreview, Renderer, StreamingPolicy};
        use ndms_plugins::{ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let id = PluginId::Vst2(42);
        let track = json!({"type":1,"instrument":{"kind":-1,"pluginId":id.to_string()}});
        let mut loading = track.clone();
        loading["instrument"]["bypassed"] = true.into();
        let original = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tempo":120,"tracks":[track,loading]}))
            .unwrap();
        let mut preview = original.manifest().clone();
        preview["tracks"][0]["midiClips"] = json!([{
            "startBeat":0,"lengthBeats":2,"active":true,
            "notes":[{"pitch":60,"start":0,"length":1,"velocity":1.0}],
            "controllers":[{"ctl":64,"beats":[0,1],"values":[1,0]}]
        }]);
        let preview = original.clone().with_manifest(preview).unwrap();
        let mut preview = MidiPreview::prepare(&preview, f64::from(RATE)).unwrap();

        let prepare = |document, hosts| {
            Renderer::prepare_hosted(
                document,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let owner = EffectId {
            node: NodeId::Track(0),
            slot: None,
        };
        let (mut hosts, worker) = instrument(RATE).unwrap();
        let identity = Arc::new(());
        hosts.processors.get_mut(&owner).unwrap().identity = Some(identity.clone());
        let mut previous = prepare(&original, hosts);
        assert!(previous.swap_midi_preview(&mut preview));
        let mut frames = [[0.0; 2]; BLOCK_FRAMES];
        previous.process(&mut frames);
        let started = worker.blocks().unwrap();
        assert!(started[0].iter().any(|event| event.data == [0x90, 60, 127]));
        assert!(started[0].iter().any(|event| event.data == [0xb0, 64, 127]));

        let continuation = super::super::HostedContinuation {
            rack: None,
            binding: super::super::Binding {
                insert: owner,
                plugin: id,
                rate: f64::from(RATE),
                latency: BLOCK_FRAMES,
            },
            info: Arc::new(PluginInfo {
                descriptor: PluginDescriptor {
                    sidechain: None,
                    instrument: true,
                    id,
                    name: "Synthetic instrument".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                },
                sample_rate: f64::from(RATE),
                latency_frames: 0,
                parameter_timing: ParameterTiming::SampleOffset,
                supports_offline_info: false,
                instrument: true,
                parameters: vec![],
            }),
            identity,
        };
        let mut loaded = original.manifest().clone();
        loaded["tracks"][1]["instrument"]["bypassed"] = false.into();
        let loaded = original.with_manifest(loaded).unwrap();
        let mut hosts =
            HostedInserts::bind(&loaded, f64::from(RATE), vec![continuation.prepare()]).unwrap();
        let (new_host, new_worker) = processor(RATE).unwrap();
        hosts.processors.insert(
            EffectId {
                node: NodeId::Track(1),
                slot: None,
            },
            new_host,
        );
        let mut next = prepare(&loaded, hosts);

        assert!(next.can_continue_hosted_attach_from(&previous, Some(&preview)));
        assert!(previous.swap_midi_preview(&mut preview));
        assert!(next.continue_hosted_attach_from(&mut previous, true));
        next.process(&mut frames);

        let released = worker.blocks().unwrap();
        let messages: Vec<_> = released[1].iter().map(|event| event.data).collect();
        assert_eq!(messages, [[0xb0, 64, 0], [0x80, 60, 0], [0xb0, 123, 0]]);
        assert_eq!(new_worker.blocks().unwrap().len(), 1);
    }

    /// An edit elsewhere keeps the running worker (core/EngineLifecycle.cpp 166-219, `cloneTrack`
    /// shares the devices). The worker sees the blocks and the notes that it sees without the edit.
    #[test]
    fn an_edit_keeps_the_running_workers_and_their_held_notes() {
        use crate::{GraphIdentity, GraphMap, Renderer, StreamingPolicy, StripIds};
        use ndms_plugins::{ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        const EDIT_AT: usize = 9 * BLOCK_FRAMES + 80;
        let synth = PluginId::Vst2(42);
        let effect = PluginId::Vst2(43);
        let played = json!({
            "type":1,
            "instrument":{"kind":-1,"pluginId":synth.to_string()},
            "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,"notes":[
                {"pitch":60,"start":0,"length":0.5,"velocity":1.0},
                {"pitch":64,"start":0.25,"length":0.5,"velocity":1.0},
            ]}],
        });
        let other = json!({"type":1,"instrument":{"kind":6}});
        let song = |tracks: serde_json::Value| {
            ProjectDocument::new()
                .with_manifest(json!({
                    "formatVersion":39,"tempo":120,"tracks":tracks,
                    "master":{"devices":[{"builtinKind":-1,"pluginId":effect.to_string()}]},
                }))
                .unwrap()
        };
        let strip = |id| StripIds {
            id,
            instrument: id + 100,
            midi: vec![],
            effects: vec![],
        };
        let place = |track| EffectId {
            node: NodeId::Track(track),
            slot: None,
        };
        let on_master = EffectId {
            node: NodeId::Master,
            slot: Some(0),
        };
        let binding = |insert, plugin| super::super::Binding {
            insert,
            plugin,
            rate: f64::from(RATE),
            latency: BLOCK_FRAMES,
        };
        let info = |id, instrument| {
            Arc::new(PluginInfo {
                descriptor: PluginDescriptor {
                    sidechain: None,
                    instrument,
                    id,
                    name: "Synthetic plug-in".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                },
                sample_rate: f64::from(RATE),
                latency_frames: 0,
                parameter_timing: ParameterTiming::SampleOffset,
                supports_offline_info: false,
                instrument,
                parameters: vec![],
            })
        };
        let prepare = |document: &ProjectDocument, hosts| {
            Renderer::prepare_hosted(
                document,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        // Render in odd callbacks, so that the edit falls inside an open worker block.
        let play = |renderer: &mut Renderer, frames: usize| {
            let mut output = vec![[0.0; 2]; frames];
            for block in output.chunks_mut(100) {
                renderer.process(block);
            }
            output
        };
        let before = song(json!([played, other]));
        let after = song(json!([other, played, other]));
        let (old_ids, new_ids) = ([strip(1), strip(2)], [strip(3), strip(1), strip(2)]);
        let map = GraphMap::new(
            GraphIdentity {
                document: &before,
                tracks: &old_ids,
                master: &[900],
            },
            GraphIdentity {
                document: &after,
                tracks: &new_ids,
                master: &[900],
            },
        );

        let start = || {
            let identities: [Arc<()>; 2] = std::array::from_fn(|_| Arc::new(()));
            let (mut hosts, synth_worker) = instrument(RATE).unwrap();
            let (mut master, master_worker) = processor(RATE).unwrap();
            master.midi = None;
            master.identity = Some(identities[1].clone());
            hosts.processors.insert(on_master, master);
            hosts.processors.get_mut(&place(0)).unwrap().identity = Some(identities[0].clone());
            let renderer = prepare(&before, hosts);
            (renderer, [synth_worker, master_worker], identities)
        };
        let (mut unchanged, expected_workers, _) = start();
        let mut expected = play(&mut unchanged, EDIT_AT);
        expected.extend(play(&mut unchanged, 40_000));

        let (mut previous, workers, [synth_identity, master_identity]) = start();
        let mut actual = play(&mut previous, EDIT_AT);
        let continuations = vec![
            super::super::HostedContinuation {
                rack: None,
                binding: binding(place(1), synth),
                info: info(synth, true),
                identity: synth_identity,
            }
            .prepare(),
            super::super::HostedContinuation {
                rack: None,
                binding: binding(on_master, effect),
                info: info(effect, false),
                identity: master_identity,
            }
            .prepare(),
        ];
        let hosts = HostedInserts::bind(&after, f64::from(RATE), continuations).unwrap();
        let mut next = prepare(&after, hosts);
        assert!(next.continue_from(&mut previous, &map));
        actual.extend(play(&mut next, 40_000));

        assert_eq!(actual, expected);
        for (name, worker, expected) in [
            ("instrument", &workers[0], &expected_workers[0]),
            ("Master effect", &workers[1], &expected_workers[1]),
        ] {
            let blocks = |sink: &TraceSink| -> Vec<Vec<(u32, [u8; 3])>> {
                let blocks = sink.blocks().unwrap();
                let block = |events: &Vec<MidiEvent>| {
                    let event = |event: &MidiEvent| (event.frame_offset, event.data);
                    events.iter().map(event).collect()
                };
                blocks.iter().map(block).collect()
            };
            assert_eq!(blocks(worker), blocks(expected), "{name}");
            assert!(
                blocks(worker).len() > EDIT_AT / BLOCK_FRAMES + 100,
                "{name}"
            );
        }
        let notes = workers[0].blocks().unwrap().concat();
        let count = |status| notes.iter().filter(|event| event.data[0] == status).count();
        assert_eq!(
            (count(0x90), count(0x80)),
            (2, 2),
            "each note starts and ends once"
        );
    }

    #[test]
    fn hosted_attach_continues_held_notes_without_restarting_the_worker() {
        use crate::{Renderer, StreamingPolicy};
        use ndms_plugins::{ParameterTiming, PluginDescriptor, PluginId, PluginInfo};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let id = PluginId::Vst2(42);
        let effect_id = PluginId::Vst2(43);
        let note = json!({"pitch":60,"start":0,"length":0.004,"velocity":1.0});
        let installed = json!({
            "type":1,
            "instrument":{"kind":-1,"pluginId":id.to_string()},
            "midiClips":[{"startBeat":0,"lengthBeats":2,"active":true,"notes":[note.clone()]}],
            "sessionSlots":[{"scene":0,"lengthBeats":1,"notes":[note]}],
        });
        let mut pending = installed.clone();
        pending["instrument"]["bypassed"] = true.into();
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39,"tempo":120,
                "tracks":[installed.clone(),pending],
                "master":{"devices":[{"builtinKind":-1,"pluginId":effect_id.to_string()}]},
                "session":{"launchQuantBeats":0,"scenes":[{"name":"Synthetic"}]},
            }))
            .unwrap();
        let mut loaded = doc.manifest().clone();
        loaded["tracks"][1] = installed;
        let loaded = doc.with_manifest(loaded).unwrap();

        for session in [false, true] {
            let prepared = |doc, hosts| {
                Renderer::prepare_hosted(
                    doc,
                    RATE,
                    hosts,
                    &Default::default(),
                    StreamingPolicy::Memory,
                    [],
                )
                .unwrap()
            };
            let owner = EffectId {
                node: NodeId::Track(0),
                slot: None,
            };
            let effect = EffectId {
                node: NodeId::Master,
                slot: Some(0),
            };
            let (mut old_hosts, old_worker) = instrument(RATE).unwrap();
            let (mut old_effect, effect_worker) = processor(RATE).unwrap();
            old_effect.midi = None;
            let effect_identity = Arc::new(());
            old_effect.identity = Some(effect_identity.clone());
            old_hosts.processors.insert(effect, old_effect);
            let identity = Arc::new(());
            old_hosts.processors.get_mut(&owner).unwrap().identity = Some(identity.clone());
            let mut old = prepared(&doc, old_hosts);
            if session {
                for track in 0..2 {
                    old.queue_slot_immediate(track, 0).unwrap();
                }
            }
            old.process(&mut [[0.0; 2]; 80]);
            assert!(
                old_worker.blocks().unwrap()[0]
                    .iter()
                    .any(|event| event.data == [0x90, 60, 127])
            );

            let continuation = super::super::HostedContinuation {
                rack: None,
                binding: super::super::Binding {
                    insert: owner,
                    plugin: id,
                    rate: f64::from(RATE),
                    latency: BLOCK_FRAMES,
                },
                info: Arc::new(PluginInfo {
                    descriptor: PluginDescriptor {
                        sidechain: None,
                        instrument: true,
                        id,
                        name: "Synthetic instrument".into(),
                        vendor: None,
                        category: None,
                        version: 1,
                    },
                    sample_rate: f64::from(RATE),
                    latency_frames: 0,
                    parameter_timing: ParameterTiming::SampleOffset,
                    supports_offline_info: false,
                    instrument: true,
                    parameters: vec![],
                }),
                identity,
            };
            let mut effect_info = (*continuation.info).clone();
            effect_info.instrument = false;
            effect_info.descriptor.instrument = false;
            effect_info.descriptor.id = effect_id;
            let existing_effect = super::super::HostedContinuation {
                rack: None,
                binding: super::super::Binding {
                    insert: effect,
                    plugin: effect_id,
                    rate: f64::from(RATE),
                    latency: BLOCK_FRAMES,
                },
                info: Arc::new(effect_info),
                identity: effect_identity,
            };
            let mut next_hosts = HostedInserts::bind(
                &loaded,
                f64::from(RATE),
                vec![continuation.prepare(), existing_effect.prepare()],
            )
            .unwrap();
            let (new_host, new_worker) = processor(RATE).unwrap();
            next_hosts.processors.insert(
                EffectId {
                    node: NodeId::Track(1),
                    slot: None,
                },
                new_host,
            );
            let mut next = prepared(&loaded, next_hosts);
            assert!(next.continue_hosted_attach_from(&mut old, true));
            assert_eq!(next.position(), 80);
            assert_eq!(next.active_slot(0), session.then_some(0));
            next.process(&mut [[0.0; 2]; 128]);
            assert_eq!(effect_worker.blocks().unwrap().len(), 3);
            let old_blocks = old_worker.blocks().unwrap();
            assert_eq!(
                old_blocks.len(),
                3,
                "the original worker stopped receiving blocks"
            );
            assert_eq!(old_blocks[1][0].frame_offset, 32);
            let is_note = |data: &[u8; 3]| matches!(data[0] & 0xf0, 0x80 | 0x90);
            assert!(
                old_blocks
                    .iter()
                    .flatten()
                    .map(|event| event.data)
                    .filter(is_note)
                    .eq([[0x90, 60, 127], [0x80, 60, 0],])
            );
            assert!(
                old_blocks[1..]
                    .iter()
                    .flatten()
                    .all(|event| event.data != [0xb0, 123, 0])
            );
            let new_blocks = new_worker.blocks().unwrap();
            assert!(
                new_blocks
                    .iter()
                    .flatten()
                    .map(|event| event.data)
                    .filter(is_note)
                    .eq([[0x90, 60, 127], [0x80, 60, 0],])
            );
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum RackNotes {
        Live,
        Arrangement,
        Session,
    }

    #[test]
    fn f1669_rack_attachment_replays_held_notes_only_on_the_new_drum_worker() {
        for schedule in [RackNotes::Live, RackNotes::Arrangement, RackNotes::Session] {
            assert_rack_attachment_replays_held_notes(schedule);
        }
    }

    fn assert_rack_attachment_replays_held_notes(schedule: RackNotes) {
        use super::super::{
            Binding, PluginInfo,
            rack::{Target, bind_realtime},
        };
        use crate::{LiveMidiEvent, Renderer, StreamingPolicy};
        use ndms_plugins::{ParameterTiming, PluginDescriptor, PluginId};
        use ndms_project::ProjectDocument;
        use ndms_racks::{Chain, Child, HostedEffectAddress, Payload, RackKind, RackState};
        use serde_json::json;

        const RATE: u32 = 48_000;
        let id = PluginId::Vst2(42);
        let leaf = || Child {
            plugin_id: id.to_string(),
            ..Child::default()
        };
        let mut drum = RackState::empty(RackKind::Drum);
        drum.chains.push(Chain {
            instrument: leaf(),
            effects: vec![leaf()],
            trigger: 61,
            tune: 3,
            ..Chain::default()
        });
        let mut rack = RackState::empty(RackKind::Instrument);
        rack.chains = vec![
            Chain {
                instrument: leaf(),
                ..Chain::default()
            },
            Chain {
                instrument: Child {
                    kind: 4,
                    payload: Payload::Rack(Box::new(drum)),
                    ..Child::default()
                },
                ..Chain::default()
            },
        ];
        let (doc, reference) = ProjectDocument::new()
            .with_plugin_state(&rack.encode().unwrap())
            .unwrap();
        let mut track = json!({"type":1, "instrument":{"kind":3,"state":reference}});
        let notes =
            [60, 61].map(|pitch| json!({"pitch":pitch,"start":0,"length":0.01,"velocity":1.0}));
        match schedule {
            RackNotes::Live => {}
            RackNotes::Arrangement => {
                track["midiClips"] = json!([{
                    "startBeat":0,"lengthBeats":1,"active":true,"notes":notes,
                }]);
            }
            RackNotes::Session => {
                track["sessionSlots"] = json!([{
                    "scene":0,"lengthBeats":1,"loop":true,"notes":notes,
                }]);
            }
        }
        let doc = doc
            .with_manifest(json!({"formatVersion":39, "tempo":120, "tracks":[track]}))
            .unwrap();
        let clock = Arc::new(HostedClock::prepare(&doc, f64::from(RATE)).unwrap());
        let info = |instrument| PluginInfo {
            descriptor: PluginDescriptor {
                sidechain: None,
                instrument,
                id,
                name: "Synthetic worker".into(),
                vendor: None,
                category: None,
                version: 1,
            },
            sample_rate: f64::from(RATE),
            latency_frames: 0,
            parameter_timing: ParameterTiming::SampleOffset,
            supports_offline_info: false,
            instrument,
            parameters: vec![],
        };
        let synthetic = |instrument| TraceSink {
            plugin_info: Some(info(instrument)),
            ..Default::default()
        };
        let first = synthetic(true);
        let pad = synthetic(true);
        let effect = synthetic(false);
        let first_address = Target::Instrument(HostedInstrumentAddress {
            drum: None,
            chain: 0,
        });
        let identity = Arc::new(());
        let bind = |inserts: &mut HostedInserts, target, host, identity| {
            bind_realtime(
                inserts,
                &doc,
                &clock,
                Binding {
                    insert: EffectId {
                        node: NodeId::Track(0),
                        slot: None,
                    },
                    plugin: id,
                    rate: f64::from(RATE),
                    latency: BLOCK_FRAMES,
                },
                target,
                host,
                Some(identity),
            )
            .unwrap();
        };
        let prepare = |mut hosts: HostedInserts| {
            hosts.allow_unavailable_rack_children = true;
            Renderer::prepare_hosted(
                &doc,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let mut dry = prepare(HostedInserts::default());
        let mut first_hosts = HostedInserts::default();
        bind(
            &mut first_hosts,
            first_address,
            Host::Trace(first.clone()),
            identity.clone(),
        );
        let mut previous = prepare(first_hosts);
        assert!(previous.continue_hosted_attach_from(&mut dry, false));
        let press = |pitch| {
            LiveMidiEvent::new(event(
                0,
                MidiEventKind::NoteOn {
                    note_id: (1 << 63) + u64::from(pitch),
                    pitch,
                    velocity: 1.0,
                },
            ))
        };
        let mut block = [[0.0; 2]; BLOCK_FRAMES];
        match schedule {
            RackNotes::Live => {
                previous.queue_live_midi(&[press(60), press(61)]).unwrap();
                previous.process_live_preview(&mut block, None);
            }
            RackNotes::Arrangement => previous.process(&mut block),
            RackNotes::Session => {
                previous.queue_slot_immediate(0, 0).unwrap();
                previous.process(&mut block);
                assert_eq!(previous.active_slot(0), Some(0));
            }
        }
        assert_eq!(block, [[0.0; 2]; BLOCK_FRAMES]);

        let mut both = HostedInserts::default();
        bind(
            &mut both,
            first_address,
            Host::Pending(Arc::new(info(true))),
            identity.clone(),
        );
        bind(
            &mut both,
            Target::Instrument(HostedInstrumentAddress {
                drum: Some(1),
                chain: 0,
            }),
            Host::Trace(pad.clone()),
            Arc::new(()),
        );
        bind(
            &mut both,
            Target::Effect(HostedEffectAddress {
                drum: Some(1),
                chain: 0,
                slot: 0,
            }),
            Host::Trace(effect.clone()),
            Arc::new(()),
        );
        let mut next = prepare(both);
        assert!(next.continue_hosted_attach_from(&mut previous, schedule != RackNotes::Live));
        if schedule == RackNotes::Live {
            next.process_live_preview(&mut block, None);
            next.queue_live_midi(&[LiveMidiEvent::new(event(
                0,
                MidiEventKind::NoteOff {
                    note_id: (1 << 63) + 61,
                    pitch: 61,
                    velocity: 0,
                },
            ))])
            .unwrap();
            next.process_live_preview(&mut block, None);
        } else {
            for _ in 0..4 {
                next.process(&mut block);
            }
        }
        let attacks = first
            .blocks()
            .unwrap()
            .into_iter()
            .flatten()
            .filter(|event| event.data[0] == 0x90)
            .map(|event| event.data)
            .collect::<Vec<_>>();
        assert_eq!(attacks, [[0x90, 60, 127], [0x90, 61, 127]], "{schedule:?}");
        let pad_keys = pad
            .blocks()
            .unwrap()
            .into_iter()
            .flatten()
            .filter(|event| matches!(event.data[0], 0x90 | 0x80))
            .map(|event| event.data)
            .collect::<Vec<_>>();
        assert_eq!(pad_keys, [[0x90, 64, 127], [0x80, 64, 0]], "{schedule:?}");
        assert!(!effect.blocks().unwrap().is_empty());
    }

    #[test]
    fn hosted_attach_replays_only_keys_still_held_on_the_loading_track() {
        use crate::{LiveMidiEvent, Renderer, StreamingPolicy};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let mut track = json!({"type":1,"instrument":{"kind":-1,"pluginId":"vst2:42"}});
        let receiver = json!({"type":1,"instrument":{"kind":0},"midiFrom":0});
        let loaded = ProjectDocument::new()
            .with_manifest(
                json!({"formatVersion":39,"tempo":120,"tracks":[track.clone(),receiver.clone()]}),
            )
            .unwrap();
        track["instrument"]["bypassed"] = true.into();
        let loading = loaded
            .with_manifest(json!({"formatVersion":39,"tempo":120,"tracks":[track,receiver]}))
            .unwrap();
        let prepare = |doc, hosts| {
            Renderer::prepare_hosted(
                doc,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let mut previous = prepare(&loading, HostedInserts::default());
        let previous_notes = previous.observe_instruments().unwrap().unwrap();
        let press = |note_id, pitch, channel| {
            LiveMidiEvent::new(Event {
                channel,
                ..event(
                    0,
                    MidiEventKind::NoteOn {
                        note_id,
                        pitch,
                        velocity: 1.0,
                    },
                )
            })
            .at_graph_revision(3)
        };
        let release = |note_id, pitch, channel| {
            LiveMidiEvent::new(Event {
                channel,
                ..event(
                    0,
                    MidiEventKind::NoteOff {
                        note_id,
                        pitch,
                        velocity: 0,
                    },
                )
            })
            .at_graph_revision(3)
        };
        let held = 1 << 63;
        previous
            .queue_live_midi(&[
                press(held, 60, 1),
                press(held + 1, 61, 2),
                press(held, 60, 2),
                press(held + 2, 62, 3),
                press(held + 3, 63, 4),
                LiveMidiEvent::new(Event {
                    channel: 1,
                    ..event(
                        0,
                        MidiEventKind::PolyPressure {
                            pitch: 60,
                            value: 73,
                        },
                    )
                }),
            ])
            .unwrap();
        let mut block = [[0.0; 2]; BLOCK_FRAMES];
        previous.process_live_preview(&mut block, None);
        previous
            .queue_live_midi(&[release(held + 1, 61, 2), release(held, 60, 2)])
            .unwrap();
        previous.process_live_preview(&mut block, None);
        assert_eq!(previous_notes.sounding_notes(0), Some([0, 0]));
        assert_eq!(
            previous_notes.sounding_notes(1),
            Some([(1 << 60) | (1 << 62) | (1 << 63), 0])
        );
        previous
            .queue_live_midi(&[release(held + 2, 62, 3)])
            .unwrap();

        let (hosts, trace) = instrument(RATE).unwrap();
        let mut next = prepare(&loaded, hosts);
        let next_notes = next.observe_instruments().unwrap().unwrap();
        assert!(next.continue_hosted_attach_from(&mut previous, false));
        next.queue_live_midi(&[release(held + 3, 63, 4)]).unwrap();
        next.process_live_preview(&mut block, None);
        next.process_live_preview(&mut block, None);
        assert_eq!(
            next.continued_live_release(release(held, 60, 1), 3),
            Some(true)
        );
        next.queue_live_midi(&[release(held, 60, 1)]).unwrap();
        next.process_live_preview(&mut block, None);
        assert_eq!(next.continued_live_release(release(held, 60, 1), 3), None);
        assert_eq!(next_notes.sounding_notes(1), Some([0, 0]));
        let blocks = trace.blocks().unwrap();
        assert_eq!(blocks.len(), 3);
        assert!(
            blocks[0]
                .iter()
                .map(|e| e.data)
                .eq([[0x91, 60, 127], [0xa1, 60, 73]])
        );
        assert!(blocks[1].is_empty());
        assert!(blocks[2].iter().map(|e| e.data).eq([[0x81, 60, 0]]));
    }

    #[test]
    fn hosted_attach_keeps_prepared_midi_effect_readers_live() {
        use crate::{LiveMidiEvent, Renderer, StreamingPolicy};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let master = EffectId {
            node: NodeId::Master,
            slot: Some(0),
        };
        let prepare = |doc: &ProjectDocument, hosts| {
            Renderer::prepare_hosted(
                doc,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let play = |renderer: &mut Renderer, pitch| {
            renderer
                .queue_live_midi(&[LiveMidiEvent::new(event(
                    0,
                    MidiEventKind::NoteOn {
                        note_id: (1 << 63) + u64::from(pitch),
                        pitch,
                        velocity: 1.0,
                    },
                ))])
                .unwrap();
            renderer.process_live_preview(&mut [[0.0; 2]; BLOCK_FRAMES], None);
        };

        for attach_instrument in [false, true] {
            let mut manifest = json!({
                "formatVersion":39,"tempo":120,
                "tracks":[{
                    "type":1,"instrument":{"kind":0},
                    "midiEffects":[{"kind":5},{"kind":0}]
                }]
            });
            if attach_instrument {
                manifest["tracks"][0]["instrument"] =
                    json!({"kind":-1,"pluginId":"vst2:42","bypassed":true});
            } else {
                manifest["master"] = json!({
                    "devices":[{"builtinKind":-1,"pluginId":"vst2:42","bypassed":true}]
                });
            }
            let loading = ProjectDocument::new()
                .with_manifest(manifest.clone())
                .unwrap();
            let mut previous = prepare(&loading, HostedInserts::default());
            let previous_readers = previous.observe_midi_effects();
            play(&mut previous, 60);
            let mut scope = [0.0; 36];
            assert_eq!(previous_readers[0].observer.last_in(), 60);
            assert_eq!(previous_readers[1].observer.scope(&mut scope), 5);
            assert_eq!(scope[2], 1.0);

            let hosts = if attach_instrument {
                manifest["tracks"][0]["instrument"]["bypassed"] = false.into();
                instrument(RATE).unwrap().0
            } else {
                manifest["master"]["devices"][0]["bypassed"] = false.into();
                let (mut effect, _) = processor(RATE).unwrap();
                effect.midi = None;
                let mut hosts = HostedInserts::default();
                hosts.processors.insert(master, effect);
                hosts
            };
            let loaded = loading.with_manifest(manifest).unwrap();
            let mut next = prepare(&loaded, hosts);
            let next_readers = next.observe_midi_effects();
            assert!(next.continue_hosted_attach_from(&mut previous, false));
            assert_eq!(
                next_readers[0].observer.last_in(),
                60,
                "attach instrument {attach_instrument}"
            );
            assert_eq!(next_readers[1].observer.scope(&mut scope), 5);
            assert_eq!(scope[2], 1.0);
            play(&mut next, 64);
            assert_eq!(next_readers[0].observer.last_in(), 64);
            assert_eq!(next_readers[1].observer.scope(&mut scope), 6);
            assert_eq!(scope[2], 2.0);
        }
    }

    #[test]
    fn f2372_hosted_midi_keeps_dry_releases_and_readback_after_a_custom_fault() {
        use crate::custom::{CustomPrograms, CustomTelemetry, DIGEST_FIELD, INSTANCE_FIELD};
        use crate::routing_activity::{ActivityStripPlan, RoutingActivityPlan};
        use crate::{
            LiveMidiEvent, RenderError, Renderer, RoutingEndpointSerials, StreamingPolicy,
        };
        use ndms_custom::{Approval, Program, ProgramDigest, compiler::compile};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let bytes = compile(
            r#"
            export default device({
                kind: "midi",
                onNote(n) {
                    // Five notes in one block use up its instruction budget.
                    let x = 0;
                    for (let i = 0; i < 40; i++) {
                        for (let j = 0; j < 200; j++) x = Math.sin(x + j);
                    }
                    send({ ...n, pitch: n.pitch + 7, velocity: n.velocity + x * 0 });
                }
            });
            "#,
        )
        .unwrap();
        let digest = ProgramDigest::of(&bytes);
        let program = Program::load(&bytes, Some(Approval::for_reviewed_digest(digest))).unwrap();
        let telemetry = Arc::new(CustomTelemetry::default());
        let mut programs = CustomPrograms::default();
        programs
            .register(1, program, Default::default(), Arc::clone(&telemetry))
            .unwrap();
        let document = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{
                "type":1, "instrument":{"kind":-1,"pluginId":"vst2:42"},
                "midiEffects":[{"kind":7, INSTANCE_FIELD:1, DIGEST_FIELD:digest.to_string()}]
            }]}))
            .unwrap();
        let (hosts, sink) = instrument(RATE).unwrap();
        let mut graph = Renderer::prepare_hosted(
            &document,
            RATE,
            hosts,
            &programs,
            StreamingPolicy::Memory,
            [],
        )
        .unwrap();
        let notes = graph.observe_instruments().unwrap().unwrap();
        let serials = Arc::new(RoutingEndpointSerials::default());
        let requested = Arc::new(crate::routing_activity::RoutingActivityRequest::default());
        graph.observe_routing_activity(RoutingActivityPlan {
            requested: Arc::clone(&requested),
            master: ActivityStripPlan::default(),
            tracks: vec![ActivityStripPlan {
                boundary: Some((0, Arc::clone(&serials))),
                ..ActivityStripPlan::default()
            }],
        });
        requested.request();

        let press = |note_id, pitch| MidiEventKind::NoteOn {
            note_id,
            pitch,
            velocity: 1.0,
        };
        let mut steps = |channel, kinds: &[MidiEventKind]| {
            for &kind in kinds {
                graph
                    .queue_live_midi(&[LiveMidiEvent::new(Event {
                        channel,
                        ..event(0, kind)
                    })])
                    .unwrap();
            }
            graph.process_track_tap(
                &mut [[0.0; 2]; BLOCK_FRAMES],
                0,
                &mut [[0.0; 2]; BLOCK_FRAMES],
            )
        };

        steps(1, &[press(1, 60)]).unwrap();
        assert_eq!(notes.sounding_notes(0), Some([0, 1 << (67 - 64)]));
        let burst: [_; 5] = std::array::from_fn(|id| press(10 + id as u64, 61));
        assert!(matches!(steps(1, &burst), Err(RenderError::CustomFault)));
        let mut step = |channel, kind| steps(channel, &[kind]);
        assert_eq!(notes.sounding_notes(0), Some([0, 0]));
        let before_dry = serials.midi_output_serial();
        assert!(matches!(
            step(1, press(3, 60)),
            Err(RenderError::CustomFault)
        ));
        assert_ne!(telemetry.fault().0, 0);
        assert_eq!(notes.sounding_notes(0), Some([1 << 60, 0]));
        assert!(serials.midi_output_serial() > before_dry);

        assert!(matches!(
            step(0, press(4, 60)),
            Err(RenderError::CustomFault)
        ));
        assert!(matches!(
            step(0, MidiEventKind::AllNotesOff),
            Err(RenderError::CustomFault)
        ));
        assert_eq!(notes.sounding_notes(0), Some([1 << 60, 0]));
        assert!(matches!(
            step(
                1,
                MidiEventKind::NoteOff {
                    note_id: 3,
                    pitch: 60,
                    velocity: 27
                }
            ),
            Err(RenderError::CustomFault)
        ));
        assert_eq!(notes.sounding_notes(0), Some([0, 0]));
        let blocks = sink.blocks().unwrap();
        let messages: Vec<Vec<_>> = blocks
            .iter()
            .map(|block| block.iter().map(|event| event.data).collect())
            .collect();
        assert_eq!(
            messages,
            [
                vec![[0x91, 67, 127]],
                vec![[0x81, 67, 0]],
                vec![[0x91, 60, 127]],
                vec![[0x90, 60, 127]],
                vec![[0x80, 60, 0], [0xb0, 123, 0]],
                vec![[0x81, 60, 27]],
            ]
        );
    }

    #[test]
    fn hosted_attach_restores_sustain_and_channel_controls() {
        use crate::{LiveMidiEvent, Renderer, StreamingPolicy};
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let mut track = json!({"type":1,"instrument":{"kind":-1,"pluginId":"vst2:42"}});
        let loaded = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tempo":120,"tracks":[track.clone()]}))
            .unwrap();
        track["instrument"]["bypassed"] = true.into();
        let loading = loaded
            .with_manifest(json!({"formatVersion":39,"tempo":120,"tracks":[track]}))
            .unwrap();
        let prepare = |doc, hosts| {
            Renderer::prepare_hosted(
                doc,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let live = |channel, kind| {
            LiveMidiEvent::new(Event {
                channel,
                ..event(0, kind)
            })
        };
        let pedal = |value| MidiEventKind::ControlChange {
            controller: 64,
            value,
        };
        let addressed_pedal = |value| {
            LiveMidiEvent::addressed_controller(Event {
                channel: 0,
                ..event(0, pedal(value))
            })
        };
        let press = |channel, pitch, note_id| {
            live(
                channel,
                MidiEventKind::NoteOn {
                    note_id,
                    pitch,
                    velocity: 1.0,
                },
            )
        };
        let release = live(
            0,
            MidiEventKind::NoteOff {
                note_id: 1 << 63,
                pitch: 60,
                velocity: 27,
            },
        );

        for (release_before_attach, pedal_up_before_attach) in
            [(false, false), (true, false), (true, true)]
        {
            let mut previous = prepare(&loading, HostedInserts::default());
            let mut block = [[0.0; 2]; BLOCK_FRAMES];
            previous
                .queue_live_midi(&[
                    addressed_pedal(127),
                    live(0, pedal(127)),
                    live(0, MidiEventKind::PitchBend { value: 8193 }),
                    live(0, MidiEventKind::PitchBend { value: 8194 }),
                    live(2, MidiEventKind::ChannelPressure { value: 40 }),
                    press(0, 60, 1 << 63),
                    press(1, 61, (1 << 63) + 1),
                    press(2, 62, (1 << 63) + 2),
                    press(3, 63, (1 << 63) + 3),
                ])
                .unwrap();
            previous.process_live_preview(&mut block, None);
            previous
                .queue_live_midi(&[live(1, MidiEventKind::AllNotesOff)])
                .unwrap();
            if release_before_attach {
                previous.queue_live_midi(&[release]).unwrap();
            }
            previous.process_live_preview(&mut block, None);
            if pedal_up_before_attach {
                previous
                    .queue_live_midi(&[live(0, pedal(0)), addressed_pedal(0)])
                    .unwrap();
                previous.process_live_preview(&mut block, None);
            }

            let (hosts, sink) = instrument(RATE).unwrap();
            let mut next = prepare(&loaded, hosts);
            assert!(next.continue_hosted_attach_from(&mut previous, false));
            next.queue_live_midi(&[live(3, MidiEventKind::AllNotesOff)])
                .unwrap();
            next.process_live_preview(&mut block, None);
            if !release_before_attach {
                next.queue_live_midi(&[release]).unwrap();
            }
            next.process_live_preview(&mut block, None);
            next.queue_live_midi(&[live(0, pedal(0))]).unwrap();
            next.process_live_preview(&mut block, None);
            next.queue_live_midi(&[addressed_pedal(0)]).unwrap();
            next.process_live_preview(&mut block, None);

            let blocks = sink.blocks().unwrap();
            let data = |index: usize| {
                blocks[index]
                    .iter()
                    .map(|event| event.data)
                    .collect::<Vec<_>>()
            };
            let first = data(0);
            assert!(first.contains(&[0xe0, 2, 64]));
            assert!(!first.contains(&[0xe0, 1, 64]));
            assert!(first.contains(&[0xd2, 40, 0]));
            assert!(first.contains(&[0x92, 62, 127]));
            assert!(first.contains(&[0xb3, 123, 0]));
            assert!(!first.iter().any(|event| matches!(event[0], 0x91 | 0x93)));
            if pedal_up_before_attach {
                assert!(!first.contains(&[0xb0, 64, 127]));
                assert!(!first.contains(&[0x90, 60, 127]));
                assert!(!first.contains(&[0x80, 60, 27]));
                assert!(data(1).is_empty());
                continue;
            }

            let note_on = first
                .iter()
                .position(|event| *event == [0x90, 60, 127])
                .unwrap();
            assert!(first[..note_on].contains(&[0xb0, 64, 127]));
            if release_before_attach {
                assert!(first[note_on + 1..].contains(&[0x80, 60, 27]));
                assert!(data(1).is_empty());
            } else {
                assert!(!first.contains(&[0x80, 60, 27]));
                assert_eq!(data(1), [[0x80, 60, 27]]);
            }
            assert!(data(2).is_empty());
            assert_eq!(data(3), [[0xb0, 64, 0]]);
        }
    }

    #[test]
    fn hosted_attach_preserves_an_in_progress_strum_on_existing_midi_routes() {
        use crate::{LiveMidiEvent, Renderer, StreamingPolicy};
        use ndms_midi_effects::MidiEffectKind;
        use ndms_project::ProjectDocument;
        use serde_json::json;

        const RATE: u32 = 48_000;
        let chord = MidiEffectKind::Chord;
        let mut params: Vec<_> = (0..chord.param_count())
            .map(|index| chord.param(index).unwrap().default)
            .collect();
        params[6] = 2.0;
        let mut manifest = json!({"formatVersion":39,"tempo":120,"tracks":[{
            "type":1,"instrument":{"kind":-1,"pluginId":"vst2:42"},
            "midiEffects":[{"kind":1,"params":params}],
        }, {"type":1,"instrument":{"kind":0},"midiFrom":0}]});
        let loaded = ProjectDocument::new()
            .with_manifest(manifest.clone())
            .unwrap();
        manifest["tracks"][0]["instrument"]["bypassed"] = true.into();
        let loading = loaded.with_manifest(manifest).unwrap();
        let prepare = |doc, hosts| {
            Renderer::prepare_hosted(
                doc,
                RATE,
                hosts,
                &Default::default(),
                StreamingPolicy::Memory,
                [],
            )
            .unwrap()
        };
        let mut previous = prepare(&loading, HostedInserts::default());
        let prior_notes = previous.observe_instruments().unwrap().unwrap();
        let held = 1 << 63;
        previous
            .queue_live_midi(&[LiveMidiEvent::new(event(
                0,
                MidiEventKind::NoteOn {
                    note_id: held,
                    pitch: 60,
                    velocity: 1.0,
                },
            ))])
            .unwrap();
        let mut block = [[0.0; 2]; BLOCK_FRAMES];
        previous.process_live_preview(&mut block, None);
        assert_eq!(prior_notes.sounding_notes(1), Some([1 << 60, 0]));

        let (hosts, trace) = instrument(RATE).unwrap();
        let mut next = prepare(&loaded, hosts);
        let notes = next.observe_instruments().unwrap().unwrap();
        assert!(next.continue_hosted_attach_from(&mut previous, false));
        next.process_live_preview(&mut block, None);
        assert_eq!(notes.sounding_notes(1), Some([1 << 60, 1]));
        next.queue_live_midi(&[LiveMidiEvent::new(event(
            0,
            MidiEventKind::NoteOff {
                note_id: held,
                pitch: 60,
                velocity: 0,
            },
        ))])
        .unwrap();
        next.process_live_preview(&mut block, None);
        next.process_live_preview(&mut block, None);
        assert_eq!(notes.sounding_notes(1), Some([0, 0]));
        let blocks = trace.blocks().unwrap();
        assert!(
            blocks[0]
                .iter()
                .map(|e| (e.frame_offset, e.data))
                .eq([(0, [0x90, 60, 127]), (32, [0x90, 64, 127])])
        );
        assert!(
            blocks[1]
                .iter()
                .map(|e| e.data)
                .eq([[0x80, 60, 0], [0x80, 64, 0]])
        );
        assert!(blocks[2].is_empty());
    }

    #[test]
    fn saturated_host_packet_defers_accepted_releases_and_drops_new_switches() {
        let (mut processor, sink) = processor(48_000).unwrap();
        let mut output = [[0.0; 2]; BLOCK_FRAMES];
        processor.process(
            &mut output,
            0,
            &[event(
                0,
                MidiEventKind::NoteOn {
                    note_id: 9,
                    pitch: 60,
                    velocity: ndms_midi::normalized_velocity(100),
                },
            )],
        );
        let mut saturated = vec![
            event(
                0,
                MidiEventKind::ControlChange {
                    controller: 74,
                    value: 10
                }
            );
            MAX_MIDI_EVENTS
        ];
        saturated.push(event(
            10,
            MidiEventKind::ArticulationAction {
                action: ArticulationAction::KeyOn {
                    note_id: 6,
                    pitch: 24,
                    velocity: 100,
                },
                addressed: false,
            },
        ));
        saturated.push(event(
            12,
            MidiEventKind::NoteOff {
                note_id: 9,
                pitch: 60,
                velocity: 0,
            },
        ));
        processor.process(&mut output, 64, &saturated);
        assert!(processor.dropped_events);
        processor.process(
            &mut output,
            128,
            &[
                event(
                    0,
                    MidiEventKind::ArticulationAction {
                        action: ArticulationAction::KeyOff {
                            note_id: 6,
                            pitch: 24,
                        },
                        addressed: false,
                    },
                ),
                event(
                    0,
                    MidiEventKind::NoteOn {
                        note_id: 10,
                        pitch: 62,
                        velocity: ndms_midi::normalized_velocity(100),
                    },
                ),
            ],
        );
        let packets = sink.blocks().unwrap();
        assert_eq!(packets[1].len(), MAX_MIDI_EVENTS);
        assert!(
            packets[2]
                .iter()
                .map(|event| (event.frame_offset, event.data))
                .eq([(0, [0x80, 60, 0]), (0, [0x90, 62, 100])])
        );
    }
}
