// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use super::*;
use crate::{Action, settings::Language};
use egui::Button;

pub(super) const BUFFER_SIZES: [Option<u32>; 7] = [
    None,
    Some(64),
    Some(128),
    Some(256),
    Some(512),
    Some(1024),
    Some(2048),
];

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum BufferOwner {
    #[default]
    Settings,
    Driver,
    Device,
}

#[derive(Default)]
pub(super) struct DropoutCounter {
    baseline: u64,
    reported: u64,
    notice_until: f64,
}

impl DropoutCounter {
    fn count(&self, total: u64) -> u64 {
        total.saturating_sub(self.baseline)
    }

    fn log_new(&mut self, total: u64) -> bool {
        use std::io::Write;
        if total <= self.reported {
            return false;
        }
        self.reported = total;
        crate::daily_log::warn(format_args!("Audio dropout #{total}"));
        let _ = writeln!(
            std::io::stderr(),
            "[xrun] audio dropout #{total} at {:?}",
            std::time::SystemTime::now()
        );
        true
    }
}

#[derive(Default)]
pub(crate) struct AudioStatus {
    rate: Option<u32>,
    callback_frames: Option<u32>,
    requested_frames: Option<u32>,
    dropouts: u64,
    owner: BufferOwner,
    can_change: bool,
}

impl Playback {
    pub(crate) fn audio_status(&self) -> AudioStatus {
        let mut audio = AudioStatus {
            requested_frames: self.route.settings.buffer_frames,
            ..AudioStatus::default()
        };
        let Some(output) = &self.output else {
            return audio;
        };
        let status = output.status();
        if status.needs_reconnect {
            return audio;
        }
        let config = output.config();
        audio.rate = Some(config.sample_rate);
        if config.is_silent() {
            return audio;
        }
        audio.callback_frames = status.callback_frames.or(config.buffer_frames);
        #[cfg(all(windows, target_pointer_width = "64"))]
        let reports_dropouts = output.asio().is_some();
        #[cfg(all(windows, not(target_pointer_width = "64")))]
        let reports_dropouts = false;
        #[cfg(not(windows))]
        let reports_dropouts = true;
        if reports_dropouts {
            audio.dropouts = self.dropouts.count(output.xrun_count());
        }
        audio.owner = buffer_owner(output);
        audio.can_change = !self.preparing;
        audio
    }

    pub(crate) fn reset_dropouts(&mut self) {
        if let Some(output) = &self.output {
            let total = output.xrun_count();
            self.dropouts.log_new(total);
            self.dropouts.baseline = total;
            self.dropouts.notice_until = 0.0;
        }
    }

    pub(crate) fn dropout_notice(
        &mut self,
        audio: &AudioStatus,
        ctx: &Context,
        language: Language,
    ) -> Option<String> {
        let count = audio.dropouts;
        if count == 0 {
            return None;
        }
        let now = ctx.input(|input| input.time);
        let total = self.dropouts.baseline + count;
        if self.dropouts.log_new(total) {
            self.dropouts.notice_until = now + 3.0;
            ctx.request_repaint_after(Duration::from_secs(3));
        }
        (now < self.dropouts.notice_until).then(|| match language {
            Language::English => format!("Audio dropout #{count} detected."),
            Language::Japanese => format!("音切れが {count} 件発生しました。"),
        })
    }

    pub(crate) fn change_output_buffer(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        tempo: &TempoMap,
        frames: Option<u32>,
    ) -> Result<(), String> {
        let audio = self.audio_status();
        if !audio.can_change
            || audio.owner != BufferOwner::Settings
            || !BUFFER_SIZES.contains(&frames)
            || frames == audio.requested_frames
        {
            return Ok(());
        }
        let mut route = self.route.clone();
        route.set_buffer_frames(frames);
        let resume = self.playing.then_some(self.beat);
        self.connect_at(ctx, session, route, resume, NativeConnection::ChangeBuffer)?;
        self.preferred.buffer_frames = frames;
        if let Some(beat) = resume.filter(|_| !self.preparing) {
            self.start_playing(tempo, beat);
        }
        Ok(())
    }
}

fn buffer_owner(_output: &Output) -> BufferOwner {
    #[cfg(all(windows, target_pointer_width = "64"))]
    let (driver, device) = (_output.asio().is_some(), _output.is_wasapi_exclusive());
    #[cfg(not(all(windows, target_pointer_width = "64")))]
    let (driver, device) = (false, false);
    match (driver, device) {
        (true, _) => BufferOwner::Driver,
        (_, true) => BufferOwner::Device,
        _ => BufferOwner::Settings,
    }
}

pub(super) fn buffer_label(language: Language, rate: Option<u32>, frames: Option<u32>) -> String {
    let Some(frames) = frames else {
        return language.text("Device default").into();
    };
    match rate {
        Some(rate) if rate > 0 => {
            let latency = frame_ms(frames, rate);
            format!("{frames}    {latency:.1} ms")
        }
        _ => frames.to_string(),
    }
}

impl AudioStatus {
    fn format_label(&self, language: Language) -> String {
        match (self.rate, self.callback_frames) {
            (Some(rate), Some(frames)) => format!("{} · {frames}", sample_rate(rate)),
            (Some(rate), None) => sample_rate(rate),
            (None, _) => language.text("Audio format").into(),
        }
    }

    pub(crate) fn controls(
        &self,
        ui: &mut Ui,
        language: Language,
        recording: bool,
    ) -> Option<Action> {
        let tr = |label| language.text(label);
        let mut action = None;
        ui.menu_button(digits(self.format_label(language), 11.0), |ui| {
            ui.label(secondary(tr("Buffer size")));
            match self.owner {
                BufferOwner::Settings => {
                    ui.add_enabled_ui(self.can_change && !recording, |ui| {
                        for frames in BUFFER_SIZES {
                            if ui
                                .radio(
                                    frames == self.requested_frames,
                                    buffer_label(language, self.rate, frames),
                                )
                                .clicked()
                            {
                                if frames != self.requested_frames {
                                    action = Some(Action::OutputBuffer(frames));
                                }
                                ui.close();
                            }
                        }
                    });
                    if recording {
                        ui.label(secondary(tr("Stop recording to change the buffer size.")));
                    } else if !self.can_change {
                        ui.label(secondary(tr(
                            "Connect an audio output to change the buffer size.",
                        )));
                    }
                }
                BufferOwner::Device => {
                    ui.label(secondary(tr(
                        "Exclusive mode uses the device's own buffer.",
                    )));
                }
                BufferOwner::Driver => {
                    #[cfg(all(windows, target_pointer_width = "64"))]
                    if ui
                        .add_enabled(!recording, Button::new(tr("Driver settings…")))
                        .clicked()
                    {
                        action = Some(Action::AsioControlPanel);
                        ui.close();
                    }
                    ui.label(secondary(tr("The ASIO driver controls the buffer size.")));
                }
            }
            ui.separator();
            if ui.button(tr("Audio settings…")).clicked() {
                action = Some(Action::DeviceWindow);
                ui.close();
            }
        })
        .response
        .on_hover_text(tr("Sample rate and buffer size"));

        if self.dropouts > 0 {
            let label = match language {
                Language::Japanese => format!("音切れ {} 件", self.dropouts),
                Language::English => language.count(
                    "{0} dropouts",
                    "{0} dropout",
                    usize::try_from(self.dropouts).unwrap_or(usize::MAX),
                ),
            };
            if ui
                .add(
                    Button::new(digits(label, 11.0).color(crate::theme::role("Danger")))
                        .frame(false),
                )
                .on_hover_text(tr(
                    "Audio dropouts since the device started. Click to reset.",
                ))
                .clicked()
            {
                action = Some(Action::ResetDropouts);
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::accesskit::{Action as AccessAction, ActionRequest, NodeId};
    use egui::{Align, Event, FullOutput, Layout, RawInput, Rect, pos2, vec2};

    fn node(output: &FullOutput, label: &str) -> Option<NodeId> {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .find_map(|(id, node)| (node.label().or(node.value()) == Some(label)).then_some(*id))
    }

    fn click(node: NodeId) -> Event {
        Event::AccessKitActionRequest(ActionRequest {
            action: AccessAction::Click,
            target: node,
            data: None,
        })
    }

    #[test]
    fn narrow_status_audio_controls_show_real_values_and_send_actions() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        let mut status = AudioStatus {
            rate: Some(48_000),
            callback_frames: Some(256),
            requested_frames: Some(128),
            dropouts: 1,
            can_change: true,
            ..AudioStatus::default()
        };
        let frame = |ctx: &Context, status: &AudioStatus, events, recording| {
            let mut action = None;
            let out = ctx.run(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(230.0, 300.0))),
                    ..Default::default()
                },
                |ctx| {
                    egui::TopBottomPanel::bottom("test-status").show(ctx, |ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            action = status.controls(ui, Language::English, recording);
                        });
                    });
                },
            );
            (out, action)
        };

        frame(&ctx, &status, vec![], false);
        let (out, _) = frame(&ctx, &status, vec![], false);
        let format = node(&out, "48 kHz · 256").unwrap();
        let dropout = node(&out, "1 dropout").unwrap();
        let update = out.platform_output.accesskit_update.unwrap();
        let bounds = |id| {
            update
                .nodes
                .iter()
                .find(|(key, _)| *key == id)
                .unwrap()
                .1
                .bounds()
                .unwrap()
        };
        assert!(bounds(dropout).x0 >= 0.0 && bounds(dropout).x1 <= bounds(format).x0);
        assert!(bounds(format).x1 <= 230.0);

        let (_, action) = frame(&ctx, &status, vec![click(dropout)], false);
        assert!(matches!(action, Some(Action::ResetDropouts)));
        status.dropouts = 0;
        assert!(node(&frame(&ctx, &status, vec![], false).0, "1 dropout").is_none());
        status.dropouts = 3;
        assert!(node(&frame(&ctx, &status, vec![], false).0, "3 dropouts").is_some());

        frame(&ctx, &status, vec![click(format)], false);
        let (out, _) = frame(&ctx, &status, vec![], false);
        let size = node(&out, "64    1.3 ms").unwrap();
        assert!(node(&out, "Device default").is_some());
        assert!(node(&out, "Audio settings…").is_some());
        let (_, action) = frame(&ctx, &status, vec![click(size)], true);
        assert!(action.is_none());
        let (_, action) = frame(&ctx, &status, vec![click(size)], false);
        assert!(matches!(action, Some(Action::OutputBuffer(Some(64)))));

        let device_ctx = Context::default();
        device_ctx.enable_accesskit();
        status.owner = BufferOwner::Device;
        frame(&device_ctx, &status, vec![], false);
        let (out, _) = frame(&device_ctx, &status, vec![], false);
        let format = node(&out, "48 kHz · 256").unwrap();
        frame(&device_ctx, &status, vec![click(format)], false);
        let (out, _) = frame(&device_ctx, &status, vec![], false);
        assert!(node(&out, "64    1.3 ms").is_none());
        assert!(node(&out, "Exclusive mode uses the device's own buffer.").is_some());
        let (_, action) = frame(
            &device_ctx,
            &status,
            vec![click(node(&out, "Audio settings…").unwrap())],
            false,
        );
        assert!(matches!(action, Some(Action::DeviceWindow)));
    }

    #[cfg(any(
        target_os = "macos",
        target_os = "linux",
        all(windows, target_pointer_width = "64")
    ))]
    #[test]
    fn reset_reads_current_stream_count_and_new_stream_starts_at_zero() {
        let make_output = || {
            let negotiation = Output::negotiate_silent();
            let rate = negotiation.config().sample_rate;
            let renderer = Renderer::prepare(&ProjectDocument::new(), rate).unwrap();
            negotiation
                .open_prepared(
                    renderer,
                    GraphStamp {
                        generation: 1,
                        revision: 0,
                    },
                )
                .unwrap()
        };
        let mut playback = Playback {
            output: Some(make_output()),
            ..Playback::default()
        };
        let ctx = Context::default();
        let notice = |playback: &mut Playback, time, language| {
            let mut text = None;
            let _ = ctx.run(
                RawInput {
                    time: Some(time),
                    ..Default::default()
                },
                |ctx| {
                    // Simulate an overload-reporting device using the silent stream's real counter.
                    let audio = AudioStatus {
                        dropouts: playback
                            .dropouts
                            .count(playback.output.as_ref().unwrap().xrun_count()),
                        ..AudioStatus::default()
                    };
                    text = playback.dropout_notice(&audio, ctx, language);
                },
            );
            text
        };
        assert_eq!(notice(&mut playback, 0.0, Language::English), None);
        assert!(playback.output.as_ref().unwrap().xrun_selftest());
        assert_eq!(
            notice(&mut playback, 1.0, Language::English).as_deref(),
            Some("Audio dropout #1 detected.")
        );
        assert_eq!(notice(&mut playback, 4.1, Language::English), None);
        assert!(playback.output.as_ref().unwrap().xrun_selftest());
        assert_eq!(
            notice(&mut playback, 4.15, Language::English).as_deref(),
            Some("Audio dropout #2 detected.")
        );
        assert!(playback.output.as_ref().unwrap().xrun_selftest());
        playback.reset_dropouts();
        assert_eq!(notice(&mut playback, 4.2, Language::English), None);
        let output = playback.output.as_ref().unwrap();
        assert!(output.xrun_selftest());
        assert_eq!(playback.dropouts.count(output.xrun_count()), 1);
        assert_eq!(playback.audio_status().dropouts, 0);
        assert!(playback.audio_status().callback_frames.is_none());
        assert_eq!(
            notice(&mut playback, 4.3, Language::Japanese).as_deref(),
            Some("音切れが 1 件発生しました。")
        );

        playback.output = Some(make_output());
        playback.install_stream_state(
            GraphStamp {
                generation: 1,
                revision: 0,
            },
            OutputRoute::default(),
            Vec::new(),
        );
        let output = playback.output.as_ref().unwrap();
        assert!(output.xrun_selftest());
        assert_eq!(playback.dropouts.count(output.xrun_count()), 1);
        assert!(notice(&mut playback, 10.0, Language::English).is_some());
    }
}
