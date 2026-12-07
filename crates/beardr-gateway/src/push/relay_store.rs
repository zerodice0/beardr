use super::relay::{Credentials, Link};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Mutex,
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Data {
    pub links: BTreeMap<String, Link>,
    pub needs_registration: BTreeMap<String, String>,
    pub cleanup: BTreeMap<String, Cleanup>,
    pub paused_until: u64,
}

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Cleanup {
    pub token: String,
    pub attempts: u8,
    pub not_before: u64,
}

impl Data {
    pub fn remove(&mut self, device: &str) {
        self.needs_registration.remove(device);
        if let Some(link) = self.links.remove(device) {
            self.cleanup.insert(
                link.credentials.registration_id,
                Cleanup {
                    token: link.credentials.send_token,
                    attempts: 0,
                    not_before: 0,
                },
            );
        }
    }

    fn valid(&self) -> bool {
        use crate::app_auth::profile::hex_form;
        use std::collections::HashSet;
        let mut ids = HashSet::new();
        let mut tokens = HashSet::new();
        self.links.len() + self.needs_registration.len() <= 128
            && self.links.iter().all(|(device, link)| {
                hex_form(device, 32)
                    && hex_form(&link.host_id, 32)
                    && link.credentials.valid()
                    && link.count <= 10
                    && ids.insert(&link.credentials.registration_id)
                    && tokens.insert(&link.credentials.send_token)
            })
            && self.cleanup.iter().all(|(id, row)| {
                hex_form(id, 32)
                    && ids.insert(id)
                    && hex_form(&row.token, 64)
                    && tokens.insert(&row.token)
            })
            && self.needs_registration.iter().all(|(device, id)| {
                hex_form(device, 32)
                    && !self.links.contains_key(device)
                    && hex_form(id, 32)
                    && ids.insert(id)
            })
    }

    pub fn conflict(&self, credentials: &Credentials) -> bool {
        let id = &credentials.registration_id;
        let token = &credentials.send_token;
        self.links.values().any(|link| {
            &link.credentials.registration_id == id || &link.credentials.send_token == token
        }) || self.needs_registration.values().any(|old| old == id)
            || self.cleanup.contains_key(id)
            || self.cleanup.values().any(|row| &row.token == token)
    }
}

pub(super) struct Store {
    path: PathBuf,
    data: Mutex<Option<Data>>,
}

fn unavailable() -> io::Error {
    io::Error::other("app push storage unavailable")
}

impl Store {
    pub fn load(directory: &Path) -> Self {
        let path = directory.join("app-push.json");
        let data = (|| {
            crate::check_private_directory(directory).map_err(|_| unavailable())?;
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Data::default()),
                Err(err) => return Err(err),
            };
            if !meta.is_file()
                || meta.uid() != nix::unistd::geteuid().as_raw()
                || meta.mode() & 0o7777 != 0o600
            {
                return Err(unavailable());
            }
            let data: Data = serde_json::from_reader(File::open(&path)?)?;
            if !data.valid() {
                return Err(unavailable());
            }
            Ok(data)
        })();
        if data.is_err() {
            eprintln!("Could not load protected app push storage");
        }
        Self {
            path,
            data: Mutex::new(data.ok()),
        }
    }

    pub fn read<T>(&self, get: impl FnOnce(&Data) -> T) -> io::Result<T> {
        self.data
            .lock()
            .unwrap()
            .as_ref()
            .map(get)
            .ok_or_else(unavailable)
    }

    pub fn update<T>(&self, change: impl FnOnce(&mut Data) -> T) -> io::Result<T> {
        let mut guard = self.data.lock().unwrap();
        let data = guard.as_ref().ok_or_else(unavailable)?;
        let mut updated = data.clone();
        let result = change(&mut updated);
        if &updated != data {
            let parent = self.path.parent().unwrap();
            crate::check_private_directory(parent).map_err(|_| unavailable())?;
            let directory = File::open(parent)?;
            let mut temp = tempfile::NamedTempFile::new_in(parent)?;
            serde_json::to_writer(&mut temp, &updated)?;
            temp.write_all(b"\n")?;
            temp.as_file().sync_all()?;
            temp.persist(&self.path)?;
            if let Err(error) = directory.sync_all() {
                // The rename may be durable. Never resume with the old capability in memory.
                *guard = None;
                return Err(error);
            }
            *guard = Some(updated);
        }
        Ok(result)
    }
}
