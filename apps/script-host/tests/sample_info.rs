// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(any(
    target_os = "macos",
    all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    )
))]

mod common;
mod refused;

use refused::refused;
use std::{fs, io::Write, path::Path};

use ndms_project::{PreparedAudio, ProjectDocument, StreamedAudio};
use ndms_scripts::{Cancellation, Fingerprint, ScriptError, ScriptHost};
use ndms_session::{
    BuiltinDeviceEdit, Command, DeviceKind, PreparedSampleTarget, ProjectSession,
    SampleInstrumentKind, SessionError,
};
use serde_json::{Value, json};

fn host() -> ScriptHost {
    ScriptHost::new(Path::new(env!("CARGO_BIN_EXE_ndms-script-host"))).unwrap()
}

fn document(tracks: Value) -> ProjectDocument {
    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["tracks"] = tracks;
    document.with_manifest(manifest).unwrap()
}

fn audio(channels: u16, rate: u32, frames: usize) -> PreparedAudio {
    pcm_audio(channels, rate, frames, &[])
}

fn pcm_audio(channels: u16, rate: u32, frames: usize, first_frame: &[i16]) -> PreparedAudio {
    let bytes = (frames as u32) * u32::from(channels) * 2;
    let mut wav = tempfile::tempfile().unwrap();
    wav.write_all(b"RIFF").unwrap();
    wav.write_all(&(36 + bytes).to_le_bytes()).unwrap();
    wav.write_all(b"WAVEfmt ").unwrap();
    wav.write_all(&16_u32.to_le_bytes()).unwrap();
    wav.write_all(&1_u16.to_le_bytes()).unwrap();
    wav.write_all(&channels.to_le_bytes()).unwrap();
    wav.write_all(&rate.to_le_bytes()).unwrap();
    wav.write_all(&(rate * u32::from(channels) * 2).to_le_bytes())
        .unwrap();
    wav.write_all(&(channels * 2).to_le_bytes()).unwrap();
    wav.write_all(&16_u16.to_le_bytes()).unwrap();
    wav.write_all(b"data").unwrap();
    wav.write_all(&bytes.to_le_bytes()).unwrap();
    for sample in first_frame {
        wav.write_all(&sample.to_le_bytes()).unwrap();
    }
    wav.write_all(&vec![0; bytes as usize - first_frame.len() * 2])
        .unwrap();
    StreamedAudio::stage_wav(wav).unwrap().decode().unwrap()
}

fn assign(
    session: &mut ProjectSession,
    index: usize,
    kind: SampleInstrumentKind,
    sample: PreparedAudio,
    root: u8,
) -> u64 {
    let track = session.track_id(index).unwrap();
    session
        .assign_prepared_sample(
            session.stamp(),
            PreparedSampleTarget::Instrument { track, kind },
            sample,
            root,
            "Sample 7",
        )
        .unwrap();
    session
        .sample_instrument_info(track, kind)
        .unwrap()
        .unwrap()
        .sample_id
}

fn run(host: &ScriptHost, session: &mut ProjectSession, source: &str) -> Value {
    let cancel = Cancellation::default();
    host.approve(Fingerprint::of(source).unwrap());
    let run = host.prepare(session, source, json!({})).unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    host.commit(session, staged, &cancel).unwrap().result
}

fn empty() -> Value {
    json!({"hasSample":false,"sampleId":0,"rootNote":0,"loop":false,"channels":0,
        "frames":0,"sampleRate":0,"name":""})
}

#[test]
fn sample_info_uses_staged_roots_and_loop_through_grouping_and_undo() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([
        {"type":1, "instrument":{"kind":1}},
        {"type":1, "instrument":{"kind":10}},
        {"type":1, "instrument":{"kind":1}},
    ])));
    let sampler = assign(
        &mut session,
        0,
        SampleInstrumentKind::Sampler,
        audio(1, 44_100, 32),
        38,
    );
    let grain = assign(
        &mut session,
        1,
        SampleInstrumentKind::Grain,
        audio(2, 48_000, 64),
        64,
    );
    let manifest = session.document().manifest().clone();
    let result = run(
        &host,
        &mut session,
        r#"
        tool({can:'change',run() {
            const [sampler,grain,empty] = nota.get_overview().tracks;
            const readSampler = trackId => nota.get_sampler_info({trackId});
            const readGrain = trackId => nota.get_grain_info({trackId});
            const first = [readSampler(sampler.id),readGrain(grain.id)];
            const group = nota.group_tracks({trackIds:[grain.id,sampler.id]});
            nota.set_grain_root({trackId:grain.id,rootNote:200});
            nota.set_sampler_root({trackId:sampler.id,rootNote:47});
            nota.set_device_params({
                device:{track:sampler.id,chain:'instrument'},
                raw:[{index:7,value:0},{id:'loopmode',value:0.5}]
            });
            const grouped = [readSampler(sampler.id),readGrain(grain.id)];
            nota.ungroup({groupId:group});
            const after = [readSampler(sampler.id),readGrain(grain.id)];
            const fresh = nota.add_instrument_track({kind:10});
            nota.set_grain_root({trackId:fresh,rootNote:49});
            const missing = [readSampler(group),readSampler(empty.id),readSampler(grain.id),
                readGrain(sampler.id),readGrain(fresh),readGrain(4294967295)];
            const safety = nota.list().filter(({name}) =>
                ['get_sampler_info','get_grain_info'].includes(name)).map(({safety}) => safety);
            return {first,grouped,after,missing,safety,schema:nota.describe('get_sampler_info').required};
        }});
        "#,
    );
    let mut first_sampler = json!({"hasSample":true,"sampleId":sampler,"rootNote":38,
        "loop":false,"channels":1,"frames":32,"sampleRate":44100,"name":"Sample 7"});
    let mut first_grain = json!({"hasSample":true,"sampleId":grain,"rootNote":64,
        "loop":false,"channels":2,"frames":64,"sampleRate":48000,"name":""});
    assert_eq!(result["first"], json!([first_sampler, first_grain]));
    first_sampler["rootNote"] = json!(47);
    first_sampler["loop"] = json!(true);
    first_grain["rootNote"] = json!(127);
    assert_eq!(result["after"], json!([first_sampler, first_grain]));
    assert_eq!(result["grouped"], result["after"]);
    assert_eq!(result["missing"], json!(vec![empty(); 6]));
    assert_eq!(result["safety"], json!(["read", "read"]));
    assert_eq!(result["schema"], json!(["trackId"]));
    let committed = run(
        &host,
        &mut session,
        r#"
        tool({can:'read',run() {
            const [sampler,grain] = nota.get_overview().tracks;
            return [nota.get_sampler_info({trackId:sampler.id}),nota.get_grain_info({trackId:grain.id})];
        }});
        "#,
    );
    assert_eq!(committed, result["after"]);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
}

#[test]
fn unsupported_and_over_budget_samples_leave_other_reads_available() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([{"type":1,"instrument":{"kind":1}}])));
    assign(
        &mut session,
        0,
        SampleInstrumentKind::Sampler,
        audio(1, 44_100, 32),
        38,
    );
    let mut manifest = session.document().manifest().clone();
    let valid = manifest["tracks"][0].clone();
    let mut hosted = valid.clone();
    hosted["instrument"]["pluginId"] = json!("synthetic.hosted");
    let mut oversized = valid.clone();
    oversized["instrument"]["sampler"]["ndmsPreparedSample"]["name"] = json!("x".repeat(512_000));
    let tracks = manifest["tracks"].as_array_mut().unwrap();
    tracks.extend([
        hosted,
        oversized,
        json!({"type":1,"instrument":{"kind":10,"sampler":{"sample":"synthetic-private.wav"}}}),
    ]);
    tracks.extend(std::iter::repeat_n(valid, 128));
    let mut session = ProjectSession::new(session.document().with_manifest(manifest).unwrap());
    let result = run(
        &host,
        &mut session,
        r#"
        tool({can:'read',run() {
            const tracks = nota.get_overview().tracks;
            const id = index => ({trackId:tracks[index].id});
            const failure = (tool,args) => {
                try { nota[tool](args); }
                catch (error) { return [error.name,error.tool,error.message]; }
            };
            return {
                first:nota.get_sampler_info(id(0)).hasSample,
                last:nota.get_sampler_info(id(130)).hasSample,
                hosted:nota.get_sampler_info(id(1)),
                approved:nota.search_samples({limit:500}).samples.length,
                failures:[
                    failure('get_sampler_info',id(131)),
                    failure('get_sampler_info',id(2)),
                    failure('get_grain_info',id(3)),
                    failure('get_sampler_info',{...id(0),path:'synthetic-private.wav'}),
                    failure('get_grain_info',{trackId:String(tracks[0].id)})
                ],
                n:tracks.length
            };
        }});
        "#,
    );
    assert_eq!(
        result,
        json!({
            "first":true,"last":true,"hosted":empty(),"n":132,"approved":128,"failures":[
                ["NotaError","get_sampler_info","sample metadata is unavailable"],
                ["NotaError","get_sampler_info","sample metadata is unavailable"],
                ["NotaError","get_grain_info","sample metadata is unavailable"],
                ["NotaError","get_sampler_info","expected integer trackId"],
                ["NotaError","get_grain_info","expected integer trackId"]
            ]
        })
    );
    assert!(!session.can_undo());
}

#[test]
fn local_script_searches_and_reads_prepared_sample_receipts() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([
        {"type":1,"instrument":{"kind":1}},
        {"type":1,"instrument":{"kind":10}},
        {"type":1,"instrument":{"kind":10,"sampler":{"sample":"synthetic-private.wav"}}},
    ])));
    let search = r#"tool({can:'read',run(){ return nota.search_samples(); }});"#;
    assert_eq!(
        run(&host, &mut session, search),
        json!({"samples":[],"stillAnalysing":0})
    );
    for (index, kind, audio) in [
        (0, SampleInstrumentKind::Sampler, audio(1, 44_100, 4_410)),
        (1, SampleInstrumentKind::Grain, audio(2, 48_000, 9_600)),
    ] {
        let track = session.track_id(index).unwrap();
        session
            .assign_prepared_sample(
                session.stamp(),
                PreparedSampleTarget::Instrument { track, kind },
                audio,
                60,
                &format!("Sample {}", index + 1),
            )
            .unwrap();
    }
    let stamp = session.stamp();
    let result = run(
        &host,
        &mut session,
        r#"
        tool({can:'read',run() {
            const search = nota.search_samples({text:'SaMpLe'});
            const [, grain] = search.samples;
            const fail = (fn) => {
                try { fn(); }
                catch (error) { return [error.name,error.tool]; }
            };
            return {
                search,
                selected:nota.search_samples({text:'2 sample',limit:1}).samples,
                info:nota.get_sample_info({path:grain.path}),
                empty:[{kind:'loops'},{key:'F# minor'},{bpmMax:99}].map(
                    filter => nota.search_samples(filter).samples),
                errors:[
                    fail(() => nota.get_sample_info({path:'/synthetic-private.wav'})),
                    fail(() => nota.get_sample_info({path:'ndms-sample:unapproved'})),
                    fail(() => nota.search_samples({unexpected:true})),
                    fail(() => nota.search_samples({bpmMin:Infinity})),
                    fail(() => nota.search_samples({limit:0})),
                ],
                listed:nota.list().filter(tool => ['search_samples','get_sample_info']
                    .includes(tool.name)).map(tool => tool.safety),
                required:nota.describe('get_sample_info').required,
                loads:['add_sampler_track','load_sampler_sample','add_grain_track',
                    'load_grain_sample','add_session_audio_file','load_chain_sample',
                    'load_rhythm_voice_sample','load_device_file'].map(name => typeof nota[name]),
            };
        }});
        "#,
    );
    assert_eq!(session.stamp(), stamp);
    let rows = result["search"]["samples"].as_array().unwrap();
    let row = |index: usize, label: &str, duration: f64| {
        let reference = rows[index]["path"].as_str().unwrap();
        assert!(reference.starts_with("ndms-sample:project-"));
        assert_eq!(
            rows[index],
            json!({"path":reference,"name":label,"kind":"unknown","bpm":0,"key":null,
                "durationSec":duration,"bpmSource":"unknown"})
        );
    };
    assert_eq!(rows.len(), 2);
    row(0, "Sample 1", 0.1);
    row(1, "Sample 2", 0.2);
    assert_ne!(rows[0]["path"], rows[1]["path"]);
    assert_eq!(result["search"]["stillAnalysing"], 0);
    assert_eq!(result["selected"], json!([rows[1]]));
    assert_eq!(result["info"], rows[1]);
    assert_eq!(result["empty"], json!([[], [], []]));
    assert_eq!(
        result["errors"],
        json!([
            ["NotaError", "get_sample_info"],
            ["NotaError", "get_sample_info"],
            ["NotaError", "search_samples"],
            ["NotaError", "search_samples"],
            ["NotaError", "search_samples"]
        ])
    );
    assert_eq!(result["listed"], json!(["read", "read"]));
    assert_eq!(result["required"], json!(["path"]));
    assert_eq!(result["loads"], json!(vec!["undefined"; 8]));
}

#[test]
fn sample_catalog_is_hidden_from_published_scripts_and_listeners() {
    let host = host();
    let cancel = Cancellation::default();
    let scratch = tempfile::tempdir().unwrap();
    fs::create_dir(scratch.path().join("scripting")).unwrap();
    let source = r#"
        const visibility = () => {
            const catalog = nota.list().filter(({name}) =>
                ['get_sample_info','search_samples','find_similar_samples'].includes(name)).length;
            let described;
            try { nota.describe('get_sample_info'); }
            catch (err) { described = err.name; }
            let describedSimilar;
            try { nota.describe('find_similar_samples'); }
            catch (err) { describedSimilar = err.name; }
            return {catalog, described, describedSimilar, info:typeof nota.get_sample_info,
                search:typeof nota.search_samples, similar:typeof nota.find_similar_samples};
        };
        on('beat', () => log(visibility()));
        tool({name:'Sample read',can:'read',run() {
            const [{id:trackId}] = nota.get_overview().tracks;
            try {
                return {sampler:nota.get_sampler_info({trackId}), samples:nota.search_samples()};
            }
            catch (error) { return {error:error.message, ...visibility()}; }
        }});
    "#;
    fs::write(scratch.path().join("scripting/item.js"), source).unwrap();
    fs::write(
        scratch.path().join("project.json"),
        json!({
            "formatVersion":39,"tracks":[{"type":1,"instrument":{"kind":1}}],
            "scripting":{"items":[{"kind":"script","id":"synthetic","file":"scripting/item.js",
                "name":"Synthetic","enabled":true}]}
        })
        .to_string(),
    )
    .unwrap();
    let mut session = ProjectSession::new(ProjectDocument::open(scratch.path()).unwrap());
    assign(
        &mut session,
        0,
        SampleInstrumentKind::Sampler,
        audio(1, 44_100, 32),
        38,
    );
    let local = run(&host, &mut session, source);
    assert_eq!(local["sampler"]["hasSample"], true);
    assert_eq!(local["samples"]["samples"][0]["name"], "Sample 7");
    let review = ndms_scripts::review_bundle_script(session.document(), 0).unwrap();
    host.approve(review.fingerprint());
    let inspection = host.prepare_bundle_inspection(&session, &review).unwrap();
    let inspection = host
        .finish_inspection(host.execute(inspection, &cancel).unwrap(), &cancel)
        .unwrap();
    let invocation = host
        .prepare_published_tool(
            &session,
            &review,
            inspection.tool.as_ref().unwrap(),
            json!({}),
        )
        .unwrap();
    let staged = host.execute(invocation, &cancel).unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        result.result,
        json!({"error":"sample metadata is unavailable","catalog":0,"described":"NotaError",
            "describedSimilar":"NotaError","info":"undefined","search":"undefined","similar":"undefined"})
    );
    let mut listener = host
        .start_listeners(&session, &review, &inspection)
        .unwrap();
    let staged = common::in_time(|| {
        let event = listener
            .prepare_event(&host, &session, "beat", json!({"beat": 1}))
            .unwrap()
            .unwrap();
        host.execute(event, listener.cancellation())
    })
    .unwrap();
    let result = listener.apply_event(&host, &mut session, staged).unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&result.log[0]).unwrap(),
        json!({"catalog":0,"described":"NotaError","describedSimilar":"NotaError","info":"undefined","search":"undefined","similar":"undefined"})
    );
}

#[test]
fn ungrouping_embedded_pcm_never_reports_a_missing_or_stale_prepared_sample() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([{"type":1,"instrument":{"kind":1}}])));
    assign(
        &mut session,
        0,
        SampleInstrumentKind::Sampler,
        audio(1, 44_100, 32),
        38,
    );
    let before = session.document().manifest().clone();
    let group = "nota.group_devices({trackId,withInstrument:true});";
    for grouped in [true, false] {
        if grouped {
            run(
                &host,
                &mut session,
                r#"tool({can:'change',run(){
                const trackId = nota.get_overview().tracks[0].id;
                nota.group_devices({trackId,withInstrument:true});
                return true;
            }});"#,
            );
        }
        let source = format!(
            r#"tool({{can:'change',run(){{
            const trackId = nota.get_overview().tracks[0].id;
            {}
            nota.ungroup_rack({{trackId,chain:'instrument'}});
            try {{return nota.get_sampler_info({{trackId}});}}
            catch(error) {{return error.message;}}
        }}}});"#,
            if grouped { "" } else { group }
        );
        let reply = run(&host, &mut session, &source);
        assert_eq!(reply, "sample metadata is unavailable");
        assert!(
            session.document().manifest()["tracks"][0]["instrument"]["sampler"]["sample"]
                .is_string()
        );
        session.undo(session.stamp()).unwrap();
        if grouped {
            session.undo(session.stamp()).unwrap();
        }
        assert_eq!(session.document().manifest(), &before);
    }
}

fn shared_catalog() -> String {
    json!([[{"id":"a1","name":"Sample 1","kind":"Unknown","bpm":0.0,"key":null,"duration_sec":0.1,"bpm_source":"Unknown","timbre":null}],0]).to_string()
}

fn approved_import(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    current: impl Fn() -> bool + Send + 'static,
) -> ndms_scripts::ScriptRun {
    host.approve(Fingerprint::of(source).unwrap());
    host.prepare(session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), current)
        .unwrap()
        .with_sample_import("ndms-sample:a1".into(), Some(53), || {
            Ok(audio(1, 48_000, 4800))
        })
        .unwrap()
}

#[test]
fn local_sample_assignment_shares_only_one_reference_and_undoes_the_complete_run() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([])));
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run() {
            const {path} = nota.search_samples({}).samples[0];
            const a = nota.add_sampler_track({path, rootNote:41});
            const b = nota.add_grain_track({path, detectRoot:true});
            const sampler = () => nota.get_sampler_info({trackId:a});
            const grain = () => nota.get_grain_info({trackId:b});
            const before = [sampler(), grain()];
            if (!nota.load_sampler_sample({trackId:a, path, detectRoot:true}) ||
                !nota.load_grain_sample({trackId:b, path, rootNote:47})) throw Error('load failed');
            return {before, names:nota.get_overview().tracks.map(t => t.name), after:[sampler(),grain()], safety:nota.list().filter(t =>
                ['add_sampler_track','load_sampler_sample','add_grain_track','load_grain_sample'].includes(t.name)
            ).map(t=>t.safety), fields:nota.describe('add_sampler_track').required};
        }});
    "#;
    let original = session.document().manifest().clone();
    let run = approved_import(&host, &session, source, || true);
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    let result = host.commit(&mut session, staged, &cancel).unwrap().result;
    assert_eq!(result["before"][0]["rootNote"], 41);
    assert_eq!(result["before"][1]["rootNote"], 53);
    assert_eq!(
        result["safety"],
        json!(["change", "change", "change", "change"])
    );
    assert_eq!(result["fields"], json!(["path"]));
    for (index, kind, root) in [
        (0, SampleInstrumentKind::Sampler, 53),
        (1, SampleInstrumentKind::Grain, 47),
    ] {
        let saved = session
            .sample_instrument_info(session.track_id(index).unwrap(), kind)
            .unwrap()
            .unwrap();
        let report = &result["after"][index];
        assert_eq!(
            result["names"][index],
            session.document().manifest()["tracks"][index]["name"]
        );
        assert_eq!(saved.root, root);
        assert_eq!(report["rootNote"], root);
        assert_eq!(report["sampleId"], saved.sample_id);
        assert_eq!(report["loop"], saved.loop_enabled);
        assert_eq!(report["frames"], 4800);
        assert_eq!(report["name"], if index == 0 { "Sample 1" } else { "" });
    }
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

#[test]
fn replacing_a_grouped_sampler_keeps_ungroup_available_without_stale_metadata() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([{"type":1,"instrument":{"kind":1}}])));
    assign(
        &mut session,
        0,
        SampleInstrumentKind::Sampler,
        audio(1, 44_100, 32),
        38,
    );
    let cancel = Cancellation::default();
    let before = session.document().manifest().clone();
    let group = "nota.group_devices({trackId,withInstrument:true});";
    for grouped in [false, true] {
        if grouped {
            run(
                &host,
                &mut session,
                r#"tool({can:'change',run(){
                const trackId=nota.get_overview().tracks[0].id;
                nota.group_devices({trackId,withInstrument:true});
            }});"#,
            );
        }
        let existing = session.document().manifest().clone();
        let source = format!(
            r#"tool({{can:'change',run(){{
            const trackId=nota.get_overview().tracks[0].id;
            {}
            nota.load_chain_sample({{trackId,chain:0,path:'ndms-sample:a1',rootNote:47}});
            nota.ungroup_rack({{trackId,chain:'instrument'}});
            try {{return nota.get_sampler_info({{trackId}});}}
            catch(error) {{return error.message;}}
        }}}});"#,
            if grouped { "" } else { group }
        );
        let run = approved_import(&host, &session, &source, || true);
        let staged = host.execute(run, &cancel).unwrap();
        let reply = host.commit(&mut session, staged, &cancel).unwrap();
        assert_eq!(reply.result, "sample metadata is unavailable");
        let sampler = &session.document().manifest()["tracks"][0]["instrument"]["sampler"];
        assert_eq!(sampler["rootNote"], 47);
        assert!(sampler["sample"].is_string());
        assert_ne!(
            sampler["sample"],
            before["tracks"][0]["instrument"]["sampler"]["sample"]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &existing);
        if grouped {
            session.undo(session.stamp()).unwrap();
        }
        assert_eq!(session.document().manifest(), &before);
    }
}

#[test]
fn approved_chain_and_rhythm_samples_share_one_local_undo() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([])));
    let original = session.document().manifest().clone();
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change',run() {
            const {path} = nota.search_samples({}).samples[0];
            const rack = nota.add_instrument_track({kind:3});
            const chain = nota.add_rack_chain({trackId:rack, instrumentKind:1});
            nota.set_chain_mix({trackId:rack, chain, field:'pan', value:0.25});
            const loaded = nota.load_chain_sample({trackId:rack, chain, path, rootNote:47});
            const trackId = nota.add_instrument_track({kind:12});
            const changed = nota.load_rhythm_voice_sample({trackId, voice:0, path});
            const summary = nota.set_rhythm_voice({trackId, voice:'kick', reverse:true, tune:null});
            return {loaded, changed, summary, pan:nota.get_rack({trackId:rack}).chains[chain].pan,
                    safety:nota.list().filter(t => ['load_chain_sample','load_rhythm_voice_sample']
                        .includes(t.name)).map(t => t.safety)};
        }});
    "#;
    let staged = host
        .execute(approved_import(&host, &session, source, || true), &cancel)
        .unwrap();
    assert_eq!(session.document().manifest(), &original);
    let result = host.commit(&mut session, staged, &cancel).unwrap().result;
    assert_eq!(result["loaded"], true);
    assert_eq!(result["changed"], true);
    assert_eq!(result["pan"], 0.25);
    assert_eq!(result["safety"], json!(["change", "change"]));
    assert!(result["summary"].as_str().unwrap().contains("sample —"));
    let rack = session
        .device_id_at_track_index(0, ndms_session::DeviceKind::Instrument, 0)
        .unwrap();
    let rack = session.rack_state(rack).unwrap();
    let sample = rack.chains[0].sampler.as_ref().unwrap();
    assert_eq!((sample.root, sample.frames, sample.channels), (47, 4800, 1));
    assert_eq!(rack.chains[0].pan, 0.25);
    assert!(
        session
            .rhythm_state(session.track_id(1).unwrap())
            .unwrap()
            .sample_sources[0]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert!(!session.can_undo());
}

// RhythmMachine.cpp 249-252 plays the voice's sample again when it has one.
#[test]
fn f2315_a_rhythm_voice_returns_to_its_loaded_sample() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([])));
    let cancel = Cancellation::default();
    let load = r#"tool({can:'change',run(){
        const {path} = nota.search_samples({}).samples[0];
        nota.load_rhythm_voice_sample({trackId:nota.add_instrument_track({kind:12}), voice:2, path});
    }});"#;
    let staged = host
        .execute(approved_import(&host, &session, load, || true), &cancel)
        .unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    let track = session.track_id(0).unwrap();
    let plays = |session: &ProjectSession| session.rhythm_state(track).unwrap().sample_sources[2];
    assert!(plays(&session));
    for (sources, expected) in [("['synth']", false), ("['sample','synth','sample']", true)] {
        let source = format!(
            r#"tool({{can:'change',run(){{
                const trackId = nota.get_overview().tracks[0].id;
                for (const source of {sources}) nota.set_rhythm_voice_source({{trackId, voice:2, source}});
            }}}});"#
        );
        run(&host, &mut session, &source);
        assert_eq!(plays(&session), expected, "{sources}");
    }
    let empty = "tool({can:'change',run(){
        const trackId = nota.get_overview().tracks[0].id;
        try { nota.set_rhythm_voice_source({trackId, voice:3, source:'sample'}); } catch {}
    }});";
    let reason = refused(empty, |source| {
        host.approve(Fingerprint::of(source).unwrap());
        host.execute(host.prepare(&session, source, json!({})).unwrap(), &cancel)
    });
    assert_eq!(reason, "Rhythm voice has no sample");
}

#[test]
fn existing_rack_and_rhythm_sample_changes_require_live_approval_at_commit() {
    let host = host();
    let mut session = ProjectSession::new(document(json!([])));
    let cancel = Cancellation::default();
    run(
        &host,
        &mut session,
        r#"tool({can:'change',run(){
        const trackId=nota.add_instrument_track({kind:3});
        nota.add_rack_chain({trackId, instrumentKind:1});
        nota.add_instrument_track({kind:12});
    }});"#,
    );
    let stamp = session.stamp();
    let original = session.document().manifest().clone();
    let source = r#"tool({can:'change',run(){
        const [rack,rhythm]=nota.get_overview().tracks;
        const path='ndms-sample:a1';
        nota.load_chain_sample({trackId:rack.id,chain:0,path});
        nota.load_rhythm_voice_sample({trackId:rhythm.id,voice:20,path});
    }});"#;
    let fingerprint = Fingerprint::of(source).unwrap();
    host.approve(fingerprint);
    let metadata = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), || true)
        .unwrap();
    assert!(host.execute(metadata, &cancel).is_err());
    let read_only = source.replace("can:'change'", "can:'read'");
    assert!(
        host.execute(
            approved_import(&host, &session, &read_only, || true),
            &cancel
        )
        .is_err()
    );

    let staged = host
        .execute(approved_import(&host, &session, source, || true), &cancel)
        .unwrap();
    host.revoke(fingerprint);
    host.approve(fingerprint);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &original);

    let staged = host
        .execute(approved_import(&host, &session, source, || true), &cancel)
        .unwrap();
    host.commit(&mut session, staged, &cancel).unwrap();
    let rack = session
        .device_id_at_track_index(0, ndms_session::DeviceKind::Instrument, 0)
        .unwrap();
    assert_eq!(
        session.rack_state(rack).unwrap().chains[0]
            .sampler
            .as_ref()
            .unwrap()
            .root,
        60
    );
    assert!(
        session
            .rhythm_state(session.track_id(1).unwrap())
            .unwrap()
            .sample_sources[7]
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
}

#[test]
fn nested_sample_assignment_rejects_unapproved_references_and_stale_targets_atomically() {
    let host = host();
    let session = ProjectSession::new(document(json!([])));
    let cancel = Cancellation::default();
    for invalid in [
        "nota.load_chain_sample({trackId:rack, chain, path:'ndms-sample:other'})",
        "nota.load_chain_sample({trackId:rack, chain, path, rootNote:128})",
        "nota.load_chain_sample({trackId:rack, chain:100, path})",
        "nota.load_chain_sample({trackId:rhythm, chain, path})",
        "nota.load_rhythm_voice_sample({trackId:rhythm, voice:0, path:'/not-allowed.wav'})",
        "nota.load_rhythm_voice_sample({trackId:rack, voice:0, path})",
        "nota.load_rhythm_voice_sample({trackId:rhythm, voice:0, path, rootNote:48})",
    ] {
        let source = format!(
            r#"tool({{can:'change',run(){{
            const path = 'ndms-sample:a1';
            const rack = nota.add_instrument_track({{kind:3}});
            const chain = nota.add_rack_chain({{trackId:rack, instrumentKind:1}});
            const rhythm = nota.add_instrument_track({{kind:12}});
            nota.load_chain_sample({{trackId:rack, chain, path}});
            try {{ {invalid} }} catch {{}}
        }}}});"#
        );
        let stage =
            |source: &str| host.execute(approved_import(&host, &session, source, || true), &cancel);
        refused(&source, stage);
        assert!(!session.can_undo());
    }
}

#[test]
fn script_sample_loading_requires_current_per_run_audio_approval_and_valid_destinations() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let host = host();
    let mut session = ProjectSession::new(document(json!([])));
    let cancel = Cancellation::default();
    let stamp = session.stamp();
    let source = r#"tool({can:'change', run() {
        if (typeof nota.add_sampler_track === 'undefined')
            return nota.list().some(t=>t.name === 'load_grain_sample');
        return nota.add_sampler_track({path:'ndms-sample:a1'});
    }});"#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), || true)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        false
    );
    let unknown = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), || true)
        .unwrap();
    assert!(
        unknown
            .with_sample_import("ndms-sample:absent".into(), None, || unreachable!())
            .is_err()
    );
    let approved = approved_import(&host, &session, source, || true);
    assert!(
        approved
            .with_shared_samples(shared_catalog(), || true)
            .is_err()
    );
    for extra in [
        "nota.add_sampler_track({path:'ndms-sample:unknown'})",
        "nota.load_sampler_sample({trackId:id,path:'/private/file.wav'})",
        "nota.load_grain_sample({trackId:id,path})",
        "nota.add_grain_track({path,rootNote:128})",
        "nota.add_sampler_track({path,trackId:id})",
        "nota.load_sampler_sample({path})",
        "nota.add_grain_track({path,unexpected:1})",
    ] {
        let body = format!(
            "tool({{can:'change',run(){{const path='ndms-sample:a1'; const id=nota.add_sampler_track({{path}});try{{{extra}}}catch{{}}}}}});"
        );
        let stage =
            |source: &str| host.execute(approved_import(&host, &session, source, || true), &cancel);
        refused(&body, stage);
    }
    let current = Arc::new(AtomicBool::new(true));
    let lease = current.clone();
    let run = approved_import(&host, &session, source, move || {
        lease.load(Ordering::Acquire)
    });
    let staged = host.execute(run, &cancel).unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
}

#[test]
fn replacing_legacy_and_empty_stateful_samplers_reads_the_new_receipt_and_actual_loop() {
    let host = host();
    let mut state = vec![0; 24 + 8 * 4];
    state[..4].copy_from_slice(b"SLC1");
    state[24 + 7 * 4..].copy_from_slice(&0.5_f32.to_le_bytes());
    let (song, reference) = ProjectDocument::new().with_plugin_state(&state).unwrap();
    let original = audio(1, 48_000, 128);
    let song = song.with_prepared_audio_asset(original.clone()).unwrap();
    let mut manifest = song.manifest().clone();
    manifest["tracks"] = json!([
        {"type":1,"instrument":{"kind":1,"sampler":{"sample":original.path(),"loop":true}}},
        {"type":1,"instrument":{"kind":1,"state":reference}}
    ]);
    let mut session = ProjectSession::new(song.with_manifest(manifest).unwrap());
    let cancel = Cancellation::default();
    let source = r#"
        tool({can:'change', run(){
            const {path} = nota.search_samples({}).samples[0];
            const results = [];
            for (const {id:trackId} of nota.get_overview().tracks) {
                nota.load_sampler_sample({trackId,path});
                results.push(nota.get_sampler_info({trackId}));
            }
            return results;
        }});
    "#;
    let staged = host
        .execute(approved_import(&host, &session, source, || true), &cancel)
        .unwrap();
    let result = host.commit(&mut session, staged, &cancel).unwrap().result;
    for i in 0..2 {
        let saved = session
            .sample_instrument_info(session.track_id(i).unwrap(), SampleInstrumentKind::Sampler)
            .unwrap()
            .unwrap();
        assert!(saved.loop_enabled);
        assert_eq!(result[i]["loop"], saved.loop_enabled);
        assert_eq!(result[i]["sampleId"], saved.sample_id);
        assert_eq!(result[i]["frames"], 4800);
    }
}

#[test]
fn session_audio_import_preserves_the_sample_grant_and_slot_edit_boundary() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([{"type":0,"name":"Audio"}])));
    let source = r#"
        tool({can:'change',run() {
            const {path} = nota.search_samples({}).samples[0];
            const trackId = nota.get_overview().tracks[0].id;
            const added = nota.add_session_audio_file({trackId,scene:1,path});
            const {lengthBeats, loop, scene} = nota.get_session().filledSlots[0];
            return {added,lengthBeats,loop,scene};
        }})
    "#;
    let original = session.document().manifest().clone();
    let stamp = session.stamp();
    let current = Arc::new(AtomicBool::new(true));
    let lease = current.clone();
    let run = approved_import(&host, &session, source, move || {
        lease.load(Ordering::Acquire)
    });
    let staged = host.execute(run, &cancel).unwrap();
    current.store(false, Ordering::Release);
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().sample_files().count(), 0);

    let run = approved_import(&host, &session, source, || true);
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(session.document().manifest(), &original);
    let committed = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        committed.result,
        json!({"added":true,"lengthBeats":0.2,"loop":true,"scene":1})
    );
    let added = session.document().manifest()["tracks"][0]["sessionSlots"][0].clone();
    assert_eq!(added["lengthBeats"], 0.2);
    assert_eq!(added["audio"]["lengthFrames"], 4800);
    assert_eq!(added["audio"]["sourceOffsetFrames"], 0.0);
    let reference = added["audio"]["sample"].as_str().unwrap();
    assert!(
        session
            .document()
            .resolve_sample(reference)
            .unwrap()
            .is_file()
    );
    assert_eq!(session.document().sample_files().count(), 1);

    for (script, message) in [
        (source, "destination session slot is occupied"),
        (
            r#"tool({can:'change',run(){
            const trackId = nota.get_overview().tracks[0].id;
            try { nota.add_session_audio_file({trackId,scene:0,path:'/unapproved.wav'}); } catch {}
        }})"#,
            "sample is not approved for this local run",
        ),
    ] {
        let run = approved_import(&host, &session, script, || true);
        let Err(error) = host.execute(run, &cancel) else {
            panic!("invalid import staged");
        };
        assert!(error.to_string().contains(message), "{error}");
        assert_eq!(session.stamp(), committed.stamp);
    }

    let source = r#"
        tool({can:'destroy',run() {
            const {path} = nota.search_samples({}).samples[0];
            const trackId = nota.get_overview().tracks[0].id;
            nota.clear_session_slot({trackId,scene:1});
            return nota.add_session_audio_file({trackId,scene:1,path});
        }})
    "#;
    let run = approved_import(&host, &session, source, || true);
    let staged = host.execute(run, &cancel).unwrap();
    assert!(host.commit(&mut session, staged, &cancel).is_err());
    assert_eq!(session.stamp(), committed.stamp);
    let run = approved_import(&host, &session, source, || true);
    let staged = host.execute(run, &cancel).unwrap();
    let replaced = host
        .commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(replaced.result, true);
    session.undo(replaced.stamp).unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["sessionSlots"][0],
        added
    );
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.document().sample_files().count(), 0);
    assert!(!session.can_undo());
}

fn chamber_import(
    host: &ScriptHost,
    session: &ProjectSession,
    source: &str,
    current: impl Fn() -> bool + Send + 'static,
) -> ndms_scripts::ScriptRun {
    host.approve(Fingerprint::of(source).unwrap());
    host.prepare(session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), current)
        .unwrap()
        .with_sample_import("ndms-sample:a1".into(), None, || {
            Ok(pcm_audio(2, 48_000, 96, &[16_384, 8_192]))
        })
        .unwrap()
}

#[test]
fn script_sample_preview_is_one_confirmed_playback_request_bound_to_the_live_selection() {
    use ndms_scripts::ScriptTransport;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let host = host();
    let token = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([{"type":0}])));
    let stamp = session.stamp();
    let source = r#"tool({can:'change',run() {
        const {path} = nota.search_samples({}).samples[0];
        return nota.preview_file({path});
    }});"#;
    let current = Arc::new(AtomicBool::new(true));
    let stage = |s: &ProjectSession| {
        let active = current.clone();
        let run = chamber_import(&host, s, source, move || active.load(Ordering::Acquire))
            .with_playback_controls(s, 7)
            .unwrap();
        host.execute(run, &token).unwrap()
    };
    let staged = stage(&session);
    assert!(staged.transport_action().is_some());
    assert!(host.commit(&mut session, staged, &token).is_err());
    let mut calls = vec![];
    let mut apply = |s: &ProjectSession, action| {
        assert_eq!(s.stamp(), stamp);
        calls.push(action);
        Ok(())
    };
    let stale = stage(&session);
    current.store(false, Ordering::Release);
    assert!(
        host.commit_transport_action(
            &mut session,
            stale,
            &token,
            7,
            ScriptTransport::default(),
            &mut apply
        )
        .is_err()
    );
    current.store(true, Ordering::Release);
    let staged = stage(&session);
    let outcome = host
        .commit_transport_action(
            &mut session,
            staged,
            &token,
            7,
            ScriptTransport::default(),
            &mut apply,
        )
        .unwrap();
    assert_eq!(outcome.result, Value::Null);
    let stop = "tool({can:'change',run(){return nota.stop_preview({});}});";
    host.approve(Fingerprint::of(stop).unwrap());
    let run = host
        .prepare(&session, stop, json!({}))
        .unwrap()
        .with_playback_controls(&session, 7)
        .unwrap();
    let staged = host.execute(run, &token).unwrap();
    host.commit_transport_action(
        &mut session,
        staged,
        &token,
        7,
        ScriptTransport::default(),
        &mut apply,
    )
    .unwrap();
    assert_eq!(calls.len(), 2);
    assert_ne!(calls[0], calls[1]);
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    assert_eq!(session.document().sample_files().count(), 0);
}

#[test]
fn script_sample_preview_rejects_missing_or_different_grants_and_mixed_actions() {
    let host = host();
    let token = Cancellation::default();
    let session = ProjectSession::new(document(json!([{"type":0}])));
    let source = "tool({can:'change',run(){return nota.preview_file({path:'ndms-sample:a1'});}});";
    let run = chamber_import(&host, &session, source, || true);
    assert!(host.execute(run, &token).is_err());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), || true)
        .unwrap()
        .with_playback_controls(&session, 7)
        .unwrap();
    assert!(host.execute(run, &token).is_err());
    for body in [
        "nota.preview_file({path:'ndms-sample:other'})",
        "nota.preview_file({path:'/tmp/unapproved.wav'})",
        "nota.preview_file({path:'ndms-sample:a1',extra:true})",
        "nota.preview_file(['ndms-sample:a1'])",
        "nota.preview_file({toJSON(){return ['ndms-sample:a1']}})",
        "nota.preview_file({path:'ndms-sample:a1'});nota.stop_preview({})",
        "nota.set_tempo({bpm:150});nota.preview_file({path:'ndms-sample:a1'})",
        "nota.stop_preview({path:'ndms-sample:a1'})",
        "nota.stop_preview([])",
    ] {
        let source = format!("tool({{can:'change',run(){{{body}}}}});");
        let run = chamber_import(&host, &session, &source, || true)
            .with_playback_controls(&session, 7)
            .unwrap();
        assert!(host.execute(run, &token).is_err(), "{body}");
    }
    assert!(!session.can_undo());
}

#[test]
fn chamber_impulse_response_uses_staged_device_order_and_one_undo() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([{
        "type":0,"devices":[{"builtinKind":20,"params":[0.5],"bypassed":true}]
    }])));
    let original = session.document().manifest().clone();
    let before = session.stamp();
    let source = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            const {path} = nota.search_samples({}).samples[0];
            const added = nota.add_device({trackId,kind:20});
            nota.move_device({trackId,fromIndex:added,toIndex:0});
            const mode = index => nota.get_device_state({
                device:{track:trackId,chain:'audio',index},raw:true
            }).parameters[6].value;
            const before = mode(0);
            const loaded = nota.load_device_file({trackId,deviceIndex:0,path});
            const rows = nota.list().filter(row => row.name === 'load_device_file');
            const schema = nota.describe('load_device_file');
            return {before, loaded, modes:[mode(0),mode(1)],
                safety:rows.map(row => row.safety), required:schema.required,
                types:Object.values(schema.properties).map(field => field.type),
                additional:schema.additionalProperties};
        }});
    "#;
    let staged = host
        .execute(chamber_import(&host, &session, source, || true), &cancel)
        .unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    let committed = host.commit(&mut session, staged, &cancel).unwrap();
    assert_eq!(
        committed.result,
        json!({
            "before":0, "loaded":true, "modes":[1,0], "safety":["change"],
            "required":["trackId","deviceIndex","path"], "types":["integer","string","integer"],
            "additional":false
        })
    );
    assert_eq!(committed.stamp.revision, before.revision + 1);
    assert_eq!(session.document().staged_plugin_states().count(), 1);
    assert_eq!(session.document().sample_files().count(), 0);
    let devices = &session.document().manifest()["tracks"][0]["devices"];
    assert_eq!(devices[1], original["tracks"][0]["devices"][0]);
    assert_eq!(devices[0]["params"][6], 1.0);
    let state = devices[0]["state"].as_str().unwrap();
    let bytes = fs::read(session.document().resolve_bundle_file(state).unwrap()).unwrap();
    assert_eq!(
        &bytes[..24],
        b"CHMB\x01\x00\x00\x00\x01\x00\x00\x00\x08\x00\x00\x00Sample 1"
    );
    assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), 2);
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 96);
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    assert!(!session.can_undo());
}

#[test]
fn chamber_impulse_response_keeps_the_approved_four_channels() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([
        {"type":0,"devices":[{"builtinKind":20}]}
    ])));
    let manifest = session.document().manifest().clone();
    let source = r#"
        tool({can:'change',run() {
            const trackId = nota.get_overview().tracks[0].id;
            const {path} = nota.search_samples({}).samples[0];
            return nota.load_device_file({trackId,deviceIndex:0,path});
        }});
    "#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), || true)
        .unwrap()
        .with_sample_import("ndms-sample:a1".into(), None, || {
            let left = pcm_audio(2, 48_000, 64, &[16_384, -8192]);
            let right = pcm_audio(2, 48_000, 64, &[-24_576, 32_767]);
            Ok(PreparedAudio::stage_chamber_ir(
                left.audio().clone(),
                4,
                Some(right.audio().clone()),
            )
            .unwrap())
        })
        .unwrap();
    let edit = host.execute(run, &cancel).unwrap();
    let committed = host.commit(&mut session, edit, &cancel).unwrap();
    assert_eq!(committed.result, true);
    let row = &session.document().manifest()["tracks"][0]["devices"][0];
    let state = session
        .document()
        .resolve_bundle_file(row["state"].as_str().unwrap())
        .unwrap();
    let bytes = fs::read(state).unwrap();
    assert_eq!(row["params"][6], 1.0);
    assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), 4);
    assert_eq!(
        bytes[36..52]
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect::<Vec<_>>(),
        [0.5, -0.25, -0.75, 32767.0 / 32768.0],
    );
    session.undo(committed.stamp).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert!(!session.can_undo());
}

#[test]
fn multichannel_impulse_responses_load_only_into_a_chamber() {
    let host = host();
    let cancel = Cancellation::default();
    for (channels, kept, quad) in [(3, 2, false), (6, 4, true)] {
        let mut session = ProjectSession::new(document(json!([
            {"type":0,"devices":[{"builtinKind":20}]}
        ])));
        let prepare = |session: &ProjectSession, call: &str| {
            let source = format!(
                "tool({{can:'change',run() {{ const trackId = nota.get_overview().tracks[0].id;
                const {{path}} = nota.search_samples({{}}).samples[0]; return {call}; }}}});"
            );
            host.approve(Fingerprint::of(&source).unwrap());
            host.prepare(session, &source, json!({}))
                .unwrap()
                .with_shared_samples(shared_catalog(), || true)
                .unwrap()
                .with_sample_import("ndms-sample:a1".into(), None, move || {
                    let left = pcm_audio(2, 48_000, 64, &[16_384, -8192]);
                    let right = quad.then(|| pcm_audio(2, 48_000, 64, &[-24_576, 32_767]));
                    Ok(PreparedAudio::stage_chamber_ir(
                        left.audio().clone(),
                        channels,
                        right.map(|right| right.audio().clone()),
                    )
                    .unwrap())
                })
                .unwrap()
        };
        let run = prepare(&session, "nota.add_sampler_track({path})");
        assert!(host.execute(run, &cancel).is_err());
        let run = prepare(
            &session,
            "nota.load_device_file({trackId,deviceIndex:0,path})",
        );
        let edit = host.execute(run, &cancel).unwrap();
        let committed = host.commit(&mut session, edit, &cancel).unwrap();
        assert_eq!(committed.result, true);
        let row = &session.document().manifest()["tracks"][0]["devices"][0];
        let state = session
            .document()
            .resolve_bundle_file(row["state"].as_str().unwrap())
            .unwrap();
        let bytes = fs::read(state).unwrap();
        assert_eq!(u32::from_le_bytes(bytes[28..32].try_into().unwrap()), kept);
    }
}

#[test]
fn chamber_impulse_response_rejects_invalid_or_unapproved_calls_atomically() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([{
        "type":0,"devices":[{"builtinKind":20},{"builtinKind":4},{"builtinKind":20,"pluginId":"synthetic"}]
    }])));
    let source = r#"tool({can:'change',run() {
        let described = true;
        try { nota.describe('load_device_file'); } catch { described = false; }
        return [typeof nota.load_device_file, nota.list().some(row => row.name === 'load_device_file'), described];
    }});"#;
    host.approve(Fingerprint::of(source).unwrap());
    let run = host
        .prepare(&session, source, json!({}))
        .unwrap()
        .with_shared_samples(shared_catalog(), || true)
        .unwrap();
    let staged = host.execute(run, &cancel).unwrap();
    assert_eq!(
        host.commit(&mut session, staged, &cancel).unwrap().result,
        json!(["undefined", false, false])
    );
    let stamp = session.stamp();
    for args in [
        "{trackId,deviceIndex:0,path:'/synthetic-private.wav'}",
        "{trackId,deviceIndex:0,path:'ndms-sample:../bad'}",
        "{trackId,deviceIndex:0,path:'ndms-sample:retired'}",
        "{trackId,deviceIndex:1,path}",
        "{trackId,deviceIndex:2,path}",
        "{trackId,deviceIndex:4,path}",
        "{trackId,deviceIndex:-1,path}",
        "{trackId,deviceIndex:0.5,path}",
        "{trackId,path}",
        "{deviceIndex:0,path}",
        "{trackId,deviceIndex:0}",
        "{trackId,deviceIndex:0,path,rootNote:60}",
    ] {
        let source = format!(
            "tool({{can:'change',run(){{const trackId=nota.get_overview().tracks[0].id;\
                const path='ndms-sample:a1'; nota.add_device({{trackId,kind:20}});\
                try{{nota.load_device_file({args})}}catch{{}}}}}});"
        );
        let stage =
            |source: &str| host.execute(chamber_import(&host, &session, source, || true), &cancel);
        refused(&source, stage);
        assert_eq!(session.stamp(), stamp);
    }
    assert!(!session.can_undo());
    assert_eq!(session.document().staged_plugin_states().count(), 0);
}

#[test]
fn chamber_impulse_response_rejects_revoked_publication_and_replaced_device() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([{
        "type":0,"devices":[{"builtinKind":20}]
    }])));
    let source = r#"tool({can:'change',run() {
        const trackId = nota.get_overview().tracks[0].id;
        return nota.load_device_file({trackId,deviceIndex:0,path:'ndms-sample:a1'});
    }});"#;
    let current = Arc::new(AtomicBool::new(true));
    let lease = current.clone();
    let run = chamber_import(&host, &session, source, move || {
        lease.load(Ordering::Acquire)
    });
    let staged = host.execute(run, &cancel).unwrap();
    current.store(false, Ordering::Release);
    let stamp = session.stamp();
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Input(
            "sample catalog is no longer shared with this script"
        ))
    ));
    assert_eq!(session.stamp(), stamp);
    assert!(!session.can_undo());
    assert_eq!(session.document().staged_plugin_states().count(), 0);

    let staged = host
        .execute(chamber_import(&host, &session, source, || true), &cancel)
        .unwrap();
    let track = session.track_id(0).unwrap();
    let old_device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    let replaced = session
        .apply(
            stamp,
            &[
                Command::RemoveDevice { device: old_device },
                Command::EditBuiltinDevice {
                    track,
                    action: BuiltinDeviceEdit::Append {
                        chain: DeviceKind::Audio,
                        kind: 20,
                    },
                },
            ],
        )
        .unwrap();
    let new_device = session.device_id(track, DeviceKind::Audio, 0).unwrap();
    assert_ne!(old_device, new_device);
    assert!(matches!(
        host.commit(&mut session, staged, &cancel),
        Err(ScriptError::Session(SessionError::Stale { .. }))
    ));
    assert_eq!(session.stamp(), replaced);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    assert!(session.document().manifest()["tracks"][0]["devices"][0]["state"].is_null());
}

#[test]
fn chamber_load_and_remove_in_a_confirmed_run_leaves_no_ir() {
    let host = host();
    let cancel = Cancellation::default();
    let mut session = ProjectSession::new(document(json!([{
        "type":0,"devices":[{"builtinKind":20},{"builtinKind":4}]
    }])));
    let original = session.document().manifest().clone();
    let source = r#"tool({can:'destroy',run() {
        const trackId = nota.get_overview().tracks[0].id;
        nota.load_device_file({trackId,deviceIndex:0,path:'ndms-sample:a1'});
        nota.remove_device({trackId,deviceIndex:0});
    }});"#;
    let staged = host
        .execute(chamber_import(&host, &session, source, || true), &cancel)
        .unwrap();
    assert_eq!(staged.destructive_operations(), ["remove_device"]);
    host.commit_with_destroy_confirmation(&mut session, staged, &cancel)
        .unwrap();
    assert_eq!(
        session.document().manifest()["tracks"][0]["devices"],
        json!([{"builtinKind":4}])
    );
    assert_eq!(session.document().staged_plugin_states().count(), 0);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &original);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    assert!(!session.can_undo());
}

#[test]
fn master_chamber_load_replaces_the_ir_and_undo_restores_each_revision() {
    let host = host();
    let cancel = Cancellation::default();
    let document = document(json!([{"type":0, "devices":[{"builtinKind":20}]}]));
    let mut manifest = document.manifest().clone();
    manifest["master"] = json!({"devices":[
        {"builtinKind":4},
        {"builtinKind":20,"params":[0.5],"bypassed":true}
    ]});
    let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let source = r#"tool({can:'change',run() {
        const trackId = 0;
        const {index:deviceIndex} = nota.list_devices({trackId}).find(row => row.builtinKind === 20);
        return nota.load_device_file({trackId,deviceIndex,path:'ndms-sample:a1'});
    }});"#;
    host.approve(Fingerprint::of(source).unwrap());
    let stage = |session: &ProjectSession, frames| {
        let run = host
            .prepare(session, source, json!({}))
            .unwrap()
            .with_shared_samples(shared_catalog(), || true)
            .unwrap()
            .with_sample_import("ndms-sample:a1".into(), None, move || {
                Ok(pcm_audio(1, 48_000, frames, &[16_384]))
            })
            .unwrap();
        host.execute(run, &cancel).unwrap()
    };

    let before = session.stamp();
    let first = stage(&session, 96);
    assert_eq!(session.document().manifest(), &manifest);
    let first = host.commit(&mut session, first, &cancel).unwrap();
    assert_eq!(first.result, json!(true));
    assert_eq!(first.stamp.revision, before.revision + 1);
    let loaded = session.document().manifest().clone();
    let chamber = &loaded["master"]["devices"][1];
    assert_eq!(chamber["params"][0], 0.5);
    assert_eq!(chamber["params"][6], 1.0);
    assert_eq!(chamber["bypassed"], true);
    assert_eq!(
        loaded["master"]["devices"][0],
        manifest["master"]["devices"][0]
    );
    assert_eq!(loaded["tracks"], manifest["tracks"]);
    let first_state = chamber["state"].as_str().unwrap();
    assert!(session.document().resolve_bundle_file(first_state).is_ok());
    assert_eq!(session.document().staged_plugin_states().count(), 1);

    let second = stage(&session, 128);
    let second = host.commit(&mut session, second, &cancel).unwrap();
    assert_eq!(second.result, json!(true));
    assert_eq!(second.stamp.revision, first.stamp.revision + 1);
    let state = session.document().manifest()["master"]["devices"][1]["state"]
        .as_str()
        .unwrap();
    assert_ne!(state, first_state);
    let bytes = fs::read(session.document().resolve_bundle_file(state).unwrap()).unwrap();
    assert_eq!(&bytes[..4], b"CHMB");
    assert_eq!(u32::from_le_bytes(bytes[32..36].try_into().unwrap()), 128);
    assert!(session.document().resolve_bundle_file(first_state).is_err());
    assert_eq!(session.document().staged_plugin_states().count(), 1);
    assert_eq!(session.document().sample_files().count(), 0);

    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &loaded);
    assert!(session.document().resolve_bundle_file(first_state).is_ok());
    session.undo(session.stamp()).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    assert!(!session.can_undo());
}

#[test]
fn f1621_scripts_read_a_numbered_label_for_a_pad_named_after_a_local_file() {
    use ndms_session::{PadName, PadSample};

    let host = host();
    let mut session = ProjectSession::new(document(json!([{"type":1,"instrument":{"kind":4}}])));
    let track = session.track_id(0).unwrap();
    let rack = session.device_id(track, DeviceKind::Instrument, 0).unwrap();
    let target = PreparedSampleTarget::RackInsert {
        rack,
        drum_pad: Some(38),
    };
    let edit = session
        .prepare_sample_assignment(session.stamp(), target, 60, "Sample 3")
        .unwrap()
        .prepare_named_pads(vec![PadSample {
            note: 38,
            name: PadName::LocalFile("private-take".into()),
            audio: audio(1, 48_000, 64),
        }])
        .unwrap();
    session.commit_preview(edit).unwrap();
    let names = run(
        &host,
        &mut session,
        &format!(
            "tool({{can:'read', run() {{ return [
                nota.get_rack({{trackId:{0}}}).chains[0].name,
                nota.list_sidechain_sources().sources[0].parts[0].name]; }}}});",
            json!(track)
        ),
    );
    assert_eq!(names, json!(["Sample 3", "Sample 3"]));
    assert_eq!(
        session.rack_state(rack).unwrap().chains[0].name,
        "private-take"
    );
}
