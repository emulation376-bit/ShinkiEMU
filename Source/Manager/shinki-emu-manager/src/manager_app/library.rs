use super::*;
use shinki_emu_manager_core::{LibraryError};
use shinki_emu_probe::detection::EngineDetection;
use shinki_emu_manager_ui_slint::tr;

#[cfg(target_os = "android")]
pub(super) fn saf_only_problem() -> &'static str {
    tr!("此游戏文件夹由系统文件提供程序管理，当前核心无法直接读取。")
}

/// `ShinkiLibraryTree.localPath` never maps another authority's documents to a path,
/// whatever the permission. For the external-storage provider, whether a path exists
/// is only known once it is readable, so that case stays `"provider"`.
#[cfg(target_os = "android")]
pub(super) fn provider_access(location: &str) -> &'static str {
    use shinki_emu_manager::platform::android_tree::authority;
    if authority(location) == "com.android.externalstorage.documents" {
        "provider"
    } else {
        "unmappable"
    }
}

#[cfg(target_os = "android")]
fn android_game_paths(games: &[GameRecord]) -> BTreeMap<String, PathBuf> {
    use shinki_emu_manager::platform::android_tree::{is_library_uri, local_path};

    games
        .iter()
        .filter(|game| is_library_uri(&game.location))
        .filter_map(|game| {
            let path = local_path(&game.location).ok().flatten()?;
            Some((game.game_id.clone(), path))
        })
        .collect()
}

impl ShinkiEmuManagerController {
    /// Persist a root and recognize its directories without native activation.
    pub(super) fn add_game_directory(&mut self, path: &Path) -> Result<ManagerViewModel, String> {
        #[cfg(target_os = "android")]
        if path
            .to_str()
            .is_some_and(shinki_emu_manager::platform::android_tree::is_library_uri)
        {
            self.register_library_root(path.to_owned(), true)?;
            return self.model();
        }
        let Ok(Some(root)) = probe_worker::canonical_directory(path) else {
            return self.model();
        };
        self.register_library_root(root, true)?;
        self.model()
    }

    pub(super) fn register_library_root(
        &mut self,
        root: PathBuf,
        interactive: bool,
    ) -> Result<(), String> {
        if shinki_emu_patch::is_staging_path(&root) {
            return Err(
                "SHINKI_EMU_PATCH_INVALID_REQUEST: private staging cannot be imported".into(),
            );
        }
        #[cfg(target_os = "android")]
        ensure_android_library_nomedia(&root);
        if self
            .library
            .add_library_root(root.to_str().ok_or("SHINKI_EMU_GAME_PATH_UTF8")?)
            .map_err(|error| error.to_string())?
        {
            self.queue_library_root(root, interactive);
            self.sync_store_default_library_root();
        }
        Ok(())
    }

    /// Stop scanning a root; its games stay in the library.
    pub(super) fn remove_library_root(&mut self, path: &str) -> Result<ManagerViewModel, String> {
        if self
            .library
            .remove_library_root(path)
            .map_err(|error| error.to_string())?
        {
            self.library_root_removed(Path::new(path));
            self.sync_store_default_library_root();
        }
        self.model()
    }

    #[cfg(target_os = "android")]
    pub(super) fn refresh_android_game_paths(&mut self) -> Result<(), String> {
        let games = self
            .library
            .list_games()
            .map_err(|error| error.to_string())?;
        self.saf_paths = android_game_paths(&games);
        Ok(())
    }

    pub(super) fn onboarding_completed(&self) -> Result<bool, String> {
        Ok(self
            .library
            .app_state::<bool>(ONBOARDING_COMPLETED_KEY)
            .map_err(|error| error.to_string())?
            .unwrap_or(false))
    }

    pub(super) fn finish_onboarding(&mut self) -> Result<ManagerViewModel, String> {
        self.library
            .set_app_state(ONBOARDING_COMPLETED_KEY, &true)
            .map_err(|error| error.to_string())?;
        self.model()
    }

    pub(super) fn game_location(&self, game_id: &str) -> Result<PathBuf, String> {
        let game = self.game(game_id)?;
        self.native_game_directory(&game).map(Path::to_owned)
    }

    pub(super) fn mapped_game_directory<'a>(&'a self, game: &'a GameRecord) -> Option<&'a Path> {
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", not(target_env = "ohos"))
        ))]
        if optical::is_optical(&game.location) {
            return self
                .available_optical_game(game)
                .map(|binding| binding.path.as_path());
        }
        #[cfg(target_os = "android")]
        if shinki_emu_manager::platform::android_tree::is_library_uri(&game.location) {
            return self.saf_paths.get(&game.game_id).map(PathBuf::as_path);
        }
        Some(Path::new(&game.location))
    }

    pub(super) fn native_game_directory<'a>(
        &'a self,
        game: &'a GameRecord,
    ) -> Result<&'a Path, String> {
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", not(target_env = "ohos"))
        ))]
        if optical::is_optical(&game.location) {
            let binding = self
                .available_optical_game(game)
                .ok_or(OPTICAL_MEDIA_UNAVAILABLE)?;
            binding.volume.validate()?;
            return Ok(&binding.path);
        }
        #[cfg(target_os = "android")]
        if shinki_emu_manager::platform::android_tree::is_library_uri(&game.location) {
            use shinki_emu_manager::platform::android_tree::local_path;
            return self
                .mapped_game_directory(game)
                .filter(|path| local_path(&game.location).ok().flatten().as_deref() == Some(*path))
                .ok_or_else(|| {
                    format!(
                        "SHINKI_EMU_ANDROID_TREE_NATIVE_PATH: {}",
                        saf_only_problem()
                    )
                });
        }
        Ok(Path::new(&game.location))
    }

    pub(super) fn display_game_location<'a>(&'a self, location: &'a str) -> &'a str {
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", not(target_env = "ohos"))
        ))]
        if let Some(binding) = self.optical_games.get(location) {
            return binding.path.to_str().unwrap_or(location);
        }
        location
    }

    pub(super) fn remove_from_library(
        &mut self,
        game_id: &str,
    ) -> Result<ManagerViewModel, String> {
        if self
            .active
            .as_ref()
            .is_some_and(|active| active.game_id == game_id)
        {
            self.ensure_owner_idle()?;
        }
        let game = self.game(game_id)?;
        self.library
            .exclude_game(game_id)
            .map_err(|error| error.to_string())?;
        self.auto_link_queue.retain(|id| id != game_id);
        if self.navigation.selected_case_id.as_deref() == Some(game_id) {
            self.navigation.selected_case_id = None;
        }
        if self.patch_game_id.as_deref() == Some(game_id) && !self.patch_busy() {
            self.patch_game_id = None;
            self.patch_state = Default::default();
        }
        self.last_excluded = Some(game_id.to_owned());
        self.show_snackbar(
            tr!("已从资料库移除《{title}》", title = game.display_title()),
            Some(snackbar::SnackbarAction::Undo),
        );
        self.model()
    }

    pub(super) fn undo_remove(&mut self) -> Result<ManagerViewModel, String> {
        let game_id = self
            .last_excluded
            .clone()
            .ok_or("SHINKI_EMU_UNDO_UNAVAILABLE")?;
        self.restore_game(&game_id)
    }

    pub(super) fn restore_game(&mut self, game_id: &str) -> Result<ManagerViewModel, String> {
        if !self
            .library
            .restore_game(game_id)
            .map_err(|error| error.to_string())?
        {
            return Err("SHINKI_EMU_GAME_NOT_FOUND".into());
        }
        if self.last_excluded.as_deref() == Some(game_id) {
            self.last_excluded = None;
        }
        self.model()
    }

    pub(super) fn delete_excluded_game(
        &mut self,
        game_id: &str,
    ) -> Result<ManagerViewModel, String> {
        if self.library_scan.is_some() {
            return Err(tr!("请等待当前扫描结束后再删除忽略记录。").into());
        }
        if !self
            .library
            .delete_excluded_game(game_id)
            .map_err(|error| error.to_string())?
        {
            return Err("SHINKI_EMU_GAME_NOT_FOUND".into());
        }
        self.clear_probe_state(game_id)?;
        if self.last_excluded.as_deref() == Some(game_id) {
            self.last_excluded = None;
        }
        self.model()
    }

    pub(super) fn apply_missing_local_games(
        &mut self,
        missing: BTreeSet<String>,
    ) -> Result<(), String> {
        for id in &missing {
            self.clear_probe_state(id)?;
        }
        if self
            .navigation.selected_case_id
            .as_ref()
            .is_some_and(|id| missing.contains(id))
        {
            self.navigation.selected_case_id = None;
        }
        if self
            .patch_game_id
            .as_ref()
            .is_some_and(|id| missing.contains(id))
        {
            self.patch_game_id = None;
            self.patch_state = Default::default();
        }
        self.missing_local_games = missing;
        Ok(())
    }

    pub(super) fn visible_library_games(&self) -> Result<impl Iterator<Item = GameRecord> + '_, String> {
        let excluded: BTreeSet<String> = self
            .library
            .excluded_games()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|game| game.game_id)
            .collect();
        Ok(self.library.list_games().map_err(|error| error.to_string())?
            .into_iter()
            .filter(move |game| {
                !excluded.contains(&game.game_id)
                    && !self.missing_local_games.contains(&game.game_id)
            }))
    }

    pub(super) fn first_visible_game(&self) -> Result<Option<String>, String> {
        Ok(self.visible_library_games()?.next().map(|game| game.game_id))
    }

    pub(super) fn open(mailbox: FrameMailbox) -> Result<Self, String> {
        Self::open_library(platform_data_dir()?, mailbox, parse_game_roots())
    }

    pub(super) fn open_library(
        data_dir: PathBuf,
        mailbox: FrameMailbox,
        game_roots: Vec<PathBuf>,
    ) -> Result<Self, String> {
        fs::create_dir_all(&data_dir).map_err(|_| "SHINKI_EMU_DATA_DIRECTORY_CREATE")?;
        #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
        let library_lease = library_lease::LibraryLease::acquire(&data_dir)?;
        #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
        let data_dir = library_lease.root().to_owned();
        let mut library =
            Library::open(data_dir.join("library.sqlite3")).map_err(|error| match error {
                LibraryError::SchemaIncompatible => {
                    tr!("此版本无法打开游戏库数据库。原文件已保留，请使用兼容版本。").into()
                }
                other => other.to_string(),
            })?;
        library
            .settle_abandoned_sessions(unix_time_ms()?)
            .map_err(|error| error.to_string())?;
        translation::migrate_provider_book(&mut library)?;
        // Settle last session's staged packages before reading manifests. Native
        // initialization remains deferred until an explicit selected action.
        let pending_failures = match prepare_core_directory(&data_dir) {
            Ok(cores) => apply_startup_core_packages(&cores),
            Err(error) => {
                tracing::warn!(%error, "core storage unavailable at library startup");
                Vec::new()
            }
        };

        let registry = owner::FamilyOwner::new(data_dir.clone(), mailbox.clone());

        let input_mapping = library
            .load_input_mapping()
            .map_err(|error| error.to_string())?
            .unwrap_or_else(default_vn_preset);
        let filter_settings = library
            .filter_settings()
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let metadata_catalog = metadata_cache::select_catalog(
            &data_dir,
            metadata_cache::bundled_directory().as_deref(),
        );
        let metadata_sync_record = library
            .app_state::<metadata_sync::SyncRecord>(metadata_sync::METADATA_SYNC_KEY)
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let metadata = MetadataRuntime::start()?;
        let auto_link_attempted = library
            .app_state::<BTreeSet<String>>(metadata_auto_link::AUTO_LINK_ATTEMPTED_KEY)
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        let appearance = library.appearance_settings().map_err(|e| e.to_string())?;
        let games = library.list_games().map_err(|error| error.to_string())?;
        let mut pinned_releases = BTreeMap::new();
        for game in &games {
            if let Some(release) = library
                .game_release(&game.game_id)
                .map_err(|error| error.to_string())?
            {
                pinned_releases.insert(game.game_id.clone(), release);
            }
        }
        let translation_enabled = library
            .app_state::<bool>(TRANSLATION_ENABLED_KEY)
            .map_err(|error| error.to_string())?
            .unwrap_or(false);
        let sensitive_covers = library
            .app_state::<bool>(SENSITIVE_COVERS_KEY)
            .map_err(|error| error.to_string())?
            .unwrap_or(false);
        let primary_metadata_provider = library
            .app_state::<String>(PRIMARY_METADATA_PROVIDER_KEY)
            .map_err(|error| error.to_string())?
            .filter(|value| matches!(value.as_str(), "auto" | "nextmoe" | "vndb"))
            .unwrap_or_else(|| "auto".into());
        let self_update = self_update::State::load(&library)?;
        let core_sources = core_sources::State::load(&library)?;
        #[cfg(any(
            windows,
            target_os = "macos",
            all(target_os = "linux", not(target_env = "ohos"))
        ))]
        let optical_games = games
            .iter()
            .filter(|game| optical::is_optical(&game.location))
            .filter_map(|game| match library.app_state(&game.location) {
                Ok(Some(binding)) => Some(Ok((game.location.clone(), binding))),
                Ok(None) => None,
                Err(error) => Some(Err(error.to_string())),
            })
            .collect::<Result<_, _>>()?;
        let default_store_root = store::select_default_library_root(
            &library.library_roots().map_err(|error| error.to_string())?,
            &data_dir,
        );
        let mut controller = Self {
            navigation: Default::default(),
            library,
            self_update,
            core_sources,
            core_replacement: None,
            registry,
            candidates: BTreeMap::new(),
            startup_state: background::StartupState::Waiting,
            native_action: None,
            native_failures: BTreeMap::new(),
            configuration_errors: BTreeMap::new(),
            pending_config_path: None,
            config_path_error: None,
            probe_choices: BTreeMap::new(),
            missing_local_games: BTreeSet::new(),
            diagnostic: String::new(),
            retired_diagnostic: None,
            diagnostic_severity: "info",
            plugin_errors: pending_failures.into_iter().collect(),
            store: store::StoreRuntime::new(&data_dir, default_store_root),
            data_dir,
            extensions: None,
            game_roots,
            mailbox,
            active: None,
            active_play_session: None,
            pending_events: Vec::new(),
            window_state: None,
            menu_suspended: false,
            game_viewport: None,
            #[cfg(target_os = "android")]
            deferred_game_launch: None,
            host_wake: None,
            physical_keys: Default::default(),
            metadata_catalog,
            metadata_sync: metadata_sync::SyncState {
                record: metadata_sync_record,
                ..Default::default()
            },
            pinned_releases,
            filter_settings,
            filter_selected_stage: 0,
            last_scan: None,
            filter_previous: None,
            filter_rollback: None,
            input_mapping,
            appearance,
            session_mapping: None,
            defaults_plugin: None,
            metadata,
            metadata_sequence: 0,
            metadata_status: BTreeMap::new(),
            pending_metadata: BTreeMap::new(),
            match_candidates: BTreeMap::new(),
            auto_link_queue: VecDeque::new(),
            auto_link: None,
            auto_link_attempted,
            metadata_tokens: BTreeMap::new(),
            metadata_tokens_loaded: false,
            sensitive_covers,
            primary_metadata_provider,
            bangumi_play_status: "wish".into(),
            bangumi_rating: 0,
            bangumi_note: String::new(),
            releases: BTreeMap::new(),
            translation_enabled,
            translation_models: Vec::new(),
            translation_status: String::new(),
            translation_test_for: String::new(),
            translation_saved: 0,
            connection_test: None,
            #[cfg(not(target_os = "android"))]
            core_downloads: shinki_emu_core_distribution::core_download::CoreDownloads::online(),
            #[cfg(target_os = "android")]
            core_downloads: shinki_emu_core_distribution::core_download::CoreDownloads::new(
                std::sync::Arc::new(|target| Box::pin(crate::core_download_android::open(target))),
            ),
            core_failures: BTreeMap::new(),
            core_download_sources: BTreeMap::new(),
            core_batch: None,
            held_controls: BTreeSet::new(),
            key_modifiers: KeyModifiers {
                shift: false,
                control: false,
                alt: false,
                super_key: false,
            },
            pointer_position: (0.0, 0.0),
            action_message: String::new(),
            contacts: Default::default(),
            back_serial: 0,
            action_serial: 0,
            patch_job: None,
            patch_import: None,
            patch_state: Default::default(),
            patch_release_mismatch: false,
            patch_game_id: None,
            patch_query: String::new(),
            patch_link_filter: "all".into(),
            patch_sequence: 0,
            snackbar: snackbar::Snackbar::default(),
            pending_library_refresh: None,
            pending_scan_roots: BTreeMap::new(),
            library_scan: None,
            prepare_progress: None,
            scan_cancel: None,
            #[cfg(any(
                windows,
                target_os = "macos",
                all(target_os = "linux", not(target_env = "ohos"))
            ))]
            optical_games,
            #[cfg(any(
                windows,
                target_os = "macos",
                all(target_os = "linux", not(target_env = "ohos"))
            ))]
            opened_optical: BTreeMap::new(),
            #[cfg(target_os = "android")]
            saf_paths: android_game_paths(&games),
            last_excluded: None,
            key_capture: None,
            #[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
            _library_lease: library_lease,
        };
        controller.navigation.selected_case_id = controller.first_visible_game()?;
        controller.restore_recognition()?;
        Ok(controller)
    }

    pub(super) fn game(&self, game_id: &str) -> Result<GameRecord, String> {
        self.library
            .game(game_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "SHINKI_EMU_GAME_NOT_FOUND".into())
    }

    pub(super) fn selected_game(&self) -> Result<GameRecord, String> {
        self.navigation.selected_case_id
            .as_deref()
            .ok_or_else(|| "SHINKI_EMU_CASE_SELECTION_MISSING".to_owned())
            .and_then(|id| self.game(id))
    }

    pub(super) fn set_probe_candidates(
        &mut self,
        game_id: &str,
        detections: &[EngineDetection],
    ) -> Result<(), String> {
        self.clear_probe_state(game_id)?;
        if detections.is_empty() {
            return Ok(());
        }
        let game = self.game(game_id)?;
        let choices = recognition::choices(self.registry.installed(), detections);
        let saved = self.saved_emulator(game_id)?;
        let detected_family = match detections {
            [detection] if !detection.is_candidate() => Some(detection.family_id.as_str()),
            _ => None,
        };
        let selected=shinki_emu_manager_domain::lifecycle::select_candidate(
            &choices,saved.as_deref(),game.family_id.as_deref(),
            |id|self.plugin_available(id),||self.replacement_core(&game,&choices)
        );
        if let Some(candidate) = selected {
            if saved.as_deref() != Some(candidate.plugin_id.as_str()) {
                self.library
                    .select_game_emulator(game_id, &candidate.family_id, &candidate.plugin_id)
                    .map_err(|error| error.to_string())?;
            }
            self.candidates
                .insert(game_id.to_owned(), candidate.clone());
        } else if saved.is_none() && game.family_id.as_deref() != detected_family {
            self.library
                .set_game_family(game_id, detected_family)
                .map_err(|error| error.to_string())?;
        }
        if !choices.is_empty() {
            self.probe_choices.insert(game_id.to_owned(), choices);
        }
        Ok(())
    }

    fn replacement_core<'a>(
        &self,
        game: &GameRecord,
        choices: &'a [Candidate],
    ) -> Option<&'a Candidate> {
        let family_id = game.family_id.as_deref()?;
        let mut compatible = choices
            .iter()
            .filter(|choice| choice.family_id == family_id)
            .peekable();
        compatible.peek()?;
        let directory = self.native_game_directory(game).ok()?;
        let profile = shinki_emu_patch::read_output_profile(
            directory,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .ok()?;
        compatible.find(|c| {
            profile.as_ref().is_none_or(|p| {
                file_patch::matches_family(
                    self.registry.installed(),
                    &p.plugin_id,
                    &c.plugin_id,
                    &c.family_id,
                )
            })
        })
    }

    pub(super) fn install_probe_choice(
        &mut self,
        game_id: &str,
        plugin_id: &str,
    ) -> Result<(), String> {
        let candidate = self
            .probe_choices
            .get(game_id)
            .and_then(|choices| choices.iter().find(|choice| choice.plugin_id == plugin_id))
            .cloned()
            .ok_or_else(|| "SHINKI_EMU_EMULATOR_SELECTION_INVALID".to_owned())?;
        if !self.installed_candidate(&candidate)
            || !self
                .game_detections(game_id)?
                .iter()
                .any(|hit| hit.family_id == candidate.family_id)
        {
            return Err("SHINKI_EMU_EMULATOR_SELECTION_INVALID".into());
        }
        self.library
            .select_game_emulator(game_id, &candidate.family_id, &candidate.plugin_id)
            .map_err(|error| error.to_string())?;
        self.candidates.insert(game_id.to_owned(), candidate);
        Ok(())
    }

    pub(super) fn probe_selection_for_game(&self, game_id: &str) -> Option<&[Candidate]> {
        self.probe_choices.get(game_id).map(Vec::as_slice)
    }

    pub(super) fn clear_probe_state(&mut self, game_id: &str) -> Result<(), String> {
        self.candidates.remove(game_id);
        self.probe_choices.remove(game_id);
        Ok(())
    }

    pub(super) fn game_detections(&self, game_id: &str) -> Result<Vec<EngineDetection>, String> {
        detections_for(&self.library, game_id)
    }

    pub(super) fn installed_candidate(&self, candidate: &Candidate) -> bool {
        self.registry
            .installed()
            .resolve(&candidate.plugin_id)
            .is_some_and(|(_, entry)| entry.family_id == candidate.family_id)
    }

    pub(super) fn saved_emulator(&self, game_id: &str) -> Result<Option<String>, String> {
        Ok(self
            .library
            .game_settings(game_id)
            .map_err(|error| error.to_string())?
            .and_then(|settings| settings.emulator_id))
    }

    /// A saved binding is displayed only while its family still has host evidence.
    /// Keep a missing logical implementation visible if no replacement was selected.
    pub(super) fn selected_emulator(&self, game_id: &str) -> Result<Option<String>, String> {
        let game = self.game(game_id)?;
        self.recognized_emulator(&game, &self.game_detections(game_id)?)
    }

    pub(super) fn recognized_emulator(
        &self,
        game: &GameRecord,
        detections: &[EngineDetection],
    ) -> Result<Option<String>, String> {
        binding(&self.library, self.registry.installed(), game, detections)
    }

    pub(super) fn configurable_emulator(&self, game_id: &str) -> Result<String, String> {
        let plugin = self
            .selected_emulator(game_id)?
            .ok_or("SHINKI_EMU_EMULATOR_SELECTION_REQUIRED")?;
        if !self.plugin_available(&plugin) {
            return Err("SHINKI_EMU_CORE_MISSING".into());
        }
        Ok(plugin)
    }
}

#[cfg(any(target_os = "android", test))]
fn ensure_local_nomedia(root: &Path) -> bool {
    if !root.is_dir() {
        return false;
    }
    let marker = root.join(".nomedia");
    if marker.exists() {
        return true;
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&marker)
    {
        Ok(_) => true,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => true,
        Err(error) => {
            tracing::warn!(
                event = "shinki.emu.manager.android.nomedia_failed",
                path = %marker.display(),
                %error
            );
            false
        }
    }
}

#[cfg(target_os = "android")]
fn ensure_android_library_nomedia(root: &Path) {
    if let Some(uri) = root
        .to_str()
        .filter(|value| shinki_emu_manager::platform::android_tree::is_library_uri(value))
    {
        shinki_emu_manager::platform::android_tree::ensure_nomedia(uri);
    } else {
        ensure_local_nomedia(root);
    }
}

#[cfg(test)]
mod nomedia_tests {
    use super::*;

    #[test]
    fn ensure_local_nomedia_creates_marker_and_preserves_existing() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join(".nomedia");
        assert!(!marker.exists());
        assert!(ensure_local_nomedia(dir.path()));
        assert!(marker.is_file());
        fs::write(&marker, b"keep").unwrap();
        assert!(ensure_local_nomedia(dir.path()));
        assert_eq!(fs::read(&marker).unwrap(), b"keep");
        assert!(!ensure_local_nomedia(&dir.path().join("missing")));
    }
}

fn detections_for(library: &Library, game_id: &str) -> Result<Vec<EngineDetection>, String> {
    let mut detections = library
        .app_state::<Vec<EngineDetection>>(&format!("recognition:{game_id}"))
        .map_err(|error| error.to_string())?
        .unwrap_or_default();
    detections.retain(EngineDetection::is_builtin_family);
    Ok(detections)
}
fn binding(
    library: &Library,
    installed: &recognition::RuntimeInventory,
    game: &GameRecord,
    detections: &[EngineDetection],
) -> Result<Option<String>, String> {
    let Some(family) = game
        .family_id
        .as_deref()
        .filter(|family| detections.iter().any(|hit| hit.family_id == *family))
    else {
        return Ok(None);
    };
    Ok(library
        .game_settings(&game.game_id)
        .map_err(|e| e.to_string())?
        .and_then(|s| s.emulator_id)
        .filter(|id| {
            installed
                .resolve(id)
                .is_none_or(|(_, entry)| entry.family_id == family)
        }))
}
#[cfg(not(any(target_os = "android", target_os = "ios", target_env = "ohos")))]
pub(crate) fn mcp_launch(
    root: &Path,
    name: &str,
    registry: &mut FamilyProviderRegistry,
) -> Result<shinki_emu_headless::mcp::Launch, String> {
    let db = root.join("library.sqlite3");
    if !db.is_file() {
        return Err("Open Manager and add the game first".into());
    }
    let library = Library::open(db).map_err(|e| e.to_string())?;
    if !shinki_emu_manager::mcp_enabled(&library)? {
        return Err("MCP game access is disabled in Manager Settings > System.".into());
    }
    let game = match library.game(name) {
        Ok(Some(game)) => game,
        Err(LibraryError::InvalidId) | Ok(None) => {
            let mut games = library
                .list_games()
                .map_err(|e| e.to_string())?
                .into_iter()
                .filter(|g| g.display_title() == name || g.title == name);
            let first = games
                .next()
                .ok_or("Game not found. Supply a library ID or exact title.")?;
            if games.next().is_some() {
                return Err("Ambiguous title. Supply the library ID.".into());
            }
            first
        }
        Err(error) => return Err(error.to_string()),
    };
    let directory = PathBuf::from(&game.location)
        .canonicalize()
        .map_err(|e| e.to_string())?;
    if shinki_emu_patch::is_staging_path(&directory) {
        return Err("Private patch staging directory".into());
    }
    let installed = recognition::installed(&recognition::directories(root)?)?;
    let plugin = binding(
        &library,
        &installed,
        &game,
        &detections_for(&library, &game.game_id)?,
    )?
    .ok_or("Select a core in Manager first")?;
    owner_worker::activate(registry, &installed, &plugin)?;
    let descriptor = registry
        .descriptor(&plugin)
        .ok_or("SHINKI_EMU_CORE_MISSING")?;
    if game.family_id.as_deref() != Some(descriptor.family_id.as_str()) {
        return Err("SHINKI_EMU_FAMILY_BINDING_MISMATCH".into());
    }
    let patch_profile = shinki_emu_patch::read_output_profile(
        &directory,
        &std::sync::atomic::AtomicBool::new(false),
    )
    .map_err(|e| e.to_string())?;
    if let Some(profile) = &patch_profile {
        file_patch::require_profile_capabilities(&installed, profile, descriptor)?;
    }
    let schema = registry.configuration(&plugin).map_err(|e| e.to_string())?;
    let mut configuration = library
        .family_configuration(&plugin, &game.game_id, &schema)
        .map_err(|e| e.to_string())?
        .values;
    file_patch::launch_profile(
        &library,
        &game.game_id,
        &directory,
        &plugin,
        &schema,
        patch_profile.as_ref(),
        &mut configuration,
    )?;
    let profile = if library
        .app_state::<bool>(TRANSLATION_ENABLED_KEY)
        .map_err(|e| e.to_string())?
        .unwrap_or(false)
    {
        library
            .app_state::<translation::ProviderBook>(translation::TRANSLATION_PROVIDERS_KEY)
            .map_err(|e| e.to_string())?
            .unwrap_or_default()
            .active()
            .map(|provider| provider.profile.clone())
    } else {
        None
    };
    let extensions = shinki_emu_manager_core::extensions::ExtensionStore::new(root).list()?;
    Ok(shinki_emu_headless::mcp::Launch {
        services: shinki_emu_headless::services::ServiceConfig {
            extensions,
            profile,
            secrets: std::sync::Arc::new(ManagerSecretStore::open().map_err(|e| e.to_string())?),
        },
        directory,
        plugin,
        configuration,
    })
}
