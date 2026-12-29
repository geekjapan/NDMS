// SPDX-License-Identifier: AGPL-3.0-only
// Local review history adapted from Nota TrustStore.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::io;
use std::path::Path;

use ndms_scripts::{LibraryDirectory, LibraryFileIdentity};
use serde::{Deserialize, Serialize};

use super::*;

const FILE: &str = "approvals-v1.json";
const LIMIT: usize = 16 * 1024 * 1024;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    binding: String,
    source: String,
}

type Records = BTreeMap<String, Record>;

#[derive(Default)]
pub(super) struct Store {
    directory: Option<PathBuf>,
    records: Records,
}

fn project_key(session: &ProjectSession, id: &str) -> Option<String> {
    let doc = session.document();
    if !doc.root().is_absolute() {
        return None;
    }
    let scope = ndms_catalog::sha256(doc.root().as_os_str().as_encoded_bytes());
    Some(format!("{scope}/{id}"))
}

fn key(session: &ProjectSession, bundle: &BundleScript) -> Option<String> {
    match bundle.project_index() {
        Some(_) => {
            let id = u128::from_be_bytes(bundle.unambiguous_id(session)?);
            project_key(session, &format!("{id:032x}"))
        }
        None => Some(bundle.reference().strip_suffix(".tool.json")?.to_owned()),
    }
}

fn binding(
    session: &ProjectSession,
    library: &library::Library,
    bundle: &BundleScript,
    key: &str,
) -> Result<String, String> {
    bundle.verify_session(session).map_err(|e| e.to_string())?;
    let metadata = if let Some(index) = bundle.project_index() {
        serde_json::to_vec(&(
            &session.document().manifest()["uid"],
            &entries(session.document())[index],
        ))
        .map_err(|e| e.to_string())?
    } else {
        let id = key.strip_prefix("library/").ok_or("Invalid library ID.")?;
        let (entry, _) = library.find(id)?.ok_or("Library tool was removed.")?;
        if library.review(session, &entry)? != *bundle {
            return Err("Library tool changed. Review it again.".into());
        }
        entry.digest.to_vec()
    };
    Ok(ndms_catalog::sha256(
        format!(
            "{key}/{}/{}",
            ndms_catalog::sha256(&metadata),
            bundle.fingerprint()
        )
        .as_bytes(),
    ))
}

fn read(directory: &LibraryDirectory) -> Result<(Records, Option<LibraryFileIdentity>), String> {
    if !directory.exists(FILE).map_err(|e| e.to_string())? {
        return Ok((Records::new(), None));
    }
    let (text, identity) = directory
        .read_with_identity(FILE.as_ref(), LIMIT)
        .map_err(|e| e.to_string())?;
    let records: Records = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    directory.check_current().map_err(|e| e.to_string())?;
    Ok((records, Some(identity)))
}

impl Store {
    pub(super) fn new(root: Option<&Path>) -> Self {
        Self {
            directory: root
                .filter(|path| path.is_absolute())
                .map(|path| path.join("scripting/approvals")),
            ..Self::default()
        }
    }

    pub(super) fn load(&mut self) -> Result<(), String> {
        self.records.clear();
        if let Some(path) = &self.directory {
            match LibraryDirectory::open(path, false) {
                Ok(directory) => self.records = read(&directory)?.0,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.to_string()),
            }
        }
        Ok(())
    }

    pub(super) fn reserved_library_id(&self, id: &str) -> bool {
        self.records.contains_key(&format!("library/{id}"))
    }

    pub(super) fn reserved_project_id(&self, session: &ProjectSession, id: &str) -> bool {
        project_key(session, &id.replace('-', ""))
            .is_some_and(|key| self.records.contains_key(&key))
    }

    pub(super) fn available(&self, session: &ProjectSession, bundle: &BundleScript) -> bool {
        self.directory.is_some() && key(session, bundle).is_some()
    }

    pub(super) fn previous(&self, session: &ProjectSession, bundle: &BundleScript) -> Option<&str> {
        Some(&self.records.get(&key(session, bundle)?)?.source)
    }

    pub(super) fn candidates(
        &self,
        session: &ProjectSession,
        library: &library::Library,
    ) -> Vec<BundleScript> {
        if self.records.is_empty() {
            return Vec::new();
        }
        let project = (0..entries(session.document()).len()).filter_map(|index| {
            let id = entries(session.document())[index]["id"].as_str()?;
            self.records.get(&project_key(
                session,
                &id.replace('-', "").to_ascii_lowercase(),
            )?)?;
            review_session_script(session, index).ok()
        });
        let local = self.records.keys().filter_map(|key| {
            let id = key.strip_prefix("library/")?;
            let (entry, _) = library.find(id).ok()??;
            library.review(session, &entry).ok()
        });
        project
            .chain(local)
            .filter(|bundle| {
                self.matches(session, library, bundle) && Review::patch_error(bundle, &[]).is_none()
            })
            .collect()
    }

    pub(super) fn matches(
        &self,
        session: &ProjectSession,
        library: &library::Library,
        bundle: &BundleScript,
    ) -> bool {
        let Some(key) = key(session, bundle) else {
            return false;
        };
        self.records.get(&key).is_some_and(|record| {
            record.source == bundle.source()
                && binding(session, library, bundle, &key)
                    .is_ok_and(|current| record.binding == current)
        })
    }

    pub(super) fn remember(
        &mut self,
        session: &ProjectSession,
        library: &library::Library,
        bundles: &[BundleScript],
    ) -> Result<(), String> {
        let mut additions = Records::new();
        for bundle in bundles {
            let key = key(session, bundle)
                .ok_or("Save the project with unique script IDs before remembering approval.")?;
            let binding = binding(session, library, bundle, &key)?;
            additions.insert(
                key,
                Record {
                    binding,
                    source: bundle.source().to_owned(),
                },
            );
        }
        self.update(|records| records.extend(additions))
            .map_err(|e| format!("Could not save script approval. {e}"))
    }

    pub(super) fn forget(
        &mut self,
        session: &ProjectSession,
        bundle: &BundleScript,
    ) -> Result<(), String> {
        if let Some(key) = key(session, bundle)
            && self.records.contains_key(&key)
        {
            self.update(|records| {
                records.remove(&key);
            })
            .map_err(|e| {
                format!("Approval ended for this session. Could not remove saved approval. {e}")
            })?;
        }
        Ok(())
    }

    fn update(&mut self, change: impl FnOnce(&mut Records)) -> Result<(), String> {
        let path = self.directory.as_ref().ok_or("No local state directory.")?;
        let directory = LibraryDirectory::open(path, true).map_err(|e| e.to_string())?;
        let _lock = directory.update_lock().map_err(|e| e.to_string())?;
        let (mut records, identity) = read(&directory)?;
        change(&mut records);
        let text = serde_json::to_string(&records).map_err(|e| e.to_string())?;
        if text.len() > LIMIT {
            return Err("Script approvals exceed 16 MiB. Revoke unused approvals first.".into());
        }
        let staged = directory.stage(&text).map_err(|e| e.to_string())?;
        match identity {
            Some(identity) => staged.replace_checked(FILE, identity),
            None => staged.publish_new(FILE),
        }
        .map_err(|e| e.to_string())?;
        self.records = records;
        Ok(())
    }
}
