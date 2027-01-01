use super::owner::{
    BackgroundEvent, BackgroundSender, Command, Commands, EventSlot, PresentationUpdate, Update,
    collect_metadata,
};
use super::*;
use crossbeam_channel::RecvTimeoutError;
use parking_lot::Mutex;
use shinki_emu_patch::{PatchError, PatchErrorKind};
#[cfg(not(any(target_os = "android", target_env = "ohos")))]
use shinki_emu_patch::{PatchProgress, PatchRequest, PatchResult};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) fn run(
    data_dir: PathBuf,
    mailbox: FrameMailbox,
    commands: Commands,
    shared: Arc<Mutex<Update>>,
    presentation: Arc<Mutex<Option<PresentationUpdate>>>,
    event_slot: Arc<Mutex<EventSlot>>,
    results: BackgroundSender,
    wake: Arc<Mutex<Option<HostWake>>>,
    cancelled: Arc<AtomicBool>,
) -> Result<(), String> {
    let mut registry = FamilyProviderRegistry::new();
    shinki_emu_manager::startup::mark("core_loading_started");
    let initialized = (|| {
        if cancelled.load(Ordering::Acquire) {
            return Err("SHINKI_EMU_OWNER_CANCELLED".into());
        }
        // Desktop also accepts stages created before its first lazy load.
        // Android applies stages only when a new app process starts.
        #[cfg(not(target_os = "android"))]
        let errors = {
            let cores = prepare_core_directory(&data_dir)?;
            core_package::apply_pending_v2(&cores).into_iter().collect()
        };
        #[cfg(target_os = "android")]
        let errors = startup_core_package_failures().iter().cloned().collect();
        let directories = recognition::directories(&data_dir)?;
        let installed = recognition::installed(&directories)?;
        Ok((installed, errors))
    })();
    let installed = match initialized {
        Ok((installed, errors)) => {
            let _ = results.send(BackgroundEvent::Ready(Ok((installed.clone(), errors))));
            notify(&wake);
            installed
        }
        Err(error) => {
            let _ = results.send(BackgroundEvent::Ready(Err(error)));
            notify(&wake);
            return registry.shutdown().map_err(|error| error.to_string());
        }
    };
    let mut cache = probe_cache::ProbeCache::load(&data_dir, recognition::scan_rules(&installed));
    let mut active: Option<ActiveFamilySession> = None;
    let mut pending = Vec::new();
    loop {
        if cancelled.load(Ordering::Acquire) {
            let primary = shared.lock().error.take();
            let session_error = active.take().and_then(|mut session| session.close().err());
            let owner_error = registry.shutdown().err().map(|error| error.to_string());
            let errors: Vec<_> = [primary, session_error, owner_error]
                .into_iter()
                .flatten()
                .collect();
            return if errors.is_empty() {
                Ok(())
            } else {
                Err(errors.join("; "))
            };
        }
        let command = if let Some(session) = active.as_ref() {
            commands.recv_timeout(
                session
                    .wake_deadline()
                    .saturating_duration_since(Instant::now()),
            )
        } else {
            commands.recv().map_err(|_| RecvTimeoutError::Disconnected)
        };
        match command {
            Ok(Command::Scan(request)) => {
                let kind = request.kind;
                let result = if active.is_some() {
                    Err("SHINKI_EMU_FAMILY_SESSION_ALREADY_ACTIVE".into())
                } else {
                    probe_worker::scan(&mut cache, request, &cancelled, &mut |progress| {
                        let _ = results.send(BackgroundEvent::Progress(progress));
                        notify(&wake);
                    })
                };
                let _ = results.send(BackgroundEvent::Scanned(kind, result));
                notify(&wake);
            }
            Ok(Command::Activate(plugin_id)) => {
                let result = if active.is_some() {
                    Err("SHINKI_EMU_FAMILY_SESSION_ALREADY_ACTIVE".into())
                } else {
                    activate(&mut registry, &installed, &plugin_id)
                        .and_then(|()| collect_metadata(&registry, &plugin_id))
                };
                let _ = results.send(BackgroundEvent::Activated { plugin_id, result });
                notify(&wake);
            }
            Ok(Command::PatchTransform(request)) => {
                let result = if request.cancelled.load(Ordering::Acquire) {
                    Err(PatchError::new(
                        PatchErrorKind::Cancelled,
                        "conversion cancelled",
                    ))
                } else if active.is_some() {
                    Err(PatchError::new(
                        PatchErrorKind::InvalidRequest,
                        "close the active game before applying a patch",
                    ))
                } else {
                    patch_transform(
                        &mut registry,
                        &installed,
                        &request.plugin_id,
                        &request.operation,
                        &request.input,
                        &request.parameters,
                        &request.cancelled,
                    )
                };
                let _ = request.reply.send(result);
            }
            Ok(Command::ValidateConfigPath {
                plugin_id,
                field_id,
                path,
                game,
                game_relative,
                reply,
            }) => {
                if !reply.is_closed() {
                    let result = if active.is_some() {
                        Err("SHINKI_EMU_FAMILY_SESSION_ALREADY_ACTIVE".into())
                    } else {
                        (|| {
                            let path = family_config::canonical_config_path(&path)?;
                            registry
                                .validate_config_path(&plugin_id, &field_id, &path)
                                .map_err(|error| error.to_string())?;
                            family_config::config_path_value(&path, game.as_deref(), game_relative)
                        })()
                    };
                    if reply.send(result).is_ok() {
                        notify(&wake);
                    }
                }
            }
            Ok(Command::Open(request)) => {
                pending.clear();
                let epoch = request.epoch;
                let candidate = (|| {
                    #[cfg(any(
                        windows,
                        target_os = "macos",
                        all(target_os = "linux", not(target_env = "ohos"))
                    ))]
                    if let Some(volume) = &request.optical {
                        volume.validate()?;
                    }
                    activate(&mut registry, &installed, &request.candidate.plugin_id)?;
                    #[cfg(target_os = "android")]
                    let document = shinki_emu_manager::platform::android_tree::is_library_uri(&request.game.location);
                    #[cfg(not(target_os = "android"))]
                    let document = false;
                    if !document {
                        let path = fs::canonicalize(&request.game.location).map_err(|error| {
                            #[cfg(any(
                                windows,
                                target_os = "macos",
                                all(target_os = "linux", not(target_env = "ohos"))
                            ))]
                            if let Some(volume) = &request.optical
                                && let Err(error) = volume.validate()
                            {
                                return error;
                            }
                            error.to_string()
                        })?;
                        path.to_str().ok_or("SHINKI_EMU_GAME_PATH_UTF8")?;
                    }
                    #[cfg(any(
                        windows,
                        target_os = "macos",
                        all(target_os = "linux", not(target_env = "ohos"))
                    ))]
                    if let Some(volume) = &request.optical {
                        volume.validate()?;
                    }
                    registry.descriptor(&request.candidate.plugin_id)
                        .filter(|d| d.family_id == request.candidate.family_id)
                        .cloned()
                        .ok_or_else(|| "SHINKI_EMU_FAMILY_BINDING_MISMATCH".to_owned())
                })();
                let candidate = match candidate {
                    Ok(candidate) => candidate,
                    Err(error) => {
                        if let Some(text) = &request.text {
                            let _ = text.close();
                        }
                        if let Some(window) = &request.window_service {
                            window.close();
                        }
                        if let Some(modal) = &request.modal {
                            modal.cancel_pending();
                        }
                        request.cancellation.cancel();
                        closed(epoch, Some(error), &shared);
                        notify(&wake);
                        continue;
                    }
                };
                match ActiveFamilySession::open(
                    (&request.game, request.configuration, epoch),
                    &candidate,
                    &mut registry,
                    mailbox.clone(),
                    request.window,
                    request.render_extent,
                    request.adaptive_extent,
                    super::session::SessionServices {
                        text: request.text,
                        window: request.window_service,
                        modal: request.modal,
                        cancellation: request.cancellation,
                    },
                ) {
                    Ok(mut session) => {
                        publish(&mut session, &shared);
                        active = Some(session);
                    }
                    Err(error) => closed(epoch, Some(error), &shared),
                }
                notify(&wake);
            }
            // Input and presentation live in their slots; these commands only
            // wake the owner so the next iteration drains the newest state.
            Ok(Command::Presentation) | Ok(Command::Events) => {}
            Ok(Command::Action { epoch, control }) => {
                if let Some(session) = active.as_mut().filter(|session| session.epoch() == epoch)
                    && let Err(error) = session.control(control)
                {
                    if session.poisoned() {
                        finish(&mut active, Some(error), &shared);
                    } else {
                        let mut update = shared.lock();
                        if update.epoch == epoch {
                            update.action_error = Some(error);
                            update.dirty = true;
                        }
                    }
                    notify(&wake);
                }
            }
            Ok(Command::Close { epoch, events }) => {
                if let Some(session) = active.as_mut().filter(|session| session.epoch() == epoch) {
                    let result = if pending.is_empty() {
                        Ok(())
                    } else {
                        session.input(&pending)
                    };
                    pending.clear();
                    let result = result.and_then(|()| {
                        if events.is_empty() {
                            Ok(())
                        } else {
                            session.input(&events)
                        }
                    });
                    finish(&mut active, result.err(), &shared);
                    notify(&wake);
                }
            }
            Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => {
                let primary = shared.lock().error.take();
                let session_error = active.take().and_then(|mut session| session.close().err());
                let owner_error = registry.shutdown().err().map(|error| error.to_string());
                let errors: Vec<_> = [primary, session_error, owner_error]
                    .into_iter()
                    .flatten()
                    .collect();
                return if errors.is_empty() {
                    Ok(())
                } else {
                    Err(errors.join("; "))
                };
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if active
            .as_ref()
            .is_some_and(|session| session.status == FamilyStatus::Finished)
        {
            finish(&mut active, None, &shared);
            pending.clear();
            notify(&wake);
        }
        if let Some(session) = active.as_mut() {
            let epoch = session.epoch();
            let events = {
                let mut slot = event_slot.lock();
                if slot.epoch == epoch {
                    std::mem::take(&mut slot.events)
                } else {
                    Vec::new()
                }
            };
            if !events.is_empty() {
                if pending.len() + events.len()
                    > shinki_emu_manager_core::model::MAX_INPUT_EVENTS
                {
                    tracing::warn!(
                        event = "shinki.emu.host.input_dropped",
                        diagnostic_code = "SHINKI_EMU_INPUT_QUEUE_FULL",
                        dropped = events.len()
                    );
                } else {
                    pending.extend(events);
                }
            }
            if let Some(update) = presentation.lock().take()
                && update.epoch == epoch
            {
                session.presentation(update);
            }
        }
        // Polling observes native production; it never drives VM scheduling.
        if let Some(session) = active.as_mut() {
            let result = service_due(session, &mut pending, Instant::now());
            if session.take_back_fallback()
                && result.is_ok()
                && session.status != FamilyStatus::Finished
            {
                let mut update = shared.lock();
                if update.epoch == session.epoch() {
                    update.back_fallback = true;
                    update.dirty = true;
                }
                drop(update);
                notify(&wake);
            }
            let finished = session.status == FamilyStatus::Finished;
            match result {
                Err(error) => {
                    pending.clear();
                    finish(&mut active, Some(error), &shared);
                    notify(&wake);
                }
                Ok(_) if finished => {
                    finish(&mut active, None, &shared);
                    notify(&wake);
                }
                Ok(true) => {
                    if let Some(session) = active.as_mut() {
                        publish(session, &shared);
                    }
                    notify(&wake);
                }
                Ok(false) => {}
            }
        }
    }
}

pub(super) fn service_due(
    session: &mut ActiveFamilySession,
    pending: &mut Vec<FamilyEvent>,
    now: Instant,
) -> Result<bool, String> {
    if !pending.is_empty() {
        session.input(pending)?;
        pending.clear();
        if session.status == FamilyStatus::Finished {
            return Ok(false);
        }
    }
    if now >= session.wake_deadline() {
        session.poll()
    } else {
        Ok(false)
    }
}

/// Invoke the selected provider only on the thread that owns its registry.
fn patch_transform(
    registry: &mut FamilyProviderRegistry,
    installed: &recognition::RuntimeInventory,
    plugin_id: &str,
    operation: &str,
    input: &[u8],
    parameters: &[u8],
    cancelled: &AtomicBool,
) -> Result<Vec<u8>, PatchError> {
    activate(registry, installed, plugin_id).map_err(|diagnostic| {
        let kind = match diagnostic.as_str() {
            "SHINKI_EMU_CORE_MISSING" => PatchErrorKind::TransformCoreMissing,
            "SHINKI_EMU_CORE_UNKNOWN_PLUGIN" | "SHINKI_EMU_CORE_UNSUPPORTED_TARGET" => {
                PatchErrorKind::TransformUnsupported
            }
            _ => PatchErrorKind::TransformFailed,
        };
        PatchError::new(
            kind,
            format!("cannot activate selected core {plugin_id}: {diagnostic}"),
        )
    })?;
    registry
        .with_patch_transform(plugin_id, |extension| {
            // SAFETY: the validated provider remains in this owner-thread
            // registry for the whole call; no table or buffers escape it.
            unsafe {
                shinki_emu_patch::invoke_patch_transform(
                    extension, operation, input, parameters, cancelled,
                )
            }
        })
        .map_err(|cause| {
            PatchError::with_source(
                PatchErrorKind::TransformFailed,
                "invalid core patch transform",
                cause,
            )
        })?
        .ok_or_else(|| {
            PatchError::new(
                PatchErrorKind::TransformUnsupported,
                format!("selected core {plugin_id} has no compatible patch transform"),
            )
        })?
}

#[cfg(not(any(target_os = "android", target_env = "ohos")))]
pub(crate) fn apply_cli_patch(
    request: PatchRequest,
    releases: &[shinki_emu_metadata::PatchRelease],
    plugin_id: &str,
    cancelled: Arc<AtomicBool>,
    progress: impl Fn(PatchProgress) + Send + Sync,
) -> Result<PatchResult, PatchError> {
    #[cfg(not(target_os = "ios"))]
    let _lease = platform_data_dir()
        .and_then(|root| library_lease::LibraryLease::shared(&root))
        .map_err(|error| PatchError::new(PatchErrorKind::TransformCoreMissing, error))?;
    let mut registry = FamilyProviderRegistry::new();
    let mut installed = None;
    let mut transform = |operation: &str,
                         input: &[u8],
                         parameters: std::borrow::Cow<'static, [u8]>,
                         signal: &AtomicBool| {
        if installed.is_none() {
            #[cfg(not(target_os = "ios"))]
            let directories = recognition::directories(_lease.root());
            #[cfg(target_os = "ios")]
            let directories = platform_data_dir().and_then(|path| recognition::directories(&path));
            let inventory = directories.and_then(|mut directories| {
                    directories.retain(|path| {
                        !fs::symlink_metadata(path)
                            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
                    });
                    recognition::installed(&directories)
                });
            installed =
                Some(inventory.map_err(|error| {
                    PatchError::new(PatchErrorKind::TransformCoreMissing, error)
                })?);
        }
        patch_transform(
            &mut registry,
            installed.as_ref().expect("loaded core inventory"),
            plugin_id,
            operation,
            input,
            &parameters,
            signal,
        )
    };
    let result = shinki_emu_patch::apply_with_transform(
        request,
        releases,
        None,
        cancelled,
        progress,
        Some(&mut transform),
    );
    if let Err(error) = registry.shutdown() {
        // A cleanup diagnostic must not report a successfully published patch as failed.
        tracing::error!(
            diagnostic_code = error.diagnostic_code(),
            "patch core shutdown failed"
        );
    }
    result
}

pub(super) fn activate(
    registry: &mut FamilyProviderRegistry,
    installed: &recognition::RuntimeInventory,
    plugin_id: &str,
) -> Result<(), String> {
    if registry.descriptor(plugin_id).is_some() {
        return Ok(());
    }
    let (core, implementation) = recognition::runnable_core(installed, plugin_id)?;
    if let Some(package) = &core.standalone {
        let directory = core
            .library
            .parent()
            .ok_or("SHINKI_EMU_CORE_PACKAGE_MANIFEST")?;
        core_package::verify_package_v2(directory, package)?;
    }
    #[cfg(target_os = "android")]
    let provider = {
        let requires_context =
            core.runtime.android_context == shinki_emu_metadata::AndroidContext::Required;
        // Package dependencies use Bionic's DT_RUNPATH ($ORIGIN).
        // Packaged cores locate their own resources beside the library.
        let (vm, application) = crate::platform::android::core_application_context()?;
        let directory = |path: PathBuf| {
            if !path.is_absolute() {
                return Err("SHINKI_EMU_ANDROID_CORE_DIRECTORY");
            }
            path.into_os_string()
                .into_string()
                .map(Arc::<str>::from)
                .map_err(|_| "SHINKI_EMU_ANDROID_CORE_DIRECTORY")
        };
        let cache = directory(tempfile::env::temp_dir())?;
        let data = directory(shinki_emu_manager::platform::default_data_dir()?)?;
        // SAFETY: the host holds these handles for the process lifetime.
        unsafe {
            shinki_emu_core_host::LoadedFamilyPlugin::load_android(
                &core.library,
                plugin_id,
                vm,
                application,
                requires_context,
                cache,
                data,
            )
        }
        .map_err(|error| error.to_string())?
    };
    #[cfg(all(not(target_os = "android"), not(target_env = "ohos")))]
    let provider = {
        #[cfg(target_os = "ios")]
        if !core.bundled()
            || shinki_emu_manager::platform::bundled_core_library(&core.package_id).as_deref()
                != Some(core.library.as_path())
        {
            return Err("SHINKI_EMU_IOS_FRAMEWORK_EXECUTABLE".into());
        }
        shinki_emu_core_host::LoadedFamilyPlugin::load_for_plugin(&core.library, plugin_id)
            .map_err(|error| error.to_string())?
    };
    #[cfg(target_env = "ohos")]
    let provider = {
        if !core.bundled() {
            return Err("SHINKI_EMU_CORE_UNSUPPORTED_TARGET".into());
        }
        crate::platform::ohos::bundled::load(&core.package_id, plugin_id)?
    };
    let descriptor = provider.manager_descriptor();
    if descriptor.plugin_id != plugin_id || implementation.family_id != descriptor.family_id {
        return Err("SHINKI_EMU_CORE_PACKAGE_PLUGIN_MISMATCH".into());
    }
    registry
        .register_provider(provider)
        .map_err(|error| error.to_string())?;
    Ok(())
}

fn publish(session: &mut ActiveFamilySession, shared: &Mutex<Update>) {
    let mut update = shared.lock();
    if update.epoch != session.epoch() {
        return;
    }
    if !update.opened {
        update.opened = true;
        update.surface = Some(session.surface);
        update.dirty = true;
    }
    if update.failure != session.failure {
        update.failure.clone_from(&session.failure);
        update.dirty = true;
    }
}

fn finish(
    active: &mut Option<ActiveFamilySession>,
    primary: Option<String>,
    shared: &Mutex<Update>,
) {
    if let Some(mut session) = active.take() {
        let epoch = session.epoch();
        let finished = session.status == FamilyStatus::Finished;
        let cleanup = session.close().err();
        let error = match (primary, cleanup) {
            (Some(first), Some(second)) => Some(format!("{first}; {second}")),
            (first, second) => first.or(second),
        };
        let mut update = shared.lock();
        if update.epoch == epoch {
            update.finished = finished;
        }
        drop(update);
        closed(epoch, error, shared);
    }
}

fn closed(epoch: u64, error: Option<String>, shared: &Mutex<Update>) {
    let mut update = shared.lock();
    if update.epoch != epoch {
        return;
    }
    update.closed = true;
    update.error = error;
    update.dirty = true;
}

fn notify(wake: &Mutex<Option<HostWake>>) {
    let callback = wake.lock().clone();
    if let Some(wake) = callback {
        wake();
    }
}
