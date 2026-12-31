use content_hub::client::{self, asset_url};
use content_hub::package::{self, MANIFEST_LIMIT};
use content_hub::store::{Stage, read_limited};
use content_hub::{
    Artifact, CATALOG_LIMIT, Catalog, ENTRY_LIMIT, Entry, Kind, Localized, Manifest, PACKAGE_LIMIT,
    THUMB_LIMIT, decode_hex, hex, valid_id, verify,
};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use std::error::Error;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const USAGE: &str = "content-publisher new <wallpapers-dir> <id> <image|video|shader|web>
content-publisher validate <wallpaper-dir>
content-publisher preview <wallpaper-dir> [engine-exe output-directory]
content-publisher package <wallpaper-dir> <output.zip>
content-publisher build-catalog <wallpapers-dir> <new-output-dir> <catalog-version> <release-tag>
content-publisher keygen <private.pk8> <public.hex>
content-publisher sign-catalog <private.pk8> <catalog.json> <catalog.sig>
content-publisher verify-catalog <public.hex> <catalog.json> <catalog.sig>
content-publisher verify-release <public.hex> <output-dir>";

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    if let Err(error) = run(&args) {
        eprintln!("content-publisher: {error}");
        std::process::exit(1);
    }
}

fn run(args: &[&str]) -> Result<()> {
    match args {
        ["new", root, id, kind] => scaffold(Path::new(root), id, kind)?,
        ["validate", source] => {
            let manifest = validate_source(Path::new(source))?;
            println!("{} {}", manifest.id, manifest.version);
        }
        ["preview", source] => {
            let source = Path::new(source);
            let manifest = read_manifest(source)?;
            package::validate_png(
                BufReader::new(File::open(source.join("preview.png"))?),
                true,
            )?;
            println!("{}", source.join("preview.png").canonicalize()?.display());
            println!("{}", source.join(manifest.kind.file()).display());
        }
        ["preview", source, engine, output] => preview_shader(Path::new(source), engine, output)?,
        ["package", source, output] => {
            let source = Path::new(source);
            create_package(source, &validate_source(source)?, Path::new(output))?;
        }
        ["build-catalog", source, destination, serial, tag] => {
            build_catalog(
                Path::new(source),
                Path::new(destination),
                serial.parse()?,
                tag,
            )?;
        }
        ["keygen", private, public] => keygen(Path::new(private), Path::new(public))?,
        ["sign-catalog", private, catalog, signature] => {
            let bytes = read_limited(Path::new(catalog), CATALOG_LIMIT)?;
            Catalog::parse(&bytes)?;
            let private = read_limited(Path::new(private), 1024)?;
            let key =
                Ed25519KeyPair::from_pkcs8(&private).map_err(|_| "invalid PKCS#8 Ed25519 key")?;
            write_new(Path::new(signature), key.sign(&bytes).as_ref())?;
        }
        ["verify-catalog", public, catalog, signature] => {
            let catalog = verify_catalog(public, Path::new(catalog), Path::new(signature))?;
            println!(
                "catalog {} ({} wallpapers)",
                catalog.catalog_version,
                catalog.wallpapers.len()
            );
        }
        ["verify-release", public, output] => verify_release(public, Path::new(output))?,
        [] | ["--help"] | ["help"] => println!("{USAGE}"),
        _ => return Err(format!("invalid arguments\n{USAGE}").into()),
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = package::new_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn read_manifest(dir: &Path) -> Result<Manifest> {
    let manifest: Manifest =
        serde_json::from_slice(&read_limited(&dir.join("manifest.json"), MANIFEST_LIMIT)?)?;
    manifest.validate()?;
    if dir.file_name().and_then(|name| name.to_str()) != Some(&manifest.id) {
        return Err("directory name must equal the wallpaper ID".into());
    }
    Ok(manifest)
}

fn validate_source(dir: &Path) -> Result<Manifest> {
    let manifest = read_manifest(dir)?;
    let expected = ["manifest.json", manifest.kind.file(), "preview.png"];
    for file in fs::read_dir(dir)? {
        let file = file?;
        if !file.file_type()?.is_file()
            || !file
                .file_name()
                .to_str()
                .is_some_and(|name| expected.contains(&name))
        {
            return Err("unexpected entry in wallpaper directory".into());
        }
    }
    package::validate_wallpaper(&dir.join(manifest.kind.file()), manifest.kind)?;
    let thumbnail = read_limited(&dir.join("preview.png"), THUMB_LIMIT)?;
    package::validate_png(io::Cursor::new(thumbnail), true)?;
    Ok(manifest)
}

fn preview_shader(source: &Path, engine: &str, output: &str) -> Result<()> {
    let manifest = read_manifest(source)?;
    if manifest.kind != Kind::Shader {
        return Err("the Shader Lab preview expects a shader".into());
    }
    let status = std::process::Command::new(engine)
        .args(["--lab", "render"])
        .arg(source.join(manifest.kind.file()))
        .args(["--size", "640x360", "--times", "5", "--out", output])
        .status()?;
    if !status.success() {
        return Err("the Shader Lab preview failed".into());
    }
    Ok(())
}

fn scaffold(root: &Path, id: &str, kind: &str) -> Result<()> {
    if !valid_id(id) {
        return Err("invalid wallpaper ID".into());
    }
    let kind = match kind {
        "image" => Kind::Image,
        "video" => Kind::Video,
        "shader" => Kind::Shader,
        "web" => Kind::Web,
        _ => return Err("unsupported wallpaper kind".into()),
    };
    fs::create_dir_all(root)?;
    let dir = root.join(id);
    fs::create_dir(&dir)?;
    let manifest = Manifest {
        id: id.into(),
        version: "1.0.0".into(),
        published_at: content_hub::store::now(),
        author: "NT Studio".into(),
        kind,
        min_engine_version: env!("CARGO_PKG_VERSION").into(),
        category: "Ambient".into(),
        titles: Localized {
            pt: id.into(),
            en: id.into(),
        },
        descriptions: Localized {
            pt: "Edite a descrição em português.".into(),
            en: "Edit the English description.".into(),
        },
        tags: Vec::new(),
        audio_reactive: false,
    };
    write_new(
        &dir.join("manifest.json"),
        &serde_json::to_vec_pretty(&manifest)?,
    )?;
    match kind {
        Kind::Shader => write_new(&dir.join(kind.file()), b"float4 ps_main(float4 pos : SV_Position) : SV_Target { return float4(.04, .09, .17, 1); }\n")?,
        Kind::Web => write_new(&dir.join(kind.file()), b"<!doctype html><meta charset=utf-8><title>Wallpaper</title><style>html{background:#17243b}</style>\n")?,
        Kind::Image | Kind::Video => {}
    }
    println!("{} (supply {} and preview.png)", dir.display(), kind.file());
    Ok(())
}

fn artifact(path: &Path, url: String, limit: u64) -> Result<Artifact> {
    let (size, hash) = client::bounded_read(
        &mut File::open(path)?,
        io::sink(),
        limit,
        &AtomicBool::new(false),
    )?;
    let artifact = Artifact {
        size,
        sha256: hex(hash.as_ref()),
        url,
    };
    artifact.validate(limit)?;
    Ok(artifact)
}

fn create_package(source: &Path, manifest: &Manifest, output: &Path) -> Result<()> {
    package::pack(source, manifest, package::new_file(output)?)?;
    if fs::metadata(output)?.len() > PACKAGE_LIMIT {
        return Err("package exceeds client download limit".into());
    }
    Ok(())
}

fn build_catalog(source: &Path, dest: &Path, serial: u64, tag: &str) -> Result<()> {
    if serial == 0 {
        return Err("catalog version must be positive".into());
    }
    client::validate_url(&asset_url("asset.zip", tag), client::Route::Asset)?;
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let stage = Stage::new(parent)?;
    let bundle = stage.path().join("bundle");
    let assets = bundle.join("assets");
    let catalog_dir = bundle.join("catalog");
    fs::create_dir(&bundle)?;
    fs::create_dir(&assets)?;
    fs::create_dir(&catalog_dir)?;
    let mut wallpapers = Vec::new();
    for file in fs::read_dir(source)? {
        let file = file?;
        if !file.file_type()?.is_dir() {
            return Err("wallpapers directory must contain only wallpaper folders".into());
        }
        if wallpapers.len() == ENTRY_LIMIT {
            return Err("catalog exceeds entry limit".into());
        }
        let path = file.path();
        let manifest = validate_source(&path)?;
        let name = format!("{}-{}", manifest.id, manifest.version);
        let package_name = format!("{name}.zip");
        let thumb_name = format!("{name}.png");
        let zip = assets.join(&package_name);
        create_package(&path, &manifest, &zip)?;
        let thumbnail = assets.join(&thumb_name);
        fs::copy(path.join("preview.png"), &thumbnail)?;
        wallpapers.push(Entry {
            manifest,
            package: artifact(&zip, asset_url(&package_name, tag), PACKAGE_LIMIT)?,
            thumbnail: artifact(&thumbnail, asset_url(&thumb_name, tag), THUMB_LIMIT)?,
        });
    }
    wallpapers.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    let catalog = Catalog {
        schema_version: 1,
        catalog_version: serial,
        published_at: content_hub::store::now(),
        wallpapers,
    };
    let bytes = serde_json::to_vec_pretty(&catalog)?;
    Catalog::parse(&bytes)?;
    write_new(&catalog_dir.join("catalog.json"), &bytes)?;
    if fs::symlink_metadata(dest).is_ok() {
        return Err("output directory already exists".into());
    }
    fs::rename(bundle, dest)?;
    Ok(())
}

fn keygen(private: &Path, public: &Path) -> Result<()> {
    if fs::symlink_metadata(public).is_ok() {
        return Err("public key path already exists".into());
    }
    let bytes = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|_| "key generation failed")?;
    let key = Ed25519KeyPair::from_pkcs8(bytes.as_ref()).map_err(|_| "key generation failed")?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut secret_file = options.open(private)?;
    secret_file.write_all(bytes.as_ref())?;
    secret_file.sync_all()?;
    write_new(public, hex(key.public_key().as_ref()).as_bytes())
}

fn verify_catalog(public: &str, catalog: &Path, signature: &Path) -> Result<Catalog> {
    let key = read_limited(Path::new(public), 128)?;
    let key = decode_hex::<32>(std::str::from_utf8(&key)?.trim()).ok_or("invalid public key")?;
    let catalog = read_limited(catalog, CATALOG_LIMIT)?;
    let signature = read_limited(signature, 64)?;
    Ok(verify(&key, &catalog, &signature)?)
}

fn verify_release(public: &str, root: &Path) -> Result<()> {
    let catalog = verify_catalog(
        public,
        &root.join("catalog/catalog.json"),
        &root.join("catalog/catalog.sig"),
    )?;
    let cancel = AtomicBool::new(false);
    for entry in &catalog.wallpapers {
        for (expected, limit) in [
            (&entry.package, PACKAGE_LIMIT),
            (&entry.thumbnail, THUMB_LIMIT),
        ] {
            let name = expected
                .url
                .rsplit('/')
                .next()
                .ok_or("invalid asset name")?;
            let file = root.join("assets").join(name);
            if artifact(&file, expected.url.clone(), limit)? != *expected {
                return Err("asset does not match the signed catalog".into());
            }
            if limit == THUMB_LIMIT {
                package::validate_png(BufReader::new(File::open(file)?), true)?;
            } else {
                let stage = Stage::new(&std::env::temp_dir())?;
                package::unpack(File::open(file)?, &entry.manifest, stage.path(), &cancel)?;
            }
        }
    }
    println!(
        "verified catalog {} and {} wallpaper packages",
        catalog.catalog_version,
        catalog.wallpapers.len()
    );
    Ok(())
}
