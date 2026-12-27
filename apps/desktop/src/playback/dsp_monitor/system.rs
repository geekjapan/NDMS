// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    time::{Duration, Instant},
};

use eframe::egui::{self, Context, Ui};
use ndms_engine::system_usage::{MemoryUsage, SystemUsage};

use super::{Language, percent};

const INTERVAL: Duration = Duration::from_secs(1);

#[derive(Clone, Default)]
pub(super) struct Reading {
    pub process_cpu: Option<f64>,
    memory: Option<MemoryUsage>,
    logical_cpus: Vec<Option<f64>>,
    one_thread_per_core: bool,
}

#[derive(Default)]
pub(super) struct Sampler {
    next: Option<Instant>,
    pending: Option<Receiver<(Instant, SystemUsage)>>,
    previous: Option<(Instant, SystemUsage)>,
    pub reading: Reading,
}

impl Sampler {
    pub(super) fn update(&mut self, ctx: &Context) {
        if let Some(pending) = &self.pending {
            match pending.try_recv() {
                Ok((at, usage)) => self.accept(at, usage),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => self.reading = Reading::default(),
            }
            self.pending = None;
        }
        if !cfg!(any(target_os = "macos", target_os = "linux", windows)) {
            return;
        }
        let now = Instant::now();
        if let Some(next) = self.next
            && now < next
        {
            ctx.request_repaint_after(next - now);
            return;
        }
        self.next = Some(now + INTERVAL);
        ctx.request_repaint_after(INTERVAL);
        let ctx = ctx.clone();
        let (send, receive) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("ndms-system-usage".into())
            .spawn(move || {
                let _ = send.send(ndms_engine::system_usage::read());
                ctx.request_repaint();
            })
            .is_ok()
        {
            self.pending = Some(receive);
        }
    }

    pub(super) fn accept(&mut self, at: Instant, usage: SystemUsage) {
        let process_cpu = self
            .previous
            .as_ref()
            .and_then(|(then, old)| {
                let elapsed = at.checked_duration_since(*then)?.as_secs_f64();
                let delta = usage.process_cpu_seconds? - old.process_cpu_seconds?;
                (elapsed > 0.0 && delta >= 0.0).then(|| delta / elapsed)
            })
            .filter(|rate| rate.is_finite());
        let old_cpus = self.previous.as_ref().map(|(_, old)| old).filter(|old| {
            old.logical_cpus.len() == usage.logical_cpus.len()
                && old.one_thread_per_core == usage.one_thread_per_core
        });
        let logical_cpus = usage
            .logical_cpus
            .iter()
            .enumerate()
            .map(|(index, cpu)| {
                let old = &old_cpus?.logical_cpus[index];
                let busy = cpu.busy.checked_sub(old.busy)?;
                let idle = cpu.idle.checked_sub(old.idle)?;
                let total = busy.checked_add(idle)?;
                (total > 0).then(|| busy as f64 / total as f64)
            })
            .collect();
        self.reading = Reading {
            process_cpu,
            memory: usage.memory.clone(),
            logical_cpus,
            one_thread_per_core: usage.one_thread_per_core,
        };
        self.previous = Some((at, usage));
        self.next = Some(at + INTERVAL);
    }
}

impl Reading {
    pub(super) fn overview(&self, ui: &mut Ui, language: Language) {
        let tr = |key| language.text(key);
        ui.label(format!(
            "{} · {}",
            tr("Process CPU (one logical CPU)"),
            percent(self.process_cpu)
        ));
        if let Some(memory) = &self.memory {
            let gib = |bytes| bytes as f64 / (1_u64 << 30) as f64;
            ui.label(format!(
                "{} · {:.1} / {:.1} GiB",
                tr("Estimated system memory usage"),
                gib(memory.total - memory.available),
                gib(memory.total)
            ));
            if let Some(resident) = memory.process_resident {
                ui.label(format!(
                    "{} · {:.1} GiB",
                    tr("Process resident memory"),
                    gib(resident)
                ));
            }
        } else {
            ui.label(format!(
                "{} · {}",
                tr("Estimated system memory usage"),
                tr("Unavailable")
            ));
        }
    }

    pub(super) fn breakdown(&self, ui: &mut Ui, language: Language) {
        let tr = |key| language.text(key);
        ui.separator();
        ui.label(tr("Logical CPU usage"));
        if self.logical_cpus.is_empty() {
            ui.label(tr("Unavailable"));
            return;
        }
        if !self.one_thread_per_core {
            ui.label(tr("Physical core mapping unavailable"));
        }
        egui::Grid::new("dsp-logical-cpus")
            .num_columns(2)
            .show(ui, |ui| {
                for (cpu, rate) in self.logical_cpus.iter().enumerate() {
                    let label = if self.one_thread_per_core {
                        format!("{} {} · CPU {cpu}", tr("Core"), cpu + 1)
                    } else {
                        format!("CPU {cpu}")
                    };
                    ui.label(label);
                    if let Some(rate) = rate {
                        ui.add(
                            egui::ProgressBar::new(*rate as f32)
                                .desired_width(96.0)
                                .text(percent(Some(*rate))),
                        );
                    } else {
                        ui.label(percent(None));
                    }
                    ui.end_row();
                }
            });
    }
}
