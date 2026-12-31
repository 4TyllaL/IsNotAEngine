//! Windows application adapter. Network and package work runs outside the engine and WebView threads.
use content_hub::client::GitHub;
use content_hub::store::{Preferences, Store};
use content_hub::{Error, Kind, Result};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::engine::EngineCommand;

const INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
static SERVICE: OnceLock<Result<Service>> = OnceLock::new();

#[derive(Debug, Clone, Serialize)]
pub struct Event {
    job: &'static str,
    id: Option<String>,
    phase: &'static str,
    error: Option<Error>,
}

impl Event {
    pub fn new(job: &'static str, id: Option<String>, result: Result<()>) -> Self {
        Self {
            job,
            id,
            phase: "done",
            error: result.err(),
        }
    }

    pub fn thumbnail(&self) -> bool {
        self.job == "thumbnail"
    }
}

pub enum Job {
    Refresh,
    Install { id: String, consent: bool },
    Thumb(String),
    Preferences(Preferences),
    Acknowledge,
    ClearThumbnails,
    Remove(String),
}

struct Service {
    store: Arc<Store>,
    jobs: SyncSender<Job>,
    cancel: Arc<AtomicBool>,
    installing: Arc<Mutex<bool>>,
    removing: Arc<Mutex<Option<String>>>,
}

pub fn init(commands: mpsc::Sender<EngineCommand>) {
    let _ = SERVICE.get_or_init(|| {
        use windows::Win32::Storage::Packaging::Appx::GetCurrentPackageFullName;
        let packaged = unsafe { GetCurrentPackageFullName(&mut 0, None).0 != 15700 };
        let key = option_env!("IAE_CONTENT_HUB_PUBLIC_KEY").and_then(content_hub::decode_hex);
        if !std::env::var_os("LOCALAPPDATA").is_some_and(|path| PathBuf::from(path).is_absolute()) {
            return Err(Error::Storage);
        }
        let root = crate::config::EngineConfig::config_path()
            .parent()
            .ok_or(Error::Storage)?
            .join("content_hub");
        let store = Arc::new(Store::open(
            root,
            key,
            content_hub::version(env!("CARGO_PKG_VERSION"))?,
            packaged,
        )?);
        let (jobs, rx) = mpsc::sync_channel(8);
        let cancel = Arc::new(AtomicBool::new(false));
        let installing = Arc::new(Mutex::new(false));
        let removing = Arc::new(Mutex::new(None));
        let service = Service {
            store: store.clone(),
            jobs,
            cancel: cancel.clone(),
            installing: installing.clone(),
            removing: removing.clone(),
        };
        std::thread::Builder::new()
            .name("content-hub".into())
            .spawn(move || run(store, rx, commands, cancel, installing, removing))?;
        Ok(service)
    });
}

fn service() -> Result<&'static Service> {
    SERVICE
        .get()
        .ok_or(Error::Unavailable)?
        .as_ref()
        .map_err(|error| *error)
}

pub fn store() -> Result<&'static Store> {
    Ok(service()?.store.as_ref())
}

pub fn resolve(spec: &str) -> Option<(Kind, PathBuf)> {
    let service = service().ok()?;
    let id = spec.strip_prefix(content_hub::PREFIX)?;
    if service.removing.lock().unwrap().as_deref() == Some(id) {
        return None;
    }
    service.store.resolve(spec)
}

pub fn cancel() {
    if let Ok(service) = service() {
        service.cancel.store(true, Ordering::Relaxed);
    }
}

pub fn installing() -> bool {
    service().is_ok_and(|service| *service.installing.lock().unwrap())
}

pub fn submit(job: Job) -> Result<()> {
    let service = service()?;
    if matches!(job, Job::Install { .. }) {
        let mut installing = service.installing.lock().unwrap();
        if *installing {
            return Err(Error::Busy);
        }
        service.cancel.store(false, Ordering::Relaxed);
        service.jobs.try_send(job).map_err(|_| Error::Busy)?;
        *installing = true;
    } else {
        service.jobs.try_send(job).map_err(|_| Error::Busy)?;
    }
    Ok(())
}

pub fn remove(id: String) -> Result<()> {
    if !content_hub::valid_id(&id) {
        return Err(Error::Catalog);
    }
    let service = service()?;
    let mut removing = service.removing.lock().unwrap();
    if removing.is_some() || installing() {
        return Err(Error::Busy);
    }
    service
        .jobs
        .try_send(Job::Remove(id.clone()))
        .map_err(|_| Error::Busy)?;
    *removing = Some(id);
    Ok(())
}

fn validate_install(manifest: &content_hub::Manifest, path: &std::path::Path) -> Result<()> {
    if manifest.kind == Kind::Shader {
        let code = content_hub::store::read_limited(path, Kind::Shader.limit())?;
        let code = std::str::from_utf8(&code).map_err(|_| Error::Package)?;
        let source = crate::wallpaper::catalog::with_common(code);
        crate::compiler_worker::compile(&source, &manifest.id, Duration::from_secs(8))
            .map_err(|_| Error::Package)?
            .map_err(|_| Error::Package)?;
    }
    Ok(())
}

fn run(
    store: Arc<Store>,
    rx: mpsc::Receiver<Job>,
    commands: mpsc::Sender<EngineCommand>,
    cancel: Arc<AtomicBool>,
    installing: Arc<Mutex<bool>>,
    removing: Arc<Mutex<Option<String>>>,
) {
    store.recover();
    let transport = GitHub::default();
    let never_cancel = AtomicBool::new(false);
    let initial_delay = store.checked_at().map_or(Duration::from_secs(5), |last| {
        INTERVAL.saturating_sub(Duration::from_secs(
            content_hub::store::now().saturating_sub(last),
        ))
    });
    let mut next = Instant::now() + initial_delay;
    let mut failures = 0;
    let notify = |event| commands.send(EngineCommand::HubChanged(event));
    loop {
        let job = if store.available() && store.preferences().automatic {
            match rx.recv_timeout(next.saturating_duration_since(Instant::now())) {
                Ok(job) => job,
                Err(RecvTimeoutError::Timeout) => Job::Refresh,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match rx.recv() {
                Ok(job) => job,
                Err(_) => break,
            }
        };
        let event = match job {
            Job::Refresh => {
                let _ = notify(Event {
                    job: "refresh",
                    id: None,
                    phase: "checking",
                    error: None,
                });
                let result = store.refresh(&transport, &never_cancel);
                let delay = if result.is_ok() {
                    failures = 0;
                    INTERVAL
                } else {
                    failures = (failures + 1).min(8);
                    Duration::from_secs(60 * (1 << failures))
                };
                next = Instant::now() + delay;
                Event::new("refresh", None, result)
            }
            Job::Install { id, consent } => {
                let result = store.install(
                    &transport,
                    &id,
                    consent,
                    &cancel,
                    |phase| {
                        let _ = notify(Event {
                            job: "install",
                            id: Some(id.clone()),
                            phase,
                            error: None,
                        });
                    },
                    validate_install,
                );
                *installing.lock().unwrap() = false;
                Event::new("install", Some(id), result)
            }
            Job::Thumb(id) => {
                let result = store.fetch_thumbnail(&transport, &id, &never_cancel);
                Event::new("thumbnail", Some(id), result)
            }
            Job::Preferences(prefs) => {
                Event::new("preferences", None, store.set_preferences(prefs))
            }
            Job::Acknowledge => Event::new("acknowledge", None, store.acknowledge()),
            Job::ClearThumbnails => Event::new("cache", None, store.clean_thumbnails()),
            Job::Remove(id) => {
                let result = store.remove(&id);
                if result.is_ok() {
                    store.reclaim_removed(&id);
                }
                *removing.lock().unwrap() = None;
                Event::new("remove", Some(id), result)
            }
        };
        if notify(event).is_err() {
            break;
        }
    }
}
