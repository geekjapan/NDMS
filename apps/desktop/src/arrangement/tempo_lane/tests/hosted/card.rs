// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::midi_monitor::hosted::{Device, ParameterReading, Surface};
use ndms_plugins::{ParameterInfo, ParameterTiming, PluginDescriptor, PluginInfo};
use std::collections::HashMap;

pub(super) struct Fixture {
    device: Device,
    info: PluginInfo,
    readings: HashMap<u32, Option<ParameterReading>>,
}

impl Fixture {
    fn new(session: &ProjectSession, kind: DeviceKind) -> Self {
        let track = session.track_id(0).unwrap();
        let instrument = kind == DeviceKind::Instrument;
        Self {
            device: Device {
                generation: session.stamp().generation,
                track,
                id: session.device_id(track, kind, 0).unwrap(),
                plugin: PLUGIN,
            },
            info: PluginInfo {
                descriptor: PluginDescriptor {
                    sidechain: None,
                    instrument,
                    id: PLUGIN,
                    name: "Fixture".into(),
                    vendor: None,
                    category: None,
                    version: 1,
                },
                sample_rate: 48000.,
                latency_frames: 0,
                parameter_timing: ParameterTiming::BlockStart,
                supports_offline_info: false,
                instrument,
                parameters: [(0, "Tone"), (1, "Tone A"), (2, "Tone B"), (2, "Tone C")]
                    .into_iter()
                    .map(|(id, name)| ParameterInfo {
                        id,
                        name: name.into(),
                        min: 0.,
                        max: 10.,
                        default: 5.,
                    })
                    .collect(),
            },
            readings: [(0, 7.), (1, f32::NAN), (2, 5.)]
                .map(|(id, value)| (id, Some(ParameterReading { value, text: None })))
                .into(),
        }
    }

    pub(super) fn surface(&self) -> Surface<'_> {
        Surface {
            device: self.device,
            info: &self.info,
            readings: &self.readings,
        }
    }
}

#[test]
fn approved_card_can_show_only_its_readable_unique_parameters_until_closed() {
    for (kind, title) in [
        (DeviceKind::Instrument, "Instrument · Fixture"),
        (DeviceKind::Audio, "Audio FX 1 · Fixture"),
    ] {
        let mut panel = Panel::new();
        panel.effects.clear();
        panel.card = Some(Fixture::new(panel.ui.session(), kind));
        let filtered = panel.filter_device("Channel", title, "tON");
        assert!(visible(&filtered, "Tone · 0"));
        for excluded in ["Tone A · 1", "Tone B · 2", "Tone C · 2"] {
            assert!(!visible(&filtered, excluded));
        }
        panel.select("Tone · 0");
        let at = panel.find("Channel automation · Tone");
        panel.double_click(at);
        panel.card = None;
        panel.find("Channel automation · Unavailable");
        panel.double_click(at);
        assert!(!panel.ui.session().can_undo());
        panel.select("Channel automation destination");
        assert!(!visible(&panel.frame(vec![]), title));
        panel.select("Pan");
        panel.find("Channel automation · Pan");
    }
}

#[test]
fn card_rejects_stale_session_and_mismatched_binary_identity() {
    for stale in [true, false] {
        let mut panel = Panel::new();
        let mut card = Fixture::new(panel.ui.session(), DeviceKind::Instrument);
        if stale {
            card.device.generation += 1;
        } else {
            card.info.descriptor.id = PluginId::Vst2(17);
        }
        panel.card = Some(card);
        panel.select("Channel automation destination");
        assert!(!visible(&panel.frame(vec![]), "Instrument · Fixture"));
    }
}

#[test]
fn an_active_effect_can_start_a_range_at_its_own_approved_card_reading() {
    let mut panel = Panel::new();
    panel.card = Some(Fixture::new(panel.ui.session(), DeviceKind::Audio));
    panel.effects[0] = ApprovedHostedAutomation::new(
        HostedEffect::Track(panel.device()),
        PLUGIN,
        "Test effect".into(),
        48000,
        true,
        vec![(0, "Tone".into())],
    )
    .unwrap();
    panel.filter("Channel", "Tone");
    panel.select("Tone · 0");
    let at = panel.find("Channel automation · Tone");
    panel.lift_range(at);
    let manifest = panel.ui.session().document().manifest();
    let points = manifest["tracks"][0]["automation"][0]["points"]
        .as_array()
        .unwrap();
    assert_eq!(points.len(), 4);
    assert_eq!(points[0]["value"], 0.7);
    assert!(points[1]["value"].as_f64().unwrap() > 0.7);
    assert_eq!(points[3]["value"], 0.7);
}

#[test]
fn f0988_instrument_focus_edits_curves_and_losing_the_worker_cancels_a_drag() {
    let mut panel = Panel::with_manifest(|manifest| {
        manifest["tracks"][0]["instrument"]["bypassed"] = json!(false);
    });
    let card = Fixture::new(panel.ui.session(), DeviceKind::Instrument);
    let device = card.device.id;
    let track = card.device.track;
    panel.card = Some(card);
    panel.instrument = Some(crate::playback::HostedAutomation::Instrument {
        device,
        plugin: PLUGIN,
        name: "Synth".into(),
        sample_rate: 48000,
        sample_offsets: true,
        parameters: vec![(0, "Tone".into()), (7, "Shape".into())].into(),
    });
    let focus = crate::devices_editor::HostedFocus {
        stamp: panel.ui.session().stamp(),
        track,
        device,
        plugin: PLUGIN,
        parameter: 0,
        name: "Tone".into(),
        normalized: 0.7,
    };
    let ws = panel.ui.app.workspace.as_mut().unwrap();
    assert!(ws.arrangement.reveal_hosted_control(&ws.session, focus));
    let canvas = rect(&panel.frame(vec![]), "Channel automation · Tone");
    let at = |beat: f32| {
        pos2(
            canvas.left() + 48. * beat,
            canvas.center().y + (2. - beat) * 12.,
        )
    };
    panel.double_click(at(1.));
    panel.double_click(at(3.));
    let straight = panel.ui.session().document().manifest().clone();
    let lane = &straight["tracks"][0]["automation"][0];
    assert_eq!(lane["pluginParamId"], "vst2-p0");
    assert_eq!(lane["deviceIndex"], -1);
    assert_eq!(lane["points"].as_array().unwrap().len(), 2);
    panel.drag(at(2.), at(2.) - vec2(0., 10.), Modifiers::ALT);
    let bent = panel.ui.session().document().manifest().clone();
    assert!(
        bent["tracks"][0]["automation"][0]["points"][0]["curve"]
            .as_f64()
            .unwrap()
            > 0.
    );
    panel.ui.app.dispatch(Action::Undo, &panel.ui.ctx);
    assert_eq!(panel.ui.session().document().manifest(), &straight);
    panel.ui.app.dispatch(Action::Redo, &panel.ui.ctx);
    assert_eq!(panel.ui.session().document().manifest(), &bent);

    panel.ui.time += 1.;
    panel.frame(vec![
        Event::PointerMoved(at(1.)),
        pointer(at(1.), PointerButton::Primary, true, Modifiers::NONE),
    ]);
    panel.frame(vec![Event::PointerMoved(at(2.))]);
    let worker = panel.instrument.take();
    panel.frame(vec![pointer(
        at(2.),
        PointerButton::Primary,
        false,
        Modifiers::NONE,
    )]);
    panel.double_click(at(1.));
    assert_eq!(panel.ui.session().document().manifest(), &bent);
    panel.instrument = worker;
    panel.card = None;
    panel.select("Channel automation destination");
    panel.select("Instrument · Tone · 0, automated");
    // The picker stands inside the lane (ArrangementView.AutoEditor.cs:96), so let its closed
    // popup repaint away before double-clicking where the list lay.
    panel.frame(vec![]);
    panel.double_click(at(1.));
    let after = &panel.ui.session().document().manifest()["tracks"][0]["automation"];
    assert_eq!(after.as_array().unwrap().len(), 1);
    assert_eq!(after[0]["points"].as_array().unwrap().len(), 1);
    assert_eq!(after[0]["points"][0]["beat"], 3.);
}
