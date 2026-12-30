// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::{Arc, Mutex};

use ndms_engine::{PreparedHostedInsert, Renderer};
use ndms_plugins::{
    ApprovedBinary, PlaybackConfig, PluginCommand, PluginControl, PluginEffect, PluginEvent,
};

use super::*;

#[derive(Clone, Copy)]
pub(in crate::plugin_host) struct LiveStart {
    rate: u32,
    frames: usize,
}

impl LiveStart {
    pub(in crate::plugin_host) fn start<const INSTRUMENT: bool>(
        self,
        worker: &TrustedWorker,
        id: PluginId,
        approval: Option<&ApprovedBinary>,
        state: Option<PluginState>,
        automatic_sleep: Option<bool>,
        editor_hold: bool,
    ) -> Result<(PluginEffect, Arc<Mutex<PluginControl>>), NotaResult> {
        let _permit = StartPermit::reserve()?;
        let config = PlaybackConfig {
            worker: worker
                .verified_path()
                .map_err(|_| NotaResult::AudioDevice)?
                .to_path_buf(),
            id,
            sample_rate: self.rate,
            initial_state: state,
            timeout: CONTROL_TIMEOUT,
        };
        let (mut control, endpoint) = match approval {
            Some(binary) => {
                ndms_plugins::start_binary_playback_for_callback(config, binary, self.frames)
            }
            None => ndms_plugins::start_playback_for_callback(config, self.frames),
        }
        .map_err(|_| NotaResult::AudioDevice)?;
        let ready = wait_for(&mut control, |event| match event {
            PluginEvent::Ready(info) => Some(
                (info.descriptor.id == id
                    && info.sample_rate == f64::from(self.rate)
                    && info.instrument == INSTRUMENT)
                    .then_some(())
                    .ok_or(NotaResult::AudioDevice),
            ),
            _ => None,
        });
        ready?;
        if automatic_sleep.is_some() || editor_hold {
            control
                .try_command(PluginCommand::SetIdlePolicy {
                    automatic_sleep,
                    editor_hold,
                })
                .map_err(|_| NotaResult::AudioDevice)?;
            wait_for(&mut control, |event| {
                matches!(event, PluginEvent::IdlePolicySet).then_some(Ok(()))
            })?;
        }
        Ok((endpoint, Arc::new(Mutex::new(control))))
    }
}

fn wait_for(
    control: &mut PluginControl,
    matches: impl Fn(PluginEvent) -> Option<Result<(), NotaResult>>,
) -> Result<(), NotaResult> {
    let deadline = Instant::now() + CONTROL_TIMEOUT;
    loop {
        if let Some(event) = control.poll_event() {
            if let PluginEvent::Failed(_) | PluginEvent::CommandRejected(_) = event {
                return Err(NotaResult::AudioDevice);
            }
            if let Some(result) = matches(event) {
                return result;
            }
        }
        if Instant::now() >= deadline {
            return Err(NotaResult::AudioDevice);
        }
        thread::sleep(Duration::from_millis(1));
    }
}

impl Runtime {
    #[expect(
        clippy::too_many_arguments,
        reason = "live host needs the project sources and negotiated device period"
    )]
    pub(crate) fn prepare_live(
        &mut self,
        document: &ProjectDocument,
        routing: &RoutingIdentities,
        tracks: &[i32],
        custom: &CustomPrograms,
        freeze: &FreezeState,
        rate: u32,
        callback_frames: Option<u32>,
    ) -> Result<Option<Renderer>, NotaResult> {
        let mut inserts = Vec::new();
        let mut workers = 0;
        let mut start = || {
            let frames = callback_frames.ok_or(NotaResult::AudioDevice)? as usize;
            if workers >= MAX_NODES {
                return Err(NotaResult::InvalidArg);
            }
            workers += 1;
            Ok(LiveStart { rate, frames })
        };
        let playing = |node| needs_host(node, tracks, freeze);
        for (id, node, index) in
            keys(document, routing, tracks).filter(|(_, node, _)| playing(*node))
        {
            let Some(instance) = self.nodes.get_mut(&id) else {
                continue;
            };
            let row = slot(document.manifest(), node, index);
            if !instance.source.matches(row) || row["bypassed"] == true {
                continue;
            }
            let State::Ready(control) = &mut instance.state else {
                return Err(NotaResult::AudioDevice);
            };
            if instance.editor_open {
                return Err(NotaResult::AudioDevice);
            }
            let selection = start()?;
            let automatic_sleep = (!matches!(instance.source.id(), PluginId::Vst2(_))
                && self
                    .sleep
                    .get(&id)
                    .is_some_and(|flag| flag.load(Ordering::Relaxed)))
            .then_some(false);
            let state = control.save_state().map_err(|_| NotaResult::AudioDevice)?;
            let (endpoint, control) = selection.start::<false>(
                instance.source.worker(),
                instance.source.id(),
                match &instance.source {
                    Source::Stock(_) => None,
                    Source::Binary(grant) => Some(&grant.binary),
                },
                Some(state),
                automatic_sleep,
                false,
            )?;
            inserts.push(
                PreparedHostedInsert::new(node, index, endpoint, control)
                    .map_err(|_| NotaResult::InvalidArg)?,
            );
        }
        let effect_ids: Vec<_> = self.rack_effect_ids().map(|id| id.to_string()).collect();
        let effect_keys = effect_ids
            .iter()
            .flat_map(|id| rack_keys(routing, tracks, id))
            .filter(|(node, ..)| playing(*node));
        let effects = self.prepare_rack_effects(
            document,
            tracks,
            effect_keys,
            |node, rack_slot, address, id, bytes, editor_hold| {
                let start = start()?;
                let (endpoint, control) = if id == PluginId::AppleLowPass {
                    if bytes.len() > PluginState::MAX_BYTES {
                        return Err(NotaResult::InvalidArg);
                    }
                    let worker = self.worker.as_ref().ok_or(NotaResult::AudioDevice)?;
                    let state = parse_live_state(id, bytes)?;
                    start.start::<false>(worker, id, None, state, None, editor_hold)?
                } else {
                    self.rack_effect.start_live(start, id, bytes, editor_hold)?
                };
                PreparedHostedInsert::new_rack_effect(node, rack_slot, address, endpoint, control)
                    .map_err(|_| NotaResult::InvalidArg)
            },
        )?;
        inserts.extend(effects);
        let instruments = self.prepare_rack_instruments(
            document,
            routing,
            tracks,
            freeze,
            |track, address, id, bytes| {
                let (endpoint, control) =
                    self.rack_instrument
                        .start_live(start()?, id, bytes, false)?;
                PreparedHostedInsert::new_rack_instrument(track, address, endpoint, control)
                    .map_err(|_| NotaResult::InvalidArg)
            },
        )?;
        inserts.extend(instruments);
        if inserts.is_empty() {
            return Ok(None);
        }
        Renderer::prepare_with_hosted_and_frozen(
            document,
            rate,
            inserts,
            custom,
            StreamingPolicy::Memory,
            freeze.for_mix(document, rate, tracks)?,
        )
        .map(Some)
        .map_err(|_| NotaResult::InvalidArg)
    }
}

pub(in crate::plugin_host) fn parse_live_state(
    id: PluginId,
    bytes: &[u8],
) -> Result<Option<PluginState>, NotaResult> {
    (!bytes.is_empty())
        .then(|| PluginState::from_bytes(id, bytes.to_vec()))
        .transpose()
        .map_err(|_| NotaResult::InvalidArg)
}
