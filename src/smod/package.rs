//! `.smod` package manifest, layout validation, and pure-Rust ZIP inspection/extraction.
//!
//! This module intentionally depends only on `std`: manifests are read with a small TOML subset
//! parser and archives are inspected/decompressed without pulling the `zip` crate into the
//! bridge runtime.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

pub const SMOD_MANIFEST_FILE: &str = "sunrise-mod.toml";
pub const SMOD_API_VERSION: &str = "0.2";
pub const SMOD_SIDE: &str = "server";

const REQUIRED_FILES: [&str; 6] = [
    SMOD_MANIFEST_FILE,
    "Cargo.toml",
    "Cargo.lock",
    "LICENSE",
    "README.md",
    "src/lib.rs",
];

const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_ARCHIVE_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ARCHIVE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;

/// Structured validation or refusal diagnostic produced by the `.smod` package/loader seam.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmodDiagnostic {
    pub code: String,
    pub file: String,
    pub line: Option<usize>,
    pub message: String,
    pub hint: Option<String>,
}

impl SmodDiagnostic {
    pub fn new(
        code: impl Into<String>,
        file: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            file: file.into(),
            line: None,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_line(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl fmt::Display for SmodDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}: [{}] {}",
            self.file,
            self.line.unwrap_or(1),
            self.code,
            self.message
        )?;
        if let Some(hint) = &self.hint {
            write!(f, " ({hint})")?;
        }
        Ok(())
    }
}

impl std::error::Error for SmodDiagnostic {}

/// Parsed `sunrise-mod.toml` manifest (`api = "0.2"`, server-side SDK plugin).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmodManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub api: String,
    pub side: String,
    pub capabilities: Vec<String>,
    pub license: Option<String>,
    pub description: Option<String>,
    pub authors: Vec<String>,
    pub native: SmodNativeSection,
}

/// Required `[native]` launcher pin from `sunrise-mod.toml`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SmodNativeSection {
    pub game: String,
    pub sunrise: String,
    pub mixins: Option<String>,
}

/// Result of validating an `.smod` directory or archive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SmodValidationReport {
    pub manifest: Option<SmodManifest>,
    pub diagnostics: Vec<SmodDiagnostic>,
}

impl SmodValidationReport {
    pub fn is_valid(&self) -> bool {
        self.diagnostics.is_empty() && self.manifest.is_some()
    }

    pub fn ok(&self) -> bool {
        self.is_valid()
    }

    pub fn diagnostics(&self) -> &[SmodDiagnostic] {
        &self.diagnostics
    }

    pub fn into_result(self) -> Result<SmodManifest, Vec<SmodDiagnostic>> {
        if !self.diagnostics.is_empty() {
            return Err(self.diagnostics);
        }
        self.manifest.ok_or_else(|| {
            vec![SmodDiagnostic::new(
                "E_SMOD_MANIFEST_MISSING",
                SMOD_MANIFEST_FILE,
                "manifest was not parsed",
            )]
        })
    }
}

/// One entry from a ZIP central directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipEntry {
    pub name: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub compression_method: u16,
    pub compressed_size: u64,
    pub uncompressed_size: u64,
    pub crc32: u32,
    pub data_offset: u64,
}

/// Parse `sunrise-mod.toml` text into a validated manifest.
pub fn parse_smod_manifest(text: &str) -> Result<SmodManifest, Vec<SmodDiagnostic>> {
    let mut diagnostics = Vec::new();
    let manifest = validate_manifest_text(text, &mut diagnostics);
    if diagnostics.is_empty() {
        manifest.ok_or_else(|| {
            vec![SmodDiagnostic::new(
                "E_SMOD_MANIFEST_MISSING",
                SMOD_MANIFEST_FILE,
                "manifest did not produce a valid description",
            )]
        })
    } else {
        Err(diagnostics)
    }
}

/// Validate a `.smod` directory (`sunrise-mod.toml` API 0.2 plus required source files).
pub fn validate_smod_directory(root: &Path) -> SmodValidationReport {
    let mut diagnostics = Vec::new();
    let mut files = BTreeMap::new();

    match fs::symlink_metadata(root) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_SYMLINK",
                    root.display().to_string(),
                    "smod root must not be a symbolic link",
                ));
                return SmodValidationReport {
                    manifest: None,
                    diagnostics,
                };
            }
            if !metadata.is_dir() {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_NOT_DIRECTORY",
                    root.display().to_string(),
                    "smod path is not a directory",
                ));
                return SmodValidationReport {
                    manifest: None,
                    diagnostics,
                };
            }
        }
        Err(error) => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_DIRECTORY_MISSING",
                root.display().to_string(),
                format!("unable to read smod directory: {error}"),
            ));
            return SmodValidationReport {
                manifest: None,
                diagnostics,
            };
        }
    }

    scan_directory_symlinks(root, root, 0, &mut diagnostics);
    for relative in REQUIRED_FILES {
        if let Some(bytes) = read_required_relative(root, relative, &mut diagnostics) {
            files.insert(relative.to_owned(), bytes);
        }
    }

    let manifest = validate_file_set(&files, &mut diagnostics);
    SmodValidationReport {
        manifest,
        diagnostics,
    }
}

/// Validate a `.smod` ZIP archive without writing to disk.
pub fn validate_smod_archive(archive_path: &Path) -> SmodValidationReport {
    let mut diagnostics = Vec::new();
    let bytes = match fs::read(archive_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ARCHIVE_READ",
                archive_path.display().to_string(),
                format!("failed to read smod archive: {error}"),
            ));
            return SmodValidationReport {
                manifest: None,
                diagnostics,
            };
        }
    };
    let entries = match inspect_zip_central_directory(&bytes) {
        Ok(entries) => entries,
        Err(mut errs) => {
            diagnostics.append(&mut errs);
            return SmodValidationReport {
                manifest: None,
                diagnostics,
            };
        }
    };
    let mut files = BTreeMap::new();
    for entry in &entries {
        if entry.is_dir {
            continue;
        }
        if entry.uncompressed_size > MAX_ARCHIVE_ENTRY_BYTES {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ARCHIVE_ENTRY_TOO_LARGE",
                &entry.name,
                format!(
                    "archive entry {} exceeds the {} byte limit",
                    entry.name, MAX_ARCHIVE_ENTRY_BYTES
                ),
            ));
            continue;
        }
        match extract_entry_data(&bytes, entry) {
            Ok(data) => {
                files.insert(entry.name.clone(), data);
            }
            Err(diagnostic) => diagnostics.push(diagnostic),
        }
    }
    let manifest = validate_file_set(&files, &mut diagnostics);
    SmodValidationReport {
        manifest,
        diagnostics,
    }
}

fn symlink_component(path: &Path) -> Option<PathBuf> {
    let mut current = PathBuf::new();
    for component in path.components() {
        current.push(component.as_os_str());
        if let Ok(metadata) = fs::symlink_metadata(&current)
            && metadata.file_type().is_symlink()
        {
            return Some(current);
        }
    }
    None
}

/// Safely extract a `.smod` ZIP archive into a fresh directory.
///
/// The central directory is validated before any file is written; path traversal, symlinks,
/// duplicate entries, zip bombs, and unsupported compression methods are refused.
pub fn extract_smod_archive(
    archive_path: &Path,
    out_dir: &Path,
) -> Result<Vec<PathBuf>, Vec<SmodDiagnostic>> {
    let mut diagnostics = Vec::new();
    let bytes = match fs::read(archive_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            return Err(vec![SmodDiagnostic::new(
                "E_SMOD_ARCHIVE_READ",
                archive_path.display().to_string(),
                format!("failed to read smod archive: {error}"),
            )]);
        }
    };
    let entries = match inspect_zip_central_directory(&bytes) {
        Ok(entries) => entries,
        Err(mut errs) => {
            diagnostics.append(&mut errs);
            return Err(diagnostics);
        }
    };
    if let Ok(metadata) = fs::symlink_metadata(out_dir) {
        if metadata.file_type().is_symlink() {
            return Err(vec![SmodDiagnostic::new(
                "E_SMOD_SYMLINK",
                out_dir.display().to_string(),
                "extraction destination must not be a symbolic link",
            )]);
        }
        if !metadata.is_dir() {
            return Err(vec![SmodDiagnostic::new(
                "E_SMOD_NOT_DIRECTORY",
                out_dir.display().to_string(),
                "extraction destination is not a directory",
            )]);
        }
    }
    if let Some(link) = symlink_component(out_dir) {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_SYMLINK",
            link.display().to_string(),
            "extraction destination path must not contain a symbolic link",
        )]);
    }
    if let Err(error) = fs::create_dir_all(out_dir) {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_EXTRACT_CREATE_DIR",
            out_dir.display().to_string(),
            format!("failed to create extraction directory: {error}"),
        )]);
    }
    if let Some(link) = symlink_component(out_dir) {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_SYMLINK",
            link.display().to_string(),
            "extraction destination path must not contain a symbolic link",
        )]);
    }

    let mut extracted = Vec::new();
    for entry in &entries {
        let entry_path = Path::new(&entry.name);
        let safe_path = entry_path
            .components()
            .all(|component| matches!(component, Component::Normal(_)));
        if !safe_path {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_PATH_TRAVERSAL",
                &entry.name,
                "archive entry path is not a clean relative path",
            ));
            continue;
        }
        let destination = out_dir.join(entry_path);
        if let Some(link) = symlink_component(&destination) {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_SYMLINK",
                &entry.name,
                format!(
                    "refusing to extract through symbolic link component {}",
                    link.display()
                ),
            ));
            continue;
        }
        if entry.is_dir {
            if let Err(error) = fs::create_dir_all(&destination) {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_EXTRACT_CREATE_DIR",
                    &entry.name,
                    format!(
                        "failed to create directory {}: {error}",
                        destination.display()
                    ),
                ));
                continue;
            }
            if let Some(link) = symlink_component(&destination) {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_SYMLINK",
                    &entry.name,
                    format!(
                        "refusing to extract through symbolic link component {}",
                        link.display()
                    ),
                ));
            }
            continue;
        }
        if let Some(parent) = destination.parent()
            && let Err(error) = fs::create_dir_all(parent)
        {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_EXTRACT_CREATE_DIR",
                &entry.name,
                format!("failed to create directory {}: {error}", parent.display()),
            ));
            continue;
        }
        if let Some(link) = symlink_component(&destination) {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_SYMLINK",
                &entry.name,
                format!(
                    "refusing to extract through symbolic link component {}",
                    link.display()
                ),
            ));
            continue;
        }
        if let Ok(metadata) = fs::symlink_metadata(&destination) {
            if metadata.file_type().is_symlink() {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_SYMLINK",
                    &entry.name,
                    "refusing to overwrite a symbolic link while extracting",
                ));
                continue;
            }
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_EXTRACT_OVERWRITE",
                &entry.name,
                format!(
                    "refusing to overwrite existing path {}",
                    destination.display()
                ),
            ));
            continue;
        }
        match extract_entry_data(&bytes, entry) {
            Ok(data) => match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&destination)
            {
                Ok(mut file) => match file.write_all(&data) {
                    Ok(()) => extracted.push(destination),
                    Err(error) => diagnostics.push(SmodDiagnostic::new(
                        "E_SMOD_EXTRACT_WRITE",
                        &entry.name,
                        format!("failed to write {}: {error}", destination.display()),
                    )),
                },
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    diagnostics.push(SmodDiagnostic::new(
                        "E_SMOD_EXTRACT_OVERWRITE",
                        &entry.name,
                        format!(
                            "refusing to overwrite existing path {}",
                            destination.display()
                        ),
                    ));
                }
                Err(error) => diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_EXTRACT_WRITE",
                    &entry.name,
                    format!("failed to create {}: {error}", destination.display()),
                )),
            },
            Err(diagnostic) => diagnostics.push(diagnostic),
        }
    }
    if diagnostics.is_empty() {
        Ok(extracted)
    } else {
        Err(diagnostics)
    }
}

/// Pure-Rust ZIP central-directory reader and path validator.
pub fn inspect_zip_central_directory(bytes: &[u8]) -> Result<Vec<ZipEntry>, Vec<SmodDiagnostic>> {
    let mut diagnostics = Vec::new();
    let eocd = match find_eocd(bytes) {
        Ok(position) => position,
        Err(diagnostic) => return Err(vec![diagnostic]),
    };
    let disk_number = read_u16(bytes, eocd + 4, &mut diagnostics, "ZIP EOCD disk number");
    let cd_disk = read_u16(
        bytes,
        eocd + 6,
        &mut diagnostics,
        "ZIP EOCD central directory disk",
    );
    let entries_on_disk = read_u16(
        bytes,
        eocd + 8,
        &mut diagnostics,
        "ZIP EOCD entries on disk",
    );
    let total_entries = read_u16(bytes, eocd + 10, &mut diagnostics, "ZIP EOCD total entries");
    let cd_size = read_u32(
        bytes,
        eocd + 12,
        &mut diagnostics,
        "ZIP EOCD central directory size",
    );
    let cd_offset = read_u32(
        bytes,
        eocd + 16,
        &mut diagnostics,
        "ZIP EOCD central directory offset",
    );
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let (disk_number, cd_disk, entries_on_disk, total_entries, cd_size, cd_offset) = (
        disk_number.unwrap_or(0),
        cd_disk.unwrap_or(0),
        entries_on_disk.unwrap_or(0),
        total_entries.unwrap_or(0),
        cd_size.unwrap_or(0),
        cd_offset.unwrap_or(0),
    );
    if disk_number != 0 || cd_disk != 0 || entries_on_disk != total_entries {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_ZIP_MULTIDISK",
            "archive",
            "multi-disk ZIP archives are not supported",
        )]);
    }
    if total_entries == u16::MAX
        || cd_size == u32::MAX
        || cd_offset == u32::MAX
        || eocd >= 20 && read_u32_raw(bytes, eocd - 20) == Some(0x0706_4b50)
    {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_ZIP_UNSUPPORTED_ZIP64",
            "archive",
            "ZIP64 archives are not supported by the source loader",
        )]);
    }
    if total_entries as usize > MAX_ARCHIVE_ENTRIES {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_ZIP_TOO_MANY_ENTRIES",
            "archive",
            format!("archive declares {total_entries} entries; limit is {MAX_ARCHIVE_ENTRIES}"),
        )]);
    }
    let cd_start = cd_offset as usize;
    let cd_end = cd_start.saturating_add(cd_size as usize);
    if cd_end > eocd || cd_end > bytes.len() {
        return Err(vec![SmodDiagnostic::new(
            "E_SMOD_ZIP_CENTRAL_DIRECTORY_BOUNDS",
            "archive",
            "ZIP central directory extends past the end of the archive",
        )]);
    }
    let mut offset = cd_start;
    let mut entries = Vec::with_capacity(total_entries as usize);
    let mut seen = BTreeSet::new();
    let mut total_uncompressed: u64 = 0;
    for index in 0..total_entries as usize {
        if offset + 46 > cd_end {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_CENTRAL_DIRECTORY_TRUNCATED",
                format!("entry[{index}]"),
                "central directory entry header is truncated",
            ));
            break;
        }
        if read_u32_raw(bytes, offset) != Some(0x0201_4b50) {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_CENTRAL_DIRECTORY_SIGNATURE",
                format!("entry[{index}]"),
                "central directory entry has an invalid signature",
            ));
            break;
        }
        let flags = read_u16_raw(bytes, offset + 8).unwrap_or(0);
        let method = read_u16_raw(bytes, offset + 10).unwrap_or(0);
        let crc = read_u32_raw(bytes, offset + 16).unwrap_or(0);
        let compressed_size = read_u32_raw(bytes, offset + 20).unwrap_or(0) as u64;
        let uncompressed_size = read_u32_raw(bytes, offset + 24).unwrap_or(0) as u64;
        let name_len = read_u16_raw(bytes, offset + 28).unwrap_or(0) as usize;
        let extra_len = read_u16_raw(bytes, offset + 30).unwrap_or(0) as usize;
        let comment_len = read_u16_raw(bytes, offset + 32).unwrap_or(0) as usize;
        let external_attrs = read_u32_raw(bytes, offset + 38).unwrap_or(0);
        let local_offset = read_u32_raw(bytes, offset + 42).unwrap_or(0) as u64;
        let header_total = 46 + name_len + extra_len + comment_len;
        if offset + header_total > cd_end {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_CENTRAL_DIRECTORY_TRUNCATED",
                format!("entry[{index}]"),
                "central directory entry name or metadata is truncated",
            ));
            break;
        }
        let name_bytes = &bytes[offset + 46..offset + 46 + name_len];
        let name = match std::str::from_utf8(name_bytes) {
            Ok(name) => name.to_owned(),
            Err(_) => {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_ZIP_NAME_ENCODING",
                    format!("entry[{index}]"),
                    "archive entry name is not valid UTF-8",
                ));
                offset += header_total;
                continue;
            }
        };
        if flags & 0x0001 != 0 {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_ENCRYPTED",
                &name,
                "encrypted ZIP entries are not supported",
            ));
        }
        let unix_mode = (external_attrs >> 16) & 0o170000;
        let is_symlink = unix_mode == 0o120000;
        let is_dir = name.ends_with('/') || unix_mode == 0o040000;
        if is_symlink {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_SYMLINK",
                &name,
                "archive entries must not be symbolic links",
            ));
        }
        if let Err(mut path_diags) = validate_archive_entry_name(&name) {
            diagnostics.append(&mut path_diags);
        }
        if !seen.insert(name.clone()) {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_DUPLICATE_ENTRY",
                &name,
                format!("archive contains duplicate entry {name}"),
            ));
        }
        if uncompressed_size > MAX_ARCHIVE_ENTRY_BYTES {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ARCHIVE_ENTRY_TOO_LARGE",
                &name,
                format!(
                    "archive entry {} declares {uncompressed_size} uncompressed bytes; limit is {MAX_ARCHIVE_ENTRY_BYTES}",
                    name
                ),
            ));
        }
        total_uncompressed = total_uncompressed.saturating_add(uncompressed_size);
        if total_uncompressed > MAX_ARCHIVE_TOTAL_BYTES {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ARCHIVE_TOO_LARGE",
                &name,
                format!(
                    "archive declares more than {MAX_ARCHIVE_TOTAL_BYTES} uncompressed bytes in total"
                ),
            ));
        }
        let data_offset =
            match local_entry_data_offset(bytes, local_offset, &name, &mut diagnostics) {
                Some(value) => value,
                None => {
                    offset += header_total;
                    continue;
                }
            };
        if data_offset.saturating_add(compressed_size) as u64 > bytes.len() as u64 {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_ENTRY_BOUNDS",
                &name,
                "archive entry data extends past the end of the file",
            ));
        }
        entries.push(ZipEntry {
            name,
            is_dir,
            is_symlink,
            compression_method: method,
            compressed_size,
            uncompressed_size,
            crc32: crc,
            data_offset,
        });
        offset += header_total;
    }
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    Ok(entries)
}

/// Validate that a relative archive/entry path stays inside its root directory.
pub fn validate_archive_entry_path(entry: &str) -> Result<(), Vec<SmodDiagnostic>> {
    validate_archive_entry_name(entry)
}

fn validate_archive_entry_name(name: &str) -> Result<(), Vec<SmodDiagnostic>> {
    let mut diagnostics = Vec::new();
    if name.is_empty() {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_PATH_TRAVERSAL",
            name,
            "archive entry name must not be empty",
        ));
        return Err(diagnostics);
    }
    if name.starts_with('/') || name.starts_with('\\') || name.contains('\\') {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_PATH_TRAVERSAL",
            name,
            "archive entry path must use forward slashes and must not be absolute",
        ));
    }
    if name.contains('\0') {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_PATH_TRAVERSAL",
            name,
            "archive entry name contains a NUL byte",
        ));
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_PATH_TRAVERSAL",
            name,
            "archive entry path must not contain a Windows drive prefix",
        ));
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    for component in trimmed.split('/') {
        if component.is_empty() || component == "." || component == ".." {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_PATH_TRAVERSAL",
                name,
                format!("archive entry path contains an unsafe component {component:?}"),
            ));
            break;
        }
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(diagnostics)
    }
}

fn find_eocd(bytes: &[u8]) -> Result<usize, SmodDiagnostic> {
    if bytes.len() > MAX_ARCHIVE_BYTES as usize {
        return Err(SmodDiagnostic::new(
            "E_SMOD_ARCHIVE_TOO_LARGE",
            "archive",
            format!("archive exceeds the {MAX_ARCHIVE_BYTES} byte limit"),
        ));
    }
    let min = bytes.len().saturating_sub(65_557);
    let mut position = None;
    for index in (min..bytes.len()).rev() {
        if bytes.len() - index >= 22 && read_u32_raw(bytes, index) == Some(0x0605_4b50) {
            let comment_len = read_u16_raw(bytes, index + 20).unwrap_or(0) as usize;
            if index + 22 + comment_len == bytes.len() {
                position = Some(index);
                break;
            }
        }
    }
    position.ok_or_else(|| {
        SmodDiagnostic::new(
            "E_SMOD_ZIP_EOCD_MISSING",
            "archive",
            "file is not a ZIP archive with a valid end-of-central-directory record",
        )
    })
}

fn local_entry_data_offset(
    bytes: &[u8],
    local_offset: u64,
    name: &str,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<u64> {
    let offset = usize::try_from(local_offset).ok()?;
    if offset + 30 > bytes.len() {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_ZIP_ENTRY_BOUNDS",
            name,
            "ZIP local file header is out of bounds",
        ));
        return None;
    }
    if read_u32_raw(bytes, offset) != Some(0x0403_4b50) {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_ZIP_LOCAL_HEADER_SIGNATURE",
            name,
            "ZIP local file header has an invalid signature",
        ));
        return None;
    }
    let name_len = read_u16_raw(bytes, offset + 26)? as usize;
    let extra_len = read_u16_raw(bytes, offset + 28)? as usize;
    let data_offset = offset + 30 + name_len + extra_len;
    if data_offset > bytes.len() {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_ZIP_ENTRY_BOUNDS",
            name,
            "ZIP local file header extends past the end of the archive",
        ));
        return None;
    }
    Some(data_offset as u64)
}

fn extract_entry_data(bytes: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, SmodDiagnostic> {
    if entry.compression_method != 0 && entry.compression_method != 8 {
        return Err(SmodDiagnostic::new(
            "E_SMOD_ZIP_UNSUPPORTED_COMPRESSION",
            &entry.name,
            format!(
                "archive entry {} uses unsupported ZIP compression method {}",
                entry.name, entry.compression_method
            ),
        ));
    }
    let start = entry.data_offset as usize;
    let end = start.saturating_add(entry.compressed_size as usize);
    if end > bytes.len() {
        return Err(SmodDiagnostic::new(
            "E_SMOD_ZIP_ENTRY_BOUNDS",
            &entry.name,
            "archive entry data is out of bounds",
        ));
    }
    let compressed = &bytes[start..end];
    let data = if entry.compression_method == 0 {
        if compressed.len() as u64 != entry.uncompressed_size {
            return Err(SmodDiagnostic::new(
                "E_SMOD_ZIP_SIZE_MISMATCH",
                &entry.name,
                "stored archive entry size does not match its central directory record",
            ));
        }
        compressed.to_vec()
    } else {
        inflate_deflate(compressed, entry.uncompressed_size as usize).map_err(|message| {
            SmodDiagnostic::new(
                "E_SMOD_ZIP_DEFLATE",
                &entry.name,
                format!("failed to inflate archive entry {}: {message}", entry.name),
            )
        })?
    };
    if data.len() as u64 != entry.uncompressed_size {
        return Err(SmodDiagnostic::new(
            "E_SMOD_ZIP_SIZE_MISMATCH",
            &entry.name,
            format!(
                "archive entry {} inflated to {} bytes but central directory declares {}",
                entry.name,
                data.len(),
                entry.uncompressed_size
            ),
        ));
    }
    let actual_crc = crc32(&data);
    if actual_crc != entry.crc32 {
        return Err(SmodDiagnostic::new(
            "E_SMOD_ZIP_CRC_MISMATCH",
            &entry.name,
            format!(
                "archive entry {} CRC32 mismatch (expected {:08x}, got {:08x})",
                entry.name, entry.crc32, actual_crc
            ),
        ));
    }
    Ok(data)
}

fn read_u16_raw(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_raw(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u16(
    bytes: &[u8],
    offset: usize,
    diagnostics: &mut Vec<SmodDiagnostic>,
    label: &str,
) -> Option<u16> {
    match read_u16_raw(bytes, offset) {
        Some(value) => Some(value),
        None => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_TRUNCATED",
                "archive",
                format!("{label} is out of bounds"),
            ));
            None
        }
    }
}

fn read_u32(
    bytes: &[u8],
    offset: usize,
    diagnostics: &mut Vec<SmodDiagnostic>,
    label: &str,
) -> Option<u32> {
    match read_u32_raw(bytes, offset) {
        Some(value) => Some(value),
        None => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_ZIP_TRUNCATED",
                "archive",
                format!("{label} is out of bounds"),
            ));
            None
        }
    }
}

fn scan_directory_symlinks(
    root: &Path,
    current: &Path,
    depth: usize,
    diagnostics: &mut Vec<SmodDiagnostic>,
) {
    if depth > 32 {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_DIRECTORY_DEPTH",
            current.display().to_string(),
            "smod directory nesting exceeds 32 levels",
        ));
        return;
    }
    let entries = match fs::read_dir(current) {
        Ok(entries) => entries,
        Err(error) => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_DIRECTORY_READ",
                current.display().to_string(),
                format!("failed to read directory: {error}"),
            ));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_DIRECTORY_READ",
                    current.display().to_string(),
                    format!("failed to read directory entry: {error}"),
                ));
                continue;
            }
        };
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" || name == "target" {
            continue;
        }
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_DIRECTORY_READ",
                    path.display().to_string(),
                    format!("failed to inspect path: {error}"),
                ));
                continue;
            }
        };
        let relative = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .display()
            .to_string();
        if metadata.file_type().is_symlink() {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_SYMLINK",
                &relative,
                format!("symbolic link {relative} is not allowed in an smod source tree"),
            ));
        } else if metadata.is_dir() {
            scan_directory_symlinks(root, &path, depth + 1, diagnostics);
        } else if !metadata.is_file() {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_SPECIAL_FILE",
                &relative,
                format!("special file {relative} is not allowed in an smod source tree"),
            ));
        }
    }
}

fn read_required_relative(
    root: &Path,
    relative: &str,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<Vec<u8>> {
    let path = root.join(relative);
    let mut current = root.to_path_buf();
    for component in Path::new(relative).components() {
        let Component::Normal(part) = component else {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_PATH_TRAVERSAL",
                relative,
                "required file path escapes the smod root",
            ));
            return None;
        };
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    diagnostics.push(SmodDiagnostic::new(
                        "E_SMOD_SYMLINK",
                        relative,
                        format!(
                            "required path component {} is a symbolic link",
                            current.display()
                        ),
                    ));
                    return None;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_FILE_READ",
                    relative,
                    format!("failed to inspect {}: {error}", current.display()),
                ));
                return None;
            }
        }
    }
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_SYMLINK",
                    relative,
                    format!("required file {relative} is a symbolic link"),
                ));
                return None;
            }
            if !metadata.is_file() {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_MISSING_FILE",
                    relative,
                    format!("required path {relative} is not a regular file"),
                ));
                return None;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_MISSING_FILE",
                relative,
                format!("missing required smod file {relative}"),
            ));
            return None;
        }
        Err(error) => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_FILE_READ",
                relative,
                format!("failed to inspect {relative}: {error}"),
            ));
            return None;
        }
    }
    match fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(error) => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_FILE_READ",
                relative,
                format!("failed to read {relative}: {error}"),
            ));
            None
        }
    }
}

fn validate_file_set(
    files: &BTreeMap<String, Vec<u8>>,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<SmodManifest> {
    for required in REQUIRED_FILES {
        if !files.contains_key(required) {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_MISSING_FILE",
                required,
                format!("missing required smod file {required}"),
            ));
        }
    }

    let manifest = match files.get(SMOD_MANIFEST_FILE) {
        Some(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) => validate_manifest_text(text, diagnostics),
            Err(error) => {
                diagnostics.push(SmodDiagnostic::new(
                    "E_SMOD_MANIFEST_UTF8",
                    SMOD_MANIFEST_FILE,
                    format!("sunrise-mod.toml is not valid UTF-8: {error}"),
                ));
                None
            }
        },
        None => None,
    };

    if let Some(bytes) = files.get("Cargo.toml") {
        match std::str::from_utf8(bytes) {
            Ok(text) => validate_cargo_toml_text(text, diagnostics),
            Err(error) => diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_CARGO_TOML_UTF8",
                "Cargo.toml",
                format!("Cargo.toml is not valid UTF-8: {error}"),
            )),
        }
    }
    if let Some(bytes) = files.get("Cargo.lock") {
        match std::str::from_utf8(bytes) {
            Ok(text) => validate_cargo_lock_text(text, diagnostics),
            Err(error) => diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_CARGO_LOCK_UTF8",
                "Cargo.lock",
                format!("Cargo.lock is not valid UTF-8: {error}"),
            )),
        }
    }
    if let Some(bytes) = files.get("LICENSE") {
        match std::str::from_utf8(bytes) {
            Ok(text) => validate_license_text(text, diagnostics),
            Err(error) => diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_LICENSE_UTF8",
                "LICENSE",
                format!("LICENSE is not valid UTF-8: {error}"),
            )),
        }
    }
    if let Some(bytes) = files.get("README.md") {
        match std::str::from_utf8(bytes) {
            Ok(text) => {
                if text.trim().is_empty() {
                    diagnostics.push(SmodDiagnostic::new(
                        "E_SMOD_README_EMPTY",
                        "README.md",
                        "README.md must not be empty",
                    ));
                }
            }
            Err(error) => diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_README_UTF8",
                "README.md",
                format!("README.md is not valid UTF-8: {error}"),
            )),
        }
    }
    if let Some(bytes) = files.get("src/lib.rs")
        && bytes.is_empty()
    {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_LIB_EMPTY",
            "src/lib.rs",
            "src/lib.rs must not be empty",
        ));
    }
    manifest
}

fn validate_manifest_text(
    text: &str,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<SmodManifest> {
    let entries = match parse_toml_subset(text) {
        Ok(entries) => entries,
        Err((line, message)) => {
            diagnostics.push(
                SmodDiagnostic::new(
                    "E_SMOD_MANIFEST_SYNTAX",
                    SMOD_MANIFEST_FILE,
                    format!("sunrise-mod.toml is not valid TOML: {message}"),
                )
                .with_line(line),
            );
            return None;
        }
    };
    let id = required_string(&entries, &[], "id", "E_SMOD_MANIFEST_ID", diagnostics);
    let name = required_string(&entries, &[], "name", "E_SMOD_MANIFEST_NAME", diagnostics);
    let version = required_string(
        &entries,
        &[],
        "version",
        "E_SMOD_MANIFEST_VERSION",
        diagnostics,
    );
    let api = required_string(&entries, &[], "api", "E_SMOD_MANIFEST_API", diagnostics);
    let side = required_string(&entries, &[], "side", "E_SMOD_MANIFEST_SIDE", diagnostics);
    let capabilities_entry = find_entry(&entries, &[], "capabilities");
    let capabilities = match capabilities_entry {
        Some(entry) => match parse_toml_string_array(&entry.raw) {
            Some(values) => Some((values, entry.line)),
            None => {
                diagnostics.push(
                    SmodDiagnostic::new(
                        "E_SMOD_MANIFEST_CAPABILITIES",
                        SMOD_MANIFEST_FILE,
                        "capabilities must be an array of strings",
                    )
                    .with_line(entry.line),
                );
                None
            }
        },
        None => {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_MANIFEST_CAPABILITIES",
                SMOD_MANIFEST_FILE,
                "missing required key capabilities",
            ));
            None
        }
    };
    let game = required_string(
        &entries,
        &["native"],
        "game",
        "E_SMOD_NATIVE_GAME",
        diagnostics,
    );
    let sunrise = required_string(
        &entries,
        &["native"],
        "sunrise",
        "E_SMOD_NATIVE_SUNRISE",
        diagnostics,
    );

    if let Some((id, line)) = &id
        && !valid_manifest_id(id)
    {
        let message = if is_reserved_windows_id(id) {
            format!("manifest id {id:?} is a reserved Windows device name")
        } else {
            format!("manifest id {id:?} must match [a-z0-9_]{{1,64}}")
        };
        diagnostics.push(
            SmodDiagnostic::new("E_SMOD_MANIFEST_ID", SMOD_MANIFEST_FILE, message).with_line(*line),
        );
    }
    if let Some((api, line)) = &api
        && api != SMOD_API_VERSION
    {
        diagnostics.push(
            SmodDiagnostic::new(
                "E_SMOD_API_UNSUPPORTED",
                SMOD_MANIFEST_FILE,
                format!("api must be {SMOD_API_VERSION:?} (found {api:?})"),
            )
            .with_line(*line)
            .with_hint("Set api = \"0.2\"."),
        );
    }
    if let Some((side, line)) = &side
        && side != SMOD_SIDE
    {
        diagnostics.push(
            SmodDiagnostic::new(
                "E_SMOD_SIDE",
                SMOD_MANIFEST_FILE,
                format!("side must be {SMOD_SIDE:?} (found {side:?})"),
            )
            .with_line(*line)
            .with_hint("Set side = \"server\"."),
        );
    }
    if let Some((capabilities, line)) = &capabilities
        && (capabilities.len() != 1
            || capabilities.first().map(String::as_str) != Some("registries"))
    {
        diagnostics.push(
            SmodDiagnostic::new(
                "E_SMOD_CAPABILITIES",
                SMOD_MANIFEST_FILE,
                format!("capabilities must equal [\"registries\"] (found {capabilities:?})"),
            )
            .with_line(*line)
            .with_hint("Set capabilities = [\"registries\"]."),
        );
    }
    if let Some((sunrise, line)) = &sunrise
        && !is_full_revision(sunrise)
    {
        diagnostics.push(
            SmodDiagnostic::new(
                "E_SMOD_NATIVE_SUNRISE",
                SMOD_MANIFEST_FILE,
                format!(
                    "[native] sunrise pin {sunrise:?} must be exactly 40 lowercase hex characters"
                ),
            )
            .with_line(*line),
        );
    }
    let mixins = optional_string(&entries, &["native"], "mixins", diagnostics);
    if let Some((mixins, line)) = &mixins
        && !is_full_revision(mixins)
    {
        diagnostics.push(
            SmodDiagnostic::new(
                "E_SMOD_NATIVE_MIXINS",
                SMOD_MANIFEST_FILE,
                format!(
                    "[native] mixins pin {mixins:?} must be exactly 40 lowercase hex characters"
                ),
            )
            .with_line(*line),
        );
    }
    let license = optional_string(&entries, &[], "license", diagnostics);
    let description = optional_string(&entries, &[], "description", diagnostics);
    let authors = match find_entry(&entries, &[], "authors") {
        Some(entry) => parse_toml_string_array(&entry.raw).map(|values| (values, entry.line)),
        None => None,
    };
    if let Some((authors, line)) = &authors
        && authors.iter().any(|author| author.trim().is_empty())
    {
        diagnostics.push(
            SmodDiagnostic::new(
                "E_SMOD_MANIFEST_AUTHORS",
                SMOD_MANIFEST_FILE,
                "authors entries must not be empty",
            )
            .with_line(*line),
        );
    }

    Some(SmodManifest {
        id: id?.0,
        name: name?.0,
        version: version?.0,
        api: api?.0,
        side: side?.0,
        capabilities: capabilities?.0,
        license: license.map(|value| value.0),
        description: description.map(|value| value.0),
        authors: authors.map(|value| value.0).unwrap_or_default(),
        native: SmodNativeSection {
            game: game?.0,
            sunrise: sunrise?.0,
            mixins: mixins.map(|value| value.0),
        },
    })
}

fn optional_string(
    entries: &[TomlEntry],
    section: &[&str],
    key: &str,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<(String, usize)> {
    let entry = find_entry(entries, section, key)?;
    match parse_toml_string(&entry.raw) {
        Some(value) => Some((value, entry.line)),
        None => {
            diagnostics.push(
                SmodDiagnostic::new(
                    "E_SMOD_MANIFEST_SYNTAX",
                    SMOD_MANIFEST_FILE,
                    format!("{key} must be a string"),
                )
                .with_line(entry.line),
            );
            None
        }
    }
}

fn required_string(
    entries: &[TomlEntry],
    section: &[&str],
    key: &str,
    code: &str,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<(String, usize)> {
    let entry = find_entry(entries, section, key);
    let Some(entry) = entry else {
        diagnostics.push(SmodDiagnostic::new(
            code,
            SMOD_MANIFEST_FILE,
            format!("missing required key {key}"),
        ));
        return None;
    };
    match parse_toml_string(&entry.raw) {
        Some(value) if !value.trim().is_empty() => Some((value, entry.line)),
        Some(_) => {
            diagnostics.push(
                SmodDiagnostic::new(code, SMOD_MANIFEST_FILE, format!("{key} must not be empty"))
                    .with_line(entry.line),
            );
            None
        }
        None => {
            diagnostics.push(
                SmodDiagnostic::new(code, SMOD_MANIFEST_FILE, format!("{key} must be a string"))
                    .with_line(entry.line),
            );
            None
        }
    }
}

fn validate_cargo_toml_text(text: &str, diagnostics: &mut Vec<SmodDiagnostic>) {
    let entries = match parse_toml_subset(text) {
        Ok(entries) => entries,
        Err((line, message)) => {
            diagnostics.push(
                SmodDiagnostic::new(
                    "E_SMOD_CARGO_TOML",
                    "Cargo.toml",
                    format!("Cargo.toml is not valid TOML: {message}"),
                )
                .with_line(line),
            );
            return;
        }
    };
    let package_name = string_entry(
        &entries,
        &["package"],
        "name",
        "E_SMOD_CARGO_NAME",
        diagnostics,
    );
    if let Some((name, _line)) = &package_name {
        if !valid_cargo_name(name) {
            diagnostics.push(SmodDiagnostic::new(
                "E_SMOD_CARGO_NAME",
                "Cargo.toml",
                format!("Cargo package name {name:?} is not valid"),
            ));
        }
    } else {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_CARGO_NAME",
            "Cargo.toml",
            "missing required [package] name",
        ));
    }
    if string_entry(
        &entries,
        &["package"],
        "version",
        "E_SMOD_CARGO_VERSION",
        diagnostics,
    )
    .is_none()
    {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_CARGO_VERSION",
            "Cargo.toml",
            "missing required [package] version",
        ));
    }
    match find_entry(&entries, &["lib"], "crate-type") {
        Some(entry) => {
            let types = parse_toml_string_array(&entry.raw)
                .or_else(|| parse_toml_string(&entry.raw).map(|value| vec![value]));
            let Some(types) = types else {
                diagnostics.push(
                    SmodDiagnostic::new(
                        "E_SMOD_CARGO_CDYLIB",
                        "Cargo.toml",
                        "[lib] crate-type must be a string or array of strings",
                    )
                    .with_line(entry.line),
                );
                return;
            };
            if !types.iter().any(|value| value == "cdylib") {
                diagnostics.push(
                    SmodDiagnostic::new(
                        "E_SMOD_CARGO_CDYLIB",
                        "Cargo.toml",
                        "[lib] crate-type must include \"cdylib\"",
                    )
                    .with_line(entry.line),
                );
            }
        }
        None => diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_CARGO_CDYLIB",
            "Cargo.toml",
            "missing [lib] crate-type including \"cdylib\"",
        )),
    }
}

/// What a `Cargo.toml` says about building the plugin for the source harness.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CargoPluginInfo {
    pub package_name: String,
    pub crate_ident: String,
    pub version: String,
    pub crate_types: Vec<String>,
}

/// Parse the plugin crate name/lib shape and refuse cdylib-only crates that cannot be linked.
pub fn parse_cargo_plugin_info(text: &str) -> Result<CargoPluginInfo, Vec<SmodDiagnostic>> {
    let mut diagnostics = Vec::new();
    let entries = match parse_toml_subset(text) {
        Ok(entries) => entries,
        Err((line, message)) => {
            return Err(vec![
                SmodDiagnostic::new(
                    "E_SMOD_CARGO_TOML",
                    "Cargo.toml",
                    format!("Cargo.toml is not valid TOML: {message}"),
                )
                .with_line(line),
            ]);
        }
    };
    let package_name = string_entry(
        &entries,
        &["package"],
        "name",
        "E_SMOD_CARGO_NAME",
        &mut diagnostics,
    );
    let version = string_entry(
        &entries,
        &["package"],
        "version",
        "E_SMOD_CARGO_VERSION",
        &mut diagnostics,
    );
    let lib_name = string_entry(
        &entries,
        &["lib"],
        "name",
        "E_SMOD_CARGO_LIB_NAME",
        &mut diagnostics,
    );
    let crate_types = match find_entry(&entries, &["lib"], "crate-type") {
        Some(entry) => {
            let parsed = parse_toml_string_array(&entry.raw)
                .or_else(|| parse_toml_string(&entry.raw).map(|value| vec![value]));
            match parsed {
                Some(types) => types,
                None => {
                    diagnostics.push(
                        SmodDiagnostic::new(
                            "E_SMOD_CARGO_TOML",
                            "Cargo.toml",
                            "crate-type must be a string or array of strings",
                        )
                        .with_line(entry.line),
                    );
                    Vec::new()
                }
            }
        }
        None => Vec::new(),
    };
    if crate_types.iter().any(|value| value == "cdylib")
        && !crate_types
            .iter()
            .any(|value| value == "rlib" || value == "lib")
    {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_PREBUILT_CDYLIB_ONLY",
            "Cargo.toml",
            format!(
                "plugin crate-type {:?} is cdylib-only and cannot be linked into a source-build bridge harness",
                crate_types
            ),
        )
        .with_hint("Set [lib] crate-type = [\"cdylib\", \"rlib\"] so the bridge harness can import the plugin crate."));
    }
    let package_name = package_name.map(|value| value.0);
    let version = version
        .map(|value| value.0)
        .unwrap_or_else(|| "0.0.0".to_owned());
    let crate_ident = match lib_name {
        Some((name, _)) => name.replace('-', "_"),
        None => package_name
            .as_deref()
            .unwrap_or("plugin")
            .replace('-', "_"),
    };
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let package_name = package_name.ok_or_else(|| {
        vec![SmodDiagnostic::new(
            "E_SMOD_CARGO_NAME",
            "Cargo.toml",
            "missing required [package] name",
        )]
    })?;
    Ok(CargoPluginInfo {
        package_name,
        crate_ident,
        version,
        crate_types,
    })
}

fn validate_cargo_lock_text(text: &str, diagnostics: &mut Vec<SmodDiagnostic>) {
    if text.trim().is_empty() {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_CARGO_LOCK_EMPTY",
            "Cargo.lock",
            "Cargo.lock is empty",
        ));
        return;
    }
    let has_package = text.lines().any(|line| line.trim() == "[[package]]");
    let has_sdk = text.lines().any(|line| {
        line.trim()
            .strip_prefix("name = ")
            .and_then(|value| parse_toml_string(value.trim()))
            .is_some_and(|name| name == "sunrise-plugin-sdk")
    });
    if !has_package {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_CARGO_LOCK",
            "Cargo.lock",
            "Cargo.lock contains no [[package]] entries",
        ));
    } else if !has_sdk {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_CARGO_LOCK_SDK_MISSING",
            "Cargo.lock",
            "Cargo.lock does not pin sunrise-plugin-sdk",
        ));
    }
}

fn validate_license_text(text: &str, diagnostics: &mut Vec<SmodDiagnostic>) {
    let non_whitespace = text.chars().filter(|ch| !ch.is_whitespace()).count();
    let lower = text.to_lowercase();
    if non_whitespace < 32 {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_LICENSE_INVALID",
            "LICENSE",
            format!(
                "LICENSE is too short ({non_whitespace} non-whitespace characters; at least 32 required)"
            ),
        ));
    } else if ["todo", "tbd", "placeholder"]
        .iter()
        .any(|marker| lower.contains(marker))
    {
        diagnostics.push(SmodDiagnostic::new(
            "E_SMOD_LICENSE_PLACEHOLDER",
            "LICENSE",
            "LICENSE contains placeholder text instead of a license",
        ));
    }
}

fn valid_manifest_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
        && !is_reserved_windows_id(id)
}

fn is_reserved_windows_id(id: &str) -> bool {
    let stem = id.split('.').next().unwrap_or(id);
    matches!(
        stem,
        "con"
            | "prn"
            | "aux"
            | "nul"
            | "com1"
            | "com2"
            | "com3"
            | "com4"
            | "com5"
            | "com6"
            | "com7"
            | "com8"
            | "com9"
            | "lpt1"
            | "lpt2"
            | "lpt3"
            | "lpt4"
            | "lpt5"
            | "lpt6"
            | "lpt7"
            | "lpt8"
            | "lpt9"
    )
}

fn valid_cargo_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphabetic()
        && name.len() <= 64
        && chars.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-')
}

fn is_full_revision(value: &str) -> bool {
    value.len() == 40
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn string_entry(
    entries: &[TomlEntry],
    section: &[&str],
    key: &str,
    code: &str,
    diagnostics: &mut Vec<SmodDiagnostic>,
) -> Option<(String, usize)> {
    let entry = find_entry(entries, section, key)?;
    match parse_toml_string(&entry.raw) {
        Some(value) if !value.trim().is_empty() => Some((value, entry.line)),
        Some(_) => {
            diagnostics.push(
                SmodDiagnostic::new(code, "Cargo.toml", format!("{key} must not be empty"))
                    .with_line(entry.line),
            );
            None
        }
        None => {
            diagnostics.push(
                SmodDiagnostic::new(code, "Cargo.toml", format!("{key} must be a string"))
                    .with_line(entry.line),
            );
            None
        }
    }
}

#[derive(Clone, Debug)]
struct TomlEntry {
    section: Vec<String>,
    key: String,
    raw: String,
    line: usize,
}

fn find_entry<'a>(entries: &'a [TomlEntry], section: &[&str], key: &str) -> Option<&'a TomlEntry> {
    entries
        .iter()
        .rev()
        .find(|entry| entry.key == key && entry.section == section)
}

fn parse_toml_subset(text: &str) -> Result<Vec<TomlEntry>, (usize, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut entries = Vec::new();
    let mut section: Vec<String> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let line_number = index + 1;
        let cleaned = strip_toml_comment(lines[index]);
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            index += 1;
            continue;
        }
        if trimmed.starts_with("[[") {
            return Err((line_number, "array tables are not supported".to_owned()));
        }
        if trimmed.starts_with('[') {
            let Some(end) = trimmed.find(']') else {
                return Err((line_number, "unterminated table header".to_owned()));
            };
            let inner = trimmed[1..end].trim();
            if inner.is_empty() {
                return Err((line_number, "empty table header".to_owned()));
            }
            section = split_dotted_key(inner).map_err(|message| (line_number, message))?;
            index += 1;
            continue;
        }
        let Some(eq) = find_unquoted(trimmed, '=') else {
            return Err((line_number, "expected key = value".to_owned()));
        };
        let key_text = trimmed[..eq].trim();
        let key_parts = split_dotted_key(key_text).map_err(|message| (line_number, message))?;
        if key_parts.is_empty() {
            return Err((line_number, "empty key".to_owned()));
        }
        let mut raw = trimmed[eq + 1..].trim().to_owned();
        while !toml_value_complete(&raw) {
            index += 1;
            if index >= lines.len() {
                return Err((line_number, "unterminated value".to_owned()));
            }
            raw.push('\n');
            raw.push_str(strip_toml_comment(lines[index]).trim());
        }
        if raw.is_empty() {
            return Err((line_number, format!("missing value for key {key_text}")));
        }
        let mut entry_section = section.clone();
        let key = key_parts.last().cloned().unwrap_or_default();
        entry_section.extend(key_parts[..key_parts.len() - 1].iter().cloned());
        entries.push(TomlEntry {
            section: entry_section,
            key,
            raw,
            line: line_number,
        });
        index += 1;
    }
    Ok(entries)
}

fn strip_toml_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if active == b'"' && byte == b'\\' && !escaped {
                escaped = true;
                index += 1;
                continue;
            }
            if byte == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == b'#' {
            return &line[..index];
        }
        index += 1;
    }
    line
}

fn find_unquoted(text: &str, needle: char) -> Option<usize> {
    let bytes = text.as_bytes();
    let target = needle as u8;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if active == b'"' && byte == b'\\' && !escaped {
                escaped = true;
                index += 1;
                continue;
            }
            if byte == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else if byte == b'"' || byte == b'\'' {
            quote = Some(byte);
        } else if byte == target {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn split_dotted_key(key: &str) -> Result<Vec<String>, String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in key.chars() {
        if let Some(active) = quote {
            if active == '"' && ch == '\\' && !escaped {
                escaped = true;
                current.push(ch);
                continue;
            }
            if ch == active && !escaped {
                quote = None;
            } else if escaped {
                escaped = false;
                current.push(ch);
            } else if ch != active {
                current.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '.' {
            let part = current.trim().to_owned();
            if part.is_empty() {
                return Err("empty dotted key segment".to_owned());
            }
            parts.push(part);
            current.clear();
        } else {
            current.push(ch);
        }
    }
    if quote.is_some() {
        return Err("unterminated quoted key".to_owned());
    }
    let part = current.trim().to_owned();
    if part.is_empty() {
        return Err("empty key segment".to_owned());
    }
    parts.push(part);
    Ok(parts)
}

fn toml_value_complete(value: &str) -> bool {
    if value.starts_with("\"\"\"") || value.starts_with("'''") {
        return value.len() >= 6
            && ((value.starts_with("\"\"\"") && value.ends_with("\"\"\""))
                || (value.starts_with("'''") && value.ends_with("'''")));
    }
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for byte in value.bytes() {
        if let Some(active) = quote {
            if active == b'"' && byte == b'\\' && !escaped {
                escaped = true;
                continue;
            }
            if byte == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else {
            match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'[' | b'{' => depth += 1,
                b']' | b'}' => depth -= 1,
                _ => {}
            }
        }
    }
    quote.is_none() && depth <= 0
}

fn parse_toml_string(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
    {
        return unescape_basic_string(inner);
    }
    if let Some(inner) = trimmed
        .strip_prefix('\'')
        .and_then(|value| value.strip_suffix('\''))
    {
        return Some(inner.to_owned());
    }
    None
}

fn unescape_basic_string(inner: &str) -> Option<String> {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        let escaped = chars.next()?;
        match escaped {
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            't' => out.push('\t'),
            '\\' => out.push('\\'),
            '"' => out.push('"'),
            'b' => out.push('\u{0008}'),
            'f' => out.push('\u{000c}'),
            'u' => {
                let mut hex = String::new();
                for _ in 0..4 {
                    hex.push(chars.next()?);
                }
                let code = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(code)?);
            }
            'U' => {
                let mut hex = String::new();
                for _ in 0..8 {
                    hex.push(chars.next()?);
                }
                let code = u32::from_str_radix(&hex, 16).ok()?;
                out.push(char::from_u32(code)?);
            }
            other => out.push(other),
        }
    }
    Some(out)
}

fn parse_toml_string_array(raw: &str) -> Option<Vec<String>> {
    let trimmed = raw.trim();
    let inner = trimmed.strip_prefix('[')?.strip_suffix(']')?;
    let mut values = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut has_token = false;
    for ch in inner.chars() {
        if let Some(active) = quote {
            current.push(ch);
            if active == '"' && ch == '\\' && !escaped {
                escaped = true;
                continue;
            }
            if ch == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else if ch == '"' || ch == '\'' {
            quote = Some(ch);
            has_token = true;
            current.push(ch);
        } else if ch == ',' {
            let token = current.trim();
            if !token.is_empty() {
                values.push(parse_toml_string(token)?);
            }
            current.clear();
            has_token = false;
        } else if ch == '#' {
            return None;
        } else if !ch.is_whitespace() {
            has_token = true;
            current.push(ch);
        }
    }
    if quote.is_some() {
        return None;
    }
    let token = current.trim();
    if !token.is_empty() {
        values.push(parse_toml_string(token)?);
    } else if has_token {
        return None;
    }
    Some(values)
}

fn inflate_deflate(input: &[u8], expected_size: usize) -> Result<Vec<u8>, String> {
    let mut reader = BitReader::new(input);
    let mut output = Vec::with_capacity(expected_size.min(64 * 1024));
    loop {
        let final_block = reader.bits(1)? == 1;
        let block_type = reader.bits(2)?;
        match block_type {
            0 => {
                reader.align_to_byte();
                let len = reader.read_u16_aligned()? as usize;
                let nlen = reader.read_u16_aligned()? as usize;
                if len != (!nlen & 0xffff) {
                    return Err("stored block length check failed".to_owned());
                }
                let bytes = reader.take_aligned(len)?;
                push_bounded(&mut output, bytes, expected_size)?;
            }
            1 => {
                let (lit, dist) = fixed_huffman_tables()?;
                inflate_huffman_block(&mut reader, &lit, &dist, &mut output, expected_size)?;
            }
            2 => {
                let (lit, dist) = dynamic_huffman_tables(&mut reader)?;
                inflate_huffman_block(&mut reader, &lit, &dist, &mut output, expected_size)?;
            }
            _ => return Err("invalid deflate block type 3".to_owned()),
        }
        if final_block {
            break;
        }
    }
    Ok(output)
}

fn push_bounded(output: &mut Vec<u8>, bytes: &[u8], expected_size: usize) -> Result<(), String> {
    if output.len().saturating_add(bytes.len()) > expected_size {
        return Err("deflate stream expands past declared size".to_owned());
    }
    output.extend_from_slice(bytes);
    Ok(())
}

struct BitReader<'a> {
    data: &'a [u8],
    byte: usize,
    bit: u8,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            byte: 0,
            bit: 0,
        }
    }

    fn bit(&mut self) -> Result<u32, String> {
        let Some(&byte) = self.data.get(self.byte) else {
            return Err("unexpected end of deflate stream".to_owned());
        };
        let value = ((byte >> self.bit) & 1) as u32;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.byte += 1;
        }
        Ok(value)
    }

    fn bits(&mut self, count: u32) -> Result<u32, String> {
        let mut value = 0u32;
        for shift in 0..count {
            value |= self.bit()? << shift;
        }
        Ok(value)
    }

    fn align_to_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.byte += 1;
        }
    }

    fn read_u16_aligned(&mut self) -> Result<u16, String> {
        let low = *self
            .data
            .get(self.byte)
            .ok_or_else(|| "unexpected end of stored block".to_owned())? as u16;
        let high = *self
            .data
            .get(self.byte + 1)
            .ok_or_else(|| "unexpected end of stored block".to_owned())? as u16;
        self.byte += 2;
        Ok(low | (high << 8))
    }

    fn take_aligned(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .byte
            .checked_add(len)
            .ok_or_else(|| "stored block length overflow".to_owned())?;
        let slice = self
            .data
            .get(self.byte..end)
            .ok_or_else(|| "unexpected end of stored block data".to_owned())?;
        self.byte = end;
        Ok(slice)
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn from_lengths(lengths: &[u8]) -> Result<Self, String> {
        let mut counts = [0u16; 16];
        for &length in lengths {
            if length > 15 {
                return Err("Huffman code length exceeds 15 bits".to_owned());
            }
            if length > 0 {
                counts[length as usize] += 1;
            }
        }
        let mut offsets = [0u16; 16];
        let mut total = 0u16;
        for len in 1..=15 {
            offsets[len] = total;
            total = total
                .checked_add(counts[len])
                .ok_or_else(|| "Huffman table overflow".to_owned())?;
        }
        if total == 0 {
            return Ok(Self {
                counts,
                symbols: Vec::new(),
            });
        }
        let mut symbols = vec![0u16; total as usize];
        for (symbol, &length) in lengths.iter().enumerate() {
            if length != 0 {
                let slot = &mut offsets[length as usize];
                symbols[*slot as usize] = symbol as u16;
                *slot += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader<'_>) -> Result<u16, String> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        for len in 1..=15 {
            code |= reader.bit()? as i32;
            let count = self.counts[len] as i32;
            if code - count < first {
                let symbol_index = index + (code - first);
                return self
                    .symbols
                    .get(symbol_index as usize)
                    .copied()
                    .ok_or_else(|| "Huffman symbol index out of range".to_owned());
            }
            index += count;
            first += count;
            first <<= 1;
            code <<= 1;
        }
        Err("invalid Huffman code".to_owned())
    }
}

fn fixed_huffman_tables() -> Result<(Huffman, Huffman), String> {
    let mut lit_lengths = vec![0u8; 288];
    for (symbol, slot) in lit_lengths.iter_mut().enumerate() {
        *slot = match symbol {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    let lit = Huffman::from_lengths(&lit_lengths)?;
    let dist = Huffman::from_lengths(&[5u8; 32])?;
    Ok((lit, dist))
}

fn dynamic_huffman_tables(reader: &mut BitReader<'_>) -> Result<(Huffman, Huffman), String> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let lit_count = reader.bits(5)? as usize + 257;
    let dist_count = reader.bits(5)? as usize + 1;
    let code_count = reader.bits(4)? as usize + 4;
    if lit_count > 286 || dist_count > 30 {
        return Err("dynamic Huffman table header out of range".to_owned());
    }
    let mut code_lengths = [0u8; 19];
    for &index in ORDER.iter().take(code_count) {
        code_lengths[index] = reader.bits(3)? as u8;
    }
    let code_table = Huffman::from_lengths(&code_lengths)?;
    let total = lit_count + dist_count;
    let mut lengths = Vec::with_capacity(total);
    while lengths.len() < total {
        let symbol = code_table.decode(reader)?;
        match symbol {
            0..=15 => lengths.push(symbol as u8),
            16 => {
                let previous = *lengths
                    .last()
                    .ok_or_else(|| "repeat code with no previous length".to_owned())?;
                let repeat = reader.bits(2)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err("code length repeat overflows table".to_owned());
                }
                for _ in 0..repeat {
                    lengths.push(previous);
                }
            }
            17 => {
                let repeat = reader.bits(3)? as usize + 3;
                if lengths.len() + repeat > total {
                    return Err("zero length repeat overflows table".to_owned());
                }
                let new_len = lengths.len() + repeat;
                lengths.resize(new_len, 0);
            }
            18 => {
                let repeat = reader.bits(7)? as usize + 11;
                if lengths.len() + repeat > total {
                    return Err("zero length repeat overflows table".to_owned());
                }
                let new_len = lengths.len() + repeat;
                lengths.resize(new_len, 0);
            }
            _ => return Err("invalid Huffman code length symbol".to_owned()),
        }
    }
    let lit_lengths = &lengths[..lit_count];
    let dist_lengths = &lengths[lit_count..];
    if lit_lengths.get(256).copied().unwrap_or(0) == 0 {
        return Err("literal Huffman table has no end-of-block symbol".to_owned());
    }
    let lit = Huffman::from_lengths(lit_lengths)?;
    let dist = Huffman::from_lengths(dist_lengths)?;
    Ok((lit, dist))
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn inflate_huffman_block(
    reader: &mut BitReader<'_>,
    lit: &Huffman,
    dist: &Huffman,
    output: &mut Vec<u8>,
    expected_size: usize,
) -> Result<(), String> {
    loop {
        let symbol = lit.decode(reader)?;
        match symbol {
            0..=255 => {
                if output.len() >= expected_size {
                    return Err("deflate stream expands past declared size".to_owned());
                }
                output.push(symbol as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let index = (symbol - 257) as usize;
                let length =
                    LENGTH_BASE[index] as usize + reader.bits(LENGTH_EXTRA[index] as u32)? as usize;
                let dist_symbol = dist.decode(reader)? as usize;
                let Some(base) = DIST_BASE.get(dist_symbol).copied() else {
                    return Err("invalid deflate distance symbol".to_owned());
                };
                let distance =
                    base as usize + reader.bits(DIST_EXTRA[dist_symbol] as u32)? as usize;
                if distance == 0 || distance > output.len() {
                    return Err("deflate match distance past start of output".to_owned());
                }
                if output.len().saturating_add(length) > expected_size {
                    return Err("deflate stream expands past declared size".to_owned());
                }
                for _ in 0..length {
                    let byte = output[output.len() - distance];
                    output.push(byte);
                }
            }
            _ => return Err("invalid deflate literal/length symbol".to_owned()),
        }
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Helper for callers that need to resolve a manifest API version check without re-parsing.
pub fn is_supported_smod_api(api: &str) -> bool {
    api == SMOD_API_VERSION
}

/// Resolve a `path = "..."` dependency from `[dependencies]` in a Cargo.toml string.
pub fn cargo_dependency_path(text: &str, dependency: &str) -> Option<String> {
    cargo_dependency_fields(text, dependency)?
        .into_iter()
        .find(|(key, _)| key == "path")
        .map(|(_, value)| value)
}

/// Resolve the inline fields of a dependency declared under `[dependencies]`.
pub fn cargo_dependency_fields(text: &str, dependency: &str) -> Option<Vec<(String, String)>> {
    let entries = parse_toml_subset(text).ok()?;
    if let Some(entry) = entries
        .iter()
        .rev()
        .find(|entry| entry.section == ["dependencies"] && entry.key == dependency)
    {
        let trimmed = entry.raw.trim();
        let inner = trimmed.strip_prefix('{')?.strip_suffix('}')?;
        let mut fields = Vec::new();
        for field in split_inline_fields(inner) {
            let eq = find_unquoted(field, '=')?;
            let key = field[..eq].trim().to_owned();
            let value = parse_toml_string(field[eq + 1..].trim())?;
            fields.push((key, value));
        }
        return Some(fields);
    }
    let mut fields = Vec::new();
    for entry in entries.iter().rev() {
        if entry.section == ["dependencies", dependency] {
            let value = parse_toml_string(&entry.raw)?;
            fields.push((entry.key.clone(), value));
        }
    }
    if fields.is_empty() {
        None
    } else {
        Some(fields)
    }
}

fn split_inline_fields(inner: &str) -> Vec<&str> {
    let bytes = inner.as_bytes();
    let mut fields = Vec::new();
    let mut start = 0;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut depth = 0i32;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(active) = quote {
            if active == b'"' && byte == b'\\' && !escaped {
                escaped = true;
                index += 1;
                continue;
            }
            if byte == active && !escaped {
                quote = None;
            }
            escaped = false;
        } else {
            match byte {
                b'"' | b'\'' => quote = Some(byte),
                b'[' | b'{' => depth += 1,
                b']' | b'}' => depth -= 1,
                b',' if depth == 0 => {
                    fields.push(inner[start..index].trim());
                    start = index + 1;
                }
                _ => {}
            }
        }
        index += 1;
    }
    let tail = inner[start..].trim();
    if !tail.is_empty() {
        fields.push(tail);
    }
    fields
}

/// Convert a validated archive manifest to a required source file map key name.
pub fn required_smod_files() -> &'static [&'static str] {
    &REQUIRED_FILES
}
