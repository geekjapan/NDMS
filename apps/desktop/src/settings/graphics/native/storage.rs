// SPDX-License-Identifier: AGPL-3.0-only

use std::{collections::BTreeMap, fs, io, path::PathBuf};

use eframe::Storage;

// eframe's file store is private. Keep its string map, including window geometry
// and keys the recovery renderer does not consume, across renderer switches.
pub(super) struct Preferences {
    path: PathBuf,
    values: BTreeMap<String, String>,
    dirty: bool,
}

impl Preferences {
    pub(super) fn open(path: PathBuf) -> Option<Self> {
        let values = match fs::read(&path) {
            Ok(bytes) => ron::de::from_bytes(&bytes).ok(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(BTreeMap::new()),
            Err(_) => None,
        };
        if values.is_none() {
            eprintln!("Cannot read desktop preferences. Leaving the file unchanged.");
        }
        Some(Self {
            path,
            values: values?,
            dirty: false,
        })
    }

    fn write(&self) -> io::Result<()> {
        let dir = self.path.parent().ok_or(io::ErrorKind::NotFound)?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        io::Write::write_all(
            &mut file,
            ron::to_string(&self.values)
                .map_err(io::Error::other)?
                .as_bytes(),
        )?;
        file.as_file().sync_all()?;
        file.persist(&self.path)?;
        Ok(())
    }
}

impl Storage for Preferences {
    fn get_string(&self, key: &str) -> Option<String> {
        self.values.get(key).cloned()
    }

    fn set_string(&mut self, key: &str, value: String) {
        if self.values.get(key) != Some(&value) {
            self.values.insert(key.to_owned(), value);
            self.dirty = true;
        }
    }

    fn flush(&mut self) {
        if self.dirty {
            match self.write() {
                Ok(()) => self.dirty = false,
                Err(e) => eprintln!("Cannot save desktop preferences: {e}"),
            }
        }
    }
}

#[test]
fn f2119_cpu_persistence_keeps_other_renderers_keys_and_refuses_corrupt_data() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("desktop.ron");
    fs::write(&path, r#"{"window":"previous","recent":"[]"}"#).unwrap();
    let mut store = Preferences::open(path.clone()).unwrap();
    eframe::set_value(&mut store, "preferences", &["dark", "large"]);
    store.flush();
    let saved = Preferences::open(path.clone()).unwrap();
    assert_eq!(saved.get_string("window").as_deref(), Some("previous"));
    assert_eq!(
        eframe::get_value::<[String; 2]>(&saved, "preferences").unwrap(),
        ["dark", "large"]
    );
    fs::write(&path, "damaged").unwrap();
    assert!(Preferences::open(path.clone()).is_none());
    assert_eq!(fs::read(path).unwrap(), b"damaged");
}
