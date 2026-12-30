// SPDX-License-Identifier: AGPL-3.0-only
// One interpreter lasts for a whole listening session (Nota ScriptHost.Listeners.cs 85-150).

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

use std::{fs, path::Path};

use ndms_project::ProjectDocument;
use ndms_scripts::{ListenerSession, ScriptError, ScriptHost, review_bundle_script};
use ndms_session::ProjectSession;
use serde_json::{Value, json};

struct Fixture {
    _scratch: tempfile::TempDir,
    session: ProjectSession,
    host: ScriptHost,
}

impl Fixture {
    fn new(sources: &[&str]) -> Self {
        let scratch = tempfile::tempdir().unwrap();
        let bundle = scratch.path().join("synthetic.nota");
        fs::create_dir_all(bundle.join("scripting")).unwrap();
        let mut items = Vec::new();
        for (index, source) in sources.iter().enumerate() {
            let file = format!("scripting/item{index}.js");
            fs::write(bundle.join(&file), source).unwrap();
            items.push(
                json!({"kind":"script", "id":format!("synthetic{index}"), "file":file,
                "name":format!("Synthetic {index}"), "enabled":true}),
            );
        }
        let manifest = json!({"formatVersion":38, "transport":{"bpm":120},
            "scripting":{"items":items}});
        fs::write(bundle.join("project.json"), manifest.to_string()).unwrap();
        Self {
            _scratch: scratch,
            session: ProjectSession::new(ProjectDocument::open(&bundle).unwrap()),
            host: ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap(),
        }
    }

    fn listen(&self, index: usize) -> ListenerSession {
        let review = review_bundle_script(self.session.document(), index).unwrap();
        self.host.approve(review.fingerprint());
        let cancel = Default::default();
        let run = self
            .host
            .prepare_bundle_inspection(&self.session, &review)
            .unwrap();
        let inspection = self
            .host
            .finish_inspection(self.host.execute(run, &cancel).unwrap(), &cancel)
            .unwrap();
        self.host
            .start_listeners(&self.session, &review, &inspection)
            .unwrap()
    }

    fn event(
        &mut self,
        listener: &mut ListenerSession,
        event: &str,
        payload: Value,
    ) -> Result<Vec<String>, ScriptError> {
        let run = listener
            .prepare_event(&self.host, &self.session, event, payload)?
            .expect("matching listener");
        let staged = self.host.execute(run, listener.cancellation())?;
        Ok(listener
            .apply_event(&self.host, &mut self.session, staged)?
            .log)
    }
}

/// An event also has 50 ms of wall time. A machine that is busy with other work can miss it, and
/// the handler then ran only in part. Start the whole session again in that case.
fn in_time(mut scenario: impl FnMut() -> Result<(), ScriptError>) {
    for _ in 0..40 {
        match scenario() {
            Err(ScriptError::Rejected(reason)) if reason == "time limit reached" => {}
            result => return result.unwrap(),
        }
    }
    panic!("no session kept its time limit");
}

#[test]
fn f2337_variables_last_between_events_and_the_top_level_runs_once() {
    let mut fixture = Fixture::new(&[
        r#"
        let count = 0;
        const seen = [];
        log("ready");
        on("beat", ({beat}) => { count++; seen.push(beat); log(count, seen); });
        on("bar", () => { count += 10; log(count); });
        "#,
        r#"let count = 100; on("beat", () => log(++count));"#,
    ]);
    in_time(|| {
        let mut first = fixture.listen(0);
        let mut second = fixture.listen(1);
        let mut send = |listener: &mut ListenerSession, event: &str, beat: i32| {
            fixture.event(listener, event, json!({"bar": 1, "beat": beat}))
        };
        assert_eq!(send(&mut first, "beat", 3)?, ["ready", "1 [3]"]);
        assert_eq!(send(&mut second, "beat", 3)?, ["101"]);
        assert_eq!(send(&mut first, "bar", 1)?, ["11"]);
        assert_eq!(send(&mut first, "beat", 4)?, ["12 [3,4]"]);
        assert_eq!(send(&mut second, "beat", 4)?, ["102"]);
        Ok(())
    });
}

#[test]
fn f2337_a_failed_event_keeps_the_variables_of_earlier_events() {
    let mut fixture = Fixture::new(&[r#"
        let count = 0;
        on("beat", ({beat}) => {
            count++;
            if (beat === 2) throw Error("two");
            if (beat === 3) for (;;) {}
            log(count);
        });
    "#]);
    in_time(|| {
        let mut listener = fixture.listen(0);
        let mut send = |beat: i32| fixture.event(&mut listener, "beat", json!({"beat": beat}));
        assert_eq!(send(1)?, ["1"]);
        match send(2) {
            Err(ScriptError::Rejected(reason)) if reason.contains("two") => {}
            other => return other.map(|log| panic!("{log:?}")),
        }
        assert_eq!(send(1)?, ["3"]);
        assert!(matches!(send(3), Err(ScriptError::Rejected(reason))
            if reason == "interpreter work limit reached" || reason == "time limit reached"));
        assert_eq!(send(1)?, ["5"]);
        Ok(())
    });
}

#[test]
fn f2337_the_top_level_has_its_own_work_budget() {
    // Each part uses over half of the interpreter work that one event may spend.
    let mut fixture = Fixture::new(&[r#"
        let warm = 0;
        for (let i = 0; i < 200000; i++) warm++;
        on("beat", () => { let sum = 0; for (let i = 0; i < 200000; i++) sum++; log(warm, sum); });
    "#]);
    in_time(|| {
        let mut listener = fixture.listen(0);
        for _ in 0..3 {
            let log = fixture.event(&mut listener, "beat", json!({"beat": 1}))?;
            assert_eq!(log, ["200000 200000"]);
        }
        Ok(())
    });
}
