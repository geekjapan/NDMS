// SPDX-License-Identifier: AGPL-3.0-only
// Grouped source review follows Nota TrustReviewWindow.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use crate::settings::loc;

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
        mode: Mode,
        result: mpsc::Receiver<Result<Vec<ScriptHost>, String>>,
    },
}

enum Mode {
    Session,
    Remember,
    Restore,
}

struct Batch {
    remember: bool,
    stamp: Stamp,
    items: Vec<Item>,
    selected: usize,
}

struct Item {
    review: Review,
    selected: bool,
}

enum Inspection {
    None,
    Pending,
    Ready(Arc<ScriptInspection>),
}

struct Grant {
    remembered: bool,
    inspection: Inspection,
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

    /// Approvals of scripts that the written project still holds with the same source and entry.
    /// Saving does not ask for them again, as with Nota's ScriptingService.cs 114-131.
    pub(super) fn after_save(mut self, session: &ProjectSession) -> Self {
        self.view = None;
        self.grants.retain_mut(|grant| {
            grant.host.is_approved(grant.bundle.fingerprint())
                && grant.bundle.after_save(session).is_ok_and(|moved| {
                    grant.bundle = moved;
                    true
                })
        });
        self
    }

    pub(super) fn is_verifying(&self) -> bool {
        matches!(self.view, Some(View::Checking { .. }))
    }

    pub(super) fn suspend(&mut self) {
        if !matches!(
            self.view,
            Some(View::Checking {
                mode: Mode::Restore,
                ..
            })
        ) {
            self.close();
        }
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

    fn active_grant(&self, bundle: &BundleScript) -> Option<&Grant> {
        self.grants
            .iter()
            .find(|grant| grant.bundle == *bundle && grant.host.is_approved(bundle.fingerprint()))
    }

    pub(super) fn approval(&self, bundle: &BundleScript) -> Option<ScriptHost> {
        Some(self.active_grant(bundle)?.host.clone())
    }

    pub(super) fn remembered(&self, bundle: &BundleScript) -> bool {
        self.active_grant(bundle)
            .is_some_and(|grant| grant.remembered)
    }

    pub(super) fn grant(&mut self, bundle: BundleScript, host: ScriptHost, remembered: bool) {
        self.grants.retain(|grant| !grant.bundle.same_item(&bundle));
        host.approve(bundle.fingerprint());
        self.grants.push(Grant {
            bundle,
            host,
            remembered,
            inspection: Inspection::Pending,
        });
    }

    pub(super) fn inspection(&self, bundle: &BundleScript) -> Option<Arc<ScriptInspection>> {
        match &self.active_grant(bundle)?.inspection {
            Inspection::Ready(inspection) => Some(inspection.clone()),
            _ => None,
        }
    }

    /// Approved scripts that listen to events.
    pub(super) fn listeners(
        &self,
    ) -> impl Iterator<Item = (&BundleScript, &ScriptHost, &Arc<ScriptInspection>)> {
        self.grants.iter().filter_map(|grant| {
            let Inspection::Ready(inspection) = &grant.inspection else {
                return None;
            };
            (event_watch::has_supported_listener(inspection)
                && grant.host.is_approved(grant.bundle.fingerprint()))
            .then_some((&grant.bundle, &grant.host, inspection))
        })
    }

    /// Why the tool is not offered under its name. The scripts are declared in the order of their
    /// approval, so of two tools with one name the first keeps it (ScriptingService.cs 307-330).
    pub(super) fn name_clash<'a>(
        &'a self,
        bundle: &BundleScript,
        tool: &ToolDeclaration,
        published: impl IntoIterator<Item = &'a ToolDeclaration>,
    ) -> Option<String> {
        let mut declared: Vec<_> = published.into_iter().collect();
        for grant in &self.grants {
            if grant.bundle.same_item(bundle) {
                break;
            }
            if let Inspection::Ready(inspection) = &grant.inspection
                && let Some(other) = &inspection.tool
                && grant.host.is_approved(grant.bundle.fingerprint())
                && other
                    .name_clash(declared.iter().copied(), ndms_mcp::is_tool_name)
                    .is_none()
            {
                declared.push(other);
            }
        }
        tool.name_clash(declared, ndms_mcp::is_tool_name)
    }

    pub(super) fn local_tools(
        &self,
        session: &ProjectSession,
    ) -> impl Iterator<Item = (KeptPaletteTool, ToolRef<'_>)> {
        self.grants.iter().filter_map(move |grant| {
            let Inspection::Ready(inspection) = &grant.inspection else {
                return None;
            };
            let declaration = inspection.tool.as_ref()?;
            let bundle = &grant.bundle;
            if self.name_clash(bundle, declaration, []).is_some()
                || declaration.can == ToolAccess::Destroy
                || !grant.host.is_approved(bundle.fingerprint())
            {
                return None;
            }
            let bundle = match bundle.verified_relocation(session) {
                Ok(Some(bundle)) => Cow::Owned(bundle),
                Ok(None) => Cow::Borrowed(bundle),
                Err(_) => {
                    grant.host.revoke(bundle.fingerprint());
                    return None;
                }
            };
            Some((
                KeptPaletteTool::Local(Arc::downgrade(inspection)),
                ToolRef {
                    host: &grant.host,
                    bundle,
                    declaration,
                },
            ))
        })
    }

    pub(super) fn revoke(&mut self, bundle: &BundleScript) {
        self.grants.retain(|grant| !grant.bundle.same_item(bundle));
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

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        remembered: &remembered::Store,
    ) -> Option<Intent> {
        let stamp = session.stamp();
        let mut intent = None;
        ui.heading(loc("Review project scripts"));
        match self.view.as_mut()? {
            View::Checking { .. } => {
                ui.spinner();
                ui.label(loc("Verifying the script sandbox…"));
            }
            View::Reviewing(batch) if batch.stamp != stamp => {
                ui.colored_label(
                    theme::role("Danger"),
                    loc("The project changed. Open a new review."),
                );
            }
            View::Reviewing(batch) => {
                let count = batch.items.len();
                let selected = batch.items.iter().filter(|item| item.selected).count();
                let valid_count = batch
                    .items
                    .iter()
                    .filter(|item| item.review.validation_error.is_none())
                    .count();
                ui.label(format!(
                    "{selected} of {count} sources selected for approval"
                ));
                // Show every target in the project on the same screen so the user can inspect any
                // source before approving one or all (Nota TrustReviewWindow.cs:56-57).
                egui::ScrollArea::vertical()
                    .id_salt("project-trust-list")
                    .max_height(110.0)
                    .show(ui, |ui| {
                        for (index, entry) in batch.items.iter().enumerate() {
                            let status = if entry.review.validation_error.is_some() {
                                "Invalid"
                            } else if entry.selected {
                                "Reviewed"
                            } else {
                                "Pending"
                            };
                            let label = format!(
                                "{} · {}",
                                display_source(entry.review.bundle.name()),
                                status
                            );
                            if ui
                                .selectable_label(batch.selected == index, label)
                                .clicked()
                            {
                                batch.selected = index;
                            }
                        }
                    });
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            batch.selected > 0,
                            theme::quiet_button(loc("Previous script")),
                        )
                        .clicked()
                    {
                        batch.selected -= 1;
                    }
                    if ui
                        .add_enabled(
                            batch.selected + 1 < count,
                            theme::quiet_button(loc("Next script")),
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
                    item.review
                        .show_source(ui, remembered.previous(session, &item.review.bundle));
                });
                if let Some(error) = &item.review.validation_error {
                    ui.colored_label(theme::role("Danger"), display_source(error));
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
                    batch.remember = false;
                }
                let partial = selected > 0 && selected < count;
                if selected > 0
                    && batch
                        .items
                        .iter()
                        .filter(|item| item.selected)
                        .all(|item| remembered.available(session, &item.review.bundle))
                {
                    ui.checkbox(
                        &mut batch.remember,
                        loc("Remember selected sources on this PC"),
                    )
                    .on_hover_text(loc(
                        "Save the selected text locally and recheck it when this project opens.",
                    ));
                } else {
                    batch.remember = false;
                }
                ui.horizontal_wrapped(|ui| {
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
                    if ui
                        .add_enabled(valid_count > 0, theme::primary_button(loc("Allow all")))
                        .on_hover_text(loc(
                            "Approve every valid source listed above for its exact current content. Changing any source revokes its approval.",
                        ))
                        .clicked()
                    {
                        intent = Some(Intent::AllowAllProject);
                    }
                });
            }
        }
        if ui.add(theme::quiet_button(loc("Keep off"))).clicked() {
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

pub(super) fn verify_hosts(count: usize) -> Result<Vec<ScriptHost>, String> {
    let worker = installed_worker()?;
    let hosts = (0..count)
        .map(|_| ScriptHost::new(&worker).map_err(|error| error.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    hosts
        .first()
        .ok_or("There are no reviewed scripts to approve.")?
        .verify_sandbox()
        .map_err(|error| error.to_string())?;
    Ok(hosts)
}

impl ScriptPanel {
    pub(super) fn inspect_next(&mut self, session: &ProjectSession, ctx: &Context) {
        if self.busy() {
            return;
        }
        for grant in &mut self.project_trust.grants {
            if !matches!(grant.inspection, Inspection::Pending) {
                continue;
            }
            grant.inspection = Inspection::None;
            let run = grant
                .host
                .prepare_bundle_inspection(session, &grant.bundle)
                .map_err(|error| error.to_string())
                .and_then(|run| {
                    Pending::spawn(
                        session,
                        ctx,
                        grant.host.clone(),
                        run,
                        Cancellation::default(),
                        Purpose::Reinspect(Box::new(grant.bundle.clone())),
                        RunInputs::default(),
                    )
                });
            match run {
                Ok(run) => {
                    self.pending = Some(run);
                    return;
                }
                Err(error) => {
                    grant.host.revoke(grant.bundle.fingerprint());
                    self.feedback = Some(Err(error));
                }
            }
        }
    }

    pub(super) fn finish_reinspection(
        &mut self,
        session: &ProjectSession,
        bundle: &BundleScript,
        staged: Result<StagedRun, ScriptError>,
        cancel: &Cancellation,
    ) {
        let Some(grant) = self
            .project_trust
            .grants
            .iter_mut()
            .find(|grant| grant.bundle == *bundle)
        else {
            return;
        };
        let result = bundle
            .verify_session(session)
            .and(staged)
            .and_then(|staged| grant.host.finish_inspection(staged, cancel));
        match result {
            Ok(inspection) => {
                let inspection = Arc::new(inspection);
                if let Some(review) = &mut self.review
                    && review.bundle == *bundle
                {
                    review.inspection = Some(inspection.clone());
                }
                grant.inspection = Inspection::Ready(inspection);
            }
            // Plain scripts can call nota at top level. Inspection exposes no project API.
            Err(ScriptError::Rejected(_))
                if !cancel.is_cancelled()
                    && bundle.kind() == BundleScriptKind::JavaScript
                    && grant.host.is_approved(bundle.fingerprint()) =>
            {
                self.authoring_notice =
                    Some("No callable declaration found. Review the script to run it manually.");
            }
            Err(error) => {
                self.project_trust.revoke(bundle);
                if let Some(review) = &mut self.review
                    && review.bundle == *bundle
                {
                    review.revoke();
                }
                self.feedback = Some(Err(format!("Could not recheck {}. {error}", bundle.name())));
            }
        }
    }

    pub(super) fn restore_approvals(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
    ) -> Result<(), String> {
        let mut bundles = self.remembered.candidates(session, &self.library);
        bundles.retain(|bundle| self.project_trust.approval(bundle).is_none());
        let count = bundles.len();
        if count != 0 {
            self.project_trust.view = Some(View::Checking {
                stamp: session.stamp(),
                bundles,
                mode: Mode::Restore,
                result: spawn_check(ctx, move || verify_hosts(count))?,
            });
        }
        Ok(())
    }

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
            remember: false,
        }));
        Ok(())
    }

    pub(super) fn begin_project_approval(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        verify_worker: impl FnOnce(usize) -> Result<Vec<ScriptHost>, String> + Send + 'static,
    ) -> Result<(), String> {
        self.begin_project_approval_with(session, ctx, false, verify_worker)
    }

    pub(super) fn begin_project_allow_all(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        verify_worker: impl FnOnce(usize) -> Result<Vec<ScriptHost>, String> + Send + 'static,
    ) -> Result<(), String> {
        self.begin_project_approval_with(session, ctx, true, verify_worker)
    }

    fn begin_project_approval_with(
        &mut self,
        session: &ProjectSession,
        ctx: &Context,
        allow_all: bool,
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
            .filter(|item| {
                if allow_all {
                    item.review.validation_error.is_none()
                } else {
                    item.selected
                }
            })
            .map(|item| item.review.bundle.clone())
            .collect();
        if bundles.is_empty() {
            return Err(if allow_all {
                "There are no valid scripts to allow.".into()
            } else {
                "Review and select a source before approving.".into()
            });
        }
        if let Err(error) = verify_batch(session, stamp, &bundles, &self.script_calls) {
            self.project_trust.close();
            return Err(error);
        }
        let count = bundles.len();
        let result = spawn_check(ctx, move || verify_worker(count))?;
        self.project_trust.view = Some(View::Checking {
            stamp,
            bundles,
            mode: if !allow_all && batch.remember {
                Mode::Remember
            } else {
                Mode::Session
            },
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
        let Some(View::Checking {
            stamp,
            bundles,
            mode,
            ..
        }) = self.project_trust.view.take()
        else {
            unreachable!("completed group verification");
        };
        match result.and_then(|hosts| {
            verify_batch(session, stamp, &bundles, &self.script_calls)?;
            if hosts.len() != bundles.len() {
                return Err("Sandbox verification did not produce a host for each script.".into());
            }
            match mode {
                Mode::Remember => self.remembered.remember(session, &self.library, &bundles)?,
                Mode::Restore => {
                    self.remembered.load()?;
                    if !bundles
                        .iter()
                        .all(|bundle| self.remembered.matches(session, &self.library, bundle))
                    {
                        return Err(
                            "Saved script approval changed. Review the source again.".into()
                        );
                    }
                }
                Mode::Session => {}
            }
            for (bundle, host) in bundles.into_iter().zip(hosts) {
                if let Some(review) = &mut self.review
                    && review.bundle == bundle
                {
                    review.revoke();
                    review.approval = Some(host.clone());
                }
                self.project_trust
                    .grant(bundle, host, !matches!(mode, Mode::Session));
            }
            Ok(())
        }) {
            Ok(()) => {
                self.authoring_notice = Some(match mode {
                    Mode::Session => "Reviewed scripts approved for this project session.",
                    Mode::Remember => "Reviewed scripts remembered on this PC.",
                    Mode::Restore => "Rechecked saved script approvals.",
                })
            }
            Err(error) => self.feedback = Some(Err(error)),
        }
        ctx.request_repaint();
    }
}
