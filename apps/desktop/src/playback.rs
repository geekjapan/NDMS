// SPDX-License-Identifier: AGPL-3.0-only

use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{self, Context, RichText, Ui};
use ndms_engine::Renderer;
use ndms_io::{AudioDeviceInfo, DeviceInventory, Output, OutputSettings};
use ndms_realtime::{GraphStamp, Snapshot};
use ndms_session::ProjectSession;
use ndms_transport::TempoMap;

use crate::theme::*;

type GraphResult = (GraphStamp, Result<Renderer, String>);

#[derive(Default)]
pub struct Playback {
    output: Option<Output>,
    settings: OutputSettings,
    pending: Option<mpsc::Receiver<GraphResult>>,
    pub beat: f64,
    pub playing: bool,
    pub peak: [f32; 2],
    pub error: Option<String>,
    pub preparing: bool,
}

impl Playback {
    pub fn settings(&self) -> &OutputSettings {
        &self.settings
    }

    pub fn connect(
        &mut self,
        session: &ProjectSession,
        settings: OutputSettings,
    ) -> Result<(), String> {
        let stamp = stamp(session);
        let document = session.document();
        if let Some(output) = &mut self.output {
            let config = output.reconnect(document, stamp, &settings);
            if let Err(error) = config {
                let error = error.to_string();
                if output.status().needs_reconnect {
                    self.playing = false;
                    self.peak = [0.0; 2];
                }
                self.error = Some(error.clone());
                return Err(error);
            }
        } else {
            let output =
                Output::open(document, stamp, &settings).map_err(|error| error.to_string())?;
            self.output = Some(output);
        }
        self.settings = settings;
        self.playing = false;
        self.error = None;
        self.pending = None;
        self.preparing = false;
        Ok(())
    }

    pub fn play(
        &mut self,
        session: &ProjectSession,
        tempo: &TempoMap,
        end_beat: f64,
    ) -> Result<(), String> {
        if self.preparing {
            return Err("The updated playback graph is still loading.".into());
        }
        if self
            .output
            .as_ref()
            .is_none_or(|output| output.status().needs_reconnect)
        {
            self.connect(session, self.settings.clone())?;
        }
        let output = self.output.as_mut().expect("output connected");
        if end_beat > 0.0 && self.beat >= end_beat {
            self.beat = 0.0;
        }
        let frame = tempo.beat_to_frame(self.beat, output.sample_rate());
        output.control().seek(frame);
        output.control().play();
        self.error = None;
        self.playing = true;
        Ok(())
    }

    pub fn pause(&mut self, tempo: &TempoMap) {
        if let Some(output) = &mut self.output {
            let snapshot = output.control().snapshot();
            if snapshot.playing {
                self.beat = tempo.frame_to_beat(snapshot.position, snapshot.sample_rate);
            }
            let frame = tempo.beat_to_frame(self.beat, output.sample_rate());
            output.control().stop();
            output.control().seek(frame);
        }
        self.playing = false;
        self.peak = [0.0; 2];
    }

    pub fn stop(&mut self) {
        if let Some(output) = &mut self.output {
            output.control().stop();
        }
        self.playing = false;
        self.peak = [0.0; 2];
        self.beat = 0.0;
    }

    pub fn seek(&mut self, beat: f64, tempo: &TempoMap) {
        self.beat = beat.clamp(0.0, 1.0e9);
        if let Some(output) = &mut self.output {
            let frame = tempo.beat_to_frame(self.beat, output.sample_rate());
            output.control().seek(frame);
        }
    }

    pub fn replace_project(&mut self) {
        self.stop();
        self.output = None;
        self.pending = None;
        self.preparing = false;
        self.error = None;
    }

    pub fn update_graph(&mut self, ctx: &Context, session: &ProjectSession) {
        let Some(output) = &self.output else { return };
        let rate = output.sample_rate();
        let doc = session.document().clone();
        let stamp = stamp(session);
        let (sender, incoming) = mpsc::channel();
        let ctx = ctx.clone();
        self.pending = Some(incoming);
        self.preparing = true;
        std::thread::spawn(move || {
            let result = Renderer::prepare(&doc, rate).map_err(|error| error.to_string());
            if sender.send((stamp, result)).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub fn tick(&mut self, ctx: &Context, tempo: &TempoMap, end_beat: f64) {
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok((stamp, result)) => {
                    self.pending = None;
                    self.preparing = false;
                    if let Some(output) = &mut self.output {
                        output.control().reclaim();
                        let published = result.and_then(|renderer| {
                            output
                                .control()
                                .publish(stamp, renderer)
                                .map_err(|error| error.to_string())
                        });
                        if let Err(error) = published {
                            self.stop();
                            self.output = None;
                            self.error = Some(error);
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.pending = None;
                    self.preparing = false;
                    self.stop();
                    self.output = None;
                    self.error = Some("Playback preparation did not finish.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }

        let Some(output) = &mut self.output else {
            return;
        };
        output.control().reclaim();
        let status = output.status();
        let Snapshot {
            playing,
            position,
            sample_rate,
            peak,
            faulted,
            ..
        } = output.control().snapshot();
        if status.needs_reconnect || faulted {
            if self.playing || self.error.is_none() {
                self.error = Some(status.problem.map_or_else(
                    || "Audio processing stopped.".into(),
                    |problem| {
                        format!(
                            "Audio output stopped ({problem:?}). Reconnect the device to continue."
                        )
                    },
                ));
            }
            self.playing = false;
            self.peak = [0.0; 2];
        } else if self.playing {
            if playing {
                self.beat = tempo.frame_to_beat(position, sample_rate);
                self.peak = peak;
                if end_beat > 0.0 && self.beat >= end_beat {
                    self.stop();
                    self.seek(end_beat, tempo);
                }
            }
            ctx.request_repaint_after(Duration::from_millis(32));
        } else {
            ctx.request_repaint_after(Duration::from_millis(400));
        }
    }

    pub fn summary(&self) -> String {
        self.output.as_ref().map_or_else(
            || "Audio disconnected".to_owned(),
            |output| {
                let cfg = output.config();
                if output.status().needs_reconnect {
                    return "Audio needs reconnect".to_owned();
                }
                format!(
                    "{}  ·  {}  ·  {}/{}",
                    cfg.device_name,
                    sample_rate(cfg.sample_rate),
                    cfg.pair.left + 1,
                    cfg.pair.right + 1
                )
            },
        )
    }

    pub fn device_details(&self, ui: &mut Ui) {
        let Some(output) = &self.output else {
            ui.label(secondary(
                "Connect an output to see the negotiated stream settings.",
            ));
            return;
        };
        let cfg = output.config();
        let status = output.status();
        let frames = |value: Option<u32>| {
            value.map_or("Unknown".to_owned(), |frames| format!("{frames} frames"))
        };
        egui::Grid::new("output-settings-live")
            .num_columns(2)
            .spacing([18.0, 7.0])
            .show(ui, |ui| {
                for (label, value) in [
                    ("Device", cfg.device_name.clone()),
                    ("Sample rate", sample_rate(cfg.sample_rate)),
                    (
                        "Output layout",
                        format!(
                            "{} channels  ·  L {} / R {}",
                            cfg.channels,
                            cfg.pair.left + 1,
                            cfg.pair.right + 1
                        ),
                    ),
                    (
                        "Buffer",
                        frames(status.callback_frames.or(cfg.buffer_frames)),
                    ),
                    (
                        "Reported latency",
                        frames(status.latency_frames.or(cfg.latency_frames)),
                    ),
                    ("Format", cfg.sample_format.clone()),
                    (
                        "Callbacks / errors",
                        format!("{} / {}", status.callback_count, status.error_count),
                    ),
                ] {
                    ui.label(secondary(label));
                    ui.label(digits(value, 11.0));
                    ui.end_row();
                }
            });
    }
}

fn stamp(session: &ProjectSession) -> GraphStamp {
    let stamp = session.stamp();
    GraphStamp {
        generation: stamp.generation,
        revision: stamp.revision,
    }
}

fn sample_rate(rate: u32) -> String {
    format!("{} kHz", f64::from(rate) / 1000.0)
}

#[derive(Default)]
pub struct Devices {
    pub visible: bool,
    drafts: [OutputSettings; 2],
    active_draft: usize,
    inventory: Option<Result<DeviceInventory, String>>,
    #[cfg(target_os = "macos")]
    midi: crate::midi_monitor::Monitor,
}

impl Devices {
    pub fn open(&mut self) {
        self.visible = true;
        self.refresh();
    }

    fn refresh(&mut self) {
        self.inventory = Some(ndms_io::enumerate().map_err(|error| error.to_string()));
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        playback: &Playback,
        has_project: bool,
    ) -> Option<OutputSettings> {
        if !self.visible {
            return None;
        }
        let mut visible = self.visible;
        let mut apply = false;
        let mut refresh = false;
        egui::Window::new("Audio and MIDI devices")
            .open(&mut visible)
            .default_width(500.0)
            .resizable(true)
            .show(ctx, |ui| {
                ui.label(strong("Audio output", 16.0));
                ui.horizontal(|ui| {
                    ui.label(secondary("Device"));
                    if ui.add(quiet_button("Refresh devices")).clicked() {
                        refresh = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.active_draft, 0, "Primary route");
                    ui.selectable_value(&mut self.active_draft, 1, "Backup route");
                });
                let draft = &mut self.drafts[self.active_draft];
                let active_id = draft.device_id.as_deref();
                let inventory = self
                    .inventory
                    .as_ref()
                    .and_then(|value| value.as_ref().ok());
                let audio = inventory.map_or(&[][..], |inventory| inventory.audio.as_slice());
                let device = select_device(audio, active_id);
                let label = match (device, active_id) {
                    (Some(device), None) => format!("System default ({})", device.name),
                    (Some(device), Some(_)) => device.name.clone(),
                    (None, None) => "System default".into(),
                    (None, Some(_)) => "Selected device unavailable".into(),
                };
                let previous = draft.device_id.clone();
                egui::ComboBox::from_id_salt("output-device")
                    .selected_text(label)
                    .width(370.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut draft.device_id, None, "System default");
                        for device in audio
                            .iter()
                            .filter(|device| device.output_channels.is_some_and(|count| count > 0))
                        {
                            ui.selectable_value(
                                &mut draft.device_id,
                                Some(device.id.clone()),
                                &device.name,
                            );
                        }
                    });
                if previous != draft.device_id {
                    draft.pair = ndms_io::ChannelPair::default();
                }
                let channels = select_device(audio, draft.device_id.as_deref())
                    .and_then(|device| device.output_channels)
                    .unwrap_or(0);
                ui.horizontal(|ui| {
                    channel(ui, "Left", &mut draft.pair.left, channels);
                    channel(ui, "Right", &mut draft.pair.right, channels);
                });
                let valid_pair = draft.pair.left != draft.pair.right
                    && draft.pair.left < channels
                    && draft.pair.right < channels;
                let changed = *draft != *playback.settings();
                let label = if playback.output.is_none() {
                    "Connect output"
                } else if changed {
                    "Apply output"
                } else {
                    "Reconnect output"
                };
                if ui
                    .add_enabled(has_project && valid_pair, primary_button(label))
                    .clicked()
                {
                    apply = true;
                }
                if !has_project {
                    ui.label(secondary("Open or create a project to connect an output."));
                } else if channels == 1 {
                    ui.label(secondary("Select a device with at least two channels."));
                } else if !valid_pair && channels > 1 {
                    ui.label(secondary("Choose two distinct output channels."));
                }
                if let Some(Err(error)) = &self.inventory {
                    ui.label(RichText::new(error).color(DANGER));
                }
                if let Some(error) = &playback.error {
                    ui.label(RichText::new(error).color(DANGER));
                }
                ui.separator();
                playback.device_details(ui);
                ui.separator();
                ui.label(strong("MIDI ports", 16.0));
                if let Some(inventory) = inventory {
                    if inventory.midi.backend.is_none() {
                        ui.label(secondary(
                            "MIDI enumeration is unavailable on this platform.",
                        ));
                    } else {
                        #[cfg(target_os = "macos")]
                        self.midi.show(ui, &inventory.midi);
                    }
                }
            });
        if refresh {
            self.refresh();
        }
        self.visible = visible;
        #[cfg(target_os = "macos")]
        if !visible {
            self.midi.disconnect();
        }
        apply.then(|| self.drafts[self.active_draft].clone())
    }
}

fn select_device<'a>(
    devices: &'a [AudioDeviceInfo],
    id: Option<&str>,
) -> Option<&'a AudioDeviceInfo> {
    devices
        .iter()
        .find(|device| id.map_or(device.is_default_output, |id| device.id == id))
}

fn channel(ui: &mut Ui, label: &str, value: &mut u16, channels: u16) {
    ui.label(secondary(label));
    egui::ComboBox::from_id_salt(("channel", label))
        .width(60.0)
        .selected_text((value.saturating_add(1)).to_string())
        .show_ui(ui, |ui| {
            for channel in 0..channels {
                ui.selectable_value(value, channel, (channel + 1).to_string());
            }
        });
}
