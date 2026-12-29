// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, EditPreview};

use super::*;

pub(crate) struct ReplacementReview {
    preview: EditPreview,
    outgoing: Arc<Review>,
    outgoing_telemetry: Arc<CustomTelemetry>,
    pub(crate) successor: Arc<Review>,
}

impl ReplacementReview {
    pub(crate) fn stamp(&self) -> Stamp {
        self.preview.stamp()
    }

    pub(crate) fn outgoing_digest(&self) -> ProgramDigest {
        self.outgoing
            .validation
            .as_ref()
            .expect("approved source")
            .digest
    }

    pub(crate) fn source_digest(&self) -> ProgramDigest {
        self.successor.identity.source
    }
}

pub(crate) struct ApprovedReplacement {
    pub(crate) deadline: std::time::Instant,
    reviewed: Box<ReplacementReview>,
    consent: Consent,
}

impl ApprovedReplacement {
    pub(crate) fn stamp(&self) -> Stamp {
        self.reviewed.stamp()
    }

    pub(crate) fn document(&self) -> &ProjectDocument {
        self.reviewed.preview.document()
    }
}

pub(crate) fn source_edit(
    device: Device,
    source: &str,
    samples: Option<SampleSlots>,
    current: Option<&Review>,
) -> Vec<Command> {
    let mut commands = vec![Command::SetCustomDeviceSource {
        device: device.id,
        source: source.to_owned(),
    }];
    if let Some(samples) = samples {
        // SetCustomDeviceSamples replaces only the slots it receives.
        if let Some(current) = current {
            for (slot, digest) in current.samples.iter().enumerate() {
                if *digest != [0; 32] && !samples.iter().any(|(i, _)| usize::from(*i) == slot) {
                    commands.push(Command::SetCustomDeviceSample {
                        device: device.id,
                        slot: slot as u8,
                        wav: None,
                    });
                }
            }
        }
        if !samples.is_empty() {
            commands.push(Command::SetCustomDeviceSamples {
                device: device.id,
                samples,
            });
        }
    }
    commands
}

impl Approvals {
    fn replacement_outgoing(
        &self,
        session: &ProjectSession,
        target: Target,
    ) -> Result<&Consent, String> {
        let (Row::Track { track, .. }, row) =
            resolve(session, target).ok_or("This custom device was replaced.")?
        else {
            return Err("Live replacement requires a track device.".into());
        };
        let frozen = &session.document().manifest()["tracks"][track]["frozenState"];
        if row["bypassed"] == true || (!frozen.is_null() && frozen != "") {
            return Err("Enable the device and unfreeze its track before switching.".into());
        }
        self.active
            .get(&target.key())
            .filter(|grant| {
                !grant.deferred_live_audio
                    && !matches!(grant.telemetry.fault().0, 3 | 4)
                    && grant.source_stamp == session.stamp()
                    && grant.review.matches(session)
                    && matches!(grant.program.kind(), Kind::Audio | Kind::Instrument)
            })
            .ok_or_else(|| {
                "Live replacement needs a currently approved audio effect or instrument.".into()
            })
    }

    pub(super) fn review_replacement(
        &self,
        session: &ProjectSession,
        device: Device,
        source: &str,
        samples: Option<SampleSlots>,
    ) -> Result<ReplacementReview, String> {
        let target = device.into();
        let outgoing = self.replacement_outgoing(session, target)?;
        let (row, _) = resolve(session, target).ok_or("This custom device was replaced.")?;
        let preview = session
            .preview(
                session.stamp(),
                &source_edit(device, source, samples, Some(&outgoing.review)),
            )
            .map_err(|error| error.to_string())?;
        let document = preview.document();
        let value = row.get(document.manifest());
        let stored = bundle::read(document, value)?;
        let successor = Review::from_bundle(
            session.stamp().generation,
            document,
            target,
            value,
            stored,
            outgoing.program.kind(),
        );
        successor.key()?;
        if successor.identity == outgoing.review.identity {
            return Err(
                "The draft has the same source and samples as the approved version.".into(),
            );
        }
        Ok(ReplacementReview {
            preview,
            outgoing: outgoing.review.clone(),
            outgoing_telemetry: outgoing.telemetry.clone(),
            successor,
        })
    }

    fn check_replacement(
        &self,
        session: &ProjectSession,
        reviewed: &ReplacementReview,
    ) -> Result<&Consent, String> {
        if reviewed.stamp() != session.stamp() {
            return Err("The project changed. Review a new live replacement.".into());
        }
        let outgoing = self.replacement_outgoing(session, reviewed.successor.target)?;
        if !Arc::ptr_eq(&outgoing.telemetry, &reviewed.outgoing_telemetry) {
            return Err("The outgoing approval changed. Review a new live replacement.".into());
        }
        Ok(outgoing)
    }

    pub(crate) fn approve_replacement(
        &mut self,
        session: &ProjectSession,
        reviewed: Box<ReplacementReview>,
    ) -> Result<(ApprovedReplacement, Plan), String> {
        let outgoing = self.check_replacement(session, &reviewed)?;
        let latency = outgoing.program.latency_frames();
        let consent = self.build_consent(
            reviewed.preview.document(),
            reviewed.stamp(),
            outgoing.instance,
            reviewed.successor.clone(),
            reviewed.successor.key()?,
        )?;
        if consent.program.latency_frames() != latency {
            return Err(
                "Live replacement requires the same latency. Use Save source to change latency."
                    .into(),
            );
        }
        let replacement = ApprovedReplacement {
            reviewed,
            consent,
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(10),
        };
        let plan = self.prepare_selected_plan(session, false, Some(&replacement.consent))(
            replacement.document(),
        )?;
        Ok((replacement, plan))
    }

    pub(crate) fn commit_replacement(
        &mut self,
        session: &mut ProjectSession,
        replacement: ApprovedReplacement,
    ) -> Result<Notice, String> {
        self.check_replacement(session, &replacement.reviewed)?;
        let ApprovedReplacement {
            reviewed,
            mut consent,
            ..
        } = replacement;
        let current = self
            .active
            .get_mut(&consent.review.target.key())
            .expect("checked outgoing approval");
        current.source_lease = Arc::new(());
        let stamp = session
            .commit_preview(reviewed.preview)
            .map_err(|error| error.to_string())?;
        consent.source_stamp = stamp;
        let notice = Notice::ReplacementApplied {
            stamp,
            review: consent.review.clone(),
            telemetry: consent.telemetry.clone(),
            remembered: self.remembered.keys.contains(&consent.key),
            library: library::CardLibrary::default(),
        };
        consent.outgoing_tail = current.token.take().filter(Approval::retire_for_fade);
        *current = consent;
        self.refresh(session);
        Ok(notice)
    }
}
