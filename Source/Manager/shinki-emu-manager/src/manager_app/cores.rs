use super::*;
use shinki_emu_core_distribution::core_download::Phase;
use shinki_emu_core_distribution::core_package::{
    self, CorePackageV2, InstallIntent, InstallSource, PendingKind, ReplacementConsent,
};
use shinki_emu_manager::diagnostics;
use shinki_emu_probe::family::{FamilyCapability, FamilyExtension};
use shinki_emu_manager_ui_slint::tr;
use shinki_emu_manager_ui_slint::{
    CoreBatchViewModel, CoreDownloadViewModel,
    CoreReplacementViewModel, CoreViewModel, CoresViewModel,
    describe_error,
};
use shinki_emu_metadata::{CoreIdentity, RuntimeDescriptor, RuntimeRelease, target_platform};
use std::io::{self, Read, Seek, SeekFrom};

pub(super) use shinki_emu_manager_domain::cores::{CoreBatch,BatchMember};

fn phase_name(phase: Phase) -> &'static str {
    match phase {
        Phase::Queued => "queued",
        Phase::Downloading => "downloading",
        Phase::Verifying => "verifying",
        Phase::Installing => "installing",
    }
}

/// Online core install and update in this build. The Cargo feature
/// `no-core-download` turns it off; iOS and OHOS never download cores.
pub(super) const fn online_core_downloads() -> bool {
    !cfg!(any(
        feature = "no-core-download",
        target_os = "ios",
        target_env = "ohos"
    ))
}

fn require_online_core_downloads() -> Result<(), String> {
    if online_core_downloads() {
        Ok(())
    } else {
        Err("SHINKI_EMU_CORE_DOWNLOAD_DISABLED".into())
    }
}

pub(super) use shinki_emu_manager_domain::cores::core_engine_choices;

fn local_core_installs() -> bool {
    !cfg!(any(target_os = "ios", target_env = "ohos"))
        && target_platform(env!("SHINKI_EMU_BUILD_TARGET")).is_some()
}

const OFFICIAL: &str = "official";
const REPLACE_REQUIRED: &str = "SHINKI_EMU_CORE_INSTALL_REPLACE_REQUIRED";
const INSTALL_COLLISION: &str = "SHINKI_EMU_CORE_INSTALL_COLLISION";
const NOT_AVAILABLE: &str = "SHINKI_EMU_CORE_NOT_AVAILABLE";

fn source_id(source: &InstallSource) -> &str {
    match source {
        InstallSource::Local => "",
        InstallSource::Official => OFFICIAL,
        InstallSource::ThirdParty(url) => url,
    }
}

fn online_source(id: &str) -> Result<InstallSource, String> {
    if id == OFFICIAL {
        Ok(InstallSource::Official)
    } else {
        InstallSource::third_party(id)
    }
}

fn source_kind(source: Option<&InstallSource>) -> &'static str {
    match source {
        None => "bundled",
        Some(InstallSource::Local) => "local",
        Some(InstallSource::Official) => "official",
        Some(InstallSource::ThirdParty(_)) => "third-party",
    }
}

fn apply_core_source(card: &mut CoreViewModel, source: Option<&InstallSource>) {
    card.source = source_kind(source).into();
    card.origin_kind.clone_from(&card.source);
    card.origin_id = source.map_or("", source_id).into();
    card.origin_label = match source {
        Some(InstallSource::Official) => tr!("ShinkiEMU 官方源").into(),
        Some(InstallSource::ThirdParty(url)) => url.strip_prefix("https://").unwrap_or(url).into(),
        _ => String::new(),
    };
}

use shinki_emu_manager_domain::cores::{apply_runtime, apply_upstream, downloadable};

fn apply_package(card: &mut CoreViewModel, package: &CorePackageV2) {
    apply_runtime(card, &package.manifest.runtime);
    apply_upstream(card, package.manifest.identity.as_ref());
    apply_core_source(card, Some(&package.receipt.source));
    card.version = core_card_version(
        &package.manifest.version,
        package.manifest.identity.as_ref(),
    );
}

enum ReplacementInput {
    Local(PathBuf),
    Online {
        source: InstallSource,
        release: Box<RuntimeRelease>,
    },
}

struct IncomingPackage<'a> {
    package_id: &'a str,
    runtime: &'a RuntimeDescriptor,
    version: &'a str,
    identity: Option<&'a CoreIdentity>,
    archive_sha256: &'a str,
    source: &'a InstallSource,
}

pub(super) struct PendingReplacement {
    input: ReplacementInput,
    consent: ReplacementConsent,
    view: CoreReplacementViewModel,
}

#[derive(Default)]
pub(super) struct InstallSlots {
    pub(super) installed: Option<CorePackageV2>,
    pub(super) pending: Option<CorePackageV2>,
}

impl InstallSlots {
    pub(super) fn read(cores: &Path, package_id: &str) -> Result<Self, String> {
        // Capture both receipts together. The installer compares the exact
        // receipts again when it takes the installation lock to stage.
        let _lock = core_package::lock_install();
        let pending = cores.join(core_package::PENDING);
        let mut slots = Self::default();
        for (path, slot) in [
            (cores, &mut slots.installed),
            (&pending, &mut slots.pending),
        ] {
            core_package::check_directory_if_present(path)?;
            let entries = match fs::read_dir(path) {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.to_string()),
            };
            for entry in entries {
                let entry = entry.map_err(|error| error.to_string())?;
                if entry
                    .file_name()
                    .to_str()
                    .is_none_or(|name| name.starts_with('.'))
                {
                    continue;
                }
                if let Ok(package) = core_package::read_package_v2(&entry.path())
                    && package.receipt.plugin_id == package_id
                    && slot.replace(package).is_some()
                {
                    return Err(format!("{INSTALL_COLLISION}: {package_id}"));
                }
            }
        }
        Ok(slots)
    }

    fn records(&self) -> impl Iterator<Item = &CorePackageV2> {
        self.installed.iter().chain(&self.pending)
    }

    pub(super) fn needs_replacement(&self, source: &InstallSource, archive_sha256: &str) -> bool {
        if self.pending.as_ref().is_some_and(|package| {
            &package.receipt.source == source
                && package.receipt.archive_sha256 == archive_sha256
                && package
                    .receipt
                    .is_authorized_against(self.installed.as_ref().map(|package| &package.receipt))
        }) {
            return false;
        }
        self.records().any(|package| {
            shinki_emu_manager_domain::cores::requires_confirmation(
                &package.receipt.source == source,
                *source == InstallSource::Local,
                package.receipt.archive_sha256 == archive_sha256,
            )
        })
    }

    fn replacement(
        &self,
        input: ReplacementInput,
        incoming: IncomingPackage<'_>,
    ) -> PendingReplacement {
        let origin = |source: &InstallSource| match source {
            InstallSource::Local => (tr!("本地导入"), "".to_owned()),
            InstallSource::Official => (
                tr!("官方源"),
                shinki_emu_metadata::OFFICIAL_CORE_REPOSITORY.to_owned(),
            ),
            InstallSource::ThirdParty(url) => (tr!("第三方源"), url.clone()),
        };
        let current = self
            .installed
            .as_ref()
            .or(self.pending.as_ref())
            .expect("replacement has a previous receipt");
        let (current_origin, current_origin_url) = origin(&current.receipt.source);
        let (incoming_origin, incoming_origin_url) = origin(incoming.source);
        let note = self
            .pending
            .as_ref()
            .filter(|_| self.installed.is_some())
            .map_or_else(String::new, |pending| {
                let (label, url) = origin(&pending.receipt.source);
                let version = core_card_version(
                    &pending.manifest.version,
                    pending.manifest.identity.as_ref(),
                );
                let pending_label = tr!("待更新");
                let source = if url.is_empty() {
                    label.to_owned()
                } else {
                    format!("{label} ({url})")
                };
                format!("{pending_label}: {source} · {version}")
            });
        PendingReplacement {
            input,
            consent: ReplacementConsent::new(
                incoming.archive_sha256,
                self.installed.as_ref().map(|item| &item.receipt),
                self.pending.as_ref().map(|item| &item.receipt),
            ),
            view: CoreReplacementViewModel {
                package_id: incoming.package_id.into(),
                display_name: incoming.runtime.display_name.clone(),
                current_origin: current_origin.into(),
                current_origin_url,
                current_version: core_card_version(
                    &current.manifest.version,
                    current.manifest.identity.as_ref(),
                ),
                incoming_origin: incoming_origin.into(),
                incoming_origin_url,
                incoming_version: core_card_version(incoming.version, incoming.identity),
                note,
            },
        }
    }
}

fn capability_label(capability: FamilyCapability) -> &'static str {
    match capability {
        FamilyCapability::AssetUpscale => tr!("加载时超分"),
        FamilyCapability::LiveConfiguration => tr!("实时配置"),
        FamilyCapability::DirectSurface => tr!("直接画面输出"),
        FamilyCapability::CpuFrame => tr!("CPU 帧输出"),
        FamilyCapability::RenderExtent => tr!("可调渲染分辨率"),
        FamilyCapability::GpuScene => tr!("GPU 场景出帧"),
        FamilyCapability::CaptionOutput => tr!("字幕输出"),
        FamilyCapability::TextReplacement => tr!("实时翻译"),
        FamilyCapability::AsyncTextReplacement => tr!("非阻塞翻译"),
        FamilyCapability::NativeScriptIdentity => tr!("原生脚本存档隔离"),
        FamilyCapability::ConfiguredFontPriority => tr!("优先使用配置字体"),
        FamilyCapability::NativeEmbeddedText => tr!("原生内嵌译文"),
        FamilyCapability::NativeNameResources => tr!("原生姓名资源"),
        FamilyCapability::AuthoredGalleryClip => tr!("鉴赏图层裁剪"),
    }
}

fn extension_label(extension: FamilyExtension) -> &'static str {
    match extension {
        FamilyExtension::ModuleOwner => tr!("跨会话资源复用"),
        FamilyExtension::SessionMenu => tr!("会话菜单"),
        FamilyExtension::ConfigPaths => tr!("配置路径校验"),
        FamilyExtension::PatchTransform => tr!("离线补丁转换"),
        FamilyExtension::Gamepad => tr!("手柄"),
        FamilyExtension::InputPointerCancel => tr!("指针取消输入"),
        FamilyExtension::AndroidContext => tr!("Android 上下文"),
        FamilyExtension::AudioOutput => tr!("宿主音频输出"),
        FamilyExtension::SessionPause => tr!("会话暂停"),
        FamilyExtension::FramePacing => tr!("显示节拍"),
        FamilyExtension::DynamicRenderExtent => tr!("动态渲染分辨率"),
    }
}

use shinki_emu_manager_domain::{core_card_version, release_order};
fn release_matches_target(entry: &RuntimeRelease) -> bool {
    shinki_emu_manager_domain::matches_target(entry, env!("SHINKI_EMU_BUILD_TARGET"))
}

fn newer_release(entry: &RuntimeRelease, installed: &recognition::InstalledCore) -> bool {
    shinki_emu_manager_domain::cores::newer_release(entry, &installed.version, installed.identity.as_ref())
}

fn usable_native_ids<'a>(
    inventory: &'a recognition::RuntimeInventory,
    installed: &'a recognition::InstalledCore,
) -> impl Iterator<Item = &'a str> {
    installed.runtime.implementations.iter().filter_map(|item| {
        inventory
            .resolve(&item.plugin_id)
            .is_some_and(|(owner, _)| owner.package_id == installed.package_id)
            .then_some(item.plugin_id.as_str())
    })
}

impl ShinkiEmuManagerController {
    fn cores_dir(&self) -> Result<PathBuf, String> {
        core_directory(&self.data_dir)
    }

    fn online_feeds(&self) -> impl Iterator<Item = (&str, &[RuntimeRelease])> {
        let enabled = self.core_sources.official_enabled();
        self.metadata_catalog
            .as_ref()
            .filter(|_| enabled)
            .and_then(|catalog| catalog.runtime_cores.as_ref())
            .map(|repository| (OFFICIAL, repository.entries.as_slice()))
            .into_iter()
            .chain(self.core_sources.entries())
    }

    fn latest_core_releases(&self) -> BTreeMap<&str, BTreeMap<&str, &RuntimeRelease>> {
        if !online_core_downloads() {
            return BTreeMap::new();
        }
        self.online_feeds()
            .map(|(origin, entries)| {
                let latest = shinki_emu_manager_domain::latest_releases(entries, env!("SHINKI_EMU_BUILD_TARGET"));
                (origin, latest)
            })
            .collect()
    }

    fn downloadable_core(&self, package_id: &str, source: &str) -> Option<&RuntimeRelease> {
        if !online_core_downloads() {
            return None;
        }
        let (_, entries) = self.online_feeds().find(|(id, _)| *id == source)?;
        downloadable(entries, env!("SHINKI_EMU_BUILD_TARGET"), package_id)
    }

    pub(super) fn core_release(&self, plugin_id: &str) -> (&str, Option<&CoreIdentity>) {
        self.registry
            .installed()
            .resolve(plugin_id)
            .map_or(("", None), |(core, _)| {
                (core.version.as_str(), core.identity.as_ref())
            })
    }

    /// Loaded, installed-but-unloaded, failed, pending and online-available cores.
    pub(super) fn cores_view(&self) -> Result<CoresViewModel, String> {
        let cores = self.cores_dir()?;
        let local_install = local_core_installs();
        let pending = if local_install {
            core_package::pending_entries(&cores)?
        } else {
            BTreeMap::new()
        };
        let releases = self.latest_core_releases();
        let staged: BTreeMap<_, _> = pending
            .iter()
            .filter(|(_, kind)| **kind == PendingKind::Install)
            .map(|(stem, _)| {
                (
                    stem.as_str(),
                    core_package::read_package_v2(&cores.join(core_package::PENDING).join(stem))
                        .ok(),
                )
            })
            .collect();
        let inventory = self.registry.installed();
        let mut items = Vec::new();
        let mut installed_paths = BTreeSet::new();
        let mut readonly_stems = BTreeSet::new();
        let staged_by_id: BTreeMap<_, _> = staged
            .iter()
            .filter_map(|(&stem, package)| {
                package
                    .as_ref()
                    .map(|package| (package.receipt.plugin_id.as_str(), (stem, package)))
            })
            .collect();
        let mut shown_stages = BTreeSet::new();
        let mut blocked = BTreeSet::new();
        for (id, installed) in inventory.packages() {
            let bundled = installed.bundled();
            let source = installed.source();
            let stem = installed
                .standalone
                .as_ref()
                .map_or("", |package| package.receipt.stem.as_str());
            let path = installed.library.parent();
            installed_paths.extend(path);
            let writable =
                local_install && !bundled && path.and_then(Path::parent) == Some(cores.as_path());
            if !writable && !stem.is_empty() {
                readonly_stems.insert(stem);
            }
            let staged_update = if writable {
                staged_by_id
                    .get(id.as_str())
                    .copied()
                    .filter(|(stem, _)| !self.plugin_errors.contains_key(*stem))
            } else {
                None
            };
            let logical_ids: Vec<_> = usable_native_ids(inventory, installed).collect();
            let loading = self
                .native_action
                .as_ref()
                .is_some_and(|action| logical_ids.contains(&action.plugin_id()));
            let failure = logical_ids
                .iter()
                .find_map(|logical| self.native_failures.get(*logical));
            let loaded = logical_ids
                .iter()
                .any(|logical| self.registry.descriptor(logical).is_some());
            let removing = writable && pending.get(stem) == Some(&PendingKind::Remove);
            let state = if removing {
                "pending-removal"
            } else if staged_update.is_some() {
                "pending-update"
            } else if loading {
                "loading"
            } else if loaded {
                "loaded"
            } else if failure.is_some() {
                "failed"
            } else {
                "installed"
            };
            let origin = source.map_or("", source_id);
            let update_version = if writable
                && !origin.is_empty()
                && !staged_by_id.contains_key(id.as_str())
                && matches!(state, "installed" | "loaded")
            {
                releases
                    .get(origin)
                    .and_then(|packages| packages.get(id.as_str()))
                    .filter(|entry| newer_release(entry, installed))
                    .map(|entry| core_card_version(&entry.version, entry.identity.as_ref()))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let staged_update = staged_update.filter(|_| !removing);
            let card_stem = if let Some((next, _)) = staged_update {
                shown_stages.insert(next);
                next
            } else {
                stem
            };
            let mut card = CoreViewModel {
                id: id.clone(),
                stem: card_stem.into(),
                state: state.into(),
                message: failure.cloned().unwrap_or_default(),
                removable: writable
                    && matches!(state, "pending-update" | "installed" | "loaded" | "failed"),
                update_version,
                download: self.download_view(id, origin),
                ..CoreViewModel::default()
            };
            if let Some((_, package)) = staged_update {
                apply_package(&mut card, package);
            } else {
                apply_runtime(&mut card, &installed.runtime);
                apply_upstream(&mut card, installed.identity.as_ref());
                apply_core_source(&mut card, source);
                card.version = core_card_version(&installed.version, installed.identity.as_ref());
            }
            for logical in logical_ids.into_iter().filter(|_| staged_update.is_none()) {
                let (_, implementation) =
                    inventory.resolve(logical).expect("resolved implementation");
                shinki_emu_manager_domain::cores::add_implementation(&mut card,logical,&implementation.family_id);
                if let Some(descriptor) = self.registry.descriptor(logical)
                    && let Some(view) = card
                        .engines
                        .iter_mut()
                        .find(|engine| engine.family_id == implementation.family_id)
                        .and_then(|engine| {
                            engine
                                .implementations
                                .iter_mut()
                                .find(|view| view.id == logical)
                        })
                {
                    view.confirmed = true;
                    view.capabilities = descriptor
                        .capabilities
                        .iter()
                        .copied()
                        .map(capability_label)
                        .map(str::to_owned)
                        .collect();
                    view.extensions = self
                        .registry
                        .extensions(logical)
                        .iter()
                        .copied()
                        .map(extension_label)
                        .map(str::to_owned)
                        .collect();
                }
            }
            if !writable || removing {
                blocked.insert(id.clone());
            }
            items.push(card);
        }
        for directory in recognition::directories(&self.data_dir)? {
            for entry in fs::read_dir(&directory).map_err(|error| error.to_string())? {
                let entry = entry.map_err(|error| error.to_string())?;
                let Some(stem) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let path = entry.path();
                if directory == cores && readonly_stems.contains(stem.as_str()) {
                    continue;
                }
                if stem.starts_with('.')
                    || installed_paths.contains(path.as_path())
                    || (directory == cores && self.plugin_errors.contains_key(&stem))
                    || !entry
                        .file_type()
                        .map_err(|error| error.to_string())?
                        .is_dir()
                {
                    continue;
                }
                let removing =
                    directory == cores && pending.get(&stem) == Some(&PendingKind::Remove);
                let mut card = CoreViewModel {
                    name: stem.clone(),
                    state: if removing {
                        "pending-removal"
                    } else {
                        "unavailable"
                    }
                    .into(),
                    message: describe_error("SHINKI_EMU_CORE_PACKAGE_MANIFEST").title,
                    removable: directory == cores && !removing,
                    stem,
                    ..CoreViewModel::default()
                };
                apply_core_source(
                    &mut card,
                    (directory == cores).then_some(&InstallSource::Local),
                );
                if let Ok(package) = core_package::read_package_v2(&path) {
                    blocked.insert(package.receipt.plugin_id.clone());
                    apply_package(&mut card, &package);
                    card.state = if removing {
                        "pending-removal"
                    } else {
                        "failed"
                    }
                    .into();
                    card.message = describe_error(INSTALL_COLLISION).title;
                }
                items.push(card);
            }
        }
        if local_install {
            for (stem, raw) in &self.plugin_errors {
                let kind = pending.get(stem);
                let package = if kind == Some(&PendingKind::Install) {
                    staged.get(stem.as_str()).and_then(Option::as_ref)
                } else {
                    None
                };
                let live = cores.join(stem);
                let mut card = CoreViewModel {
                    stem: stem.clone(),
                    name: stem.clone(),
                    state: if kind == Some(&PendingKind::Remove) {
                        "pending-removal"
                    } else {
                        "failed"
                    }
                    .into(),
                    message: describe_error(raw).title,
                    removable: kind == Some(&PendingKind::Install)
                        || (kind != Some(&PendingKind::Remove)
                            && !installed_paths.contains(live.as_path())
                            && live.is_dir()),
                    ..CoreViewModel::default()
                };
                apply_core_source(&mut card, Some(&InstallSource::Local));
                if let Some(package) = package {
                    apply_package(&mut card, package);
                }
                items.push(card);
            }
        }
        for (stem, package) in &staged {
            if shown_stages.contains(*stem) || self.plugin_errors.contains_key(*stem) {
                continue;
            }
            let mut card = CoreViewModel {
                name: (*stem).into(),
                stem: (*stem).into(),
                state: "pending-install".into(),
                removable: true,
                ..CoreViewModel::default()
            };
            apply_core_source(&mut card, Some(&InstallSource::Local));
            if let Some(package) = package {
                card.id.clone_from(&package.receipt.plugin_id);
                apply_package(&mut card, package);
            }
            items.push(card);
        }
        let updates_available = items
            .iter()
            .filter(|item| !item.update_version.is_empty())
            .count();
        let update_all_count = items
            .iter()
            .filter(|item| self.can_batch_update(item))
            .count();
        for (origin, packages) in releases {
            let source = online_source(origin)?;
            for (id, entry) in packages {
                if blocked.contains(id) {
                    continue;
                }
                let installed = inventory.packages().get(id);
                let staged_source = staged_by_id
                    .get(id)
                    .map(|(_, package)| &package.receipt.source);
                if installed.is_some_and(|core| core.source() == Some(&source))
                    || staged_source == Some(&source)
                {
                    continue;
                }
                let mut card=shinki_emu_manager_domain::cores::release_card(
                    entry, false, installed.is_some()||staged_source.is_some(),self.download_view(id,origin)
                );
                apply_core_source(&mut card, Some(&source));
                items.push(card);
            }
        }
        let mut sources = if online_core_downloads() {
            self.core_sources.view()
        } else {
            Vec::new()
        };
        let official_sync =
            self.core_sources.official_enabled() && self.metadata_sync.request.is_some();
        if let Some(official) = sources
            .iter_mut()
            .find(|source| source.official && source.enabled)
        {
            let repository = self
                .metadata_catalog
                .as_ref()
                .and_then(|catalog| catalog.runtime_cores.as_ref());
            if let Some(repository) = repository {
                official.core_count = i32::try_from(
                    repository
                        .entries
                        .iter()
                        .filter(|entry| release_matches_target(entry))
                        .map(|entry| entry.plugin_id.as_str())
                        .collect::<BTreeSet<_>>()
                        .len(),
                )
                .unwrap_or(i32::MAX);
                official.last_synced = self
                    .metadata_sync
                    .record
                    .synced_at_unix_ms
                    .map(local_time_label)
                    .unwrap_or_default();
            }
            official.status = if official_sync {
                "syncing"
            } else if self.metadata_sync.error.is_some() {
                "error"
            } else if repository.is_some() {
                "ready"
            } else {
                "idle"
            }
            .into();
            if !official_sync {
                official.error = self
                    .metadata_sync
                    .error
                    .as_deref()
                    .map(|error| describe_error(error).title)
                    .unwrap_or_default();
            }
        }
        if let Some(catalog) = &self.metadata_catalog {
            for card in &mut items {
                if matches!(card.origin_kind.as_str(), "official" | "bundled")
                    && let Some(title) = catalog.core_titles.get(&card.id)
                {
                    card.name.clone_from(title);
                }
            }
        }
        shinki_emu_manager_domain::cores::sort_cards(&mut items);
        Ok(CoresViewModel {
            items,
            engines: core_engine_choices(),
            restart_required: self.staged_cores_need_restart()
                && pending
                    .keys()
                    .any(|stem| !self.plugin_errors.contains_key(stem)),
            updates_available: i32::try_from(updates_available).unwrap_or(i32::MAX),
            update_all_count: i32::try_from(update_all_count).unwrap_or(i32::MAX),
            online_downloads: online_core_downloads(),
            local_install,
            sources_syncing: online_core_downloads()
                && (official_sync || self.core_sources.syncing()),
            sources,
            source_error: self.core_sources.error().into(),
            source_added: self.core_sources.added(),
            pending_replacement: self
                .core_replacement
                .as_ref()
                .map(|pending| {
                    let mut view = pending.view.clone();
                    if matches!(&pending.input, ReplacementInput::Online { source: InstallSource::Official, .. })
                        && let Some(title) = self.metadata_catalog.as_ref()
                            .and_then(|catalog| catalog.core_titles.get(&view.package_id))
                    {
                        view.display_name.clone_from(title);
                    }
                    view
                })
                .unwrap_or_default(),
            batch: self.batch_view(),
            ..CoresViewModel::default()
        })
    }

    fn staged_cores_need_restart(&self) -> bool {
        cfg!(target_os = "android") || self.cores_started()
    }

    /// Stage a user-selected core ZIP independently of the download catalog.
    pub(super) fn install_core(&mut self, source: &Path) -> Result<ManagerViewModel, String> {
        if self.core_replacement.is_some() {
            return Err(REPLACE_REQUIRED.into());
        }
        if !source
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            return Err("SHINKI_EMU_CORE_PACKAGE_FORMAT".into());
        }
        let cores = self.cores_dir()?;
        let preview = core_package::preview_local_package_v2(source, &cores)?;
        let manifest = &preview.manifest;
        self.require_writable_package(&cores, &manifest.plugin_id)?;
        let slots = InstallSlots::read(&cores, &manifest.plugin_id)?;
        if slots.needs_replacement(&InstallSource::Local, &preview.archive_sha256) {
            self.core_replacement = Some(slots.replacement(
                ReplacementInput::Local(source.to_owned()),
                IncomingPackage {
                    package_id: &manifest.plugin_id,
                    runtime: &manifest.runtime,
                    version: &manifest.version,
                    identity: manifest.identity.as_ref(),
                    archive_sha256: &preview.archive_sha256,
                    source: &InstallSource::Local,
                },
            ));
        } else {
            self.stage_local(
                source,
                InstallIntent::InstallPreviewed(preview.archive_sha256),
            )?;
            self.forget_batch_member(&manifest.plugin_id);
        }
        self.model()
    }

    fn stage_local(&mut self, archive: &Path, intent: InstallIntent) -> Result<(), String> {
        let package = core_package::stage_package_v2(archive, &self.cores_dir()?, InstallSource::Local, intent, None)
            .inspect_err(|error| {
                tracing::warn!(event = "shinki.emu.manager.core_install_failed", diagnostic_code = %error);
            })?;
        self.plugin_errors.remove(&package.receipt.stem);
        self.core_failures.remove(&package.receipt.plugin_id);
        self.core_download_sources
            .remove(&package.receipt.plugin_id);
        Ok(())
    }

    fn require_writable_package(&self, cores: &Path, package_id: &str) -> Result<(), String> {
        if self.core_downloads.is_running(package_id) {
            return Err("SHINKI_EMU_CORE_DOWNLOAD_PENDING".into());
        }
        if self
            .registry
            .installed()
            .packages()
            .get(package_id)
            .is_some_and(|package| {
                package.bundled() || package.library.parent().and_then(Path::parent) != Some(cores)
            })
        {
            return Err(format!("{INSTALL_COLLISION}: {package_id}"));
        }
        Ok(())
    }

    fn download_view(&self, plugin_id: &str, origin: &str) -> CoreDownloadViewModel {
        if self
            .core_download_sources
            .get(plugin_id)
            .is_none_or(|source| source != origin)
        {
            return CoreDownloadViewModel::default();
        }
        if let Some(progress) = self.core_downloads.progress(plugin_id) {
            return CoreDownloadViewModel {
                phase: phase_name(progress.phase).into(),
                received: progress.received,
                total: progress.total,
                bytes_per_second: progress.bytes_per_second,
                error: String::new(),
            };
        }
        self.core_failures
            .get(plugin_id)
            .map(|raw| {
                let message = describe_error(raw);
                CoreDownloadViewModel {
                    phase: "failed".into(),
                    error: if message.detail.is_empty() {
                        message.title
                    } else {
                        format!("{}\n{}", message.title, message.detail)
                    },
                    ..CoreDownloadViewModel::default()
                }
            })
            .unwrap_or_default()
    }

    fn batch_view(&self) -> CoreBatchViewModel {
        let Some(batch) = &self.core_batch else {
            return CoreBatchViewModel::default();
        };
        batch.view(|id,member|{
            match self.core_downloads.progress(id) {
                Some(progress) if matches!(progress.phase,Phase::Verifying|Phase::Installing)=>1.0,
                Some(progress) if member.size>0=>progress.received as f64/member.size as f64,
                _=>0.0
            }
        })
    }

    fn queue_core_download(
        &mut self,
        entry: RuntimeRelease,
        source: InstallSource,
        intent: InstallIntent,
    ) -> Result<u64, String> {
        require_online_core_downloads()?;
        let wake = self
            .host_wake
            .clone()
            .ok_or("SHINKI_EMU_HOST_WAKE_REQUIRED")?;
        let size = entry.size;
        let cores = self.cores_dir()?;
        let package_id = entry.plugin_id.clone();
        let origin = source_id(&source).to_owned();
        self.core_downloads
            .start(entry, source, intent, cores, wake)?;
        self.core_download_sources
            .insert(package_id.clone(), origin);
        self.core_failures.remove(&package_id);
        Ok(size)
    }

    /// Install, update, or ask to replace the package from the selected source.
    pub(super) fn install_online_core(
        &mut self,
        package_id: &str,
        origin: &str,
    ) -> Result<ManagerViewModel, String> {
        require_online_core_downloads()?;
        if self.core_replacement.is_some() {
            return Err(REPLACE_REQUIRED.into());
        }
        let source = online_source(origin)?;
        let entry = self
            .downloadable_core(package_id, source_id(&source))
            .cloned()
            .ok_or(NOT_AVAILABLE)?;
        let cores = self.cores_dir()?;
        self.require_writable_package(&cores, package_id)?;
        let slots = InstallSlots::read(&cores, package_id)?;
        if slots.needs_replacement(&source, &entry.sha256) {
            let replacement = slots.replacement(
                ReplacementInput::Online {
                    source: source.clone(),
                    release: Box::new(entry.clone()),
                },
                IncomingPackage {
                    package_id,
                    runtime: &entry.runtime,
                    version: &entry.version,
                    identity: entry.identity.as_ref(),
                    archive_sha256: &entry.sha256,
                    source: &source,
                },
            );
            self.core_replacement = Some(replacement);
        } else {
            self.queue_core_download(entry, source, InstallIntent::Install)?;
            self.forget_batch_member(package_id);
        }
        self.model()
    }

    pub(super) fn confirm_core_replacement(&mut self) -> Result<ManagerViewModel, String> {
        let Some(PendingReplacement {
            input,
            consent,
            view,
        }) = self.core_replacement.take()
        else {
            return self.model();
        };
        let package_id = &view.package_id;
        let intent = InstallIntent::Replace(consent);
        self.require_writable_package(&self.cores_dir()?, package_id)?;
        match input {
            ReplacementInput::Local(archive) => self.stage_local(&archive, intent)?,
            ReplacementInput::Online { source, release } => {
                // Do not fetch a different release or a now-disabled/removed source.
                if self.downloadable_core(package_id, source_id(&source)) != Some(release.as_ref())
                {
                    return Err(NOT_AVAILABLE.into());
                }
                self.queue_core_download(*release, source, intent)?;
            }
        }
        self.forget_batch_member(package_id);
        self.model()
    }

    pub(super) fn cancel_core_replacement(&mut self) -> Result<ManagerViewModel, String> {
        self.core_replacement = None;
        self.model()
    }

    fn forget_batch_member(&mut self, package_id: &str) {
        if let Some(batch) = &mut self.core_batch {
            batch.forget(package_id);
            if batch.members.is_empty() {
                self.core_batch = None;
            }
        }
    }

    fn can_batch_update(&self, item: &CoreViewModel) -> bool {
        shinki_emu_manager_domain::cores::batch_target(item,self.core_downloads.is_running(&item.id))
    }

    /// The currently installed source and package must still match the batch choice.
    fn start_batch_update(&mut self, package_id: &str, origin: &str) -> Result<u64, String> {
        let cores = self.cores_dir()?;
        self.require_writable_package(&cores, package_id)?;
        let source = online_source(origin)?;
        let entry = self
            .downloadable_core(package_id, origin)
            .cloned()
            .ok_or(NOT_AVAILABLE)?;
        let slots = InstallSlots::read(&cores, package_id)?;
        let installed = slots.installed.as_ref().ok_or(NOT_AVAILABLE)?;
        if installed.receipt.source != source
            || slots.pending.is_some()
            || core_package::pending_entries(&cores)?.get(&installed.receipt.stem)
                == Some(&PendingKind::Remove)
            || !release_order(
                (&entry.version, entry.identity.as_ref()),
                (
                    &installed.manifest.version,
                    installed.manifest.identity.as_ref(),
                ),
            )
            .is_gt()
        {
            return Err(NOT_AVAILABLE.into());
        }
        self.queue_core_download(entry, source, InstallIntent::Install)
    }

    /// Download every installed core that has a newer release, at most
    /// `core_download::MAX_PARALLEL` at a time.
    pub(super) fn update_all_cores(&mut self) -> Result<ManagerViewModel, String> {
        require_online_core_downloads()?;
        if self
            .core_batch
            .as_ref()
            .is_some_and(|batch| !batch.finished())
        {
            return Err("SHINKI_EMU_CORE_DOWNLOAD_PENDING".into());
        }
        let targets = self
            .cores_view()?
            .items
            .into_iter()
            .filter(|item| self.can_batch_update(item))
            .map(|item| (item.id, item.origin_id))
            .collect();
        self.start_core_batch(targets)
    }

    /// Start a new run with the failed members of the last one.
    pub(super) fn retry_failed_cores(&mut self) -> Result<ManagerViewModel, String> {
        require_online_core_downloads()?;
        let failed = self
            .core_batch
            .as_ref()
            .filter(|batch| batch.finished())
            .map(CoreBatch::retry)
            .unwrap_or_default();
        self.start_core_batch(failed)
    }

    fn start_core_batch(
        &mut self,
        targets: Vec<(String, String)>,
    ) -> Result<ManagerViewModel, String> {
        if targets.is_empty() {
            return Err("SHINKI_EMU_CORE_NO_UPDATES".into());
        }
        let mut batch = CoreBatch::default();
        for (id, source) in targets {
            let size = match self.start_batch_update(&id, &source) {
                Ok(size) => size,
                Err(error) => {
                    batch.failed.insert(id.clone());
                    if !self.core_downloads.is_running(&id) {
                        self.core_download_sources
                            .insert(id.clone(), source.clone());
                        self.core_failures.insert(id.clone(), error);
                    }
                    0
                }
            };
            batch.members.insert(id, BatchMember { source, size });
        }
        tracing::info!(
            event = "shinki.emu.manager.core_batch_started",
            cores = batch.members.len()
        );
        self.core_batch = Some(batch);
        self.summarize_core_batch();
        self.model()
    }

    pub(super) fn cancel_core_download(
        &mut self,
        plugin_id: &str,
    ) -> Result<ManagerViewModel, String> {
        if self.core_downloads.cancel(plugin_id)? {
            self.core_download_sources.remove(plugin_id);
            match &mut self.core_batch {
                Some(batch)
                    if batch.members.contains_key(plugin_id) && !batch.is_done(plugin_id) =>
                {
                    batch.cancelled.insert(plugin_id.into());
                    self.summarize_core_batch();
                }
                _ => self.show_snackbar(tr!("已取消下载"), None),
            }
        }
        self.model()
    }

    /// Cancel every member still queued or transferring; members already
    /// being installed finish normally.
    pub(super) fn cancel_core_batch(&mut self) -> Result<ManagerViewModel, String> {
        let running: Vec<String> = self
            .core_batch
            .as_ref()
            .map(|batch| {
                batch
                    .members
                    .keys()
                    .filter(|id| !batch.is_done(id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for plugin_id in running {
            if self.core_downloads.cancel(&plugin_id).unwrap_or(false) {
                self.core_download_sources.remove(&plugin_id);
                if let Some(batch) = &mut self.core_batch {
                    batch.cancelled.insert(plugin_id);
                }
            }
        }
        self.summarize_core_batch();
        self.model()
    }

    /// Hide the summary of a finished run.
    pub(super) fn dismiss_core_batch(&mut self) -> Result<ManagerViewModel, String> {
        if self.core_batch.as_ref().is_some_and(CoreBatch::finished) {
            self.core_batch = None;
        }
        self.model()
    }

    /// Collect finished downloads; true while anything changed or runs.
    pub(super) fn poll_core_downloads(&mut self) -> bool {
        let finished = self.core_downloads.finished();
        let changed = !finished.is_empty() || !self.core_downloads.is_idle();
        let restart_required = self.staged_cores_need_restart();
        for done in finished {
            let batch = self.core_batch.as_mut().filter(|batch| {
                batch.members.contains_key(&done.plugin_id) && !batch.is_done(&done.plugin_id)
            });
            match done.result {
                Ok(stem) => {
                    self.core_failures.remove(&done.plugin_id);
                    self.core_download_sources.remove(&done.plugin_id);
                    self.plugin_errors.remove(&stem);
                    tracing::info!(
                        event = "shinki.emu.manager.core_staged",
                        core = %stem,
                        version = %done.version
                    );
                    match batch {
                        Some(batch) => {
                            batch.succeeded.insert(done.plugin_id);
                        }
                        None if restart_required => self.show_snackbar(
                            tr!("核心已下载，重启后生效"),
                            Some(snackbar::SnackbarAction::Restart),
                        ),
                        None => self.show_snackbar(tr!("核心已下载"), None),
                    }
                }
                Err(error) => {
                    let title = describe_error(&error).title;
                    self.core_failures.insert(done.plugin_id.clone(), error);
                    match batch {
                        Some(batch) => {
                            batch.failed.insert(done.plugin_id);
                        }
                        None => self.show_snackbar(title, None),
                    }
                }
            }
        }
        self.summarize_core_batch();
        changed
    }

    /// One snackbar per finished run, offering a single restart.
    fn summarize_core_batch(&mut self) {
        let Some(batch) = &mut self.core_batch else {
            return;
        };
        if batch.summarized || !batch.finished() {
            return;
        }
        batch.summarized = true;
        let (succeeded, failed) = (batch.succeeded.len(), batch.failed.len());
        tracing::info!(
            event = "shinki.emu.manager.core_batch_finished",
            succeeded,
            failed,
            cancelled = batch.cancelled.len()
        );
        let text = match (succeeded, failed) {
            (0, 0) => tr!("已取消全部更新").to_owned(),
            (_, 0) => tr!("已更新 {count} 个核心，重启后生效", count = succeeded),
            (0, _) => tr!("{count} 个核心更新失败，可以在核心页重试", count = failed),
            _ => tr!(
                "已更新 {succeeded} 个核心，{failed} 个失败",
                succeeded = succeeded,
                failed = failed
            ),
        };
        let action = (succeeded > 0).then_some(snackbar::SnackbarAction::Restart);
        self.show_snackbar(text, action);
    }

    /// Cancel a pending install, or mark an installed user core for removal.
    pub(super) fn uninstall_core(&mut self, stem: &str) -> Result<ManagerViewModel, String> {
        let view = self.cores_view()?;
        let card = view
            .items
            .iter()
            .find(|item| !stem.is_empty() && item.stem == stem && item.removable)
            .ok_or("SHINKI_EMU_CORE_UNINSTALL_BUNDLED")?;
        if !card.id.is_empty() && self.core_downloads.is_running(&card.id) {
            return Err("SHINKI_EMU_CORE_DOWNLOAD_PENDING".into());
        }
        let cores = self.cores_dir()?;
        let staged = cores.join(core_package::PENDING).join(stem);
        let installed = cores.join(stem);
        let rejected_stage = self.plugin_errors.contains_key(stem);
        let staged = fs::symlink_metadata(staged).is_ok_and(|metadata| metadata.is_dir());
        let installed = fs::symlink_metadata(installed).is_ok_and(|metadata| metadata.is_dir());
        if staged
            && (matches!(card.state.as_str(), "pending-install" | "pending-update")
                || !installed
                || rejected_stage)
        {
            core_package::cancel_pending_install(&cores, stem)?;
            self.plugin_errors.remove(stem);
        } else if installed {
            core_package::mark_removal(&cores, stem)?;
        } else {
            return Err("SHINKI_EMU_CORE_UNINSTALL_BUNDLED".into());
        }
        self.model()
    }

    /// Filter diagnostics directly by directory stem, or by ID for a bundled
    /// core without a package directory. An empty filter returns all logs.
    pub(super) fn log_text(&self, core: &str) -> Result<(String, usize), String> {
        const MAX_LINES: usize = 200;
        // Keep the snapshot small enough to copy through Android's clipboard service.
        let mut remaining = 256 * 1024;
        let mut lines = Vec::new();
        let directory = self.data_dir.join("diagnostics");
        for archive in 0..=diagnostics::ARCHIVES {
            let name = if archive == 0 {
                diagnostics::FILE_NAME.to_owned()
            } else {
                format!("{}.{archive}", diagnostics::FILE_NAME)
            };
            let tail = read_log_tail(&directory.join(name), &mut remaining)
                .map_err(|_| "SHINKI_EMU_LOG_READ")?;
            lines.extend(
                tail.rsplit(|&byte| byte == b'\n')
                    .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
                    .filter(|value| core.is_empty() || log_matches_core(value, core))
                    .take(MAX_LINES - lines.len())
                    .map(|value| render_log_line(&value)),
            );
            if remaining == 0 || lines.len() == MAX_LINES {
                break;
            }
        }
        Ok((lines.join("\n"), lines.len()))
    }

    pub(super) fn engine_action(&mut self, control: u32) -> Result<(), String> {
        let (epoch, plugin_id) = {
            let active = self
                .active
                .as_ref()
                .filter(|active| active.opened && active.closing.is_none())
                .ok_or_else(|| "SHINKI_EMU_ENGINE_ACTION_UNAVAILABLE".to_owned())?;
            let plugin_id = self
                .candidates
                .get(&active.game_id)
                .map(|candidate| candidate.plugin_id.clone())
                .ok_or_else(|| "SHINKI_EMU_ENGINE_ACTION_UNAVAILABLE".to_owned())?;
            (active.epoch, plugin_id)
        };
        let listed = self.registry.core_metadata().any(|meta| {
            meta.descriptor.plugin_id == plugin_id
                && meta.menu.iter().any(|item| item.control == control)
        });
        if !listed {
            return Err("SHINKI_EMU_ENGINE_ACTION_UNAVAILABLE".into());
        }
        self.action_message.clear();
        self.registry.action(epoch, control)
    }
}

fn log_event(value: &serde_json::Value) -> Option<&str> {
    value
        .get("event")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            value
                .get("fields")
                .and_then(|fields| fields.get("event"))
                .and_then(serde_json::Value::as_str)
        })
}

fn log_fields(value: &serde_json::Value) -> Option<&serde_json::Value> {
    value.get("fields")
}

fn json_contains_core(value: &serde_json::Value, core: &str) -> bool {
    match value {
        serde_json::Value::String(text) => text_mentions_core(text, core),
        serde_json::Value::Array(items) => items.iter().any(|item| json_contains_core(item, core)),
        serde_json::Value::Object(map) => map.values().any(|item| json_contains_core(item, core)),
        _ => false,
    }
}

fn text_mentions_core(text: &str, core: &str) -> bool {
    text.split(|ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_')))
        .any(|word| {
            let word = word.trim_end_matches('.');
            word == core
                || [".dll", ".so", ".dylib", ".remove"]
                    .into_iter()
                    .any(|suffix| word.strip_suffix(suffix) == Some(core))
        })
}

fn read_log_tail(path: &Path, remaining: &mut u64) -> io::Result<Vec<u8>> {
    let mut file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let end = file.metadata()?.len();
    let size = end.min(*remaining);
    file.seek(SeekFrom::Start(end - size))?;
    let mut bytes = Vec::with_capacity(size as usize);
    file.take(size).read_to_end(&mut bytes)?;
    *remaining -= size;
    if let Some(last) = bytes.iter().rposition(|&byte| byte == b'\n') {
        bytes.truncate(last);
    } else {
        bytes.clear();
    }
    if end > size {
        let start = bytes
            .iter()
            .position(|&byte| byte == b'\n')
            .map_or(bytes.len(), |i| i + 1);
        bytes.drain(..start);
    }
    Ok(bytes)
}

fn log_matches_core(value: &serde_json::Value, core: &str) -> bool {
    log_event(value).is_some_and(|event| event.contains(core))
        || log_fields(value).is_some_and(|fields| json_contains_core(fields, core))
}

fn render_field_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn render_log_line(value: &serde_json::Value) -> String {
    let timestamp = value
        .get("timestamp")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let stamp = timestamp.replace('T', " ");
    let level = value
        .get("level")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_ascii_uppercase();
    let event = log_event(value).unwrap_or("");
    let mut pairs = Vec::new();
    if let Some(fields) = log_fields(value).and_then(serde_json::Value::as_object) {
        let mut keys: Vec<_> = fields.keys().cloned().collect();
        keys.sort();
        for key in keys {
            if let Some(field) = fields.get(&key) {
                pairs.push(format!("{key}={}", render_field_value(field)));
            }
        }
    }
    let rendered = format!("{stamp} {level} {event}");
    if pairs.is_empty() {
        rendered
    } else {
        format!("{rendered} {}", pairs.join(" "))
    }
}
