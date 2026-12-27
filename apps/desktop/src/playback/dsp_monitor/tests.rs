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
    playback.dsp_monitor.system.accept(
        std::time::Instant::now() + Duration::from_secs(60),
        Default::default(),
    );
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

#[test]
fn f0120_system_usage_is_separate_from_audio_and_pauses_with_the_display() {
    use ndms_engine::system_usage::{CpuTicks, MemoryUsage, SystemUsage};
    use std::time::Instant;

    let snapshot =
        |seconds, cpus: [(u64, u64); 2], available_gib: u64, one_thread_per_core| SystemUsage {
            process_cpu_seconds: Some(seconds),
            memory: Some(MemoryUsage {
                total: 16_u64 << 30,
                available: available_gib << 30,
                process_resident: Some(2_u64 << 30),
            }),
            logical_cpus: cpus
                .into_iter()
                .map(|(busy, idle)| CpuTicks { busy, idle })
                .collect(),
            one_thread_per_core,
        };
    let ctx = context();
    let mut monitor = Monitor {
        open: true,
        ..Monitor::default()
    };
    let now = Instant::now();
    monitor
        .system
        .accept(now, snapshot(10.0, [(100, 100), (100, 100)], 6, true));
    panel(&ctx, &mut monitor, 0, vec![]);
    let first = panel(&ctx, &mut monitor, 0, vec![]);
    node(&first, "DSP load · —");
    node(&first, "Process CPU (one logical CPU) · —");
    node(&first, "Estimated system memory usage · 10.0 / 16.0 GiB");
    node(&first, "Process resident memory · 2.0 GiB");

    monitor.system.accept(
        now + Duration::from_secs(2),
        snapshot(13.0, [(120, 180), (175, 125)], 7, true),
    );
    let overview = panel(&ctx, &mut monitor, 0, vec![]);
    node(&overview, "Process CPU (one logical CPU) · 150%");
    node(&overview, "Estimated system memory usage · 9.0 / 16.0 GiB");

    let detail = panel(
        &ctx,
        &mut monitor,
        0,
        click(node(&overview, "Processing breakdown")),
    );
    node(&detail, "Audio callback CPU (one logical CPU) · —");
    node(&detail, "Core 1 · CPU 0");
    node(&detail, "Core 2 · CPU 1");
    node(&detail, "20%");
    node(&detail, "75%");
    panel(&ctx, &mut monitor, 0, click(node(&detail, "Pause")));
    monitor.system.accept(
        now + Duration::from_secs(4),
        snapshot(14.0, [(150, 200), (200, 150)], 8, false),
    );
    let paused = panel(&ctx, &mut monitor, 0, vec![]);
    node(&paused, "Core 1 · CPU 0");
    node(&paused, "75%");
    let live = panel(&ctx, &mut monitor, 0, click(node(&paused, "Resume")));
    node(&live, "Physical core mapping unavailable");
    node(&live, "CPU 0");
    node(&live, "CPU 1");

    let overview = panel(&ctx, &mut monitor, 0, click(node(&live, "Overview")));
    node(&overview, "Process CPU (one logical CPU) · 50%");
    node(&overview, "Estimated system memory usage · 8.0 / 16.0 GiB");
}

#[test]
fn f0120_transport_tooltip_reports_the_process_cpu_separately_from_dsp() {
    let ctx = context();
    ctx.style_mut(|style| {
        style.interaction.tooltip_delay = 0.0;
        style.interaction.show_tooltips_only_when_still = false;
    });
    let mut playback = Playback::default();
    let now = std::time::Instant::now() + Duration::from_secs(60);
    for (at, seconds) in [(now - Duration::from_secs(2), 1.0), (now, 2.5)] {
        playback.dsp_monitor.system.accept(
            at,
            ndms_engine::system_usage::SystemUsage {
                process_cpu_seconds: Some(seconds),
                ..Default::default()
            },
        );
    }
    let mut draw = |ctx: &Context| {
        egui::TopBottomPanel::top("transport").show(ctx, |ui| {
            playback.dsp_meter(ui, Language::English);
        });
    };
    frame(&ctx, &mut draw, vec![]);
    frame(&ctx, &mut draw, vec![Event::PointerMoved(pos2(25.0, 20.0))]);
    let tooltip = frame(&ctx, &mut draw, vec![]);
    node(&tooltip, "DSP load · —");
    node(&tooltip, "Process CPU (one logical CPU) · 75%");
}
