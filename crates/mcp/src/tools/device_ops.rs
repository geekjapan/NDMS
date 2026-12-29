// SPDX-License-Identifier: AGPL-3.0-only
// Device grouping wire names adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_racks::{RackKind, grouping::Family};
use ndms_session::{DeviceKind, ProjectSession, RackEdit, Stamp, TrackId};
use serde_json::{Value, json};

use super::{index, session_error, track_id};

pub(crate) fn group(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
    plugins: Option<&crate::plugin_tools::PluginPublication>,
) -> Result<Value, String> {
    let track = owner(args)?;
    let permits = |plugin, kind| {
        plugins.is_some_and(|catalog| {
            catalog.generation == stamp.generation && catalog.permits_transfer(plugin, kind)
        })
    };
    if name == "group_devices" {
        let (kind, index) = session
            .group_approved_devices(
                stamp,
                track,
                (integer(args, "midiFirst", -1)?, integer(args, "midiCount", 0)?),
                args["withInstrument"] == true,
                (integer(args, "fxFirst", -1)?, integer(args, "fxCount", 0)?),
                permits,
            )
            .map_err(session_error)?;
        return Ok(match kind {
            RackKind::Instrument => json!({"rackType":"instrument","index":-1}),
            RackKind::Audio => json!({"rackType":"audio","index":index}),
            RackKind::Midi => json!({"rackType":"midi","index":index}),
            RackKind::Drum => unreachable!("grouping cannot produce a Drum Rack"),
        });
    }

    let family = match args["chain"].as_str() {
        Some("audio") => Family::Effect,
        Some("midi") => Family::Midi,
        Some("instrument") => Family::Instrument,
        _ => return Err("chain must be 'audio', 'midi' or 'instrument'".into()),
    };
    let index = if family == Family::Instrument {
        0
    } else {
        usize::try_from(integer(args, "index", 0)?).map_err(|_| "Invalid rack index")?
    };
    let result = session
        .ungroup_approved_rack(stamp, track, family, index, permits)
        .map_err(session_error)?;
    Ok(json!({
        "restored": result.restored,
        "macrosDropped": result.macros_dropped,
        "chainMixDropped": result.chain_mix_dropped,
    }))
}

fn owner(args: &Value) -> Result<Option<TrackId>, String> {
    if args["trackId"].as_u64() == Some(0) {
        Ok(None)
    } else {
        track_id(args).map(Some)
    }
}

fn integer(args: &Value, field: &str, default: i32) -> Result<i32, String> {
    if args[field].is_null() {
        Ok(default)
    } else {
        args[field]
            .as_i64()
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| format!("Invalid {field}"))
    }
}

pub(super) fn set_effect_rack_chain_instrument(
    args: &Value,
    session: &mut ProjectSession,
    stamp: Stamp,
) -> Result<Value, String> {
    let track = owner(args)?.unwrap_or(TrackId::MASTER);
    let kind = integer(args, "instrumentKind", -1)?;
    let chain = index(args, "chain")?;
        let Some(rack) = super::rack::Target::resolve(session, track, DeviceKind::Audio, args)?
        else {
            return Ok(json!(false));
        };
        let Ok(root) = session.rack_state(rack.root) else {
            return Ok(json!(false));
        };
        let Ok(state) = rack.select(&root) else {
            return Ok(json!(false));
        };
        if state.kind == RackKind::Midi
            || state.chains.get(chain).is_none()
            || matches!(kind, 3 | 4 | 19 | 20)
            || !ndms_instruments::REGISTRATIONS
                .iter()
                .any(|instrument| instrument.kind == kind)
        {
            return Ok(json!(false));
        }
        session
            .apply(
                stamp,
                &[rack.command(RackEdit::SetChainInstrument {
                    chain,
                    instrument_kind: kind,
                })],
            )
            .map_err(session_error)?;
        Ok(json!(true))
}
