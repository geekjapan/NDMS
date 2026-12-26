// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::Mutex;

use ndms_engine::{
    HostedOfflineRenderer, NodeId, PreparedOfflineHostedInsert, PreparedOfflineRackEffect,
    StreamingPolicy,
};
use ndms_plugins::{PluginHost, ProcessingObserver};
use ndms_project::ProjectDocument;
use ndms_racks::{Chain, Child, HostedEffectAddress, RackKind, RackState};
use serde_json::json;

#[cfg(not(target_os = "macos"))]
use crate::plugin_host::rack_diagnostic_host as diagnostic_host;
#[cfg(target_os = "macos")]
use crate::plugin_host::stock_diagnostic_host as diagnostic_host;

const RATE: u32 = 48_000;
const BLOCK: usize = 128;
const SETTLE_BLOCKS: usize = 160;
static RUNNING: Mutex<()> = Mutex::new(());

pub(super) fn run(catalog_index: i32) -> Result<(), i32> {
    let _running = RUNNING.try_lock().map_err(|_| 19)?;
    let (audio, audio_probe) = monitored_host(catalog_index).ok_or(19)?;
    let (group, group_probe) = monitored_host(catalog_index).ok_or(19)?;
    let id = audio.info().descriptor.id;
    if group.info().descriptor.id != id {
        return Err(19);
    }
    let device = json!({"builtinKind":-1,"pluginId":id.to_string()});
    let document = ProjectDocument::new()
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":0,"groupId":1,"devices":[device.clone()]},
            {"type":3,"devices":[device]}
        ]}))
        .map_err(|_| 19)?;
    let inserts = vec![
        PreparedOfflineHostedInsert::new(NodeId::Track(0), 0, audio).map_err(|_| 19)?,
        PreparedOfflineHostedInsert::new(NodeId::Track(1), 0, group).map_err(|_| 19)?,
    ];
    let mut graph = HostedOfflineRenderer::prepare(&document, RATE, inserts).map_err(|_| 19)?;
    silence(&mut graph).ok_or(20)?;
    if !settled(&audio_probe) || !settled(&group_probe) {
        return Err(20);
    }
    keep_awake(&mut graph, &audio_probe, &group_probe).ok_or(21)?;
    silence(&mut graph)
        .filter(|_| settled(&audio_probe))
        .ok_or(23)?;
    keep_awake(&mut graph, &group_probe, &audio_probe).ok_or(24)?;
    silence(&mut graph)
        .filter(|_| settled(&group_probe))
        .ok_or(26)?;
    drop(graph);

    let (worker, probe) = monitored_host(catalog_index).ok_or(28)?;
    if worker.info().descriptor.id != id {
        return Err(28);
    }
    let mut rack = RackState::empty(RackKind::Audio);
    rack.chains.push(Chain {
        effects: vec![Child {
            plugin_id: id.to_string(),
            ..Child::default()
        }],
        ..Chain::default()
    });
    let document = ProjectDocument::new();
    let (document, state) = document
        .with_plugin_state(&rack.encode().map_err(|_| 27)?)
        .map_err(|_| 27)?;
    let document = document
        .with_manifest(json!({"formatVersion":39,"tracks":[
            {"type":0,"devices":[{"builtinKind":5,"state":state}]}
        ]}))
        .map_err(|_| 27)?;
    let child = PreparedOfflineRackEffect::new(
        NodeId::Track(0),
        Some(0),
        HostedEffectAddress {
            drum: None,
            chain: 0,
            slot: 0,
        },
        worker,
    )
    .map_err(|_| 28)?;
    let mut graph = HostedOfflineRenderer::prepare_with_rack_effects(
        &document,
        RATE,
        vec![],
        vec![child],
        &Default::default(),
        StreamingPolicy::Memory,
    )
    .map_err(|_| 29)?;
    silence(&mut graph).filter(|_| settled(&probe)).ok_or(30)?;
    let initial = probe.status().native_blocks;
    probe.set_editor_held(true);
    silence(&mut graph)
        .filter(|_| advanced(&probe, initial))
        .ok_or(32)?;
    probe.set_editor_held(false);
    silence(&mut graph).filter(|_| settled(&probe)).ok_or(33)?;
    Ok(())
}

fn monitored_host(catalog_index: i32) -> Option<(PluginHost, ProcessingObserver)> {
    let mut host = diagnostic_host(catalog_index)?;
    host.set_automatic_sleep(true).ok()?;
    let observer = host.observe_processing().ok()?;
    Some((host, observer))
}

fn silence(graph: &mut HostedOfflineRenderer) -> Option<()> {
    let mut frames = [[0.0; 2]; BLOCK];
    for _ in 0..SETTLE_BLOCKS {
        graph.process(&mut frames).ok()?;
        if frames.iter().any(|frame| *frame != [0.0; 2]) {
            return None;
        }
    }
    Some(())
}

fn settled(probe: &ProcessingObserver) -> bool {
    let status = probe.status();
    status.automatic && !status.held_by_editor && status.idle && status.native_blocks > 0
}

fn advanced(probe: &ProcessingObserver, initial: u64) -> bool {
    let status = probe.status();
    status.automatic
        && status.held_by_editor
        && !status.idle
        && status.native_blocks == initial + (SETTLE_BLOCKS * 2) as u64
}

fn keep_awake(
    graph: &mut HostedOfflineRenderer,
    awake: &ProcessingObserver,
    asleep: &ProcessingObserver,
) -> Option<()> {
    let initial = awake.status().native_blocks;
    let idle = asleep.status().native_blocks;
    awake.set_editor_held(true);
    silence(graph)?;
    let correct =
        advanced(awake, initial) && settled(asleep) && asleep.status().native_blocks == idle;
    awake.set_editor_held(false);
    correct.then_some(())
}
