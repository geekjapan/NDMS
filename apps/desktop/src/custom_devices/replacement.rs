// SPDX-License-Identifier: AGPL-3.0-only

use ndms_session::{Command, EditPreview};

use super::*;

pub(crate) struct ReplacementReview {
    preview: EditPreview,
    outgoing: Option<Arc<Review>>,
    mode: ApplyMode,
    pub(crate) successor: Arc<Review>,
}

enum ApplyMode {
    Live(Arc<CustomTelemetry>),
    Stopped(Option<Arc<CustomTelemetry>>),
}

impl ReplacementReview {
    pub(crate) fn stamp(&self) -> Stamp {
        self.preview.stamp()
    }

    pub(crate) fn live(&self) -> bool {
        matches!(self.mode, ApplyMode::Live(_))
    }

    /// A device without an approval is not running, so that it can start during playback.
    pub(crate) fn starts_device(&self) -> bool {
        matches!(self.mode, ApplyMode::Stopped(None))
    }

    pub(crate) fn target(&self) -> Target {
        self.successor.target
    }

    pub(crate) fn clears_sample(&self, slot: usize) -> bool {
        self.successor.samples[slot] == [0; 32]
            && self
                .outgoing
                .as_ref()
                .is_some_and(|previous| previous.samples[slot] != [0; 32])
    }

    pub(crate) fn outgoing_digest(&self) -> Option<ProgramDigest> {
        Some(self.outgoing.as_ref()?.validation.as_ref().ok()?.digest)
    }

    fn check(&self, session: &ProjectSession) -> Result<(), String> {
        let (position, row) =
            resolve(session, self.successor.target).ok_or("This custom device was replaced.")?;
        if self.stamp() != session.stamp()
            || !self.outgoing.as_ref().map_or_else(
                || row["state"].as_str().is_none_or(str::is_empty),
                |current| current.matches(session),
            )
            || self
                .successor
                .stored_at(self.preview.document(), position)
                .is_none()
        {
            return Err("The project or saved inputs changed. Review the draft again.".into());
        }
        Ok(())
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
            })
            .ok_or_else(|| "Live replacement needs a currently approved device.".into())
    }

    pub(crate) fn review_replacement(
        &self,
        session: &ProjectSession,
        device: Device,
        source: &str,
        samples: Option<SampleSlots>,
        live: bool,
    ) -> Result<ReplacementReview, String> {
        let target = device.into();
        let (row, current) = resolve(session, target).ok_or("This custom device was replaced.")?;
        let expected = kind(device.stage, current).ok_or("Apply requires a Custom device.")?;
        // A MIDI effect without an approval only lets notes pass. It can start as after a review.
        let live = live && !(expected == Kind::Midi && !self.active.contains_key(&target.key()));
        let (outgoing, mode) = if live {
            let grant = self.replacement_outgoing(session, target)?;
            (
                Some(grant.review.clone()),
                ApplyMode::Live(grant.telemetry.clone()),
            )
        } else {
            let review = current["state"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|_| Review::read(session, target))
                .transpose()?;
            let telemetry = self
                .active
                .get(&target.key())
                .map(|grant| grant.telemetry.clone());
            (review, ApplyMode::Stopped(telemetry))
        };
        let commands = source_edit(device, source, samples, outgoing.as_deref());
        let preview = session
            .preview(session.stamp(), &commands)
            .map_err(|error| error.to_string())?;
        let document = preview.document();
        let value = row.get(document.manifest());
        let stored = bundle::read(document, value)?;
        let successor = Review::from_bundle(session, document, target, value, stored, expected);
        successor.key()?;
        if outgoing
            .as_ref()
            .is_some_and(|old| old.identity == successor.identity)
        {
            return Err("The draft has the same source and samples as the saved version.".into());
        }
        Ok(ReplacementReview {
            preview,
            outgoing,
            mode,
            successor,
        })
    }

    pub(crate) fn apply_stopped(
        &mut self,
        session: &mut ProjectSession,
        reviewed: ReplacementReview,
        rate: u32,
    ) -> Result<Notice, String> {
        reviewed.check(session)?;
        let target = reviewed.successor.target;
        let ApplyMode::Stopped(expected) = &reviewed.mode else {
            return Err("Playback stopped. Review the draft again.".into());
        };
        let active = self.active.get(&target.key());
        match (active, expected) {
            (None, None) => {}
            (Some(grant), Some(expected)) if Arc::ptr_eq(&grant.telemetry, expected) => {}
            _ => return Err("The outgoing approval changed. Review the draft again.".into()),
        }
        let instance = self.next_instance_for(target)?;
        let key = reviewed.successor.key()?;
        let mut consent = Consent::build(
            reviewed.preview.document(),
            reviewed.stamp(),
            instance,
            reviewed.successor,
            key,
            &[],
        )?;
        // Preparation also checks rate-dependent memory and the full voice count
        // against the renderer's block budget. It does not run the user's code.
        consent
            .program
            .prepare(rate, ndms_engine::MIX_FRAMES)
            .map_err(|error| error.to_string())?;
        let stamp = session
            .commit_preview(reviewed.preview)
            .map_err(|err| err.to_string())?;
        consent.source_stamp = stamp;
        let notice = self.applied_notice(&consent, false);
        self.next_instance = instance;
        self.active.insert(target.key(), consent);
        self.refresh(session);
        Ok(notice)
    }

    fn applied_notice(&self, consent: &Consent, live: bool) -> Notice {
        Notice::ReplacementApplied {
            live,
            stamp: consent.source_stamp,
            review: consent.review.clone(),
            telemetry: consent.telemetry.clone(),
            remembered: self.remembered.keys.contains(&consent.key),
            library: library::CardLibrary::default(),
        }
    }

    fn check_replacement(
        &self,
        session: &ProjectSession,
        reviewed: &ReplacementReview,
    ) -> Result<&Consent, String> {
        reviewed.check(session)?;
        let outgoing = self.replacement_outgoing(session, reviewed.successor.target)?;
        if !matches!(&reviewed.mode, ApplyMode::Live(telemetry) if Arc::ptr_eq(&outgoing.telemetry, telemetry))
        {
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
        let consent = Consent::build(
            reviewed.preview.document(),
            reviewed.stamp(),
            outgoing.instance,
            reviewed.successor.clone(),
            reviewed.successor.key()?,
            &[],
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
        consent.source_stamp = session
            .commit_preview(reviewed.preview)
            .map_err(|error| error.to_string())?;
        let notice = self.applied_notice(&consent, true);
        let current = self
            .active
            .get_mut(&consent.review.target.key())
            .expect("checked outgoing approval");
        consent.outgoing_tail = current.token.take().filter(Approval::retire_for_fade);
        *current = consent;
        self.refresh(session);
        Ok(notice)
    }
}
