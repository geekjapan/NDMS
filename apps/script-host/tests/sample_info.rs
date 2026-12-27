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

use std::{fs, io::Write, path::Path};

use ndms_project::{PreparedAudio, ProjectDocument, StreamedAudio};
use ndms_scripts::{Cancellation, Fingerprint, ScriptHost};
use ndms_session::{PreparedSampleTarget, ProjectSession, SampleInstrumentKind};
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
    wav.write_all(&vec![0; bytes as usize]).unwrap();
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
                    'load_grain_sample','add_session_audio_file'].map(name => typeof nota[name]),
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
    assert_eq!(result["loads"], json!(vec!["undefined"; 5]));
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
    let event = listener
        .prepare_event(&host, &session, "beat", json!({"beat": 1}))
        .unwrap()
        .unwrap();
    let staged = host.execute(event, listener.cancellation()).unwrap();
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
