// SPDX-License-Identifier: AGPL-3.0-only
// Approved scripts listen for as long as their project is open. The expected values follow
// Nota.Scripting/ScriptingService.cs 114-131 and Runtime/ScriptHost.Listeners.cs.

use super::*;
use ndms_remote::Fader;
use ndms_session::{ScriptAsset, ScriptAssetKind, TrackKind};

struct Song {
    _root: tempfile::TempDir,
    state: PathBuf,
    session: ProjectSession,
    panel: ScriptPanel,
    ctx: Context,
}

impl Song {
    /// Two audio tracks and the given scripts. The owner has remembered every script.
    fn new(sources: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().canonicalize().unwrap().join("state");
        let mut song = Self {
            _root: root,
            panel: ScriptPanel::with_state_root(Some(&state)),
            state,
            session: ProjectSession::new(ProjectDocument::new()),
            ctx: Context::default(),
        };
        let mut commands: Vec<_> = ["One", "Two"]
            .map(|name| Command::CreateTrack {
                kind: TrackKind::Audio,
                name: name.into(),
            })
            .into();
        commands.extend(
            sources
                .iter()
                .enumerate()
                .map(|(index, source)| Command::PutScript {
                    asset: ScriptAsset {
                        id: format!("11111111-0000-4000-8000-{index:012}"),
                        name: format!("Listener {index}"),
                        kind: ScriptAssetKind::Script,
                        source: (*source).into(),
                        version: 1,
                        enabled: true,
                        author: None,
                        description: None,
                    },
                }),
        );
        song.edit(&commands);
        let path = song._root.path().join("Song.nota");
        song.session =
            ProjectSession::new(ndms_storage::save_as(song.session.document(), &path).unwrap());
        song.wait();
        for index in 0..sources.len() {
            song.send(Intent::Review(index)).unwrap();
            song.send(Intent::ApproveAndRemember).unwrap();
            song.wait();
        }
        song
    }

    fn edit(&mut self, commands: &[Command]) {
        self.session.apply(self.session.stamp(), commands).unwrap();
    }

    fn send(&mut self, intent: Intent) -> Result<(), String> {
        let ctx = self.ctx.clone();
        self.panel
            .handle(intent, &mut self.session, &ctx, ScriptTransport::default())
    }

    fn frame(&mut self, playing: bool, position_beats: f64) {
        self.panel.poll_with_transport(
            &mut self.session,
            &self.ctx,
            ScriptTransport {
                playing,
                position_beats,
                ..Default::default()
            },
            None,
            None,
            &mut Default::default(),
        );
    }

    /// Poll until no script, approval or handler is left to finish.
    fn at(&mut self, playing: bool, position: f64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            self.frame(playing, position);
            if !self.panel.handlers_busy() {
                break;
            }
            assert!(Instant::now() < deadline, "scripts did not finish");
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(Err(error)) = &self.panel.feedback {
            panic!("{error}");
        }
    }

    fn wait(&mut self) {
        self.at(false, 0.);
    }

    fn cc(&mut self, controller: u8, value: u8) {
        self.panel
            .midi_event(&self.ctx, None, false, 0, controller, value);
        self.wait();
    }

    fn track(&self, index: usize) -> ndms_session::TrackId {
        self.session.track_id(index).unwrap()
    }

    fn saved(&self, index: usize, field: &str) -> f64 {
        self.session.document().manifest()["tracks"][index][field]
            .as_f64()
            .unwrap()
    }
}

const VOLUME: &str = r#"on("midiCc", ({value}) => {
    const trackId = nota.get_overview().tracks[0].id;
    nota.set_track_volume({trackId, volume: value / 100});
}, {cc: 1});"#;
const PAN: &str = r#"on("midiCc", ({value}) => {
    const trackId = nota.get_overview().tracks[1].id;
    nota.set_track_pan({trackId, pan: value / 100});
}, {cc: 1});"#;

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_every_remembered_script_listens_at_once() {
    let mut song = Song::new(&[VOLUME, PAN]);
    song.cc(1, 50);
    let mut expected = [
        (Fader::Volume(song.track(0)), 0.5),
        (Fader::Pan(song.track(1)), 0.5),
    ];
    assert_eq!(song.panel.mix_previews(&song.session), &expected);
    // The next event of one script leaves the other script's value in place.
    song.edit(&[Command::SetPan {
        track: song.track(1),
        value: -0.25,
    }]);
    song.cc(1, 75);
    expected[0].1 = 0.75;
    expected[1].1 = 0.75;
    assert_eq!(song.panel.mix_previews(&song.session), &expected);
    assert_eq!(song.saved(0, "volume"), 1.);
    assert_eq!(song.saved(1, "pan"), -0.25);
}

/// Every listener holds a process of its own, so a project can start only so many.
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_a_project_has_a_limit_of_listening_scripts() {
    let limit = super::super::event_watch::MAX_LISTENING;
    let sources: Vec<_> = (0..=limit)
        .map(|index| format!("on('midiCc', () => log({index}), {{cc: 1}});"))
        .collect();
    let mut song = Song::new(
        &sources[..limit]
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    );
    assert_eq!(song.panel.listening.watches.len(), limit);

    song.edit(&[Command::PutScript {
        asset: ScriptAsset {
            id: format!("11111111-0000-4000-8000-{limit:012}"),
            name: "One more".into(),
            kind: ScriptAssetKind::Script,
            source: sources[limit].clone(),
            version: 1,
            enabled: true,
            author: None,
            description: None,
        },
    }]);
    song.frame(false, 0.);
    song.send(Intent::Review(limit)).unwrap();
    song.send(Intent::ApproveAndRemember).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !matches!(&song.panel.feedback, Some(Err(error)) if error.contains("Up to 32 scripts")) {
        assert!(Instant::now() < deadline, "the limit was not reported");
        song.frame(false, 0.);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(song.panel.listening.watches.len(), limit);

    // Stopping one makes room for the next.
    song.panel.feedback = None;
    song.send(Intent::Review(0)).unwrap();
    song.send(Intent::StopWatch).unwrap();
    song.send(Intent::Review(limit)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while song.panel.review.as_ref().unwrap().inspection.is_none() {
        assert!(Instant::now() < deadline, "the script was not inspected");
        song.frame(false, 0.);
        std::thread::sleep(Duration::from_millis(1));
    }
    song.send(Intent::StartWatch).unwrap();
    assert_eq!(song.panel.listening.watches.len(), limit);
}

/// A handler that never ends stops with its approval, long before its own time limit.
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_revoking_approval_ends_a_running_handler_at_once() {
    let mut song = Song::new(&["on('midiCc', () => { while (true) nota.list(); }, {cc: 1});"]);
    song.panel.midi_event(&song.ctx, None, false, 0, 1, 40);
    song.frame(false, 0.);
    assert!(song.panel.handlers_busy());
    song.send(Intent::Review(0)).unwrap();
    let revoked = Instant::now();
    song.send(Intent::Revoke).unwrap();
    assert!(song.panel.listening.watches.is_empty());
    while song.panel.handlers_busy() {
        assert!(
            revoked.elapsed() < Duration::from_secs(1),
            "handler still runs"
        );
        song.frame(false, 0.);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(song.panel.listener_preview(&song.session).is_none());
    assert!(!song.panel.listens());
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_remembered_scripts_listen_again_after_a_restart() {
    let mut song = Song::new(&[VOLUME, PAN]);
    song.panel = ScriptPanel::with_state_root(Some(&song.state));
    song.wait();
    song.cc(1, 25);
    assert_eq!(
        song.panel.mix_previews(&song.session),
        &[
            (Fader::Volume(song.track(0)), 0.25),
            (Fader::Pan(song.track(1)), 0.25)
        ]
    );
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_reviewing_and_running_another_script_leaves_listeners_on() {
    let mut song = Song::new(&[
        VOLUME,
        "tool({name:'Tempo',can:'change',run(){nota.set_tempo({bpm:135});}});",
    ]);
    song.send(Intent::Review(1)).unwrap();
    song.send(Intent::Run).unwrap();
    // The handler waits for the run, then works on the project that the run left.
    song.panel.midi_event(&song.ctx, None, false, 0, 1, 40);
    song.wait();
    assert_eq!(song.session.playback_tempo().unwrap().bpm_at(0.), 135.);
    assert!(song.session.can_undo());
    assert_eq!(
        song.panel.mix_previews(&song.session),
        &[(Fader::Volume(song.track(0)), 0.4)]
    );
    song.cc(1, 60);
    assert_eq!(
        song.panel.mix_previews(&song.session),
        &[(Fader::Volume(song.track(0)), 0.6)]
    );
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_a_handler_reads_the_value_that_the_last_handler_left() {
    let mut song = Song::new(&[
        r#"on("midiCc", () => {
            const {id: trackId, volume} = nota.get_overview().tracks[0];
            nota.set_track_volume({trackId, volume: volume / 2});
        }, {cc: 1});"#,
        r#"on("midiCc", () => {
            const {id: trackId, volume} = nota.get_overview().tracks[0];
            nota.set_track_volume({trackId, volume: volume / 4});
        }, {cc: 2});"#,
    ]);
    let volume = |song: &Song| song.panel.mix_previews(&song.session).to_vec();
    let track = song.track(0);
    song.cc(1, 1);
    song.cc(1, 1);
    assert_eq!(volume(&song), [(Fader::Volume(track), 0.25)]);
    song.cc(2, 1);
    assert_eq!(volume(&song), [(Fader::Volume(track), 0.0625)]);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_values_moved_while_stopped_stay_when_playback_starts() {
    let mut song = Song::new(&[VOLUME]);
    song.cc(1, 50);
    assert_eq!(song.saved(0, "volume"), 1.);
    song.at(true, 0.);
    assert_eq!(song.saved(0, "volume"), 0.5);
    assert!(!song.session.can_undo() && song.session.is_dirty());
    assert!(song.panel.mix_previews(&song.session).is_empty());
    // Values moved during playback go back to the value before the start.
    song.panel.midi_event(&song.ctx, None, false, 0, 1, 20);
    song.at(true, 1.);
    assert_eq!(
        song.panel.mix_previews(&song.session),
        &[(Fader::Volume(song.track(0)), 0.2)]
    );
    song.at(false, 2.);
    assert!(song.panel.mix_previews(&song.session).is_empty());
    assert_eq!(song.saved(0, "volume"), 0.5);
}

/// Poll the whole window until a fader shows the value that a handler gave it.
fn until_volume(app: &mut crate::Desktop, ctx: &Context, value: f64) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        app.poll_panels(ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let expected = (Fader::Volume(session.track_id(0).unwrap()), value);
        if app.scripts.mix_previews(session) == [expected] {
            return;
        }
        assert!(Instant::now() < deadline, "no handler set {value}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_listening_continues_behind_a_closed_panel_and_a_dialog() {
    let (_root, mut app, ctx) = listener_playback::setup(VOLUME.as_bytes(), 1.);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 80);
    until_volume(&mut app, &ctx, 0.8);
    app.toggle_scripts_dock(&ctx);
    assert!(!app.scripts_visible);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 60);
    until_volume(&mut app, &ctx, 0.6);
    app.modal = Some(crate::Modal::Recovery);
    app.poll_panels(&ctx);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 40);
    until_volume(&mut app, &ctx, 0.4);
}

#[cfg(target_pointer_width = "64")]
#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2337_listening_resumes_when_a_take_ends() {
    use crate::record::RecordingAction;
    let source = format!(
        "let count = 0;\n{}",
        VOLUME.replace("value / 100", "++count / 100")
    );
    let (root, mut app, ctx) = listener_playback::setup(source.as_bytes(), 1.);
    app.recording.use_test_recording_input(root.path());
    app.playback.play_recording_test_clock();
    listener_playback::wait_for(&mut app, &ctx, "playing", |s| s.playing);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    until_volume(&mut app, &ctx, 0.01);
    app.recording_action(RecordingAction::Start, &ctx);
    let deadline = Instant::now() + Duration::from_secs(8);
    let mut stopping = false;
    while !stopping || app.recording.capturing() {
        assert!(Instant::now() < deadline, "the take did not end");
        let ws = app.workspace.as_mut().unwrap();
        app.playback.tick(
            &ctx,
            &mut ws.session,
            &ws.song.tempo,
            ws.song.end_beat,
            crate::playback::RecordingActivity {
                transport: app.recording.holds_transport(),
                strata: false,
            },
            |_| {},
        );
        app.recording_tick(&ctx);
        app.poll_panels(&ctx);
        if !stopping && app.recording.gamepad_take().is_some() {
            app.recording_action(RecordingAction::Stop, &ctx);
            stopping = true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // The same interpreter goes on, so the count goes on too.
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    until_volume(&mut app, &ctx, 0.02);
}

#[test]
#[ignore = "requires sibling ndms-script-host and its native sandbox"]
fn f2320_listening_goes_on_through_a_save() {
    let source = format!(
        "let count = 0;\n{}",
        VOLUME.replace("value / 100", "++count / 100")
    );
    let (root, mut app, ctx) = listener_playback::setup(source.as_bytes(), 1.);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    until_volume(&mut app, &ctx, 0.01);
    let copy = root.path().join("Copy.nota");
    assert!(app.save_to(&ctx, &copy, false));
    let session = &app.workspace.as_ref().unwrap().session;
    assert_eq!(session.document().root(), copy);
    assert_eq!(session.document().manifest()["tracks"][0]["volume"], 1.);
    app.scripts.midi_event(&ctx, None, false, 0, 1, 1);
    until_volume(&mut app, &ctx, 0.02);
}
