// SPDX-License-Identifier: AGPL-3.0-only

use ndms_instruments::factory_kits::KitLibrary;
use ndms_session::factory_kit_catalog;

fn rendered() -> Vec<String> {
    factory_kit_catalog()
        .iter()
        .map(|row| serde_json::to_value(row).unwrap())
        .filter(|row| row["rendered"] == true)
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn tools_see_every_prepared_kit_without_loading_a_project() {
    let temp = tempfile::tempdir().unwrap();
    let library = KitLibrary::install(temp.path()).unwrap();
    assert!(rendered().is_empty());
    let catalog = serde_json::to_value(factory_kit_catalog()).unwrap();
    let ids: Vec<_> = catalog
        .as_array()
        .unwrap()
        .iter()
        .take(2)
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 2);
    for (index, id) in ids.iter().enumerate() {
        let files = library.kit(id).unwrap();
        assert_eq!(files.ensure().unwrap(), 16);
        assert_eq!(rendered(), ids[..=index]);
    }
}
