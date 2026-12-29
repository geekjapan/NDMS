// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::rack::{
    instrument_name, instrument_param_count, instrument_param_default, instrument_param_id,
    instrument_param_name, instrument_param_value, set_instrument_param,
};

fn child(rack: &RackState, chain: i32) -> Option<&Child> {
    Some(&at(&rack.chains, chain)?.instrument)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_kind(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> i32 {
    read(e, t, host, -2, |rack| {
        Some(at(&rack.chains, chain)?.instrument_kind())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_name(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> *const c_char {
    super::plugin::read_instrument(
        e,
        t,
        host,
        chain,
        c"".as_ptr(),
        |child| Some(string_pointer(instrument_name(child))),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |node| Some(string_pointer(&node.info().descriptor.name)),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_plugin_id(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> *const c_char {
    read(e, t, host, c"".as_ptr(), |rack| {
        Some(string_pointer(&child(rack, chain)?.plugin_id))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_param_count(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
) -> i32 {
    super::plugin::read_instrument(
        e,
        t,
        host,
        chain,
        0,
        |child| Some(instrument_param_count(child)),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |node| i32::try_from(node.info().parameters.len()).ok(),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_param_name(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    param: i32,
) -> *const c_char {
    super::plugin::read_instrument(
        e,
        t,
        host,
        chain,
        c"".as_ptr(),
        |child| instrument_param_name(child, param).map(string_pointer),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |node| {
            Some(string_pointer(
                &node
                    .info()
                    .parameters
                    .get(usize::try_from(param).ok()?)?
                    .name,
            ))
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_param_id(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    param: i32,
) -> *const c_char {
    super::plugin::read_instrument(
        e,
        t,
        host,
        chain,
        c"".as_ptr(),
        |child| instrument_param_id(child, param).map(string_pointer),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |node| {
            Some(string_pointer(
                &node
                    .info()
                    .parameters
                    .get(usize::try_from(param).ok()?)?
                    .id
                    .to_string(),
            ))
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_param_get(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    param: i32,
) -> f32 {
    super::plugin::read_instrument(
        e,
        t,
        host,
        chain,
        0.0,
        |child| instrument_param_value(child, param),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |node| {
            let parameter = node
                .info()
                .parameters
                .get(usize::try_from(param).ok()?)?
                .clone();
            Some(crate::plugin_host::normalized_stock_value(
                node.parameter(parameter.id).ok()?,
                &parameter,
            ))
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_param_default(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    param: i32,
) -> f32 {
    super::plugin::read_instrument(
        e,
        t,
        host,
        chain,
        0.0,
        |child| instrument_param_default(child, param),
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |node| {
            let parameter = node.info().parameters.get(usize::try_from(param).ok()?)?;
            Some(crate::plugin_host::normalized_stock_value(
                parameter.default,
                parameter,
            ))
        },
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_instrument_param_set(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    param: i32,
    value: f32,
) {
    access(e, (), (), |engine| {
        if super::plugin::set_instrument_parameter(engine, t, host, chain, param, value).is_none() {
            let _ = edit_rack_with_manifest(engine, t, host, false, |rack, manifest, owner| {
                let child = &mut at_mut(&mut rack.chains, chain)?.instrument;
                set_instrument_param(child, param, value)?;
                links::CvTarget::Child {
                    host,
                    chain: chain as usize,
                    slot: -1,
                }
                .set_base(manifest, owner, param as usize, value.clamp(0.0, 1.0));
                Ok(())
            });
        }
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_set_chain_instrument(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    kind: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        crate::rack::edit_rack_with_routing(
            engine,
            t,
            host,
            |rack, manifest, owner| {
                if kind < 0 {
                    return Err(INVALID);
                }
                let instrument = if rack.kind == RackKind::Audio {
                    if matches!(kind, 3 | 4 | 19 | 20) {
                        return Err(INVALID);
                    }
                    child_instrument(kind)?
                } else {
                    chain_instrument(rack, host, kind)?
                };
                let c = at_mut(&mut rack.chains, chain)?;
                if c.instrument.payload.rack().is_some() {
                    return Err(INVALID);
                }
                let bus = match owner {
                    links::LinkOwner::Track(index) => &mut manifest["tracks"][index],
                    links::LinkOwner::Master => &mut manifest["master"],
                };
                if let Some(routes) = bus["nestedSidechains"].as_array_mut() {
                    routes.retain(|route| {
                        !(route["host"].as_i64() == Some(i64::from(host))
                            && route["chain"].as_i64() == Some(i64::from(chain))
                            && route["slot"].as_i64() == Some(-1))
                    });
                }
                rack.replace_chain_instrument(index(chain)?, instrument)
                    .map_err(|_| INVALID)?;
                Ok(1)
            },
            |ids, _| ids.replace_instrument(t, Some((host, chain))),
        )
        .unwrap_or(0)
    })
}

/// # Safety
/// If supplied, out points to capacity writable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_instrument_get_state(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    out: *mut u8,
    cap: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        {
            use crate::plugin_host::rack_editor::{Target, capture_leaf};
            capture_leaf(
                engine,
                Target {
                    track: t,
                    host,
                    chain,
                    slot: None,
                },
            );
        }
        let Ok(rack) = read_rack(engine, t, host) else {
            return 0;
        };
        child(&rack, chain).map_or(0, |child| unsafe {
            crate::rack::instrument_state_copy(child, out, cap)
        })
    })
}

/// # Safety
/// A positive size requires that data point to that many readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_instrument_set_state_undoable(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    data: *const u8,
    size: i32,
) -> i32 {
    let Some(bytes) = (unsafe { crate::rack::state_input(data, size) }) else {
        return 0;
    };
    access(e, 0, 0, |engine| {
        if let Some(result) = super::plugin::restore_instrument_state(engine, t, host, chain, bytes)
        {
            return i32::from(result.is_ok());
        }
        let document = engine.document().clone();
        edit_rack(engine, t, host, true, |rack| {
            let chain = at_mut(&mut rack.chains, chain)?;
            crate::rack::replace_instrument_state(&document, chain, bytes)?;
            Ok(1)
        })
        .unwrap_or(0)
    })
}

/// # Safety
/// The path must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_add_sampler_chain(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    path: *const c_char,
    root: i32,
    looping: i32,
) -> i32 {
    edit(e, t, host, true, -1, |r| {
        if !matches!(r.kind, RackKind::Instrument | RackKind::Drum)
            || r.chains.len() >= chain_limit(r.kind)
            || path.is_null()
        {
            return Err(INVALID);
        }
        let path = unsafe { text_or_empty(path)? };
        let sampler = crate::rack::load_sample(std::path::Path::new(path), root, looping != 0)?;
        let index = r.chains.len() as i32;
        r.chains.push(Chain {
            instrument: child_instrument(1)?,
            sampler: Some(sampler),
            ..Chain::default()
        });
        Ok(index)
    })
}

/// # Safety
/// The path must be a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_set_chain_sampler_sample(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    path: *const c_char,
    root: i32,
) -> i32 {
    edit(e, t, host, true, 0, |r| {
        if !matches!(r.kind, RackKind::Instrument | RackKind::Drum) || path.is_null() {
            return Err(INVALID);
        }
        let path = unsafe { text_or_empty(path)? };
        let chain = at_mut(&mut r.chains, chain)?;
        let sample = crate::rack::load_sample(std::path::Path::new(path), root, false)?;
        if chain.instrument.kind != 1 {
            return Err(INVALID);
        }
        chain.sampler = Some(sample);
        Ok(1)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_set_chain_sampler_root(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    root: i32,
) -> i32 {
    use ndms_racks::EmbeddedSample;
    edit(e, t, host, true, 0, |r| {
        let c = at_mut(&mut r.chains, chain)?;
        if c.instrument.kind != 1 {
            return Err(INVALID);
        }
        let sampler = c.sampler.get_or_insert(EmbeddedSample {
            root: 60,
            loop_enabled: false,
            channels: 0,
            frames: 0,
            sample_rate: 44_100.,
            samples: Vec::new(),
        });
        sampler.root = root.clamp(0, 127);
        Ok(1)
    })
}

/// # Safety
/// A non-null aligned output points to writable storage for one sampler-info record.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_sampler_info(
    e: *const NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    out: *mut crate::rack::NotaRackSamplerInfo,
) -> i32 {
    if out.is_null() || !out.is_aligned() {
        return 0;
    }
    access(e, 0, 0, |engine| {
        let Ok(rack) = crate::rack::read_rack(engine, t, host) else {
            return 0;
        };
        let Some(info) = at(&rack.chains, chain)
            .and_then(|chain| crate::rack::sampler_info(chain, &mut engine.rack_sampler_assets))
        else {
            return 0;
        };
        unsafe { ptr::write(out, info) };
        1
    })
}

/// # Safety
/// A positive size requires that before point to that many readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_rackdev_chain_instrument_record_state_undo(
    e: *mut NotaEngine,
    t: i32,
    host: i32,
    chain: i32,
    before: *const u8,
    size: i32,
) -> i32 {
    let Some(before) = (unsafe { crate::rack::state_input(before, size) }) else {
        return 0;
    };
    access(e, 0, 0, |engine| {
        i32::from(crate::rack::record_instrument_before(engine, t, host, chain, before).is_ok())
    })
}
