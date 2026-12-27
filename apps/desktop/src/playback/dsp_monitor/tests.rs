// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use egui::accesskit::{Action, NodeId};
use egui::{Event, FullOutput, RawInput, Rect};

fn context() -> Context {
    let ctx = Context::default();
    ctx.enable_accesskit();
    crate::theme::install_offscreen(&ctx, false);
    ctx
}

fn frame(ctx: &Context, mut draw: impl FnMut(&Context), events: Vec<Event>) -> FullOutput {
    ctx.run(
        RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))),
            events,
            ..Default::default()
        },
        |ctx| draw(ctx),
    )
}

fn node(output: &FullOutput, label: &str) -> NodeId {
    let update = output.platform_output.accesskit_update.as_ref().unwrap();
    update
        .nodes
        .iter()
        .find_map(|(id, node)| (node.label().or(node.value()) == Some(label)).then_some(*id))
        .unwrap_or_else(|| panic!("Missing accessible text {label:?}"))
}

fn click(id: NodeId) -> Vec<Event> {
    vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            action: Action::Click,
            target: id,
            data: None,
        },
    )]
}

fn reading(load: f32, xruns: u64, cpu: f64) -> Reading {
    Reading {
        load,
        rate: 48_000,
        frames: Some(128),
        xruns,
        callback_cpu_seconds: Some(cpu),
        hosted: Some((2, 3)),
        disk: Some(StreamingStats {
            active_streams: 1,
            rt_underruns: 4,
            read_errors: 1,
            ..Default::default()
        }),
        lookahead: Some(HybridStatistics {
            cache_hits: 9,
            cache_misses: 5,
            ..Default::default()
        }),
    }
}

fn panel(ctx: &Context, monitor: &mut Monitor, xruns: u64, events: Vec<Event>) -> FullOutput {
    frame(
        ctx,
        |ctx| {
            monitor.show(ctx, Language::English, Some(xruns));
        },
        events,
    )
}

#[test]
fn f0120_dsp_meter_opens_monitor_without_a_device_and_links_audio_settings() {
    let ctx = context();
    let mut playback = Playback::default();
    let mut settings = false;
    let mut draw = |ctx: &Context| {
        egui::TopBottomPanel::top("transport").show(ctx, |ui| {
            playback.dsp_meter(ui, Language::English);
        });
        settings |= playback.show_dsp_monitor(ctx, Language::English);
    };

    let bar = frame(&ctx, &mut draw, vec![]);
    frame(&ctx, &mut draw, click(node(&bar, "DSP monitor · DSP —")));
    let monitor = frame(&ctx, &mut draw, vec![]);
    node(&monitor, "DSP load · —");
    node(&monitor, "Unavailable");
    frame(&ctx, &mut draw, click(node(&monitor, "Audio settings…")));
    assert!(settings);
}

#[test]
fn f0120_graph_displays_scoped_load_and_xruns_and_keeps_sampling_while_paused() {
    let ctx = context();
    let mut monitor = Monitor {
        open: true,
        ..Monitor::default()
    };
    monitor.sample(0.0, Some(reading(0.25, 5, 0.0)));
    monitor.sample(2.0, Some(reading(0.75, 8, 0.5)));
    panel(&ctx, &mut monitor, 8, vec![]);
    let overview = panel(&ctx, &mut monitor, 8, vec![]);
    node(&overview, "Average DSP load · 50%");
    node(&overview, "Peak DSP load · 75%");
    node(&overview, "Audio dropouts · 3");
    node(&overview, "Sample rate · 48 kHz");
    node(&overview, "Buffer size · 128");
    node(
        &overview,
        "Estimated processing / buffer budget · 2.00 / 2.67 ms",
    );

    let paused = panel(&ctx, &mut monitor, 8, click(node(&overview, "Pause")));
    monitor.sample(14.0, Some(reading(0.50, 9, 6.5)));
    let frozen = panel(&ctx, &mut monitor, 9, vec![]);
    node(&frozen, "Paused");
    node(&frozen, "DSP load · 75%");
    node(&frozen, "Audio dropouts · 3");
    node(&paused, "DSP load · 75%");

    let live = panel(&ctx, &mut monitor, 9, click(node(&frozen, "Resume")));
    node(&live, "DSP load · 50%");
    node(&live, "Audio dropouts · 4");
    panel(&ctx, &mut monitor, 9, click(node(&live, "30 s")));
    let ranges = panel(&ctx, &mut monitor, 9, vec![]);
    node(&ranges, "60 s");
    let shorter = panel(&ctx, &mut monitor, 9, click(node(&ranges, "10 s")));
    node(&shorter, "Average DSP load · 50%");
    node(&shorter, "Peak DSP load · 50%");
    node(&shorter, "Audio dropouts · 1");
    let reset = panel(
        &ctx,
        &mut monitor,
        10,
        click(node(&shorter, "Reset history")),
    );
    node(&reset, "DSP load · —");
    node(&reset, "Audio dropouts · 0");
    monitor.sample(16.0, Some(reading(0.25, 11, 7.0)));
    let next = panel(&ctx, &mut monitor, 11, vec![]);
    node(&next, "Audio dropouts · 1");
    monitor.sample(76.0, Some(reading(0.125, 11, 7.0)));
    let later = panel(&ctx, &mut monitor, 11, vec![]);
    node(&later, "Audio dropouts · 0");
}

#[test]
fn f0120_processing_breakdown_uses_callback_clock_and_clears_rates_at_stream_change() {
    let ctx = context();
    let mut monitor = Monitor {
        open: true,
        ..Monitor::default()
    };
    monitor.sample(0.0, Some(reading(0.25, 90, 101.0)));
    monitor.sample(2.0, Some(reading(0.75, 90, 101.5)));
    panel(&ctx, &mut monitor, 90, vec![]);
    let overview = panel(&ctx, &mut monitor, 90, vec![]);
    let detail = panel(
        &ctx,
        &mut monitor,
        90,
        click(node(&overview, "Processing breakdown")),
    );
    node(&detail, "Audio callback CPU (one logical CPU) · 25%");
    node(&detail, "Hosted plug-ins: underruns / late blocks · 2 / 3");
    node(&detail, "Disk streaming: underruns / read errors · 4 / 1");
    node(&detail, "Lookahead cache: hits / misses · 9 / 5");

    monitor.stream_changed();
    monitor.sample(4.0, Some(reading(0.25, 2, 1.0)));
    let new_stream = panel(&ctx, &mut monitor, 2, vec![]);
    node(&new_stream, "Audio callback CPU (one logical CPU) · —");
    let overview = panel(&ctx, &mut monitor, 2, click(node(&new_stream, "Overview")));
    node(&overview, "Audio dropouts · 2");
}
