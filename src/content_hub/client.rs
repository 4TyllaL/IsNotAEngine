use crate::{Artifact, Error, REPOSITORY, Result, decode_hex};
use ring::digest;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use ureq::http::{HeaderMap, Uri, header};

pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/4TyllaL/IsNotAEngine-Wallpapers/main/catalog/catalog.json";
pub const SIGNATURE_URL: &str =
    "https://raw.githubusercontent.com/4TyllaL/IsNotAEngine-Wallpapers/main/catalog/catalog.sig";

#[derive(Clone, Copy)]
pub enum Route {
    Catalog,
    Asset,
    RedirectedAsset,
}

pub fn asset_url(name: &str, release: &str) -> String {
    format!("https://github.com/{REPOSITORY}/releases/download/{release}/{name}")
}

pub fn validate_url(url: &str, route: Route) -> Result<()> {
    let uri: Uri = url.parse().map_err(|_| Error::InvalidUrl)?;
    if url.len() > 8192
        || !url.is_ascii()
        || url.contains(['#', '\\'])
        || uri.scheme_str() != Some("https")
    {
        return Err(Error::InvalidUrl);
    }
    let authority = uri.authority().ok_or(Error::InvalidUrl)?.as_str();
    let release = format!("/{REPOSITORY}/releases/download/");
    let release_path = uri.path().strip_prefix(&release).is_some_and(|suffix| {
        let segments: Vec<_> = suffix.split('/').collect();
        segments.len() == 2
            && segments.iter().all(|s| {
                !s.is_empty()
                    && *s != "."
                    && *s != ".."
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
            })
    });
    let source = authority == "github.com" && uri.query().is_none() && release_path;
    let cdn = matches!(
        authority,
        "release-assets.githubusercontent.com" | "objects.githubusercontent.com"
    ) && (uri.path().starts_with("/github-production-release-asset/")
        || uri
            .path()
            .starts_with("/github-production-release-asset-2e65be/"));
    let valid = match route {
        Route::Catalog => matches!(url, CATALOG_URL | SIGNATURE_URL),
        Route::Asset => source,
        Route::RedirectedAsset => source || cdn,
    };
    valid.then_some(()).ok_or(Error::InvalidUrl)
}

pub struct Response {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: Box<dyn Read>,
}

pub trait Transport {
    fn get(&self, url: &str, etag: Option<&str>) -> Result<Response>;
}

pub struct GitHub(ureq::Agent);

impl Default for GitHub {
    fn default() -> Self {
        let config = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .http_status_as_error(false)
            .timeout_resolve(Some(Duration::from_secs(8)))
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_recv_response(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(90)))
            .timeout_global(Some(Duration::from_secs(110)))
            .build();
        Self(config.into())
    }
}

impl Transport for GitHub {
    fn get(&self, url: &str, etag: Option<&str>) -> Result<Response> {
        let mut request = self.0.get(url).header(header::ACCEPT_ENCODING, "identity");
        if let Some(etag) = etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let (response, body) = request
            .call()
            .map_err(|error| match error {
                ureq::Error::Timeout(_) => Error::Timeout,
                _ => Error::Network,
            })?
            .into_parts();
        Ok(Response {
            status: response.status.as_u16(),
            headers: response.headers,
            body: Box::new(body.into_reader()),
        })
    }
}

pub fn cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}

pub fn fetch(
    transport: &impl Transport,
    url: &str,
    route: Route,
    etag: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Response> {
    let mut url = url.to_owned();
    validate_url(&url, route)?;
    for hop in 0..=3 {
        cancelled(cancel)?;
        let response = transport.get(&url, if hop == 0 { etag } else { None })?;
        match response.status {
            200 => {
                if response
                    .headers
                    .get(header::CONTENT_ENCODING)
                    .is_some_and(|v| v != "identity")
                {
                    return Err(Error::Network);
                }
                return Ok(response);
            }
            304 if etag.is_some() && hop == 0 => return Ok(response),
            301 | 302 | 303 | 307 | 308 if matches!(route, Route::Asset) => {
                url = response
                    .headers
                    .get(header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or(Error::InvalidUrl)?
                    .to_owned();
                validate_url(&url, Route::RedirectedAsset)?;
            }
            _ => return Err(Error::Network),
        }
    }
    Err(Error::Network)
}

pub fn bounded_read(
    reader: &mut dyn Read,
    mut writer: impl Write,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<(u64, digest::Digest)> {
    let mut buffer = [0; 32 * 1024];
    let mut context = digest::Context::new(&digest::SHA256);
    let mut total = 0;
    loop {
        cancelled(cancel)?;
        let size = match reader.read(&mut buffer) {
            Ok(size) => size,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) || e.get_ref().is_some_and(|source| {
                    matches!(
                        source.downcast_ref::<ureq::Error>(),
                        Some(ureq::Error::Timeout(_))
                    )
                }) =>
            {
                return Err(Error::Timeout);
            }
            Err(_) => return Err(Error::Network),
        };
        if size == 0 {
            break;
        }
        total += size as u64;
        if total > limit {
            return Err(Error::TooLarge);
        }
        writer.write_all(&buffer[..size])?;
        context.update(&buffer[..size]);
    }
    cancelled(cancel)?;
    Ok((total, context.finish()))
}

pub fn read_response(response: &mut Response, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>> {
    let mut buffer = Vec::new();
    check_length(response, limit, false)?;
    bounded_read(&mut response.body, &mut buffer, limit, cancel)?;
    Ok(buffer)
}

fn check_length(response: &Response, limit: u64, exact: bool) -> Result<()> {
    if let Some(length) = response.headers.get(header::CONTENT_LENGTH) {
        let length: u64 = length
            .to_str()
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Network)?;
        if length > limit {
            return Err(Error::TooLarge);
        }
        if exact && length != limit {
            return Err(Error::Integrity);
        }
    }
    Ok(())
}

pub fn download(
    transport: &impl Transport,
    artifact: &Artifact,
    output: impl Write,
    limit: u64,
    cancel: &AtomicBool,
) -> Result<()> {
    artifact.validate(limit)?;
    let mut response = fetch(transport, &artifact.url, Route::Asset, None, cancel)?;
    check_length(&response, artifact.size, true)?;
    let (size, digest) = bounded_read(&mut response.body, output, artifact.size, cancel)?;
    if size != artifact.size
        || decode_hex::<32>(&artifact.sha256).as_ref().map(|v| &v[..]) != Some(digest.as_ref())
    {
        return Err(Error::Integrity);
    }
    Ok(())
}
