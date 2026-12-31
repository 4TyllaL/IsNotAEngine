use content_hub::client::{self, Response, Transport, asset_url};
use content_hub::package;
use content_hub::store::{Stage, Store};
use content_hub::{
    Artifact, Catalog, Entry, Error, Kind, Manifest, PREFIX, sha256, verify, version,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use ureq::http::{HeaderMap, HeaderValue, header};

const COPPER: &str = "copper-tides";
const SLATE: &str = "slate-orbit";
const PREVIEW: &[u8] =
    include_bytes!("../tools/content-repository-template/wallpapers/copper-tides/preview.png");

#[derive(Default)]
struct Fixture {
    queue: RefCell<VecDeque<(&'static str, content_hub::Result<Response>)>>,
    etags: RefCell<Vec<Option<String>>>,
}

impl Fixture {
    fn add(&self, url: &'static str, status: u16, bytes: impl AsRef<[u8]>) {
        self.enqueue(
            url,
            Ok(response(status, Cursor::new(bytes.as_ref().to_vec()))),
        );
    }

    fn enqueue(&self, url: &'static str, response: content_hub::Result<Response>) {
        self.queue.borrow_mut().push_back((url, response));
    }

    fn sync(&self, catalog: &Catalog, key: &Ed25519KeyPair) {
        let body = serde_json::to_vec(catalog).unwrap();
        let mut reply = response(200, Cursor::new(body.clone()));
        reply
            .headers
            .insert(header::ETAG, HeaderValue::from_static("\"fixture\""));
        self.enqueue(client::CATALOG_URL, Ok(reply));
        self.add(client::SIGNATURE_URL, 200, key.sign(&body).as_ref());
    }
}

impl Transport for Fixture {
    fn get(&self, url: &str, etag: Option<&str>) -> content_hub::Result<Response> {
        let (expected, reply) = self
            .queue
            .borrow_mut()
            .pop_front()
            .expect("unexpected request");
        if expected == "asset" {
            assert!(url.starts_with(
                "https://github.com/4TyllaL/IsNotAEngine-Wallpapers/releases/download/"
            ));
        } else {
            assert_eq!(url, expected);
        }
        self.etags.borrow_mut().push(etag.map(str::to_owned));
        reply
    }
}

fn response(status: u16, body: impl Read + 'static) -> Response {
    Response {
        status,
        headers: HeaderMap::new(),
        body: Box::new(body),
    }
}

fn key() -> Ed25519KeyPair {
    let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
    Ed25519KeyPair::from_pkcs8(bytes.as_ref()).unwrap()
}

fn public(key: &Ed25519KeyPair) -> [u8; 32] {
    key.public_key().as_ref().try_into().unwrap()
}

fn dir() -> Stage {
    Stage::new(&std::env::temp_dir()).unwrap()
}

fn source(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tools/content-repository-template/wallpapers")
        .join(name)
}

fn sample(name: &str, release: &str) -> (Entry, Vec<u8>) {
    let source = source(name);
    let mut manifest: Manifest =
        serde_json::from_slice(&fs::read(source.join("manifest.json")).unwrap()).unwrap();
    manifest.version = release.into();
    let mut package = Cursor::new(Vec::new());
    package::pack(&source, &manifest, &mut package).unwrap();
    let package = package.into_inner();
    let thumb = fs::read(source.join("preview.png")).unwrap();
    let artifact = |bytes: &[u8], ext: &str| Artifact {
        url: asset_url(&format!("{name}-{release}.{ext}"), "fixture-1"),
        size: bytes.len() as u64,
        sha256: sha256(bytes),
    };
    (
        Entry {
            manifest,
            package: artifact(&package, "zip"),
            thumbnail: artifact(&thumb, "png"),
        },
        package,
    )
}

fn catalog(serial: u64, entries: Vec<Entry>) -> Catalog {
    Catalog {
        schema_version: 1,
        catalog_version: serial,
        published_at: content_hub::store::now(),
        wallpapers: entries,
    }
}

fn open(path: &Path, key: &Ed25519KeyPair) -> Store {
    Store::open(
        path.to_owned(),
        Some(public(key)),
        version("1.0.0").unwrap(),
        false,
    )
    .unwrap()
}

#[test]
fn signed_catalog_rejects_absent_wrong_and_modified_signatures() {
    let signing = key();
    let (entry, _) = sample(COPPER, "1.0.0");
    let catalog = catalog(1, vec![entry]);
    let mut raw = serde_json::to_vec(&catalog).unwrap();
    let sig = signing.sign(&raw);
    assert_eq!(verify(&public(&signing), &raw, sig.as_ref()), Ok(catalog));
    assert_eq!(
        verify(&public(&key()), &raw, sig.as_ref()),
        Err(Error::Signature)
    );
    assert_eq!(verify(&public(&signing), &raw, &[]), Err(Error::Signature));
    assert_eq!(
        verify(&public(&signing), &raw, &[0; 64]),
        Err(Error::Signature)
    );
    raw.push(b' ');
    assert_eq!(
        verify(&public(&signing), &raw, sig.as_ref()),
        Err(Error::Signature)
    );
}

#[test]
fn schema_ids_and_versions_are_checked() {
    let (entry, _) = sample(COPPER, "1.0.0");
    let catalog = catalog(1, vec![entry.clone(), entry.clone()]);
    assert_eq!(
        Catalog::parse(&serde_json::to_vec(&catalog).unwrap()),
        Err(Error::Catalog)
    );
    assert_eq!(
        Catalog::parse(br#"{"schema_version":2,"future":true}"#),
        Err(Error::Schema)
    );
    assert_eq!(Catalog::parse(b"{}"), Err(Error::Catalog));
    assert_eq!(
        Catalog::parse(&vec![0; content_hub::CATALOG_LIMIT as usize + 1]),
        Err(Error::TooLarge)
    );
    for id in [
        "CON", "con", "lpt9", "a/b", "a:b", "x.", "a b", "file\\z", "-abc", "a-",
    ] {
        assert!(!content_hub::valid_id(id), "{id}");
    }
    assert!(version("1.10.0").unwrap() > version("1.9.0").unwrap());
    assert!(version("1.0.0").unwrap() > version("1.0.0-rc.9").unwrap());
    assert!(version("1.0.0+local").is_err());
    assert!(
        !entry
            .manifest
            .compatible(&version("0.99.0").unwrap(), false)
    );
    assert!(Kind::Video.allowed(true));
    assert!(!Kind::Web.allowed(true));
    assert!(!Kind::Shader.allowed(true));
}

#[test]
fn transport_checks_each_redirect_and_bounds_the_stream() {
    let (entry, package) = sample(COPPER, "1.0.0");
    let cancel = AtomicBool::new(false);
    let transport = Fixture::default();
    let mut redirect = response(302, io::empty());
    redirect.headers.insert(
        header::LOCATION,
        HeaderValue::from_static(
            "http://release-assets.githubusercontent.com/github-production-release-asset/a",
        ),
    );
    transport.enqueue("asset", Ok(redirect));
    assert_eq!(
        client::download(
            &transport,
            &entry.package,
            io::sink(),
            content_hub::PACKAGE_LIMIT,
            &cancel
        ),
        Err(Error::InvalidUrl)
    );
    let cdn = "https://release-assets.githubusercontent.com/github-production-release-asset/asset?token=fixture";
    let mut redirect = response(302, io::empty());
    redirect
        .headers
        .insert(header::LOCATION, HeaderValue::from_static(cdn));
    transport.enqueue("asset", Ok(redirect));
    transport.add(cdn, 200, &package);
    assert_eq!(
        client::download(
            &transport,
            &entry.package,
            io::sink(),
            content_hub::PACKAGE_LIMIT,
            &cancel
        ),
        Ok(())
    );

    transport.add("asset", 200, &package[..100]);
    assert_eq!(
        client::download(
            &transport,
            &entry.package,
            io::sink(),
            content_hub::PACKAGE_LIMIT,
            &cancel
        ),
        Err(Error::Integrity)
    );
    let mut bad = package.clone();
    bad[0] ^= 1;
    transport.add("asset", 200, &bad);
    assert_eq!(
        client::download(
            &transport,
            &entry.package,
            io::sink(),
            content_hub::PACKAGE_LIMIT,
            &cancel
        ),
        Err(Error::Integrity)
    );
    bad.push(0);
    transport.add("asset", 200, &bad);
    assert_eq!(
        client::download(
            &transport,
            &entry.package,
            io::sink(),
            content_hub::PACKAGE_LIMIT,
            &cancel
        ),
        Err(Error::TooLarge)
    );

    for (io_error, expected) in [
        (io::ErrorKind::TimedOut, Error::Timeout),
        (io::ErrorKind::ConnectionReset, Error::Network),
    ] {
        struct Interrupted(io::ErrorKind);
        impl Read for Interrupted {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(self.0.into())
            }
        }
        transport.enqueue(
            "asset",
            Ok(response(
                200,
                Cursor::new(vec![0; 100]).chain(Interrupted(io_error)),
            )),
        );
        assert_eq!(
            client::download(
                &transport,
                &entry.package,
                io::sink(),
                content_hub::PACKAGE_LIMIT,
                &cancel
            ),
            Err(expected)
        );
    }
    struct Stop<'a>(&'a AtomicBool);
    impl Read for Stop<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            self.0.store(true, Ordering::Relaxed);
            buffer[0] = 1;
            Ok(1)
        }
    }
    assert!(matches!(
        client::bounded_read(&mut Stop(&cancel), io::sink(), 16, &cancel),
        Err(Error::Cancelled)
    ));
    assert_eq!(
        client::download(
            &transport,
            &entry.package,
            io::sink(),
            content_hub::PACKAGE_LIMIT,
            &cancel
        ),
        Err(Error::Cancelled)
    );
    assert!(transport.queue.borrow().is_empty());
}

fn zip_with(manifest: &Manifest, name: &str, data: &[u8], symlink: bool) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("manifest.json", options).unwrap();
    zip.write_all(&serde_json::to_vec(manifest).unwrap())
        .unwrap();
    if symlink {
        zip.add_symlink(name, "separate.txt", options).unwrap();
    } else {
        zip.start_file(name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn package_path_type_and_expansion_policy() {
    let (sample, _) = sample(SLATE, "1.0.0");
    let manifest = &sample.manifest;
    let nope = |zip: Vec<u8>, error| {
        let dest = dir();
        assert_eq!(
            package::unpack(
                Cursor::new(zip),
                manifest,
                dest.path(),
                &AtomicBool::new(false)
            ),
            Err(error)
        );
    };
    for name in [
        "../wallpaper.hlsl",
        "/wallpaper.hlsl",
        "C:/wallpaper.hlsl",
        "wallpaper.hlsl:stream",
        "CON.hlsl",
        "WALLPAPER.HLSL",
        "wallpaper.hlsl.",
        "wallpaper.exe",
        "wallpaper.dll",
        "wallpaper.ps1",
    ] {
        nope(zip_with(manifest, name, b"data", false), Error::Package);
    }
    nope(
        zip_with(manifest, "wallpaper.hlsl", b"", true),
        Error::Package,
    );
    nope(
        zip_with(
            manifest,
            "wallpaper.hlsl",
            &vec![b'A'; Kind::Shader.limit() as usize + 1],
            false,
        ),
        Error::TooLarge,
    );
    nope(b"not a zip".to_vec(), Error::Package);
    let mut zip = zip_with(manifest, "WALLPAPER.HLSL", b"data", false);
    let offset = zip.windows(4).position(|b| b == b"PK\x05\x06").unwrap();
    zip[offset + 8] = 3;
    zip[offset + 10] = 3;
    nope(zip, Error::Package);
}

#[test]
fn signed_catalog_install_offline_update_remove() {
    let sandbox = dir();
    let root = sandbox.path().join("content_hub");
    let key = key();
    let transport = Fixture::default();
    let cancel = AtomicBool::new(false);
    let store = open(&root, &key);
    assert!(!store.preferences().automatic);
    assert!(matches!(
        Store::open(
            root.clone(),
            Some(public(&key)),
            version("1.0.0").unwrap(),
            false
        ),
        Err(Error::Busy)
    ));
    let (slate, slate_zip) = sample(SLATE, "1.0.0");
    let (copper, copper_zip) = sample(COPPER, "1.0.0");
    transport.sync(&catalog(1, vec![slate.clone()]), &key);
    store.refresh(&transport, &cancel).unwrap();
    assert!(store.snapshot().news.is_empty());
    assert_eq!(
        store.install(&transport, SLATE, false, &cancel, |_| {}, |_, _| Ok(())),
        Err(Error::Incompatible)
    );
    transport.add("asset", 200, slate_zip);
    store
        .install(&transport, SLATE, true, &cancel, |_| {}, |_, _| Ok(()))
        .unwrap();
    let first_catalog = catalog(2, vec![slate.clone(), copper.clone()]);
    transport.sync(&first_catalog, &key);
    store.refresh(&transport, &cancel).unwrap();
    assert!(store.snapshot().news.contains(COPPER));

    transport.add("asset", 200, PREVIEW);
    store.fetch_thumbnail(&transport, COPPER, &cancel).unwrap();
    assert_eq!(store.thumbnail(COPPER).unwrap(), PREVIEW);
    let mut phases = Vec::new();
    transport.add("asset", 200, copper_zip);
    store
        .install(
            &transport,
            COPPER,
            false,
            &cancel,
            |stage| phases.push(stage),
            |_, _| Ok(()),
        )
        .unwrap();
    assert_eq!(phases, ["downloading", "validating", "installing"]);
    let spec = format!("{PREFIX}{COPPER}");
    let old = store.resolve(&spec).unwrap().1;
    assert!(old.is_file());
    store.clean_thumbnails().unwrap();
    assert!(store.thumbnail(COPPER).is_err());
    assert!(old.is_file());

    store.acknowledge().unwrap();
    transport.add(client::CATALOG_URL, 304, []);
    store.refresh(&transport, &cancel).unwrap();
    assert_eq!(
        transport.etags.borrow().last().unwrap().as_deref(),
        Some("\"fixture\"")
    );
    assert_eq!(store.notice_count(), 0);
    drop(store);
    let store = open(&root, &key);
    transport.enqueue(client::CATALOG_URL, Err(Error::Network));
    assert_eq!(store.refresh(&transport, &cancel), Err(Error::Network));
    assert_eq!(store.resolve(&spec).unwrap().1, old);
    assert!(store.checked_at().is_some());

    transport.sync(&catalog(1, vec![slate]), &key);
    assert_eq!(store.refresh(&transport, &cancel), Err(Error::Rollback));
    let (new, zip) = sample(COPPER, "1.10.0");
    let next_catalog = catalog(3, vec![new.clone()]);
    transport.sync(&next_catalog, &key);
    store.refresh(&transport, &cancel).unwrap();
    assert_eq!(store.snapshot().updates, 1);
    store.acknowledge().unwrap();
    transport.add(client::CATALOG_URL, 304, []);
    store.refresh(&transport, &cancel).unwrap();
    assert_eq!(store.snapshot().updates, 0);
    // A bad update cannot change the active generation.
    transport.add("asset", 200, b"bad");
    assert_eq!(
        store.install(&transport, COPPER, false, &cancel, |_| {}, |_, _| Ok(())),
        Err(Error::Integrity)
    );
    assert_eq!(store.resolve(&spec).unwrap().1, old);
    assert_eq!(fs::read_dir(root.join("staging")).unwrap().count(), 0);
    transport.add("asset", 200, &zip);
    assert_eq!(
        store.install(
            &transport,
            COPPER,
            false,
            &cancel,
            |_| {},
            |_, _| Err(Error::Package)
        ),
        Err(Error::Package)
    );
    assert_eq!(store.resolve(&spec).unwrap().1, old);
    transport.add("asset", 200, zip);
    store
        .install(&transport, COPPER, false, &cancel, |_| {}, |_, _| Ok(()))
        .unwrap();
    assert!(old.is_file());
    let updated = store.resolve(&spec).unwrap().1;
    assert_ne!(updated, old);
    assert!(updated.is_file());
    // A delisted official wallpaper still resolves.
    assert!(store.resolve(&format!("{PREFIX}{SLATE}")).is_some());

    let orphan = root.join("wallpapers/copper-tides/2.0.0");
    let staged = root.join("staging/0123456789abcdef0123456789abcdef");
    fs::create_dir(&orphan).unwrap();
    fs::create_dir(&staged).unwrap();
    drop(store);
    let store = open(&root, &key);
    store.recover();
    assert!(updated.is_file());
    assert!(!old.exists());
    assert!(!orphan.exists());
    assert!(!staged.exists());
    store.remove(COPPER).unwrap();
    store.reclaim_removed(COPPER);
    drop(store);
    let store = open(&root, &key);
    assert!(store.resolve(&spec).is_none());
    assert!(!updated.exists());
    assert!(store.resolve(&format!("{PREFIX}{SLATE}")).is_some());
    assert!(transport.queue.borrow().is_empty());
}

#[test]
fn corrupt_cache_fails_closed_without_discarding_installed_content() {
    let sandbox = dir();
    let root = sandbox.path().join("store");
    let key = key();
    let transport = Fixture::default();
    let cancel = AtomicBool::new(false);
    let store = open(&root, &key);
    let (copper, zip) = sample(COPPER, "1.0.0");
    let known = catalog(7, vec![copper]);
    transport.sync(&known, &key);
    store.refresh(&transport, &cancel).unwrap();
    transport.add("asset", 200, zip);
    store
        .install(&transport, COPPER, false, &cancel, |_| {}, |_, _| Ok(()))
        .unwrap();
    drop(store);
    let cached = root.join("catalog-cache.json");
    let mut payload: serde_json::Value =
        serde_json::from_slice(&fs::read(&cached).unwrap()).unwrap();
    payload["signature"] = serde_json::json!("00".repeat(64));
    fs::write(cached, serde_json::to_vec(&payload).unwrap()).unwrap();
    let store = open(&root, &key);
    assert_eq!(store.snapshot().error, Some(Error::Signature));
    assert_eq!(store.refresh(&transport, &cancel), Err(Error::Signature));
    assert!(transport.queue.borrow().is_empty());
    assert!(store.resolve(&format!("{PREFIX}{COPPER}")).is_some());
}
