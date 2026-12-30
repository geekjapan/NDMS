// SPDX-License-Identifier: AGPL-3.0-only
//! In Nota a refused call throws a NotaError that the script can handle
//! (Nota.Scripting/Bridge/CatalogBridge.cs 176-186 and 205).

use ndms_scripts::{ScriptError, StagedRun};

/// Refusals that come from what the owner allowed, and second requests in a run whose one request
/// the owner confirms. NDMS ends the run even when the script handles the error, which is stricter
/// than Nota.
const NOT_ALLOWED: &[&str] = &[
    "a draft must be the only edit in a run",
    "edit needs change capability",
    "expected a single direct history or playback request",
    "expected one permitted direct theme request",
    "history or playback must be the only action in a run",
    "sample is not approved for this local run",
    "sampleFile is unavailable in scripts",
    "this edit requires a local destroy tool run",
    "unknown or unapproved MIDI output for stopped local tool",
    "unknown shared instrument plug-in index",
];

/// The parts of a script around its last `try` block: the text before the block, the calls in
/// it, and the text after the handler.
fn parts(source: &str) -> (&str, &str, &str) {
    let start = source.rfind("try {").or_else(|| source.rfind("try{"));
    let (before, rest) = source.split_at(start.expect("a try block"));
    let (calls, handler) = rest.rsplit_once("catch").expect("a catch block");
    let calls = calls["try".len()..].trim();
    let calls = calls.strip_prefix('{').expect("a block");
    let calls = calls.strip_suffix('}').expect("a block");
    let (_, handler) = handler.split_once('{').expect("a handler");
    let mut open = 1;
    let end = handler.find(|letter| {
        open += i32::from(letter == '{') - i32::from(letter == '}');
        open == 0
    });
    let after = &handler[end.expect("the end of the handler") + 1..];
    (before, calls, after)
}

/// The same script, but the error leaves the last `try` block.
pub fn unhandled(source: &str) -> String {
    let (before, calls, after) = parts(source);
    format!("{before}try {{{calls}}} catch (refusal) {{throw refusal;}}{after}")
}

/// The staged edits. New tracks get other numbers in every run, so number them by appearance.
fn edits(run: &StagedRun) -> Vec<String> {
    let mut seen = Vec::new();
    let number = |text: String| {
        let mut parts = text.split("TrackId(");
        let mut edit = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            let (id, rest) = part.split_once(')').expect("a track number");
            let index = seen.iter().position(|known| known == id);
            let index = index.unwrap_or_else(|| {
                seen.push(id.to_owned());
                seen.len() - 1
            });
            edit.push_str(&format!("TrackId(#{index}){rest}"));
        }
        edit
    };
    let text = run.commands().iter().map(|command| {
        let text = format!("{command:?}");
        // Prepared samples go on with the name and times of a temporary file.
        text.split("/.tmp").next().unwrap_or_default().to_owned()
    });
    text.map(number).collect()
}

/// Check the last call of a script's last `try` block. A script that does not handle the error
/// fails. A script that does leaves the edits of a script without that call. Returns the reason.
#[track_caller]
pub fn refused(
    source: &str,
    mut stage: impl FnMut(&str) -> Result<StagedRun, ScriptError>,
) -> String {
    let uncaught = unhandled(source);
    let reason = match stage(&uncaught) {
        Err(ScriptError::Rejected(reason)) => reason,
        Err(error) => panic!("{error}: {uncaught}"),
        Ok(_) => panic!("accepted: {uncaught}"),
    };
    if NOT_ALLOWED.contains(&reason.as_str()) {
        match stage(source) {
            Err(ScriptError::Rejected(ended)) => assert_eq!(ended, reason, "{source}"),
            Err(error) => panic!("{error}: {source}"),
            Ok(_) => panic!("not allowed, but the run went on: {source}"),
        }
        return reason;
    }
    let (before, calls, after) = parts(source);
    let (kept, refused) = match calls.rfind("; nota.") {
        Some(end) => calls.split_at(end + 1),
        None => ("", calls),
    };
    let without = format!("{before}try {{{kept} throw 0; {refused}}} catch {{}}{after}");
    let without = stage(&without).unwrap_or_else(|error| panic!("{error}: {without}"));
    let caught = stage(source).unwrap_or_else(|error| panic!("{error}: {source}"));
    assert_eq!(edits(&caught), edits(&without), "{source}");
    reason
}
