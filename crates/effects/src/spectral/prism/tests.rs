// SPDX-License-Identifier: AGPL-3.0-only

use crate::{Effect, ProcessContext};
use serde_json::json;

#[test]
fn prism_reports_native_crossover_and_peak_level() {
    let mut prism = Effect::prepare(&json!({"builtinKind": 21}), 48_000, 128).unwrap();
    prism.set_parameter(2, 1.0);
    prism.set_parameter(28, 0.0);
    let meter = prism.enable_observation().unwrap();
    let mut frames = [[0.75, -0.75]; 128];
    prism.process(
        &mut frames,
        ProcessContext {
            start_frame: 0,
            beat: 0.0,
            bpm: 120.0,
            playing: true,
            beats_per_bar: 4.0,
            sidechain: None,
        },
    );

    let mut scope = [0.0; 20];
    assert_eq!(meter.read_scope(&mut scope), scope.len());
    // Nota maps the default high crossover (0.693) and a peak of 0.75 with scalar FastMath.
    assert!((scope[19] - 2_398.97).abs() < 0.003, "{scope:?}");
    assert!((scope[7] - (-2.498_845)).abs() < 2.0e-5, "{scope:?}");
}
