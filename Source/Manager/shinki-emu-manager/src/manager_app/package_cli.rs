//! Native Core package commands. The exact preview and receipt use the same
//! package and slot validation as the interactive Manager. No game is opened.
use super::{core_directory, cores::InstallSlots, library_lease::LibraryLease, platform_data_dir};
use crate::CorePackageCommand;
use serde::{Deserialize, Serialize};
use shinki_emu_core_distribution::core_package::{
    self as package, CorePackageV2, InstallIntent, InstallReceipt, InstallSource, PendingKind,
    ReplacementConsent,
};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    process::ExitCode,
};

const PREVIEW_SCHEMA: &str = "shinki.emu.core_package_preview.v1";
const STAGE_SCHEMA: &str = "shinki.emu.core_package_stage.v1";
const STALE: &str = "SHINKI_EMU_CORE_PACKAGE_PREVIEW_CHANGED";
const CONFIRM: &str = "SHINKI_EMU_CORE_INSTALL_REPLACE_REQUIRED";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Install,
    Replace,
    Unchanged,
    AlreadyStaged,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Preview {
    schema: String,
    data_directory: PathBuf,
    plugin_id: String,
    version: String,
    archive_sha256: String,
    action: Action,
    installed: Option<InstallReceipt>,
    pending: Option<InstallReceipt>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Staged,
    Unchanged,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StageReceipt {
    schema: String,
    data_directory: PathBuf,
    state: State,
    package: InstallReceipt,
    installed_before: Option<InstallReceipt>,
}

fn preview(lease: &LibraryLease, archive: &Path) -> Result<Preview, String> {
    let cores = core_directory(lease.root())?;
    if !archive
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        return Err("SHINKI_EMU_CORE_PACKAGE_FORMAT".into());
    }
    let incoming = package::preview_local_package_v2(archive, &cores)?;
    let slots = InstallSlots::read(&cores, &incoming.manifest.plugin_id)?;
    let entries = package::pending_entries(&cores)?;
    let stem = shinki_emu_core_host::library_stem(Path::new(&incoming.manifest.library));
    // Do not implicitly cancel an independently queued removal.
    for candidate in std::iter::once(stem.as_str()).chain(
        slots
            .installed
            .iter()
            .chain(&slots.pending)
            .map(|p| p.receipt.stem.as_str()),
    ) {
        if entries.get(candidate) == Some(&PendingKind::Remove) {
            return Err("SHINKI_EMU_CORE_PACKAGE_PENDING_REMOVAL".into());
        }
    }
    let local = InstallSource::Local;
    let same = |p: &CorePackageV2| {
        p.receipt.source == local && p.receipt.archive_sha256 == incoming.archive_sha256
    };
    let action = if slots.needs_replacement(&local, &incoming.archive_sha256) {
        Action::Replace
    } else if let Some(pending) = slots.pending.as_ref().filter(|p| same(p)) {
        if pending
            .receipt
            .is_authorized_against(slots.installed.as_ref().map(|p| &p.receipt))
        {
            Action::AlreadyStaged
        } else {
            // A previous pending action has lost its exact live predecessor.
            // Replacing it requires a new explicit preview.
            Action::Replace
        }
    } else if slots.installed.as_ref().is_some_and(same) && slots.pending.is_none() {
        Action::Unchanged
    } else {
        Action::Install
    };
    Ok(Preview {
        schema: PREVIEW_SCHEMA.into(),
        data_directory: lease.root().to_owned(),
        plugin_id: incoming.manifest.plugin_id,
        version: incoming.manifest.version,
        archive_sha256: incoming.archive_sha256,
        action,
        installed: slots.installed.map(|p| p.receipt),
        pending: slots.pending.map(|p| p.receipt),
    })
}

fn stage(
    lease: &LibraryLease,
    archive: &Path,
    expected: &Preview,
    confirm_replacement: bool,
) -> Result<StageReceipt, String> {
    let actual = preview(lease, archive)?;
    if &actual != expected {
        return Err(STALE.into());
    }
    if confirm_replacement != (actual.action == Action::Replace) {
        return Err(if actual.action == Action::Replace {
            CONFIRM
        } else {
            STALE
        }
        .into());
    }
    let cores = core_directory(lease.root())?;
    let (receipt, state) = match actual.action {
        Action::Unchanged | Action::AlreadyStaged => {
            let (expected, root, state) = if actual.action == Action::Unchanged {
                (actual.installed.as_ref(), cores.clone(), State::Unchanged)
            } else {
                (
                    actual.pending.as_ref(),
                    cores.join(package::PENDING),
                    State::Staged,
                )
            };
            let expected = expected.ok_or(STALE)?;
            if state == State::Staged && !expected.is_authorized_against(actual.installed.as_ref())
            {
                return Err(STALE.into());
            }
            let directory = root.join(&expected.stem);
            let loaded = package::read_package_v2(&directory)?;
            if &loaded.receipt != expected {
                return Err(STALE.into());
            }
            package::verify_package_v2(&directory, &loaded)?;
            (loaded.receipt, state)
        }
        Action::Install | Action::Replace => {
            let intent = if actual.action == Action::Replace {
                InstallIntent::Replace(ReplacementConsent::new(
                    &actual.archive_sha256,
                    actual.installed.as_ref(),
                    actual.pending.as_ref(),
                ))
            } else {
                InstallIntent::InstallPreviewed(actual.archive_sha256.clone())
            };
            let staged =
                package::stage_package_v2(archive, &cores, InstallSource::Local, intent, None)?;
            (staged.receipt, State::Staged)
        }
    };
    Ok(StageReceipt {
        schema: STAGE_SCHEMA.into(),
        data_directory: actual.data_directory,
        state,
        package: receipt,
        installed_before: actual.installed,
    })
}

fn activate(lease: &LibraryLease, receipt: &StageReceipt) -> Result<InstallReceipt, String> {
    if receipt.schema != STAGE_SCHEMA
        || receipt.data_directory != lease.root()
        || receipt.state != State::Staged
    {
        return Err(STALE.into());
    }
    let cores = core_directory(lease.root())?;
    let actual =
        package::activate_staged_v2(&cores, &receipt.package, receipt.installed_before.as_ref())?;
    Ok(actual.receipt)
}

fn read_bound<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, String> {
    // Same bounded, duplicate-key-rejecting JSON policy as package metadata.
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|e| e.to_string())?
        .take(128 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 128 * 1024 {
        return Err(STALE.into());
    }
    let value = shinki_emu_metadata::parse_unique_json(&bytes).map_err(|_| STALE)?;
    serde_json::from_value(value).map_err(|_| STALE.into())
}

fn execute(command: CorePackageCommand) -> Result<serde_json::Value, String> {
    // Exclusive even for preview, because the existing preview takes a
    // private snapshot in the pending directory and reads mutable slots.
    let lease = LibraryLease::acquire(&platform_data_dir()?)?;
    match command {
        CorePackageCommand::Preview { archive } => serde_json::to_value(preview(&lease, &archive)?),
        CorePackageCommand::Stage {
            archive,
            preview,
            confirm_replacement,
        } => {
            let expected = read_bound(&preview)?;
            serde_json::to_value(stage(&lease, &archive, &expected, confirm_replacement)?)
        }
        CorePackageCommand::Activate { receipt } => {
            let receipt = read_bound(&receipt)?;
            let installed = activate(&lease, &receipt)?;
            Ok(serde_json::json!({
                "schema": "shinki.emu.core_package_activation.v1",
                "data_directory": lease.root(),
                "state": "installed",
                "package": installed,
            }))
        }
    }
    .map_err(|e| e.to_string())
}

pub(crate) fn run(command: CorePackageCommand) -> ExitCode {
    match execute(command) {
        Ok(receipt) => {
            println!("{receipt}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{}", serde_json::json!({"error": error}));
            ExitCode::FAILURE
        }
    }
}
