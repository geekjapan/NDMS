// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::Tensor;

struct Decoder {
    calls: Vec<(Vec<f32>, Vec<f32>)>,
    invalid: Option<f32>,
}

impl TensorRunner for Decoder {
    fn first_input_name(&self) -> Option<&str> {
        Some("latent")
    }
    fn run(
        &mut self,
        inputs: &[Input<'_>],
        outputs: &[&str],
        _: &Cancellation,
    ) -> Result<Vec<Tensor>, AnalysisError> {
        let [latent, condition] = inputs else {
            panic!("expected two inputs")
        };
        assert_eq!(latent.name, "latent");
        assert_eq!(condition.name, "condition");
        assert_eq!(outputs, ["curve"]);
        let (width, length, samples) = if condition.data.len() == 4 {
            (8, 4, 400)
        } else {
            (4, 3, 100)
        };
        assert_eq!(latent.shape, [1, width]);
        assert_eq!(condition.shape, [1, length]);
        self.calls
            .push((latent.data.to_vec(), condition.data.to_vec()));
        let data = match self.invalid {
            Some(value) => vec![value; samples],
            None if length == 3 => vec![1.0; samples],
            None => (0..samples)
                .map(|i| (i as f32 * 0.173 + latent.data[0]).sin())
                .collect(),
        };
        Ok(vec![Tensor {
            shape: vec![1, data.len()],
            data,
        }])
    }
}

#[test]
fn lilt_decoder_conditions_and_deterministic_sample_envelopes() {
    let cancel = Cancellation::default();
    let note = Note {
        duration: 1.0,
        midi: 81,
        dynamics: 0.25,
    };
    let take = Take {
        seeds: [42, 42, 42, 42],
        controls: [5.5, 35.0, 0.0, 0.0, 0.0, 0.001, 0.001, 0.75, 1.0, 0.15],
        ..Take::default()
    };
    let mut decoder = Decoder {
        calls: Vec::new(),
        invalid: None,
    };
    let attack = generate(&note, take, Layer::Attack, Some(&mut decoder), &cancel).unwrap();
    let release = generate(&note, take, Layer::Release, Some(&mut decoder), &cancel).unwrap();
    let vib = generate(&note, take, Layer::Vibrato, Some(&mut decoder), &cancel).unwrap();
    let drift = generate(&note, take, Layer::Drift, None, &cancel).unwrap();
    assert!((attack[0] - 37.5).abs() < 1e-10);
    assert!((release[199] - 50.0).abs() < 1e-10);
    assert!(
        attack[99..]
            .iter()
            .chain(&release[..101])
            .all(|&x| x == 0.0)
    );
    assert_eq!(vib[0], 0.0);
    assert_eq!(vib[199], 0.0);
    assert!((vib[100] - 35.0 * (TAU * 2.75).sin()).abs() < 1e-10);
    assert_eq!(drift[0], 0.0);
    assert_eq!(drift[199], 0.0);
    assert_eq!(
        drift,
        generate(&note, take, Layer::Drift, None, &cancel).unwrap()
    );
    assert_eq!(decoder.calls[0].1, [0.5, 0.25, 0.0]);
    assert_eq!(decoder.calls[1].1, [0.5, 0.25, 1.0]);
    assert_eq!(decoder.calls[2].1, [0.5, 0.25, 0.0, 0.5]);
    assert_eq!(decoder.calls[0].0, decoder.calls[2].0[..4]);
    assert!((decoder.calls[0].0[0] - 0.41471976).abs() < 1e-6);
    assert_ne!(decoder.calls[2].0, decoder.calls[3].0);

    let human = Take {
        controls: Take::default().controls,
        ..take
    };
    let longer = Note {
        duration: 2.0,
        ..note
    };
    let vib = generate(&note, human, Layer::Vibrato, Some(&mut decoder), &cancel).unwrap();
    let extended = generate(&longer, human, Layer::Vibrato, Some(&mut decoder), &cancel).unwrap();
    assert_eq!(vib[..140], extended[..140]);
    assert!(vib[40..140].iter().any(|&value| value.abs() > 10.0));
}

#[test]
fn lilt_rejects_missing_invalid_and_cancelled_decoder_work() {
    let cancel = Cancellation::default();
    let note = Note {
        duration: 0.5,
        midi: 69,
        dynamics: 0.5,
    };
    let take = Take::default();
    assert!(matches!(
        generate(&note, take, Layer::Vibrato, None, &cancel),
        Err(AnalysisError::Controls(MISSING_MODEL_IDENTITY))
    ));
    let mut decoder = Decoder {
        calls: Vec::new(),
        invalid: Some(f32::NAN),
    };
    assert!(matches!(
        generate(&note, take, Layer::Attack, Some(&mut decoder), &cancel),
        Err(AnalysisError::Tensor(_))
    ));
    cancel.cancel();
    assert!(matches!(
        generate(&note, take, Layer::Release, Some(&mut decoder), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    assert_eq!(decoder.calls.len(), 1);
}
