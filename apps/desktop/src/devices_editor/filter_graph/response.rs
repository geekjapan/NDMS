// SPDX-License-Identifier: AGPL-3.0-only

pub(super) fn choices(slug: &str) -> &'static [&'static str] {
    match slug {
        "aurora" | "volt" => &["Filter 1", "Filter 2"],
        "twin" => &["Lower A", "Lower B", "Upper A", "Upper B"],
        "synth" | "bass" | "operator" | "sampler" | "mosaic" | "monolith" | "pentad"
        | "consort" => &["Filter"],
        _ => &[],
    }
}

pub(super) struct Filter {
    pub(super) cutoff: (usize, f64),
    pub(super) resonance: (usize, f64),
    /// Decibels at the top and the bottom of the plot.
    pub(super) decibels: [f64; 2],
    /// The cutoff at each end of its control.
    span: [f64; 2],
    /// The frequency at each edge of the picture.
    axis: [f64; 2],
    /// The Synth's envelope amount on the cutoff, -1 to 1.
    pub(super) sweep: Option<f64>,
    model: Model,
    dry: bool,
}

pub(super) struct Response {
    pub(super) gain_db: f64,
    pub(super) edited_db: Option<f64>,
    pub(super) secondary_db: Option<f64>,
}

impl Response {
    fn new(magnitude: f64, edited: Option<f64>, secondary: Option<f64>) -> Self {
        let db = |amplitude: f64| 20.0 * amplitude.max(1e-6).log10();
        Self {
            gain_db: db(magnitude),
            edited_db: edited.map(db),
            secondary_db: secondary.map(db),
        }
    }
}

enum Model {
    Svf {
        mode: u8,
        stages: i32,
        damping_range: f64,
        /// The band-pass of VoltFilter.cs:122 reaches 0 dB. The Sampler's grows with resonance.
        level_band: bool,
    },
    Monolith,
    Pentad {
        bass_compensation: bool,
    },
    Consort {
        spacing: f64,
        series: bool,
        high_pass: bool,
        bass_compensation: bool,
    },
    Twin {
        mm_cutoff: f64,
        mm_resonance: f64,
        mm_mode: f64,
        tap: i32,
        balance: f64,
        route: f64,
    },
}

impl Filter {
    pub(super) fn new(
        slug: &str,
        selected: usize,
        parameter: impl Fn(&str) -> Option<(usize, f64)>,
    ) -> Option<Self> {
        let get = |id: &str| parameter(id).map(|(_, value)| value);
        let step = |id, count: f64| get(id).map(|value| (value * count).round() as u8);
        let on = |id: &str| get(id).map(|value| value >= 0.5);
        let svf = |type_id, count, offset, slope_id: Option<&str>, damping_range| {
            Some(Model::Svf {
                mode: step(type_id, count)? + offset,
                stages: if slope_id.map(&on).unwrap_or(Some(false))? {
                    2
                } else {
                    1
                },
                damping_range,
                level_band: matches!(slug, "volt" | "aurora" | "bass" | "operator"),
            })
        };

        let decibels = match slug {
            "monolith" => [24.0, -36.0],
            "twin" => [18.0, -36.0],
            "sampler" | "mosaic" | "consort" | "pentad" => [18.0, -42.0],
            _ => [12.0, -48.0],
        };
        let (cutoff, resonance, span, model) = match (slug, selected) {
            ("volt", 0) => (
                "fil1freq",
                "fil1reso",
                [20.0, 18_000.0],
                svf("fil1type", 3.0, 1, Some("fil1slope"), 1.9)?,
            ),
            ("volt", 1) => (
                "fil2freq",
                "fil2reso",
                [20.0, 18_000.0],
                svf("fil2type", 3.0, 1, Some("fil2slope"), 1.9)?,
            ),
            ("aurora", 0) => (
                "cutoff",
                "resonance",
                [20.0, 18_000.0],
                svf("fil1type", 4.0, 1, Some("fil1slope"), 1.9)?,
            ),
            ("aurora", 1) => (
                "fil2freq",
                "fil2reso",
                [20.0, 18_000.0],
                svf("fil2type", 4.0, 1, Some("fil2slope"), 1.9)?,
            ),
            ("synth", 0) => (
                "cutoff",
                "resonance",
                [20.0, 18_000.0],
                svf("filtype", 3.0, 0, None, 1.94)?,
            ),
            ("bass", 0) => (
                "filfreq",
                "filreso",
                [30.0, 18_000.0],
                svf("filtype", 3.0, 1, Some("filslope"), 1.9)?,
            ),
            ("operator", 0) => (
                "filfreq",
                "filreso",
                [60.0, 18_000.0],
                svf("filtype", 2.0, 1, None, 1.9)?,
            ),
            ("mosaic", 0) => (
                "cutoff",
                "resonance",
                [20.0, 20_000.0],
                svf("filtertype", 3.0, 0, None, 1.9)?,
            ),
            ("sampler", 0) => {
                let mut model = svf("filtertype", 3.0, 0, Some("filterslope"), 1.9)?;
                if on("filternotch")?
                    && let Model::Svf { mode, .. } = &mut model
                {
                    *mode = 4;
                }
                ("cutoff", "resonance", [20.0, 20_000.0], model)
            }
            ("monolith", 0) => ("cutoff", "emph", [16.0, 20_000.0], Model::Monolith),
            ("pentad", 0) => (
                "cutoff",
                "reso",
                [20.0, 20_000.0],
                Model::Pentad {
                    bass_compensation: on("lowcomp")?,
                },
            ),
            ("consort", 0) => (
                "cutoff",
                "reso",
                [20.0, 20_000.0],
                Model::Consort {
                    spacing: (get("spacing")? - 0.5) * 6.0,
                    series: step("filtmode", 2.0)? == 0,
                    high_pass: step("filtmode", 2.0)? != 1,
                    bass_compensation: on("basscomp")?,
                },
            ),
            ("twin", 0..=3) => {
                let prefix = ["lo.a.", "lo.b.", "up.a.", "up.b."][selected];
                let id = |name| format!("{prefix}{name}");
                let side = |name| get(id(name).as_str());
                let cutoff = parameter(id("ldcut").as_str())?;
                let resonance = parameter(id("ldres").as_str())?;
                return Some(Self {
                    cutoff,
                    resonance,
                    decibels,
                    span: [20.0, 20_000.0],
                    axis: [20.0, 20_000.0],
                    sweep: None,
                    dry: false,
                    model: Model::Twin {
                        mm_cutoff: 20.0 * 1000.0_f64.powf(side("mmcut")?),
                        mm_resonance: side("mmres")?,
                        mm_mode: side("mmmode")?,
                        tap: if side("ldslope")? >= 0.5 { 4 } else { 2 },
                        balance: side("o1bal")?,
                        route: side("route")?,
                    },
                });
            }
            _ => return None,
        };
        let sweep = (slug == "synth" && !matches!(model, Model::Svf { mode: 0, .. }))
            .then(|| get("filenv").map(|value| (value - 0.5) * 2.0))
            .flatten()
            .filter(|amount| amount.abs() > 0.01);
        Some(Self {
            cutoff: parameter(cutoff)?,
            resonance: parameter(resonance)?,
            decibels,
            span,
            // SamplerViews.cs:704 shows less than the cutoff's 20 Hz to 20 kHz. The Mosaic uses
            // the same graph (MosaicInstrumentCard.cs:670).
            axis: if matches!(slug, "sampler" | "mosaic") {
                [30.0, 18_000.0]
            } else {
                span
            },
            sweep,
            dry: matches!(slug, "sampler" | "mosaic")
                && matches!(model, Model::Svf { mode: 0, .. }),
            model,
        })
    }

    /// Whether the filter lets everything through. Only the Sampler's and the Mosaic's graph
    /// show this.
    pub(super) fn idle(&self) -> bool {
        self.dry
    }

    /// Whether the handle rides the line as drawn, even over the bottom of a notch.
    pub(super) fn on_line(&self) -> bool {
        self.axis == self.span && matches!(self.model, Model::Svf { .. })
    }

    /// The frequencies to name under the plot: its ends, and between them the decades and their
    /// halves that keep clear of an end (FilterGraphBase.cs:279-283).
    pub(super) fn marks(&self) -> impl Iterator<Item = f64> {
        let [low, high] = self.axis;
        let between = [
            50.0, 100.0, 200.0, 500.0, 1_000.0, 2_000.0, 5_000.0, 10_000.0,
        ]
        .into_iter()
        .filter(move |hz| (low * 1.6..=high / 1.6).contains(hz));
        std::iter::once(low)
            .chain(between)
            .chain(std::iter::once(high))
    }

    pub(super) fn hz(&self, position: f64) -> f64 {
        self.span[0] * (self.span[1] / self.span[0]).powf(position)
    }

    /// The frequency at a fraction of the picture's width.
    pub(super) fn axis_hz(&self, fraction: f64) -> f64 {
        self.axis[0] * (self.axis[1] / self.axis[0]).powf(fraction)
    }

    pub(super) fn fraction(&self, hz: f64) -> f64 {
        (hz / self.axis[0]).ln() / (self.axis[1] / self.axis[0]).ln()
    }

    /// How far the cutoff control moves while a pointer crosses the whole picture.
    pub(super) fn travel(&self) -> f64 {
        (self.axis[1] / self.axis[0]).ln() / (self.span[1] / self.span[0]).ln()
    }

    // The response assumes fixed cutoff and resonance and excludes voice modulation and drive.
    pub(super) fn response(&self, hz: f64) -> Response {
        let cutoff = self.hz(self.cutoff.1);
        let w = hz / cutoff;
        let resonance = self.resonance.1;
        let magnitude = match self.model {
            Model::Svf {
                mode,
                stages,
                damping_range,
                level_band,
            } => {
                let damping = (2.0 - damping_range * resonance).max(0.05);
                let gain = |w: f64| {
                    let den = (1.0 - w * w).hypot(damping * w);
                    match mode {
                        0 => 1.0,
                        1 => (1.0 / den).powi(stages),
                        2 => (w * w / den).powi(stages),
                        3 if level_band => (damping * w / den).powi(stages),
                        3 => (w / den).powi(stages),
                        4 => ((1.0 - w * w).abs() / den).powi(stages),
                        // Aurora's Morph, a bell that the resonance raises (VoltFilter.cs, `MagDb`).
                        _ => 1.0 + 3.0 * resonance * damping * w / den,
                    }
                };
                // Up to four octaves, within the graph (SynthViz.cs:363-368 at ea4778c2).
                let swept = self.sweep.map(|amount| {
                    let opened = (cutoff * (amount * 4.0).exp2()).clamp(self.span[0], self.span[1]);
                    gain(hz / opened)
                });
                return Response::new(gain(w), None, swept);
            }
            Model::Monolith => {
                // MonolithViews.cs:88-95: a flat passband, a peak at the cutoff and 24 dB for
                // each tenth of the plot above it.
                let past = self.fraction(hz) - self.cutoff.1;
                let fall = 240.0 * past.max(0.0);
                let peak = 22.0 * resonance * (-past * past / 0.0022).exp();
                return Response {
                    gain_db: peak - fall,
                    edited_db: None,
                    secondary_db: None,
                };
            }
            Model::Pentad { bass_compensation } => {
                // Just below the point where it would oscillate (PentadViews.cs:98).
                let feedback = 4.6 * 0.97 * resonance;
                ladder(w, feedback, 4)
                    .scale(1.0 + if bass_compensation { feedback } else { 0.0 })
                    .abs()
            }
            Model::Consort {
                spacing,
                series,
                high_pass,
                bass_compensation,
            } => {
                // ConsortViews.cs:215-225 at ea4778c2.
                let feedback = 4.3 * 0.95 * resonance;
                let gain = 1.0 + if bass_compensation { feedback } else { 0.0 };
                let left =
                    ladder(w, feedback, 4).abs() * gain * if high_pass { w.powi(4) } else { 1.0 };
                let right = ladder(w / spacing.exp2(), feedback, 4).abs() * gain;
                return Response::new(if series { left * right } else { right }, Some(left), None);
            }
            Model::Twin {
                mm_cutoff,
                mm_resonance,
                mm_mode,
                tap,
                balance,
                route,
            } => {
                let w_mm = hz / mm_cutoff;
                let damping = 2.0 - 2.04 * mm_resonance;
                let mode = mm_mode * 3.0;
                let numerator = if mode < 1.0 {
                    Complex(1.0 - mode, 1.6 * mode * w_mm)
                } else if mode < 2.0 {
                    Complex(-(mode - 1.0) * w_mm * w_mm, 1.6 * (2.0 - mode) * w_mm)
                } else {
                    Complex(mode - 2.0 - w_mm * w_mm, 0.0)
                };
                let mm = numerator.divide(Complex(1.0 - w_mm * w_mm, damping * w_mm));
                // TwinViews.cs:307-311 at ea4778c2.
                let ld = ladder(w, 4.0 * resonance, tap);
                let mm_routed = mm.scale(1.0 - balance);
                let mixed = ld
                    .multiply(Complex(balance, 0.0).add(mm_routed.scale(1.0 - route)))
                    .add(mm_routed.scale(route));
                return Response::new(mixed.abs(), Some(ld.abs()), Some(mm.abs()));
            }
        };
        Response::new(magnitude, None, None)
    }
}

fn ladder(w: f64, feedback: f64, tap: i32) -> Complex {
    let pole = Complex(1.0, w);
    let two = pole.multiply(pole);
    let den = two.multiply(two).add(Complex(feedback, 0.0));
    if tap == 2 {
        two.divide(den)
    } else {
        Complex(1.0, 0.0).divide(den)
    }
}

#[derive(Clone, Copy)]
struct Complex(f64, f64);

impl Complex {
    fn abs(self) -> f64 {
        self.0.hypot(self.1)
    }

    fn add(self, b: Self) -> Self {
        Self(self.0 + b.0, self.1 + b.1)
    }

    fn multiply(self, b: Self) -> Self {
        Self(self.0 * b.0 - self.1 * b.1, self.0 * b.1 + self.1 * b.0)
    }

    fn scale(self, scale: f64) -> Self {
        Self(self.0 * scale, self.1 * scale)
    }

    fn divide(self, b: Self) -> Self {
        self.multiply(Self(b.0, -b.1))
            .scale(1.0 / (b.0 * b.0 + b.1 * b.1).max(1e-12))
    }
}
