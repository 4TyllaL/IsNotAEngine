use crate::{
    Catalog, Entry, Error, Kind, Manifest, Result, client, hex, package, valid_id, verify, version,
};
use semver::Version;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, atomic::AtomicBool};
use std::time::{SystemTime, UNIX_EPOCH};
use ureq::http::header;

const STATE_LIMIT: u64 = 4 * 1024 * 1024;
const INSTALLED_LIMIT: usize = 256;
const THUMB_CACHE_LIMIT: u64 = 64 * 1024 * 1024;
const SEEN_LIMIT: usize = 4096;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preferences {
    pub automatic: bool,
    pub notify_new: bool,
    pub notify_updates: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            automatic: false,
            notify_new: true,
            notify_updates: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Cache {
    raw: String,
    signature: String,
    checked_at: u64,
    etag: Option<String>,
    seen: BTreeSet<String>,
    #[serde(default)]
    seen_full: bool,
    news: BTreeSet<String>,
    updates: BTreeMap<String, String>,
    acknowledged_updates: BTreeMap<String, String>,
}

struct VerifiedCache {
    state: Cache,
    catalog: Catalog,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Installed {
    pub manifest: Manifest,
    pub bytes: u64,
}

#[derive(Clone, Serialize)]
pub struct Snapshot {
    pub available: bool,
    pub catalog: Vec<Entry>,
    pub installed: Vec<Installed>,
    pub preferences: Preferences,
    pub checked_at: Option<u64>,
    pub news: BTreeSet<String>,
    pub updates: usize,
    pub installed_bytes: u64,
    pub cache_bytes: u64,
    pub packaged: bool,
    pub engine: String,
    pub error: Option<Error>,
}

pub struct Store {
    root: PathBuf,
    _lock: File,
    key: Option<[u8; 32]>,
    packaged: bool,
    engine: Version,
    installed: Mutex<BTreeMap<String, Installed>>,
    cache: Mutex<Result<Option<VerifiedCache>>>,
    prefs: Mutex<Preferences>,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        !meta.file_type().is_symlink()
    }
}

fn dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| plain(&m) && m.is_dir())
}

fn file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| plain(&m) && m.is_file())
}

fn ensure_dir(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && dir(path) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

pub fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    if !file(path) {
        return Err(Error::Storage);
    }
    let mut bytes = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::TooLarge);
    }
    Ok(bytes)
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => serde_json::from_slice(&read_limited(path, STATE_LIMIT)?)
            .map(Some)
            .map_err(|_| Error::Storage),
    }
}

/// An exclusive directory makes staged downloads and writes private to the operation.
pub struct Stage(PathBuf);

impl Stage {
    pub fn new(parent: &Path) -> Result<Self> {
        use ring::rand::{SecureRandom, SystemRandom};
        if !dir(parent) {
            return Err(Error::Storage);
        }
        let mut nonce = [0; 16];
        SystemRandom::new()
            .fill(&mut nonce)
            .map_err(|_| Error::Storage)?;
        let path = parent.join(hex(&nonce));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        if dir(&self.0) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

fn save_json(root: &Path, name: &str, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value).map_err(|_| Error::Storage)?;
    if data.len() as u64 > STATE_LIMIT {
        return Err(Error::TooLarge);
    }
    let stage = Stage::new(&root.join("staging"))?;
    let path = stage.path().join("state");
    let mut file = package::new_file(&path)?;
    file.write_all(&data)?;
    file.sync_all()?;
    drop(file);
    fs::rename(path, root.join(name))?;
    Ok(())
}

fn prune_staging(path: &Path) {
    if let Ok(children) = fs::read_dir(path) {
        for entry in children.flatten() {
            if entry
                .file_name()
                .to_str()
                .and_then(crate::decode_hex::<16>)
                .is_some()
                && dir(&entry.path())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

impl Store {
    pub fn open(
        root: PathBuf,
        key: Option<[u8; 32]>,
        engine: Version,
        packaged: bool,
    ) -> Result<Self> {
        fs::create_dir_all(root.parent().ok_or(Error::Storage)?)?;
        ensure_dir(&root)?;
        let lock_path = root.join("lock");
        if fs::symlink_metadata(&lock_path).is_ok() && !file(&lock_path) {
            return Err(Error::Storage);
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        lock.try_lock().map_err(|_| Error::Busy)?;
        for name in ["wallpapers", "thumbnails", "staging"] {
            ensure_dir(&root.join(name))?;
        }
        prune_staging(&root.join("staging"));
        let installed: BTreeMap<String, Installed> =
            read_json(&root.join("installed.json"))?.unwrap_or_default();
        if installed.len() > INSTALLED_LIMIT
            || installed.iter().any(|(id, value)| {
                id != &value.manifest.id
                    || value.manifest.validate().is_err()
                    || value.bytes > value.manifest.kind.limit() + package::MANIFEST_LIMIT
            })
        {
            return Err(Error::Storage);
        }
        let cache = (|| {
            let Some(state): Option<Cache> = read_json(&root.join("catalog-cache.json"))? else {
                return Ok(None);
            };
            let sig = crate::decode_hex::<64>(&state.signature).ok_or(Error::Signature)?;
            let catalog = verify(&key.ok_or(Error::Unavailable)?, state.raw.as_bytes(), &sig)?;
            Ok(Some(VerifiedCache { state, catalog }))
        })();
        let prefs = read_json(&root.join("preferences.json"))
            .ok()
            .flatten()
            .unwrap_or_default();
        let store = Self {
            root,
            _lock: lock,
            key,
            packaged,
            engine,
            installed: Mutex::new(installed),
            cache: Mutex::new(cache),
            prefs: Mutex::new(prefs),
        };
        Ok(store)
    }

    /// Run once before the engine opens content. Prior versions in use by a running
    /// engine can still be open, so startup is the point at which they are reclaimed.
    pub fn recover(&self) {
        let installed = self.installed.lock().unwrap().clone();
        let Ok(ids) = fs::read_dir(self.root.join("wallpapers")) else {
            return;
        };
        for folder in ids.flatten() {
            let name = folder.file_name();
            let Some(id) = name.to_str().filter(|id| valid_id(id)) else {
                continue;
            };
            if !dir(&folder.path()) {
                continue;
            }
            let current = installed.get(id).map(|value| &value.manifest.version);
            let Ok(generations) = fs::read_dir(folder.path()) else {
                continue;
            };
            for generation in generations.flatten() {
                let name = generation.file_name();
                if let Some(v) = name.to_str().filter(|v| version(v).is_ok())
                    && current.is_none_or(|current| current != v)
                    && dir(&generation.path())
                {
                    let _ = fs::remove_dir_all(generation.path());
                }
            }
            if current.is_none() {
                let _ = fs::remove_dir(folder.path());
            }
        }
    }

    pub fn preferences(&self) -> Preferences {
        self.prefs.lock().unwrap().clone()
    }

    pub fn set_preferences(&self, prefs: Preferences) -> Result<()> {
        let mut current = self.prefs.lock().unwrap();
        save_json(&self.root, "preferences.json", &prefs)?;
        *current = prefs;
        Ok(())
    }

    pub fn checked_at(&self) -> Option<u64> {
        self.cache
            .lock()
            .unwrap()
            .as_ref()
            .ok()?
            .as_ref()
            .map(|c| c.state.checked_at)
    }

    pub fn available(&self) -> bool {
        self.key.is_some()
    }

    pub fn notice_count(&self) -> usize {
        let prefs = self.preferences();
        let installed = self.installed.lock().unwrap();
        let cache = self.cache.lock().unwrap();
        let Some(cache) = cache.as_ref().ok().and_then(Option::as_ref) else {
            return 0;
        };
        let news = if prefs.notify_new {
            cache.state.news.len()
        } else {
            0
        };
        let updates = if prefs.notify_updates {
            pending_updates(&cache.state, &installed)
        } else {
            0
        };
        news + updates
    }

    pub fn title(&self, id: &str) -> Option<crate::Localized> {
        Some(
            self.installed
                .lock()
                .unwrap()
                .get(id)?
                .manifest
                .titles
                .clone(),
        )
    }

    pub fn snapshot(&self) -> Snapshot {
        let registry = self.installed.lock().unwrap().clone();
        let installed: Vec<_> = registry.values().cloned().collect();
        let prefs = self.preferences();
        let cache = self.cache.lock().unwrap();
        let verified = cache.as_ref().ok().and_then(Option::as_ref);
        Snapshot {
            available: self.available(),
            catalog: verified
                .map(|c| c.catalog.wallpapers.clone())
                .unwrap_or_default(),
            installed_bytes: self.installed_bytes(),
            installed,
            news: verified.map(|c| c.state.news.clone()).unwrap_or_default(),
            updates: if prefs.notify_updates {
                verified.map_or(0, |c| pending_updates(&c.state, &registry))
            } else {
                0
            },
            checked_at: verified.map(|c| c.state.checked_at),
            cache_bytes: self.cache_bytes(),
            packaged: self.packaged,
            engine: self.engine.to_string(),
            preferences: prefs,
            error: cache.as_ref().err().copied(),
        }
    }

    fn entry(&self, id: &str) -> Result<Entry> {
        if !valid_id(id) {
            return Err(Error::Catalog);
        }
        self.cache
            .lock()
            .unwrap()
            .as_ref()
            .map_err(|e| *e)?
            .as_ref()
            .and_then(|c| {
                c.catalog
                    .wallpapers
                    .iter()
                    .find(|entry| entry.manifest.id == id)
            })
            .cloned()
            .ok_or(Error::Unavailable)
    }

    pub fn acknowledge(&self) -> Result<()> {
        let mut cache = self.cache.lock().unwrap();
        let Some(verified) = cache.as_mut().map_err(|e| *e)?.as_mut() else {
            return Ok(());
        };
        if verified.state.news.is_empty() && verified.state.updates.is_empty() {
            return Ok(());
        }
        let mut next = copy_notice_state(&verified.state);
        next.news.clear();
        next.acknowledged_updates.append(&mut next.updates);
        save_json(&self.root, "catalog-cache.json", &next)?;
        verified.state = next;
        Ok(())
    }

    pub fn refresh(&self, transport: &impl client::Transport, cancel: &AtomicBool) -> Result<()> {
        let key = self.key.ok_or(Error::Unavailable)?;
        let etag = self
            .cache
            .lock()
            .unwrap()
            .as_ref()
            .map_err(|e| *e)?
            .as_ref()
            .and_then(|c| c.state.etag.clone());
        let mut response = client::fetch(
            transport,
            client::CATALOG_URL,
            client::Route::Catalog,
            etag.as_deref(),
            cancel,
        )?;
        let installed = self.installed.lock().unwrap().clone();
        if response.status == 304 {
            let mut cache = self.cache.lock().unwrap();
            let verified = cache
                .as_mut()
                .map_err(|e| *e)?
                .as_mut()
                .ok_or(Error::Catalog)?;
            let mut next = copy_notice_state(&verified.state);
            next.checked_at = now();
            update_notices(
                &verified.catalog,
                &installed,
                &mut next,
                &self.engine,
                self.packaged,
            );
            save_json(&self.root, "catalog-cache.json", &next)?;
            verified.state = next;
            return Ok(());
        }
        let etag = response
            .headers
            .get(header::ETAG)
            .and_then(|v| v.to_str().ok())
            .filter(|v| v.len() <= 256)
            .map(str::to_owned);
        let raw = client::read_response(&mut response, crate::CATALOG_LIMIT, cancel)?;
        let mut sig_response = client::fetch(
            transport,
            client::SIGNATURE_URL,
            client::Route::Catalog,
            None,
            cancel,
        )?;
        let signature = client::read_response(&mut sig_response, 64, cancel)?;
        let catalog = verify(&key, &raw, &signature)?;
        let raw = String::from_utf8(raw).map_err(|_| Error::Catalog)?;
        let mut cache = self.cache.lock().unwrap();
        let previous = cache.as_ref().map_err(|e| *e)?.as_ref();
        if let Some(previous) = previous
            && (catalog.catalog_version < previous.catalog.catalog_version
                || catalog.catalog_version == previous.catalog.catalog_version
                    && raw != previous.state.raw)
        {
            return Err(Error::Rollback);
        }
        let mut next = previous.map_or_else(
            || Cache {
                raw: String::new(),
                signature: String::new(),
                checked_at: 0,
                etag: None,
                seen: BTreeSet::new(),
                seen_full: false,
                news: BTreeSet::new(),
                updates: BTreeMap::new(),
                acknowledged_updates: BTreeMap::new(),
            },
            |c| copy_notice_state(&c.state),
        );
        next.raw = raw;
        next.signature = hex(&signature);
        next.checked_at = now();
        next.etag = etag;
        for entry in &catalog.wallpapers {
            let id = &entry.manifest.id;
            if next.seen.len() >= SEEN_LIMIT {
                next.seen_full = true;
            }
            if !next.seen_full
                && next.seen.insert(id.clone())
                && previous.is_some()
                && entry.manifest.compatible(&self.engine, self.packaged)
            {
                next.news.insert(id.clone());
            }
        }
        next.news.retain(|id| {
            catalog
                .wallpapers
                .iter()
                .any(|entry| entry.manifest.id == *id)
        });
        update_notices(&catalog, &installed, &mut next, &self.engine, self.packaged);
        save_json(&self.root, "catalog-cache.json", &next)?;
        *cache = Ok(Some(VerifiedCache {
            state: next,
            catalog,
        }));
        Ok(())
    }

    pub fn install(
        &self,
        transport: &impl client::Transport,
        id: &str,
        consent: bool,
        cancel: &AtomicBool,
        mut phase: impl FnMut(&'static str),
        validate: impl FnOnce(&Manifest, &Path) -> Result<()>,
    ) -> Result<()> {
        let entry = self.entry(id)?;
        let manifest = &entry.manifest;
        if !manifest.compatible(&self.engine, self.packaged)
            || manifest.kind.active_content() && !consent
        {
            return Err(Error::Incompatible);
        }
        self.check_install(&self.installed.lock().unwrap(), manifest)?;
        let stage = Stage::new(&self.root.join("staging"))?;
        let zip = stage.path().join("package");
        let mut output = package::new_file(&zip)?;
        phase("downloading");
        client::download(
            transport,
            &entry.package,
            &mut output,
            crate::PACKAGE_LIMIT,
            cancel,
        )?;
        drop(output);
        phase("validating");
        let source = stage.path().join("content");
        fs::create_dir(&source)?;
        let bytes = package::unpack(File::open(&zip)?, manifest, &source, cancel)?;
        client::cancelled(cancel)?;
        validate(manifest, &source.join(manifest.kind.file()))?;
        client::cancelled(cancel)?;
        phase("installing");
        let mut installed = self.installed.lock().unwrap();
        self.check_install(&installed, manifest)?;
        let id_dir = self.root.join("wallpapers").join(id);
        if !dir(&self.root.join("wallpapers")) {
            return Err(Error::Storage);
        }
        ensure_dir(&id_dir)?;
        let dest = id_dir.join(&manifest.version);
        // An orphan at this version can only come from an earlier interrupted commit.
        if fs::symlink_metadata(&dest).is_ok() {
            if !dir(&dest) {
                return Err(Error::Storage);
            }
            fs::remove_dir_all(&dest)?;
        }
        fs::rename(source, &dest)?;
        let mut next = installed.clone();
        next.insert(
            id.to_string(),
            Installed {
                manifest: manifest.clone(),
                bytes,
            },
        );
        if let Err(error) = save_json(&self.root, "installed.json", &next) {
            let _ = fs::remove_dir_all(dest);
            return Err(error);
        }
        *installed = next;
        Ok(())
    }

    fn check_install(
        &self,
        installed: &BTreeMap<String, Installed>,
        manifest: &Manifest,
    ) -> Result<()> {
        if let Some(current) = installed.get(&manifest.id) {
            if version(&manifest.version)? <= version(&current.manifest.version)? {
                return Err(Error::Rollback);
            }
        } else if installed.len() >= INSTALLED_LIMIT {
            return Err(Error::TooLarge);
        }
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let mut installed = self.installed.lock().unwrap();
        let mut next = installed.clone();
        if next.remove(id).is_none() {
            return Err(Error::Unavailable);
        }
        save_json(&self.root, "installed.json", &next)?;
        *installed = next;
        Ok(())
    }

    pub fn reclaim_removed(&self, id: &str) {
        if !valid_id(id) || self.installed.lock().unwrap().contains_key(id) {
            return;
        }
        let root = self.root.join("wallpapers");
        let folder = root.join(id);
        if dir(&root) && dir(&folder) {
            let _ = fs::remove_dir_all(folder);
        }
    }

    pub fn resolve(&self, spec: &str) -> Option<(Kind, PathBuf)> {
        let id = spec.strip_prefix(crate::PREFIX).filter(|id| valid_id(id))?;
        let installed = self.installed.lock().unwrap();
        let manifest = &installed.get(id)?.manifest;
        if !manifest.compatible(&self.engine, self.packaged) {
            return None;
        }
        let root = self.root.join("wallpapers");
        let folder = root.join(id);
        let version = folder.join(&manifest.version);
        let path = version.join(manifest.kind.file());
        (dir(&self.root) && dir(&root) && dir(&folder) && dir(&version) && file(&path))
            .then_some((manifest.kind, path))
    }

    fn thumbnail_path(&self, id: &str) -> Result<(PathBuf, crate::Artifact)> {
        let artifact = self.entry(id)?.thumbnail;
        let dir_path = self.root.join("thumbnails");
        if !dir(&dir_path) {
            return Err(Error::Storage);
        }
        Ok((dir_path.join(format!("{}.png", artifact.sha256)), artifact))
    }

    pub fn thumbnail(&self, id: &str) -> Result<Vec<u8>> {
        let (path, artifact) = self.thumbnail_path(id)?;
        let bytes = read_limited(&path, artifact.size)?;
        if bytes.len() as u64 != artifact.size || crate::sha256(&bytes) != artifact.sha256 {
            return Err(Error::Integrity);
        }
        Ok(bytes)
    }

    pub fn fetch_thumbnail(
        &self,
        transport: &impl client::Transport,
        id: &str,
        cancel: &AtomicBool,
    ) -> Result<()> {
        if self.thumbnail(id).is_ok() {
            return Ok(());
        }
        let (path, artifact) = self.thumbnail_path(id)?;
        if self.cache_bytes().saturating_add(artifact.size) > THUMB_CACHE_LIMIT {
            self.clean_thumbnails()?;
        }
        let stage = Stage::new(&self.root.join("staging"))?;
        let target = stage.path().join("thumbnail.png");
        client::download(
            transport,
            &artifact,
            package::new_file(&target)?,
            crate::THUMB_LIMIT,
            cancel,
        )?;
        package::validate_png(std::io::BufReader::new(File::open(&target)?), true)?;
        fs::rename(target, path)?;
        Ok(())
    }

    fn installed_bytes(&self) -> u64 {
        let root = self.root.join("wallpapers");
        if !dir(&root) {
            return 0;
        }
        // Each published generation contains only the fixed manifest and wallpaper file.
        fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| dir(&entry.path()))
            .flat_map(|entry| fs::read_dir(entry.path()).into_iter().flatten().flatten())
            .filter(|entry| dir(&entry.path()))
            .flat_map(|entry| fs::read_dir(entry.path()).into_iter().flatten().flatten())
            .filter_map(|entry| fs::symlink_metadata(entry.path()).ok())
            .filter(|meta| plain(meta) && meta.is_file())
            .map(|meta| meta.len())
            .fold(0, u64::saturating_add)
    }

    fn cached_thumbnails(&self) -> Vec<fs::DirEntry> {
        let path = self.root.join("thumbnails");
        if !dir(&path) {
            return Vec::new();
        }
        fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .and_then(|s| s.strip_suffix(".png"))
                    .and_then(crate::decode_hex::<32>)
                    .is_some()
                    && file(&entry.path())
            })
            .collect()
    }

    pub fn cache_bytes(&self) -> u64 {
        self.cached_thumbnails()
            .iter()
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .fold(0, u64::saturating_add)
    }

    pub fn clean_thumbnails(&self) -> Result<()> {
        for entry in self.cached_thumbnails() {
            fs::remove_file(entry.path())?;
        }
        Ok(())
    }
}

fn pending_updates(cache: &Cache, installed: &BTreeMap<String, Installed>) -> usize {
    cache.updates.iter().filter(|(id, offered)| {
        installed.get(*id).is_some_and(|item| {
            matches!((version(offered), version(&item.manifest.version)), (Ok(new), Ok(old)) if new > old)
        })
    }).count()
}

fn copy_notice_state(cache: &Cache) -> Cache {
    Cache {
        raw: cache.raw.clone(),
        signature: cache.signature.clone(),
        checked_at: cache.checked_at,
        etag: cache.etag.clone(),
        seen: cache.seen.clone(),
        seen_full: cache.seen_full,
        news: cache.news.clone(),
        updates: cache.updates.clone(),
        acknowledged_updates: cache.acknowledged_updates.clone(),
    }
}

fn update_notices(
    catalog: &Catalog,
    installed: &BTreeMap<String, Installed>,
    cache: &mut Cache,
    engine: &Version,
    packaged: bool,
) {
    cache
        .acknowledged_updates
        .retain(|id, _| installed.contains_key(id));
    cache.updates = catalog
        .wallpapers
        .iter()
        .filter_map(|e| {
            let m = &e.manifest;
            let current = installed.get(&m.id)?;
            (m.compatible(engine, packaged)
                && version(&m.version).ok()? > version(&current.manifest.version).ok()?
                && cache.acknowledged_updates.get(&m.id) != Some(&m.version))
            .then(|| (m.id.clone(), m.version.clone()))
        })
        .collect();
}
