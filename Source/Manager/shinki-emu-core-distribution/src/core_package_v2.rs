//! Host-owned standalone installation records. The ZIP provides the runtime
//! declaration and payload; the caller supplies the source selected by the host.
//! A receipt records the host's decision inside its private install storage.
//! Its digests bind bytes to that decision; they do not authenticate a publisher.
use super::*;
use shinki_emu_metadata::{
    CORE_PACKAGE_V2_SCHEMA, CoreIdentity, CoreImplementation, RuntimeDescriptor, RuntimeRelease,
    canonical_core_source, is_core_id, target_platform, validate_core_version,
};
use std::{
    cmp::Ordering,
    io::{Seek, SeekFrom},
    sync::Mutex,
};

pub const INSTALL_RECEIPT: &str = "install-receipt.json";
const RECEIPT_SCHEMA: &str = "shinki.emu.core_install.v1";
const MANIFEST_ERROR: &str = "SHINKI_EMU_CORE_PACKAGE_MANIFEST";
const RECEIPT_ERROR: &str = "SHINKI_EMU_CORE_INSTALL_RECEIPT";
const COLLISION: &str = "SHINKI_EMU_CORE_INSTALL_COLLISION";
const REPLACE_REQUIRED: &str = "SHINKI_EMU_CORE_INSTALL_REPLACE_REQUIRED";
const NOT_NEWER: &str = "SHINKI_EMU_CORE_INSTALL_NOT_NEWER";
const COPY_ERROR: &str = "SHINKI_EMU_CORE_INSTALL_COPY";
const PENDING_ERROR: &str = "SHINKI_EMU_CORE_PENDING_APPLY";
const SOURCE_ERROR: &str = "SHINKI_EMU_CORE_INSTALL_SOURCE";
// Stage, remove, cancel and startup promotion may run on different Manager threads.
static INSTALL_LOCK: Mutex<()> = Mutex::new(());

pub fn lock_install() -> std::sync::MutexGuard<'static, ()> {
    INSTALL_LOCK.lock().expect("core install lock poisoned")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreManifestV2 {
    pub schema: String,
    pub plugin_id: String,
    pub library: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<CoreIdentity>,
    pub abi: String,
    pub files: Vec<CoreFile>,
    pub runtime: RuntimeDescriptor,
}

impl CoreManifestV2 {
    pub fn known_implementations(&self) -> impl Iterator<Item = &CoreImplementation> {
        self.runtime
            .implementations
            .iter()
            .filter(|implementation| {
                shinki_emu_probe::engine_families::label(&implementation.family_id).is_some()
            })
    }

    fn validate(&self) -> Result<String, String> {
        if self.schema != CORE_PACKAGE_V2_SCHEMA
            || !is_core_id(&self.plugin_id)
            || validate_core_version(&self.version, self.identity.as_ref()).is_err()
            || self.runtime.validate().is_err()
            || self.library.contains(['/', '\\'])
            || !target::is_packaged_library(&self.library)
            || self.files.len() >= MAX_PACKAGE_ENTRIES
        {
            return Err(MANIFEST_ERROR.into());
        }
        if self.abi != INDEPENDENT_FAMILY_ABI_FINGERPRINT {
            return Err("SHINKI_EMU_CORE_PACKAGE_ABI".into());
        }
        if self.runtime.target != env!("SHINKI_EMU_BUILD_TARGET")
            && !(cfg!(target_arch = "wasm32") && self.runtime.target == "wasm32-unknown-emscripten")
        {
            return Err(format!(
                "SHINKI_EMU_CORE_PACKAGE_TARGET: {}",
                self.runtime.target
            ));
        }
        if self.known_implementations().next().is_none() {
            return Err("SHINKI_EMU_CORE_PACKAGE_UNKNOWN_FAMILY".into());
        }
        let stem = library_stem(Path::new(&self.library));
        if !valid_slot(&stem) {
            return Err("SHINKI_EMU_CORE_INSTALL_NAME".into());
        }
        let mut paths = PathTable::default();
        let mut library_found = false;
        for file in &self.files {
            paths.insert(&file.path, false, false)?;
            if !is_digest(&file.sha256) {
                return Err(MANIFEST_ERROR.into());
            }
            if file.path == self.library {
                library_found = true;
            } else if target::is_packaged_library(&file.path) {
                return Err(MANIFEST_ERROR.into());
            }
        }
        if paths.0.len() + 2 > MAX_PACKAGE_ENTRIES {
            return Err("SHINKI_EMU_CORE_PACKAGE_BOUNDS".into());
        }
        if !library_found {
            return Err(MANIFEST_ERROR.into());
        }
        Ok(stem)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum InstallSource {
    Local,
    Official,
    ThirdParty(String),
}

impl InstallSource {
    pub fn third_party(root: &str) -> Result<Self, String> {
        let url = canonical_core_source(root).map_err(|_| SOURCE_ERROR)?;
        if url.as_str() == shinki_emu_metadata::OFFICIAL_CORE_REPOSITORY {
            return Err(SOURCE_ERROR.into());
        }
        Ok(Self::ThirdParty(url.to_string()))
    }

    fn validate(&self) -> Result<(), String> {
        if let Self::ThirdParty(root) = self
            && Self::third_party(root)?.ne(self)
        {
            return Err(SOURCE_ERROR.into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallIntent {
    /// New install, exact retry, or a forward update from the current source.
    Install,
    /// Ordinary local import of the exact ZIP inspected by the caller.
    InstallPreviewed(String),
    /// Explicit consent to change source or replace the bytes of a local import.
    Replace(ReplacementConsent),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReplacementConsent {
    archive_sha256: String,
    installed: Option<Box<InstallReceipt>>,
    pending: Option<Box<InstallReceipt>>,
}

impl ReplacementConsent {
    pub fn new(
        archive_sha256: &str,
        installed: Option<&InstallReceipt>,
        pending: Option<&InstallReceipt>,
    ) -> Self {
        Self {
            archive_sha256: archive_sha256.into(),
            installed: installed.cloned().map(Box::new),
            pending: pending.cloned().map(Box::new),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallReceipt {
    schema: String,
    pub source: InstallSource,
    pub plugin_id: String,
    pub version: String,
    pub archive_sha256: String,
    pub stem: String,
    pub manifest_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaces: Option<ApprovedReplacement>,
}

impl InstallReceipt {
    /// Check the live receipt bound to this pending action. The caller must
    /// separately match the pending source and archive it wants to retry.
    pub fn is_authorized_against(&self, installed: Option<&InstallReceipt>) -> bool {
        match (&self.replaces, installed) {
            (None, None) => true,
            (Some(previous), Some(installed)) => {
                previous.stem == installed.stem
                    && previous.source == installed.source
                    && previous.archive_sha256 == installed.archive_sha256
                    && previous.manifest_sha256 == installed.manifest_sha256
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ApprovedReplacement {
    stem: String,
    source: InstallSource,
    archive_sha256: String,
    manifest_sha256: String,
}

impl From<&InstallReceipt> for ApprovedReplacement {
    fn from(receipt: &InstallReceipt) -> Self {
        Self {
            stem: receipt.stem.clone(),
            source: receipt.source.clone(),
            archive_sha256: receipt.archive_sha256.clone(),
            manifest_sha256: receipt.manifest_sha256.clone(),
        }
    }
}

#[derive(Debug)]
pub struct CorePackageV2 {
    pub manifest: CoreManifestV2,
    pub receipt: InstallReceipt,
}

#[derive(Debug, Clone, Copy)]
pub struct ExpectedReleaseV2<'a> {
    pub plugin_id: &'a str,
    pub version: &'a str,
    pub identity: Option<&'a CoreIdentity>,
    pub runtime: &'a RuntimeDescriptor,
    pub sha256: &'a str,
    pub size: u64,
}

impl<'a> From<&'a RuntimeRelease> for ExpectedReleaseV2<'a> {
    fn from(release: &'a RuntimeRelease) -> Self {
        Self {
            plugin_id: &release.plugin_id,
            version: &release.version,
            identity: release.identity.as_ref(),
            runtime: &release.runtime,
            sha256: &release.sha256,
            size: release.size,
        }
    }
}

fn is_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn standalone() -> Result<(), String> {
    if cfg!(target_os = "ios")
        || cfg!(target_env = "ohos")
        || target_platform(env!("SHINKI_EMU_BUILD_TARGET")).is_none()
    {
        return Err("SHINKI_EMU_CORE_UNSUPPORTED_TARGET".into());
    }
    Ok(())
}

fn valid_slot(stem: &str) -> bool {
    stem == stem.to_ascii_lowercase()
        && is_stem(stem)
        && !stem.ends_with('.')
        && !stem.ends_with(OLD_SUFFIX)
        && !stem.ends_with(REMOVE_SUFFIX)
        && !is_dos_device(stem)
}

// Track parents too: `Assets/x` and `assets/y` must not merge on some hosts.
#[derive(Default)]
struct PathTable(BTreeMap<String, (String, bool, bool)>);

impl PathTable {
    fn insert(&mut self, path: &str, directory: bool, archive: bool) -> Result<(), String> {
        const PATH_ERROR: &str = "SHINKI_EMU_CORE_PACKAGE_PATH";
        portable_path(path)?;
        let root = path.split('/').next().expect("nonempty package path");
        if root.eq_ignore_ascii_case(INSTALL_RECEIPT) {
            return Err(RECEIPT_ERROR.into());
        }
        if root.eq_ignore_ascii_case(CORE_MANIFEST)
            && !(archive && path == CORE_MANIFEST && !directory)
            || root.eq_ignore_ascii_case(PRODUCT_SOURCE_COMMIT)
                && (path != PRODUCT_SOURCE_COMMIT || directory)
        {
            return Err(PATH_ERROR.into());
        }
        let mut end = 0;
        for part in path.split('/') {
            if part.ends_with(['.', ' '])
                || part.contains(['<', '>', '"', '|', '?', '*'])
                || is_dos_device(part)
            {
                return Err(PATH_ERROR.into());
            }
            end += part.len();
            let prefix = &path[..end];
            let leaf = end == path.len();
            let folder = !leaf || directory;
            let previous = self
                .0
                .entry(prefix.to_lowercase())
                .or_insert_with(|| (prefix.to_owned(), folder, false));
            if previous.0 != prefix || previous.1 != folder || leaf && previous.2 {
                return Err("SHINKI_EMU_CORE_PACKAGE_DUPLICATE".into());
            }
            previous.2 |= leaf;
            end += 1;
        }
        if self.0.len() > MAX_PACKAGE_ENTRIES {
            return Err("SHINKI_EMU_CORE_PACKAGE_BOUNDS".into());
        }
        Ok(())
    }
}

fn is_dos_device(part: &str) -> bool {
    let base = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || base
            .strip_prefix("COM")
            .or_else(|| base.strip_prefix("LPT"))
            .is_some_and(|n| {
                matches!(
                    n,
                    "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
}

#[derive(Debug)]
pub struct LocalPackagePreview {
    pub manifest: CoreManifestV2,
    pub archive_sha256: String,
}

/// Inspect the same bounded manifest and archive identity used at install time.
/// This does not write a receipt, publish pending work or load the library.
pub fn preview_local_package_v2(
    archive: &Path,
    cores: &Path,
) -> Result<LocalPackagePreview, String> {
    standalone()?;
    let PreparedArchive {
        manifest,
        archive_sha256,
        ..
    } = prepare_archive(archive, &cores.join(PENDING), None)?;
    Ok(LocalPackagePreview {
        manifest,
        archive_sha256,
    })
}

struct PreparedArchive {
    zip: PackageArchive,
    entries: ZipEntries,
    manifest_bytes: Vec<u8>,
    manifest: CoreManifestV2,
    archive_sha256: String,
    stem: String,
}

fn prepare_archive(
    archive: &Path,
    pending: &Path,
    expected: Option<ExpectedReleaseV2<'_>>,
) -> Result<PreparedArchive, String> {
    const READ_ERROR: &str = "SHINKI_EMU_CORE_PACKAGE_READ";
    if !fs::metadata(archive)
        .map_err(io_error(READ_ERROR))?
        .is_file()
    {
        return Err(READ_ERROR.into());
    }
    let input = fs::File::open(archive).map_err(io_error(READ_ERROR))?;
    if !input.metadata().map_err(io_error(READ_ERROR))?.is_file() {
        return Err(READ_ERROR.into());
    }
    let snapshot = {
        let _lock = lock_install();
        check_directory_if_present(pending.parent().expect("pending parent"))?;
        check_directory_if_present(pending)?;
        require_no_journal(pending)?;
        fs::create_dir_all(pending).map_err(io_error(COPY_ERROR))?;
        tempfile::tempfile_in(pending).map_err(io_error(COPY_ERROR))?
    };
    // Parse the same private snapshot we hash, even if a selected ZIP is
    // changed in place after opening it.
    let (mut snapshot, archive_sha256, size) = snapshot_archive(input, snapshot)?;
    if expected.is_some_and(|release| release.size != size || release.sha256 != archive_sha256) {
        return Err("SHINKI_EMU_CORE_PACKAGE_HASH_MISMATCH: archive".into());
    }
    snapshot
        .seek(SeekFrom::Start(0))
        .map_err(io_error(COPY_ERROR))?;
    let (zip, entries, manifest_bytes, manifest, stem) = read_archive(snapshot, size, expected)?;
    Ok(PreparedArchive {
        zip,
        entries,
        manifest_bytes,
        manifest,
        archive_sha256,
        stem,
    })
}

/// Stage an explicit import or a checked catalog download. Only a caller that
/// already applied the source's network policy may supply remote release data.
pub fn stage_package_v2(
    archive: &Path,
    cores: &Path,
    source: InstallSource,
    intent: InstallIntent,
    expected: Option<ExpectedReleaseV2<'_>>,
) -> Result<CorePackageV2, String> {
    standalone()?;
    source.validate()?;
    if (source == InstallSource::Local) != expected.is_none() {
        return Err(SOURCE_ERROR.into());
    }
    let pending = cores.join(PENDING);
    let PreparedArchive {
        mut zip,
        entries,
        manifest_bytes,
        manifest,
        archive_sha256,
        stem,
    } = prepare_archive(archive, &pending, expected)?;
    if let InstallIntent::InstallPreviewed(digest) = &intent {
        if source != InstallSource::Local {
            return Err(SOURCE_ERROR.into());
        }
        if digest != &archive_sha256 {
            return Err("SHINKI_EMU_CORE_PACKAGE_HASH_MISMATCH: previewed archive".into());
        }
    }
    let mut candidate = CorePackageV2 {
        receipt: InstallReceipt {
            schema: RECEIPT_SCHEMA.into(),
            source,
            plugin_id: manifest.plugin_id.clone(),
            version: manifest.version.clone(),
            archive_sha256,
            stem,
            manifest_sha256: sha256_hex(&manifest_bytes),
            replaces: None,
        },
        manifest,
    };

    let _lock = lock_install();
    check_directory_if_present(cores)?;
    check_directory_if_present(&pending)?;
    require_no_journal(&pending)?;
    let live = previous_install(cores, &candidate, None)?;
    let staged = previous_install(&pending, &candidate, None)?;
    let user_approved = match intent {
        InstallIntent::Install | InstallIntent::InstallPreviewed(_) => false,
        InstallIntent::Replace(consent) => {
            if consent.archive_sha256 != candidate.receipt.archive_sha256
                || consent.installed.as_deref() != live.as_ref().map(|p| &p.receipt)
                || consent.pending.as_deref() != staged.as_ref().map(|p| &p.receipt)
            {
                return Err(format!(
                    "{REPLACE_REQUIRED}: {}",
                    candidate.receipt.plugin_id
                ));
            }
            true
        }
    };
    // A previously authorized pending install can be retried without a new
    // prompt only while it is still bound to the exact same live receipt.
    if let Some(previous) = &staged
        && same_install(&candidate, previous)
        && previous
            .receipt
            .is_authorized_against(live.as_ref().map(|package| &package.receipt))
    {
        verify_payload(&pending.join(&previous.receipt.stem), previous)?;
        cancel_removal(&pending, &previous.receipt.stem)?;
        return Ok(staged.expect("matched pending installation"));
    }
    if let Some(previous) = &staged {
        check_replacement(&candidate, previous, user_approved)?;
    }
    if let Some(previous) = &live {
        // A retry of the live bytes must not silently discard a pending change.
        if same_install(&candidate, previous) && staged.is_none() {
            verify_payload(&cores.join(&previous.receipt.stem), previous)?;
            cancel_removal(&pending, &previous.receipt.stem)?;
            return Ok(live.expect("matched live installation"));
        }
        if previous.receipt.stem != candidate.receipt.stem
            && removal_exists(&pending.join(format!("{}{REMOVE_SUFFIX}", previous.receipt.stem)))?
        {
            return Err(format!(
                "{COLLISION}: pending removal of {}",
                previous.receipt.stem
            ));
        }
        check_replacement(&candidate, previous, user_approved)?;
        candidate.receipt.replaces = Some((&previous.receipt).into());
    }

    let partial = partial_dir(&pending)?;
    extract_package(
        &mut zip,
        &entries,
        &candidate.manifest.files,
        partial.path(),
    )?;
    check_binary(partial.path(), &candidate.manifest)?;
    write_new(&partial.path().join(CORE_MANIFEST), &manifest_bytes)?;
    let receipt = serde_json::to_vec(&candidate.receipt).map_err(|_| RECEIPT_ERROR)?;
    write_new(&partial.path().join(INSTALL_RECEIPT), &receipt)?;
    // Verify spelling/layout after extraction too. Filesystems may alias or
    // rewrite Unicode names in ways a portable path table cannot model.
    verify_tree(partial.path(), &candidate.manifest, false)?;
    publish_v2(
        &pending,
        partial.path(),
        &candidate.receipt.stem,
        staged.as_ref(),
    )?;
    Ok(candidate)
}

fn snapshot_archive(
    mut input: fs::File,
    mut snapshot: fs::File,
) -> Result<(fs::File, String, u64), String> {
    let max = shinki_emu_metadata::MAX_CORE_PACKAGE_BYTES;
    if input
        .metadata()
        .map_err(io_error("SHINKI_EMU_CORE_PACKAGE_READ"))?
        .len()
        > max
    {
        return Err("SHINKI_EMU_CORE_PACKAGE_BOUNDS".into());
    }
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut size = 0;
    loop {
        let read = input
            .read(&mut buffer)
            .map_err(io_error("SHINKI_EMU_CORE_PACKAGE_READ"))?;
        if read == 0 {
            break;
        }
        size += read as u64;
        if size > max {
            return Err("SHINKI_EMU_CORE_PACKAGE_BOUNDS".into());
        }
        digest.update(&buffer[..read]);
        snapshot
            .write_all(&buffer[..read])
            .map_err(io_error(COPY_ERROR))?;
    }
    Ok((snapshot, hex_digest(&digest.finalize()), size))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::File::create_new(path).map_err(io_error(COPY_ERROR))?;
    file.write_all(bytes).map_err(io_error(COPY_ERROR))?;
    file.sync_all().map_err(io_error(COPY_ERROR))
}

fn parse<T: serde::de::DeserializeOwned>(bytes: &[u8], invalid: &'static str) -> Result<T, String> {
    let data = shinki_emu_metadata::parse_unique_json(bytes).map_err(|_| invalid)?;
    serde_json::from_value(data).map_err(|_| invalid.into())
}

fn read_sidecar(
    directory: &Path,
    name: &str,
    max: u64,
    invalid: &'static str,
) -> Result<Vec<u8>, String> {
    let path = directory.join(name);
    let metadata = fs::symlink_metadata(&path).map_err(|_| invalid)?;
    if !metadata.is_file() || is_reparse_point(&metadata) || metadata.len() > max {
        return Err(invalid.into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| invalid)?
        .take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| invalid)?;
    if bytes.len() as u64 > max {
        return Err(invalid.into());
    }
    Ok(bytes)
}

/// Open the Manager's record for an actual directory slot. Callers can use it
/// for inventory without hashing every installed dependency on every refresh.
pub fn read_package_v2(directory: &Path) -> Result<CorePackageV2, String> {
    standalone()?;
    let package = read_receipted(directory)?;
    if directory.file_name().and_then(|leaf| leaf.to_str()) != Some(&package.receipt.stem) {
        return Err(RECEIPT_ERROR.into());
    }
    Ok(package)
}

fn read_receipted(directory: &Path) -> Result<CorePackageV2, String> {
    if !fs::symlink_metadata(directory).is_ok_and(|meta| meta.is_dir() && !is_reparse_point(&meta))
    {
        return Err(RECEIPT_ERROR.into());
    }
    let receipt: InstallReceipt = parse(
        &read_sidecar(directory, INSTALL_RECEIPT, 16 * 1024, RECEIPT_ERROR)?,
        RECEIPT_ERROR,
    )?;
    let bytes = read_sidecar(directory, CORE_MANIFEST, MAX_MANIFEST_BYTES, MANIFEST_ERROR)?;
    let manifest: CoreManifestV2 = parse(&bytes, MANIFEST_ERROR)?;
    let stem = manifest.validate()?;
    receipt.source.validate()?;
    if receipt.schema != RECEIPT_SCHEMA
        || receipt.plugin_id != manifest.plugin_id
        || receipt.version != manifest.version
        || receipt.stem != stem
        || !is_digest(&receipt.archive_sha256)
        || receipt.manifest_sha256 != sha256_hex(&bytes)
        || receipt.source != InstallSource::Local && receipt.version == "0.0.0-local"
    {
        return Err(RECEIPT_ERROR.into());
    }
    if let Some(previous) = &receipt.replaces {
        previous.source.validate()?;
        if !valid_slot(&previous.stem)
            || !is_digest(&previous.archive_sha256)
            || !is_digest(&previous.manifest_sha256)
        {
            return Err(RECEIPT_ERROR.into());
        }
    }
    Ok(CorePackageV2 { manifest, receipt })
}

fn check_binary(directory: &Path, manifest: &CoreManifestV2) -> Result<(), String> {
    let file =
        fs::File::open(directory.join(&manifest.library)).map_err(io_error(MANIFEST_ERROR))?;
    target::check_v2(&manifest.library, &manifest.runtime.target, file)
}

/// Revalidate payload files at promotion and at the native execution boundary.
pub fn verify_package_v2(directory: &Path, package: &CorePackageV2) -> Result<(), String> {
    let current = read_package_v2(directory)?;
    if current.receipt != package.receipt || current.manifest != package.manifest {
        return Err(RECEIPT_ERROR.into());
    }
    verify_payload(directory, &current)
}

fn verify_payload(directory: &Path, package: &CorePackageV2) -> Result<(), String> {
    verify_tree(directory, &package.manifest, true)?;
    check_binary(directory, &package.manifest)
}

fn verify_tree(directory: &Path, manifest: &CoreManifestV2, hash: bool) -> Result<(), String> {
    let expected = manifest
        .files
        .iter()
        .map(|f| (f.path.as_str(), f))
        .collect::<BTreeMap<_, _>>();
    let mut count = 0;
    let mut examined = 0;
    let mut remaining_bytes = MAX_EXTRACTED_BYTES;
    let mut stack = vec![(String::new(), directory.to_owned())];
    let mut buffer = [0; 64 * 1024];
    while let Some((prefix, directory)) = stack.pop() {
        for entry in fs::read_dir(directory).map_err(io_error(MANIFEST_ERROR))? {
            examined += 1;
            if examined > MAX_PACKAGE_ENTRIES {
                return Err(MANIFEST_ERROR.into());
            }
            let entry = entry.map_err(io_error(MANIFEST_ERROR))?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| MANIFEST_ERROR)?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(io_error(MANIFEST_ERROR))?;
            if is_reparse_point(&metadata) {
                return Err(MANIFEST_ERROR.into());
            }
            let kind = metadata.file_type();
            let relative = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            if relative.len() > MAX_PACKAGE_PATH_BYTES {
                return Err(MANIFEST_ERROR.into());
            }
            if kind.is_dir() {
                let prefix = format!("{relative}/");
                if !expected
                    .range(prefix.as_str()..)
                    .next()
                    .is_some_and(|(key, _)| key.starts_with(&prefix))
                {
                    return Err(MANIFEST_ERROR.into());
                }
                stack.push((relative, entry.path()));
                continue;
            }
            if !kind.is_file() {
                return Err(MANIFEST_ERROR.into());
            }
            if matches!(relative.as_str(), CORE_MANIFEST | INSTALL_RECEIPT) {
                continue;
            }
            let record = expected.get(relative.as_str()).ok_or(MANIFEST_ERROR)?;
            count += 1;
            if !hash {
                continue;
            }
            let file = fs::File::open(entry.path()).map_err(io_error(MANIFEST_ERROR))?;
            if record.path == PRODUCT_SOURCE_COMMIT {
                read_product_commit(file, record)?;
                continue;
            }
            let mut reader = file.take(remaining_bytes + 1);
            let mut digest = Sha256::new();
            loop {
                let read = reader.read(&mut buffer).map_err(io_error(MANIFEST_ERROR))?;
                if read == 0 {
                    break;
                }
                remaining_bytes = remaining_bytes
                    .checked_sub(read as u64)
                    .ok_or(MANIFEST_ERROR)?;
                digest.update(&buffer[..read]);
            }
            if hex_digest(&digest.finalize()) != record.sha256 {
                return Err(format!("SHINKI_EMU_CORE_PACKAGE_HASH_MISMATCH: {relative}"));
            }
        }
    }
    if count != expected.len() {
        return Err(MANIFEST_ERROR.into());
    }
    Ok(())
}

fn same_install(candidate: &CorePackageV2, previous: &CorePackageV2) -> bool {
    candidate.receipt.source == previous.receipt.source
        && candidate.receipt.archive_sha256 == previous.receipt.archive_sha256
        && candidate.receipt.manifest_sha256 == previous.receipt.manifest_sha256
}

fn check_replacement(
    candidate: &CorePackageV2,
    previous: &CorePackageV2,
    user_approved: bool,
) -> Result<(), String> {
    if same_install(candidate, previous) {
        return Ok(());
    }
    if candidate.receipt.source != previous.receipt.source
        || candidate.receipt.source == InstallSource::Local
    {
        if !user_approved {
            return Err(format!(
                "{REPLACE_REQUIRED}: {}",
                previous.receipt.plugin_id
            ));
        }
        return Ok(());
    }
    let candidate = &candidate.manifest;
    let previous = &previous.manifest;
    let order = match (&candidate.identity, &previous.identity) {
        (Some(new), Some(old)) => new.release_sequence.cmp(&old.release_sequence),
        (Some(_), None) => Ordering::Greater,
        (None, Some(_)) => Ordering::Less,
        (None, None) => semver::Version::parse(&candidate.version)
            .expect("validated version")
            .cmp_precedence(&semver::Version::parse(&previous.version).expect("validated version")),
    };
    if order != Ordering::Greater {
        return Err(format!("{NOT_NEWER}: {}", candidate.plugin_id));
    }
    Ok(())
}

pub fn check_directory_if_present(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() && !is_reparse_point(&meta) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(COLLISION.into()),
    }
}

fn is_reparse_point(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

pub(super) fn checked_pending(cores: &Path, stem: &str) -> Result<PathBuf, String> {
    if !valid_slot(&stem.to_ascii_lowercase()) {
        return Err("SHINKI_EMU_CORE_INSTALL_NAME".into());
    }
    let pending = cores.join(PENDING);
    check_directory_if_present(cores)?;
    check_directory_if_present(&pending)?;
    require_no_journal(&pending)?;
    Ok(pending)
}

fn previous_install(
    parent: &Path,
    candidate: &CorePackageV2,
    skip: Option<&str>,
) -> Result<Option<CorePackageV2>, String> {
    check_directory_if_present(parent)?;
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(io_error(COPY_ERROR)(error)),
    };
    let mut previous = None;
    for entry in entries {
        let entry = entry.map_err(io_error(COPY_ERROR))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.') || skip == Some(name.as_str()) {
            continue;
        }
        let same_slot = name.eq_ignore_ascii_case(&candidate.receipt.stem);
        let package = match read_package_v2(&entry.path()) {
            Ok(package) => package,
            Err(_) if same_slot => return Err(format!("{COLLISION}: {name}")),
            Err(_) => continue,
        };
        if package.receipt.plugin_id == candidate.receipt.plugin_id {
            if previous.replace(package).is_some() {
                return Err(format!("{COLLISION}: {}", candidate.receipt.plugin_id));
            }
        } else if same_slot || logical_collision(&candidate.manifest, &package.manifest) {
            return Err(format!("{COLLISION}: {}", package.receipt.plugin_id));
        }
    }
    Ok(previous)
}

fn logical_collision(a: &CoreManifestV2, b: &CoreManifestV2) -> bool {
    // Package IDs and logical IDs share the claims namespace across packages.
    let contains = |manifest: &CoreManifestV2, id: &str| {
        manifest
            .runtime
            .implementations
            .binary_search_by(|row| row.plugin_id.as_str().cmp(id))
            .is_ok()
    };
    if contains(a, &b.plugin_id) || contains(b, &a.plugin_id) {
        return true;
    }
    let mut right = b.runtime.implementations.iter().peekable();
    for left in &a.runtime.implementations {
        while right.peek().is_some_and(|r| r.plugin_id < left.plugin_id) {
            right.next();
        }
        if right.peek().is_some_and(|r| r.plugin_id == left.plugin_id) {
            return true;
        }
    }
    false
}

const JOURNAL: &str = ".promotion";
const PREVIOUS: &str = "previous";
const MOVE_RECORD: &str = "move.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Promotion {
    previous: ApprovedReplacement,
    incoming: ApprovedReplacement,
}

fn require_no_journal(pending: &Path) -> Result<(), String> {
    match fs::symlink_metadata(pending.join(JOURNAL)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        _ => Err(PENDING_ERROR.into()),
    }
}

fn publish_v2(
    pending: &Path,
    partial: &Path,
    stem: &str,
    previous: Option<&CorePackageV2>,
) -> Result<(), String> {
    let backup = partial_dir(pending)?;
    let old = previous.map(|package| pending.join(&package.receipt.stem));
    let marker = pending.join(format!("{stem}{REMOVE_SUFFIX}"));
    let marker_exists = removal_exists(&marker)?;
    let saved_marker = backup.path().join("remove");
    let saved_old = backup.path().join(PREVIOUS);
    if marker_exists {
        fs::rename(&marker, &saved_marker).map_err(io_error(COPY_ERROR))?;
    }
    let mut saved = false;
    let result = (|| {
        if let Some(old) = &old {
            fs::rename(old, &saved_old)?;
            saved = true;
        }
        fs::rename(partial, pending.join(stem))
    })();
    if let Err(error) = result {
        let restore_old = if saved {
            fs::rename(
                &saved_old,
                old.as_ref().expect("saved previous installation"),
            )
        } else {
            Ok(())
        };
        let restore_marker = if marker_exists {
            fs::rename(&saved_marker, &marker)
        } else {
            Ok(())
        };
        if let Err(restore) = restore_old.and(restore_marker) {
            let location = backup.keep();
            return Err(format!(
                "{COPY_ERROR}: {error}; rollback {restore} ({})",
                location.display()
            ));
        }
        return Err(io_error(COPY_ERROR)(error));
    }
    Ok(())
}

pub(super) fn removal_exists(marker: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(marker) {
        Ok(meta) if meta.is_file() && !is_reparse_point(&meta) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        _ => Err(COLLISION.into()),
    }
}

fn cancel_removal(pending: &Path, stem: &str) -> Result<(), String> {
    let marker = pending.join(format!("{stem}{REMOVE_SUFFIX}"));
    if removal_exists(&marker)? {
        fs::remove_file(marker).map_err(io_error(COPY_ERROR))?;
    }
    Ok(())
}

/// Apply staged v2 changes before any native library is loaded. A v1 or broken
/// candidate stays pending and can be diagnosed or removed without touching live files.
pub fn apply_pending_v2(cores: &Path) -> Vec<(String, String)> {
    if standalone().is_err() {
        return Vec::new();
    }
    let _lock = lock_install();
    let pending = cores.join(PENDING);
    if let Err(error) = check_directory_if_present(cores)
        .and_then(|_| check_directory_if_present(&pending))
        .and_then(|_| recover_promotion(cores, &pending))
    {
        return vec![(PENDING.into(), error)];
    }
    let entries = match pending_entries(cores) {
        Ok(entries) => entries,
        Err(error) => return vec![(PENDING.into(), error)],
    };
    let mut failures = Vec::new();
    for (stem, kind) in entries {
        let result = match kind {
            PendingKind::Remove => apply_removal(cores, &pending, &stem),
            PendingKind::Install => promote(cores, &pending, &stem),
        };
        if let Err(error) = result {
            failures.push((stem, error));
            if require_no_journal(&pending).is_err() {
                break;
            }
        }
    }
    failures
}

/// Activate the exact staged receipt against the observed installed receipt.
/// The caller must own the Manager library's exclusive process lease (no
/// native module may be loaded). Unlike startup, never settle unrelated work
/// or recover a pre-existing incomplete promotion on behalf of this command.
pub fn activate_staged_v2(
    cores: &Path,
    expected: &InstallReceipt,
    installed: Option<&InstallReceipt>,
) -> Result<CorePackageV2, String> {
    standalone()?;
    let _lock = lock_install();
    let pending = cores.join(PENDING);
    check_directory_if_present(cores)?;
    check_directory_if_present(&pending)?;
    require_no_journal(&pending)?;
    let entries = pending_entries(cores)?;
    if !valid_slot(&expected.stem)
        || entries.get(&expected.stem) != Some(&PendingKind::Install)
        || installed
            .is_some_and(|previous| entries.get(&previous.stem) == Some(&PendingKind::Remove))
    {
        return Err(PENDING_ERROR.into());
    }
    let staged = pending.join(&expected.stem);
    let candidate = read_package_v2(&staged)?;
    let previous = previous_install(cores, &candidate, None)?;
    if &candidate.receipt != expected
        || previous.as_ref().map(|p| &p.receipt) != installed
        || !expected.is_authorized_against(installed)
    {
        return Err(REPLACE_REQUIRED.into());
    }
    promote(cores, &pending, &expected.stem)?;
    let live = cores.join(&expected.stem);
    verify_package_v2(&live, &candidate)?;
    Ok(candidate)
}

fn apply_removal(cores: &Path, pending: &Path, stem: &str) -> Result<(), String> {
    if !valid_slot(&stem.to_ascii_lowercase()) {
        return Err(PENDING_ERROR.into());
    }
    let marker = pending.join(format!("{stem}{REMOVE_SUFFIX}"));
    if !removal_exists(&marker)? {
        return Err(PENDING_ERROR.into());
    }
    // A stale/altered marker must not unlink a different-cased slot on Windows.
    for entry in fs::read_dir(cores).map_err(io_error(PENDING_ERROR))? {
        let entry = entry.map_err(io_error(PENDING_ERROR))?;
        if entry.file_name().to_str().is_some_and(|name| name == stem) {
            remove_path(&entry.path()).map_err(io_error(PENDING_ERROR))?;
            break;
        }
    }
    fs::remove_file(marker).map_err(io_error(PENDING_ERROR))
}

fn promote(cores: &Path, pending: &Path, stem: &str) -> Result<(), String> {
    let staged = pending.join(stem);
    let candidate = read_package_v2(&staged)?;
    verify_payload(&staged, &candidate)?;
    if previous_install(pending, &candidate, Some(stem))?.is_some() {
        return Err(format!("{COLLISION}: {}", candidate.receipt.plugin_id));
    }
    let previous = previous_install(cores, &candidate, None)?;
    let target = cores.join(stem);
    let Some(previous) = previous else {
        if candidate.receipt.replaces.is_some() {
            return Err(REPLACE_REQUIRED.into());
        }
        return fs::rename(staged, target).map_err(io_error(PENDING_ERROR));
    };
    let stamp = ApprovedReplacement::from(&previous.receipt);
    if candidate.receipt.replaces.as_ref() != Some(&stamp) {
        return Err(REPLACE_REQUIRED.into());
    }
    check_replacement(&candidate, &previous, true)?;
    let transaction = partial_dir(pending)?;
    let journal = pending.join(JOURNAL);
    let record = Promotion {
        previous: stamp,
        incoming: (&candidate.receipt).into(),
    };
    let bytes = serde_json::to_vec(&record).map_err(|_| PENDING_ERROR)?;
    write_new(&transaction.path().join(MOVE_RECORD), &bytes)?;
    fs::rename(transaction.path(), &journal).map_err(io_error(PENDING_ERROR))?;
    let move_result = fs::rename(cores.join(&record.previous.stem), journal.join(PREVIOUS))
        .and_then(|()| fs::rename(&staged, &target));
    match move_result {
        Ok(()) => clear_journal(pending),
        Err(error) => match recover_promotion(cores, pending) {
            Ok(()) => Err(io_error(PENDING_ERROR)(error)),
            Err(restore) => Err(format!("{PENDING_ERROR}: {error}; rollback {restore}")),
        },
    }
}

fn recover_promotion(cores: &Path, pending: &Path) -> Result<(), String> {
    let journal = pending.join(JOURNAL);
    if !fs::symlink_metadata(&journal).is_ok_and(|meta| meta.is_dir() && !is_reparse_point(&meta)) {
        return require_no_journal(pending);
    }
    let record: Promotion = parse(
        &read_sidecar(&journal, MOVE_RECORD, 16 * 1024, PENDING_ERROR)?,
        PENDING_ERROR,
    )?;
    if !valid_slot(&record.previous.stem) || !valid_slot(&record.incoming.stem) {
        return Err(PENDING_ERROR.into());
    }
    let previous = journal.join(PREVIOUS);
    let old = cores.join(&record.previous.stem);
    let incoming = cores.join(&record.incoming.stem);
    let matches = |path: &Path, expected: &ApprovedReplacement| {
        read_receipted(path)
            .is_ok_and(|package| ApprovedReplacement::from(&package.receipt) == *expected)
    };
    if matches(&incoming, &record.incoming) {
        let package = read_package_v2(&incoming)?;
        match verify_payload(&incoming, &package) {
            Ok(()) => return clear_journal(pending),
            Err(error) if matches(&previous, &record.previous) => {
                // Put the invalid image back in pending, then restore live below.
                // Keep the journal if either move fails, so startup can retry.
                let staged = pending.join(&record.incoming.stem);
                match fs::symlink_metadata(&staged) {
                    Err(missing) if missing.kind() == io::ErrorKind::NotFound => (),
                    _ => return Err(error),
                }
                fs::rename(&incoming, staged).map_err(io_error(PENDING_ERROR))?;
            }
            Err(error) => return Err(error),
        }
    }
    if matches(&previous, &record.previous) {
        match fs::symlink_metadata(&old) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            _ => return Err(PENDING_ERROR.into()),
        }
        fs::rename(previous, old).map_err(io_error(PENDING_ERROR))?;
    } else if !matches(&old, &record.previous) {
        return Err(PENDING_ERROR.into());
    }
    clear_journal(pending)
}

fn clear_journal(pending: &Path) -> Result<(), String> {
    let cleanup = partial_dir(pending)?;
    // Retire the entire journal atomically before deleting its contents.
    fs::rename(pending.join(JOURNAL), cleanup.path().join(JOURNAL)).map_err(io_error(PENDING_ERROR))
}

#[cfg(all(test, not(any(target_os = "ios", target_env = "ohos"))))]
#[path = "core_package_v2_tests.rs"]
mod tests;

type VerifiedArchive<R> = (
    PackageArchive<R>,
    ZipEntries,
    Vec<u8>,
    CoreManifestV2,
    String,
);

fn read_archive<R: Read + Seek>(
    snapshot: R,
    size: u64,
    expected: Option<ExpectedReleaseV2<'_>>,
) -> Result<VerifiedArchive<R>, String> {
    let (zip, entries, manifest_bytes) = {
        let mut paths = PathTable::default();
        let (mut zip, entries, manifest_bytes) =
            package_archive(snapshot, size, |name, directory| {
                paths.insert(name, directory, true)
            })?;
        if zip.has_duplicate_names() {
            return Err("SHINKI_EMU_CORE_PACKAGE_DUPLICATE".into());
        }
        const FORMAT_ERROR: &str = "SHINKI_EMU_CORE_PACKAGE_FORMAT";
        zip.validate_header_consistency()
            .map_err(|_| FORMAT_ERROR)?;
        if zip.has_overlapping_entries().map_err(|_| FORMAT_ERROR)? {
            return Err(FORMAT_ERROR.into());
        }
        (zip, entries, manifest_bytes)
    };
    let manifest: CoreManifestV2 = parse(&manifest_bytes, MANIFEST_ERROR)?;
    let stem = manifest.validate()?;
    if let Some(release) = expected {
        if release.plugin_id != manifest.plugin_id {
            return Err("SHINKI_EMU_CORE_PACKAGE_PLUGIN_MISMATCH".into());
        }
        if release.version != manifest.version
            || release.identity != manifest.identity.as_ref()
            || release.runtime != &manifest.runtime
            || manifest.version == "0.0.0-local"
        {
            return Err(MANIFEST_ERROR.into());
        }
    }
    check_file_table(&manifest.files, &entries)?;
    Ok((zip, entries, manifest_bytes, manifest, stem))
}

/// Browser storage supplies an immutable buffer instead of a private disk file.
#[cfg(target_arch = "wasm32")]
pub fn web_package(
    bytes: &[u8],
    release: &RuntimeRelease,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    release.validate().map_err(|error| error.to_string())?;
    if release.size != bytes.len() as u64 || sha256_hex(bytes) != release.sha256 {
        return Err("SHINKI_EMU_CORE_PACKAGE_HASH_MISMATCH".into());
    }
    let (mut zip, entries, _, manifest, _) =
        read_archive(io::Cursor::new(bytes), release.size, Some(release.into()))?;
    let mut files = BTreeMap::new();
    for file in manifest.files {
        let mut source = zip
            .by_index(entries[&file.path])
            .map_err(|e| e.to_string())?;
        let mut data = Vec::new();
        if file.path == PRODUCT_SOURCE_COMMIT {
            data.extend(read_product_commit(&mut source, &file)?);
        } else {
            let len = source.size();
            if len > release.size {
                return Err(MANIFEST_ERROR.into());
            }
            source
                .take(len + 1)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            if data.len() as u64 != len || sha256_hex(&data) != file.sha256 {
                return Err(MANIFEST_ERROR.into());
            }
        }
        if file.path == manifest.library {
            target::check_v2(&file.path, &manifest.runtime.target, io::Cursor::new(&data))?
        }
        files.insert(file.path, data);
    }
    Ok(files)
}
