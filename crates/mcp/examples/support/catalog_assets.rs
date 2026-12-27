// SPDX-License-Identifier: AGPL-3.0-only

use std::fs::File;
use std::io::{Seek, Write};
use std::sync::Arc;

use ndms_mcp::{
    ApprovedSample, ApprovedSampleCatalog, HostAction, HostRequest, HostRequestError, McpServer,
    MosaicImportFormat, MosaicPackAction, MosaicPresetSelection, MultisampleSource, SampleKind,
    TempoSource, UserPreset, prepare_mosaic_factory,
};
use ndms_project::PreparedAudio;
use ndms_session::{DeviceKind, ProjectSession};

#[path = "../../tests/support/synthetic_sf2.rs"]
mod soundfont_fixture;

const SAMPLE: &str = "ndms-sample:fixture-c4";
const NEIGHBOR: &str = "ndms-sample:fixture-d4";
const SF2: &str = "ndms-mosaic:catalog-sf2";
const SFZ: &str = "ndms-mosaic:catalog-sfz";

pub struct Assets {
    sample: PreparedAudio,
    neighbor: Arc<ndms_media::Audio>,
    sf2: File,
    sfz: File,
}

impl Assets {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let tone = |hz: f64| {
            Arc::new(ndms_media::Audio {
                sample_rate: 48_000,
                frames: (0..12_000)
                    .map(|frame| {
                        let phase = std::f64::consts::TAU * f64::from(frame) * hz / 48_000.;
                        [(0.2 * phase.sin()) as f32; 2]
                    })
                    .collect(),
            })
        };
        let sample = PreparedAudio::stage(tone(261.626), 1)?;
        let neighbor = tone(293.665);
        let sf2 = temporary_input(&soundfont_fixture::synthetic_sf2())?;
        let sfz = temporary_input(b"<region> sample=fixture.wav key=60\n")?;
        Ok(Self {
            sample,
            neighbor,
            sf2,
            sfz,
        })
    }

    pub fn publish(
        &self,
        server: &mut McpServer,
        session: &ProjectSession,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cancellation = ndms_analysis::Cancellation::default();
        let profile = |audio: &ndms_media::Audio, id: &str, name: &str| {
            let mut job = ndms_analysis::Job {
                cancellation: &cancellation,
                progress: &mut |_| {},
            };
            Ok::<_, ndms_analysis::AnalysisError>(ApprovedSample {
                id: id.into(),
                name: name.into(),
                kind: SampleKind::OneShot,
                bpm: 0.,
                key: None,
                duration_sec: 0.25,
                bpm_source: TempoSource::Unknown,
                timbre: Some(ndms_analysis::timbre(audio, &mut job)?),
            })
        };
        server.set_sample_catalog(Some(ApprovedSampleCatalog::new(
            vec![
                profile(self.sample.audio(), "fixture-c4", "Sample 1")?,
                profile(&self.neighbor, "fixture-d4", "Sample 2")?,
            ],
            0,
        )?))?;
        server.set_sample_load_publication(
            session.stamp(),
            true,
            &[SAMPLE.into(), NEIGHBOR.into()],
        )?;
        let mut params = ndms_effects::builtin_parameters(4)
            .ok_or("Missing Utility parameters")?
            .iter()
            .map(|parameter| f64::from(parameter.default))
            .collect::<Vec<_>>();
        params[0] = 3.;
        let preset = UserPreset::new("Fixture Utility".into(), DeviceKind::Audio, 4, &params)
            .ok_or("Invalid fixture preset")?;
        server.set_user_presets(Some(&[preset]));
        Ok(())
    }

    pub fn apply(&self, session: &mut ProjectSession, request: HostRequest) {
        match request.action() {
            HostAction::SampleLoad(action) if action.reference == SAMPLE => {
                let _ = request.commit_sample_load(session, self.sample.clone(), None);
            }
            HostAction::FactoryKit(_) => {
                if let Ok(work) = request.prepare_factory_kit(session)
                    && let Ok(prepared) = work.prepare()
                {
                    let _ = prepared.commit(session);
                }
            }
            HostAction::MosaicPack(MosaicPackAction::Load {
                preset: MosaicPresetSelection::Factory(index),
                ..
            }) => {
                let Ok((plan, samples)) = prepare_mosaic_factory(*index, || request.is_cancelled())
                else {
                    request.finish(Err(HostRequestError::Failed), session.stamp());
                    return;
                };
                if let Ok(prepared) = request.prepare_mosaic_preset(session, plan, samples) {
                    let _ = prepared.commit(session);
                }
            }
            HostAction::MosaicImport(action) => {
                let input = match (action.reference.as_str(), action.options.format()) {
                    (SF2, MosaicImportFormat::Sf2) => &self.sf2,
                    (SFZ, MosaicImportFormat::Sfz) => &self.sfz,
                    _ => {
                        request.finish(Err(HostRequestError::Unavailable), session.stamp());
                        return;
                    }
                };
                let source = input.try_clone().and_then(|mut source| {
                    source.rewind()?;
                    Ok(source)
                });
                let Ok(source) = source else {
                    request.finish(Err(HostRequestError::Failed), session.stamp());
                    return;
                };
                if let Ok(work) = request.prepare_mosaic_import(session)
                    && let Ok(prepared) = work.prepare(
                        source,
                        |name| {
                            if name == "fixture.wav" {
                                File::open(self.sample.path()).map(Some)
                            } else {
                                Ok(None)
                            }
                        },
                        || false,
                    )
                {
                    let _ = prepared.commit(session);
                }
            }
            HostAction::Multisample(action) if action.dry_run && !action.save_presets => {
                let sources = [
                    (SAMPLE, "fixture C4.wav", self.sample.audio()),
                    (NEIGHBOR, "fixture D4.wav", &self.neighbor),
                ]
                .into_iter()
                .map(|(reference, name, audio)| MultisampleSource {
                    reference: reference.into(),
                    name: name.into(),
                    audio: Arc::clone(audio),
                    channels: 1,
                })
                .collect();
                if let Ok(work) = request.prepare_multisample(session)
                    && let Ok(prepared) = work.prepare(sources)
                {
                    let _ = prepared.commit(session);
                }
            }
            _ => request.finish(Err(HostRequestError::Unavailable), session.stamp()),
        }
    }
}

fn temporary_input(bytes: &[u8]) -> std::io::Result<File> {
    let mut file = tempfile::tempfile()?;
    file.write_all(bytes)?;
    file.rewind()?;
    Ok(file)
}
