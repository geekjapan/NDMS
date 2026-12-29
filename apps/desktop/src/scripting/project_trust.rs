// SPDX-License-Identifier: AGPL-3.0-only
// Grouped source review follows Nota TrustReviewWindow.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;

#[derive(Default)]
pub(super) struct ProjectTrust {
    view: Option<View>,
    grants: Vec<Grant>,
}

enum View {
    Reviewing(Batch),
    Checking {
        stamp: Stamp,
        bundles: Vec<BundleScript>,
        result: mpsc::Receiver<Result<Vec<ScriptHost>, String>>,
    },
}

struct Batch {
    stamp: Stamp,
    items: Vec<Item>,
    selected: usize,
}

struct Item {
    review: Review,
    selected: bool,
}

struct Grant {
    bundle: BundleScript,
    host: ScriptHost,
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.host.revoke(self.bundle.fingerprint());
    }
}

impl ProjectTrust {
    pub(super) fn is_open(&self) -> bool {
        self.view.is_some()
    }

    pub(super) fn is_verifying(&self) -> bool {
        matches!(self.view, Some(View::Checking { .. }))
    }

    pub(super) fn close(&mut self) {
        self.view = None;
    }

    pub(super) fn approved(&self, index: usize) -> bool {
        self.grants.iter().any(|grant| {
            grant.bundle.project_index() == Some(index)
                && grant.host.is_approved(grant.bundle.fingerprint())
        })
    }

    pub(super) fn approval(&self, bundle: &BundleScript) -> Option<ScriptHost> {
        self.grants
            .iter()
            .find(|grant| grant.bundle == *bundle && grant.host.is_approved(bundle.fingerprint()))
            .map(|grant| grant.host.clone())
    }

    pub(super) fn revoke(&mut self, bundle: &BundleScript) {
        self.grants.retain(|grant| grant.bundle != *bundle);
    }

    pub(super) fn recheck_all(&mut self, session: &ProjectSession) {
        self.grants.retain(|grant| {
            grant.host.is_approved(grant.bundle.fingerprint())
                && grant.bundle.verify_session(session).is_ok()
        });
    }

    pub(super) fn recheck(&mut self, session: &ProjectSession, index: usize) {
        self.grants.retain(|grant| {
            grant.bundle.project_index() != Some(index)
                || (grant.host.is_approved(grant.bundle.fingerprint())
                    && grant.bundle.verify_session(session).is_ok())
        });
    }

    pub(super) fn show(&mut self, ui: &mut Ui, stamp: Stamp) -> Option<Intent> {
        let mut intent = None;
        ui.heading("Review project scripts");
        match self.view.as_mut()? {
            View::Checking { .. } => {
                ui.spinner();
                ui.label("Verifying the script sandbox…");
            }
            View::Reviewing(batch) if batch.stamp != stamp => {
                ui.colored_label(theme::DANGER, "The project changed. Open a new review.");
            }
            View::Reviewing(batch) => {
                let count = batch.items.len();
                let selected = batch.items.iter().filter(|item| item.selected).count();
                ui.label(format!(
                    "{selected} of {count} sources selected for approval"
                ));
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(batch.selected > 0, theme::quiet_button("Previous script"))
                        .clicked()
                    {
                        batch.selected -= 1;
                    }
                    if ui
                        .add_enabled(
                            batch.selected + 1 < count,
                            theme::quiet_button("Next script"),
                        )
                        .clicked()
                    {
                        batch.selected += 1;
                    }
                });
                let item = &mut batch.items[batch.selected];
                ui.label(format!(
                    "{} of {count} · {}",
                    batch.selected + 1,
                    display_source(item.review.bundle.name())
                ));
                ui.push_id(("project-trust", batch.selected), |ui| {
                    item.review.show_source(ui);
                });
                if let Some(error) = &item.review.validation_error {
                    ui.colored_label(theme::DANGER, display_source(error));
                }
                let len = item.review.bundle.source().len();
                let last_page =
                    code_page_start(item.review.bundle.source(), item.review.page + 1) == len;
                if ui
                    .add_enabled(
                        item.selected || (last_page && item.review.validation_error.is_none()),
                        theme::quiet_button(if item.selected {
                            "Remove from approval"
                        } else {
                            "Mark source reviewed"
                        }),
                    )
                    .clicked()
                {
                    item.selected = !item.selected;
                }
                let partial = selected > 0 && selected < count;
                if ui
                    .add_enabled(
                        selected > 0,
                        theme::primary_button(if partial {
                            "Approve selected scripts"
                        } else {
                            "Approve all reviewed scripts"
                        }),
                    )
                    .clicked()
                {
                    intent = Some(Intent::ApproveProject);
                }
            }
        }
        if ui.add(theme::quiet_button("Keep off")).clicked() {
            intent = Some(Intent::KeepProjectScriptsOff);
        }
        intent
    }
}

fn verify_batch(
    session: &ProjectSession,
    stamp: Stamp,
    bundles: &[BundleScript],
    script_calls: &[Arc<CallableTool>],
) -> Result<(), String> {
    if stamp != session.stamp() {
        return Err("The project changed. Open a new review.".into());
    }
    for bundle in bundles {
        bundle
            .verify_session(session)
            .map_err(|error| format!("{}: {error}. Open a new review.", bundle.name()))?;
        if let Some(error) = Review::patch_error(bundle, script_calls) {
            return Err(error);
        }
    }
    Ok(())
}

impl ScriptPanel {
    pub(super) fn review_project(&mut self, session: &ProjectSession) -> Result<(), String> {
        if self.busy() || self.draft.is_some() || self.project_trust.is_open() {
            return Err("Finish the current script operation first.".into());
        }
        let mut items = Vec::new();
        for (index, value) in entries(session.document()).iter().enumerate() {
            let entry = Entry(value);
            if !entry.enabled()
                || !matches!(
                    value["kind"].as_str(),
                    None | Some("script" | "tool" | "toolPatch")
                )
            {
                continue;
            }
            let review = Review::load(session, index, &self.script_calls)
                .map_err(|error| format!("{}: {error}", entry.label()))?;
            let approved = |bundle: &BundleScript, host: &ScriptHost| {
                *bundle == review.bundle && host.is_approved(bundle.fingerprint())
            };
            if self.project_trust.approval(&review.bundle).is_some()
                || self.review.as_ref().is_some_and(|current| {
                    current
                        .approval
                        .as_ref()
                        .is_some_and(|host| approved(&current.bundle, host))
                })
                || self
                    .kept
                    .iter()
                    .any(|tool| approved(&tool.bundle, &tool.host))
            {
                continue;
            }
            items.push(Item {
                review,
                selected: false,
            });
        }
        if items.is_empty() {
            return Err("No enabled project scripts need review.".into());
        }
        self.project_trust.view = Some(View::Reviewing(Batch {
            stamp: session.stamp(),
            items,
            selected: 0,
        }));
        Ok(())
    }

    pub(super) fn begin_project_approval(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        verify_worker: impl FnOnce(usize) -> Result<Vec<ScriptHost>, String> + Send + 'static,
    ) -> Result<(), String> {
        if self.busy() || self.draft.is_some() {
            return Err("Finish the current script operation first.".into());
        }
        let Some(View::Reviewing(batch)) = &self.project_trust.view else {
            return Err("Open a project script review first.".into());
        };
        let stamp = batch.stamp;
        let bundles: Vec<_> = batch
            .items
            .iter()
            .filter(|item| item.selected)
            .map(|item| item.review.bundle.clone())
            .collect();
        if bundles.is_empty() {
            return Err("Review and select a source before approving.".into());
        }
        if let Err(error) = verify_batch(session, stamp, &bundles, &self.script_calls) {
            self.project_trust.close();
            return Err(error);
        }
        let count = bundles.len();
        let result = spawn_approval_check(ctx, move || verify_worker(count))?;
        self.project_trust.view = Some(View::Checking {
            stamp,
            bundles,
            result,
        });
        Ok(())
    }

    pub(super) fn poll_project_approval(&mut self, session: &ProjectSession, ctx: &Context) {
        let Some(View::Checking { stamp, result, .. }) = &self.project_trust.view else {
            return;
        };
        let result = if *stamp != session.stamp() {
            Err("The project changed. Open a new review.".into())
        } else {
            match result.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Err("Sandbox verification stopped unexpectedly.".into())
                }
            }
        };
        let Some(View::Checking { stamp, bundles, .. }) = self.project_trust.view.take() else {
            unreachable!("completed group verification");
        };
        match result.and_then(|hosts| {
            verify_batch(session, stamp, &bundles, &self.script_calls)?;
            if hosts.len() != bundles.len() {
                return Err("Sandbox verification did not produce a host for each script.".into());
            }
            for (bundle, host) in bundles.into_iter().zip(hosts) {
                self.project_trust
                    .grants
                    .retain(|grant| grant.bundle.project_index() != bundle.project_index());
                host.approve(bundle.fingerprint());
                if let Some(review) = &mut self.review
                    && review.bundle == bundle
                {
                    review.revoke();
                    review.approval = Some(host.clone());
                }
                self.project_trust.grants.push(Grant { bundle, host });
            }
            Ok(())
        }) {
            Ok(()) => {
                self.authoring_notice = Some("Reviewed scripts approved for this project session.")
            }
            Err(error) => self.feedback = Some(Err(error)),
        }
        ctx.request_repaint();
    }
}
