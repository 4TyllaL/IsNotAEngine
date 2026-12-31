use crate::{Error, Kind, Manifest, Result, client};
use std::fs::{File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::atomic::AtomicBool;

pub const MANIFEST_LIMIT: u64 = 16 * 1024;

pub fn new_file(path: &Path) -> Result<File> {
    Ok(OpenOptions::new().write(true).create_new(true).open(path)?)
}

pub fn validate_png(reader: impl io::BufRead + Seek, thumbnail: bool) -> Result<()> {
    let mut decoder = png::Decoder::new_with_limits(
        reader,
        png::Limits {
            bytes: 96 * 1024 * 1024,
        },
    );
    decoder.set_transformations(png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(|_| Error::Package)?;
    let info = reader.info();
    let max = if thumbnail { 1024 } else { 4096 };
    if info.width == 0
        || info.height == 0
        || info.width > max
        || info.height > max
        || info.animation_control.is_some()
    {
        return Err(Error::Package);
    }
    let size = reader.output_buffer_size().ok_or(Error::TooLarge)?;
    let mut output = vec![0; size];
    reader.next_frame(&mut output).map_err(|_| Error::Package)?;
    reader.finish().map_err(|_| Error::Package)?;
    Ok(())
}

pub fn validate_wallpaper(path: &Path, kind: Kind) -> Result<()> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    if len == 0 || len > kind.limit() {
        return Err(Error::TooLarge);
    }
    match kind {
        Kind::Image => validate_png(BufReader::new(file), false),
        Kind::Video => {
            let mut header = [0; 12];
            (&file)
                .read_exact(&mut header)
                .map_err(|_| Error::Package)?;
            if &header[4..8] != b"ftyp"
                || !(12..=len)
                    .contains(&(u32::from_be_bytes(header[..4].try_into().unwrap()) as u64))
            {
                return Err(Error::Package);
            }
            Ok(())
        }
        Kind::Shader | Kind::Web => {
            let mut text = String::new();
            file.take(kind.limit() + 1)
                .read_to_string(&mut text)
                .map_err(|_| Error::Package)?;
            if text.trim().is_empty() || text.contains('\0') || text.len() as u64 > kind.limit() {
                return Err(Error::Package);
            }
            Ok(())
        }
    }
}

// V1 archives are single-disk ZIP32 with exactly two records and no archive comment.
fn central_directory(reader: &mut (impl Read + Seek)) -> Result<u64> {
    let len = reader.seek(SeekFrom::End(0))?;
    if !(22..=crate::PACKAGE_LIMIT).contains(&len) {
        return Err(Error::Package);
    }
    // Read the potential ZIP64 locator as well as the fixed EOCD.
    let mut tail = [0; 42];
    let start = 42usize.saturating_sub(len as usize);
    reader.seek(SeekFrom::End(-((42 - start) as i64)))?;
    reader
        .read_exact(&mut tail[start..])
        .map_err(|_| Error::Package)?;
    let eocd = &tail[20..];
    if eocd[..12] != *b"PK\x05\x06\x00\x00\x00\x00\x02\x00\x02\x00"
        || eocd[20..] != [0, 0]
        || tail[..4] == *b"PK\x06\x07"
    {
        return Err(Error::Package);
    }
    let central_size = u32::from_le_bytes(eocd[12..16].try_into().unwrap()) as u64;
    let central_offset = u32::from_le_bytes(eocd[16..20].try_into().unwrap()) as u64;
    if !(92..=4096).contains(&central_size) || central_offset + central_size != len - 22 {
        return Err(Error::Package);
    }
    reader.seek(SeekFrom::Start(0))?;
    Ok(central_offset)
}

/// Accepts exactly two flat, case-sensitive names. Nothing from the archive is used
/// to construct a destination path until it matches one of these exact names.
pub fn unpack(
    mut reader: impl Read + Seek,
    expected: &Manifest,
    dest: &Path,
    cancel: &AtomicBool,
) -> Result<u64> {
    expected.validate()?;
    let offset = central_directory(&mut reader)?;
    let mut archive = zip::ZipArchive::new(reader).map_err(|_| Error::Package)?;
    if archive.len() != 2 || archive.offset() != 0 || archive.central_directory_start() != offset {
        return Err(Error::Package);
    }
    // Inspect raw entries before asking zip to construct any decompressor.
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).map_err(|_| Error::Package)?;
        if !matches!(
            entry.compression(),
            zip::CompressionMethod::Stored | zip::CompressionMethod::Deflated
        ) || entry.encrypted()
        {
            return Err(Error::Package);
        }
    }
    let mut total = 0;
    for name in ["manifest.json", expected.kind.file()] {
        client::cancelled(cancel)?;
        let mut entry = archive.by_name(name).map_err(|_| Error::Package)?;
        let limit = if name == "manifest.json" {
            MANIFEST_LIMIT
        } else {
            expected.kind.limit()
        };
        if entry.name_raw() != name.as_bytes()
            || !entry.is_file()
            || entry.is_symlink()
            || entry.encrypted()
            || entry.external_attributes() & 0x410 != 0
            || entry
                .unix_mode()
                .is_some_and(|mode| !matches!(mode & 0o170000, 0 | 0o100000))
        {
            return Err(Error::Package);
        }
        if entry.size() == 0 || entry.size() > limit {
            return Err(Error::TooLarge);
        }
        if entry
            .data_start()
            .is_none_or(|start| start.saturating_add(entry.compressed_size()) > offset)
        {
            return Err(Error::Package);
        }
        let mut file = new_file(&dest.join(name))?;
        let (len, _) =
            client::bounded_read(&mut entry, &mut file, limit, cancel).map_err(|error| {
                if error == Error::Network {
                    Error::Package
                } else {
                    error
                }
            })?;
        if len != entry.size() {
            return Err(Error::Package);
        }
        file.sync_all()?;
        total += len;
    }
    let actual: Manifest = serde_json::from_reader(File::open(dest.join("manifest.json"))?)
        .map_err(|_| Error::Package)?;
    if &actual != expected {
        return Err(Error::Package);
    }
    validate_wallpaper(&dest.join(expected.kind.file()), expected.kind)?;
    Ok(total)
}

pub fn pack(source: &Path, manifest: &Manifest, output: impl Write + Seek) -> Result<()> {
    manifest.validate()?;
    let manifest_bytes = serde_json::to_vec_pretty(manifest).map_err(|_| Error::Package)?;
    if manifest_bytes.len() as u64 > MANIFEST_LIMIT {
        return Err(Error::TooLarge);
    }
    let path = source.join(manifest.kind.file());
    validate_wallpaper(&path, manifest.kind)?;
    let mut zip = zip::ZipWriter::new(output);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("manifest.json", options)
        .map_err(|_| Error::Package)?;
    zip.write_all(&manifest_bytes)?;
    zip.start_file(manifest.kind.file(), options)
        .map_err(|_| Error::Package)?;
    io::copy(
        &mut File::open(path)?.take(manifest.kind.limit() + 1),
        &mut zip,
    )?;
    zip.finish().map_err(|_| Error::Package)?;
    Ok(())
}
