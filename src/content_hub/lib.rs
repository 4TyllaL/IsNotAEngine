pub mod client;
pub mod package;
pub mod store;

use ring::{digest, signature};
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io;

pub const REPOSITORY: &str = "4TyllaL/IsNotAEngine-Wallpapers";
pub const CATALOG_LIMIT: u64 = 1024 * 1024;
pub const THUMB_LIMIT: u64 = 512 * 1024;
pub const PACKAGE_LIMIT: u64 = 256 * 1024 * 1024;
pub const ENTRY_LIMIT: usize = 256;
pub const PREFIX: &str = "official:";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Error {
    Unavailable,
    Network,
    Timeout,
    InvalidUrl,
    TooLarge,
    Cancelled,
    Integrity,
    Signature,
    Catalog,
    Schema,
    Rollback,
    Package,
    Incompatible,
    Storage,
    Busy,
    InUse,
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        tracing::debug!(kind = ?error.kind(), "Content Hub filesystem operation failed");
        Self::Storage
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Image,
    Video,
    Shader,
    Web,
}

impl Kind {
    pub fn file(self) -> &'static str {
        match self {
            Self::Image => "wallpaper.png",
            Self::Video => "wallpaper.mp4",
            Self::Shader => "wallpaper.hlsl",
            Self::Web => "index.html",
        }
    }

    pub fn allowed(self, packaged: bool) -> bool {
        !packaged || matches!(self, Self::Image | Self::Video)
    }

    pub fn active_content(self) -> bool {
        matches!(self, Self::Shader | Self::Web)
    }

    pub fn limit(self) -> u64 {
        match self {
            Self::Image => 32 * 1024 * 1024,
            Self::Video => PACKAGE_LIMIT,
            Self::Shader | Self::Web => 512 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Localized {
    #[serde(rename = "pt-BR")]
    pub pt: String,
    #[serde(rename = "en-US")]
    pub en: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub version: String,
    pub published_at: u64,
    pub author: String,
    pub kind: Kind,
    pub category: String,
    pub min_engine_version: String,
    pub titles: Localized,
    pub descriptions: Localized,
    pub tags: Vec<String>,
    pub audio_reactive: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Artifact {
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub manifest: Manifest,
    pub package: Artifact,
    pub thumbnail: Artifact,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub schema_version: u32,
    pub catalog_version: u64,
    pub published_at: u64,
    pub wallpapers: Vec<Entry>,
}

pub fn valid_id(id: &str) -> bool {
    let alpha = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (1..=48).contains(&id.len())
        && id.bytes().next().is_some_and(alpha)
        && id.bytes().last().is_some_and(alpha)
        && id.bytes().all(|b| alpha(b) || b == b'-')
        && !matches!(id, "con" | "prn" | "aux" | "nul")
        && !(id.len() == 4
            && (id.starts_with("com") || id.starts_with("lpt"))
            && id.as_bytes()[3].is_ascii_digit())
}

pub fn version(text: &str) -> Result<Version> {
    if text.len() > 48 {
        return Err(Error::Catalog);
    }
    let version = Version::parse(text).map_err(|_| Error::Catalog)?;
    // Build metadata does not participate in precedence and could alias versions.
    if !version.build.is_empty() {
        return Err(Error::Catalog);
    }
    Ok(version)
}

fn valid_text(text: &str, max: usize) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= max
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Manifest {
    pub fn validate(&self) -> Result<()> {
        version(&self.version)?;
        version(&self.min_engine_version)?;
        if self.published_at == 0
            || !valid_id(&self.id)
            || !valid_text(&self.author, 80)
            || !valid_text(&self.category, 40)
            || !valid_text(&self.titles.en, 100)
            || !valid_text(&self.titles.pt, 100)
            || !valid_text(&self.descriptions.en, 400)
            || !valid_text(&self.descriptions.pt, 400)
            || self.tags.len() > 12
            || self.tags.iter().any(|tag| !valid_text(tag, 24))
            || self.audio_reactive && !self.kind.active_content()
        {
            return Err(Error::Catalog);
        }
        Ok(())
    }

    pub fn compatible(&self, engine: &Version, packaged: bool) -> bool {
        self.kind.allowed(packaged) && version(&self.min_engine_version).is_ok_and(|v| v <= *engine)
    }
}

impl Artifact {
    pub fn validate(&self, limit: u64) -> Result<()> {
        if self.size == 0 || self.size > limit || decode_hex::<32>(&self.sha256).is_none() {
            return Err(Error::Catalog);
        }
        client::validate_url(&self.url, client::Route::Asset)
    }
}

impl Entry {
    pub fn validate(&self) -> Result<()> {
        self.manifest.validate()?;
        self.package.validate(PACKAGE_LIMIT)?;
        self.thumbnail.validate(THUMB_LIMIT)
    }
}

impl Catalog {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() as u64 > CATALOG_LIMIT {
            return Err(Error::TooLarge);
        }
        #[derive(Deserialize)]
        struct Header {
            schema_version: u32,
        }
        let Header { schema_version } =
            serde_json::from_slice(bytes).map_err(|_| Error::Catalog)?;
        if schema_version != 1 {
            return Err(Error::Schema);
        }
        let catalog: Self = serde_json::from_slice(bytes).map_err(|_| Error::Catalog)?;
        if catalog.catalog_version == 0
            || catalog.published_at == 0
            || catalog.wallpapers.len() > ENTRY_LIMIT
        {
            return Err(Error::Catalog);
        }
        let mut seen = HashSet::new();
        for item in &catalog.wallpapers {
            item.validate()?;
            if item.manifest.published_at > catalog.published_at || !seen.insert(&item.manifest.id)
            {
                return Err(Error::Catalog);
            }
        }
        Ok(catalog)
    }
}

pub fn verify(key: &[u8; 32], bytes: &[u8], sig: &[u8]) -> Result<Catalog> {
    if bytes.len() as u64 > CATALOG_LIMIT {
        return Err(Error::TooLarge);
    }
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(bytes, sig)
        .map_err(|_| Error::Signature)?;
    Catalog::parse(bytes)
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(output, "{byte:02x}").expect("writing to a String");
    }
    output
}

pub fn decode_hex<const N: usize>(value: &str) -> Option<[u8; N]> {
    if value.len() != N * 2
        || !value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return None;
    }
    let mut output = [0; N];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16).ok()?;
    }
    Some(output)
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(digest::digest(&digest::SHA256, bytes).as_ref())
}
