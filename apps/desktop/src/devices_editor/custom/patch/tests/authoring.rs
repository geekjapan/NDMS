// SPDX-License-Identifier: AGPL-3.0-only

use super::{Headless, Kind};

#[test]
fn f2379_start_convert_back_and_history_keep_exact_source_for_each_kind() {
    for (kind, wire_kind, count) in [
        (Kind::Audio, "audioEffect", 2),
        (Kind::Midi, "midiEffect", 2),
        (Kind::Instrument, "instrument", 5),
    ] {
        let source = crate::devices_editor::custom::starter(kind);
        let mut ui = Headless::new(source);
        ui.kind = kind;
        ui.click("Start a patch");
        let patch = ui.draft().source.clone();
        assert_eq!(ui.graph()["kind"], wire_kind);
        assert_eq!(ui.graph()["blocks"].as_array().unwrap().len(), count);
        assert!(ui.graph().get("voices").is_none());
        ui.click("Validate draft");
        assert_eq!(ui.draft().validation, Some(Ok(())));
        ui.click("Convert to code");
        let code = ui.draft().source.clone();
        assert!(code.contains("export default device("));
        assert!(ui.draft().validation.is_none());
        ui.click("Validate draft");
        assert_eq!(ui.draft().validation, Some(Ok(())));
        ui.click("Back to the patch");
        assert_eq!(ui.draft().source, patch);
        for revision in [&*code, &patch, source] {
            ui.click("Undo patch edit");
            assert_eq!(ui.draft().source, revision);
        }
        ui.click("Redo patch edit");
        assert_eq!(ui.draft().source, patch);
    }
}
