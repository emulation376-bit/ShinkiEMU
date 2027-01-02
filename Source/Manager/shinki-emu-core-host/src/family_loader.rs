//! Native C protocol loader. A loaded library is resident even if validation fails.
use crate::{
    family::{FamilyExtension, FamilyPluginDescriptor, SessionMenuEntry},
    model::*,
    native_config::{self, ConfigPathRule},
};
use shinki_emu_abi as abi;
use shinki_emu_probe::detection::{EngineDetection, detect_game_directory, ranked_candidates};
use std::{
    collections::BTreeMap,
    mem::{ManuallyDrop, MaybeUninit},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};
use thiserror::Error;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum FamilyLoadError {
    #[error("SHINKI_EMU_GAME_ENGINE_UNRECOGNIZED")]
    Unrecognized,
    #[error("SHINKI_EMU_FAMILY_BINDING_MISMATCH")]
    BindingMismatch,
    #[error("SHINKI_EMU_FAMILY_DIAGNOSTIC_INIT")]
    Diagnostics,
    #[error("SHINKI_EMU_FAMILY_SCAN_DIRECTORY")]
    Directory,
    #[error("SHINKI_EMU_CORE_LAYOUT")]
    Layout,
    #[error("SHINKI_EMU_FAMILY_LOAD_PATH")]
    InvalidPath,
    #[error("SHINKI_EMU_FAMILY_LOAD_LIBRARY")]
    Library,
    #[error("SHINKI_EMU_FAMILY_LOAD_ABI")]
    AbiLayout,
    #[error("SHINKI_EMU_ENDPOINT_VERSION")]
    EndpointVersion,
    #[error("SHINKI_EMU_FAMILY_LOAD_DESCRIPTOR")]
    Descriptor,
    #[error("{0}")]
    DescriptorError(FamilyError),
    #[error("SHINKI_EMU_FAMILY_LOAD_DUPLICATE_PLUGIN")]
    DuplicatePlugin,
    #[error("SHINKI_EMU_FAMILY_LOAD_PROVIDER")]
    Provider,
    #[error("{0}")]
    ProviderError(FamilyError),
    #[error("SHINKI_EMU_FAMILY_LOAD_PROBE")]
    Probe,
    #[error("{0}")]
    ProbeError(FamilyError),
    #[error("SHINKI_EMU_FAMILY_LOAD_POLICY")]
    Policy,
    #[error("{0}")]
    PolicyError(String),
}
impl FamilyLoadError {
    pub fn diagnostic_code(&self) -> &str {
        match self {
            Self::Unrecognized => "SHINKI_EMU_GAME_ENGINE_UNRECOGNIZED",
            Self::BindingMismatch => "SHINKI_EMU_FAMILY_BINDING_MISMATCH",
            Self::Diagnostics => "SHINKI_EMU_FAMILY_DIAGNOSTIC_INIT",
            Self::Directory => "SHINKI_EMU_FAMILY_SCAN_DIRECTORY",
            Self::Layout => "SHINKI_EMU_CORE_LAYOUT",
            Self::InvalidPath => "SHINKI_EMU_FAMILY_LOAD_PATH",
            Self::Library => "SHINKI_EMU_FAMILY_LOAD_LIBRARY",
            Self::EndpointVersion => "SHINKI_EMU_ENDPOINT_VERSION",
            Self::AbiLayout => "SHINKI_EMU_FAMILY_LOAD_ABI",
            Self::Descriptor => "SHINKI_EMU_FAMILY_LOAD_DESCRIPTOR",
            Self::DuplicatePlugin => "SHINKI_EMU_FAMILY_LOAD_DUPLICATE_PLUGIN",
            Self::Provider => "SHINKI_EMU_FAMILY_LOAD_PROVIDER",
            Self::Probe => "SHINKI_EMU_FAMILY_LOAD_PROBE",
            Self::Policy | Self::PolicyError(_) => "SHINKI_EMU_FAMILY_LOAD_POLICY",
            Self::DescriptorError(e) | Self::ProviderError(e) | Self::ProbeError(e) => e.code(),
        }
    }
    pub fn human_message(&self) -> &str {
        match self {
            Self::DescriptorError(e) | Self::ProviderError(e) | Self::ProbeError(e) => &e.message,
            Self::PolicyError(e) => e,
            Self::DuplicatePlugin => "all cores with this duplicate plugin ID are disabled",
            Self::Unrecognized => "Manager could not recognize the game directory",
            Self::BindingMismatch => "the core does not match the detected game or selected implementation",
            Self::Diagnostics => "core diagnostic bridge initialization failed",
            _ => self.diagnostic_code(),
        }
    }
}

pub(crate) fn checked(
    operation: &'static str,
    status: abi::Status,
    error: abi::Error,
) -> FamilyResult<()> {
    if status == abi::OK {
        return Ok(());
    }
    let code = std::str::from_utf8(
        error
            .code
            .get(..error.code_len as usize)
            .unwrap_or_default(),
    )
    .unwrap_or("SHINKI_EMU_CORE_ERROR");
    let message = std::str::from_utf8(
        error
            .message
            .get(..error.message_len as usize)
            .unwrap_or_default(),
    )
    .unwrap_or("invalid core diagnostic encoding");
    tracing::error!(
        event = "shinki.emu.native.call_failed",
        operation,
        status,
        diagnostic_code = code,
        message
    );
    Err(FamilyError::new(
        if code.is_empty() {
            "SHINKI_EMU_CORE_ERROR"
        } else {
            code
        },
        format!("{operation} returned status {status}: {message}"),
    ))
}
pub(crate) unsafe fn text(bytes: abi::Bytes, limit: usize) -> FamilyResult<String> {
    unsafe { bytes.text(limit) }
        .map(str::to_owned)
        .map_err(|_| {
            FamilyError::invalid("SHINKI_EMU_CORE_METADATA", "invalid bounded UTF-8 metadata")
        })
}

#[cfg(any(target_os = "android", test))]
unsafe fn initialize_android_context(
    api: &abi::CoreApi,
    vm: *mut std::ffi::c_void,
    application: *mut std::ffi::c_void,
    required: bool,
) -> Result<(), FamilyLoadError> {
    let mut extension = std::ptr::null();
    let status = unsafe {
        api.extension.unwrap()(
            abi::Bytes::new(abi::ANDROID_CONTEXT_EXTENSION),
            abi::ANDROID_CONTEXT_VERSION,
            &mut extension,
        )
    };
    if status == abi::INCOMPATIBLE && extension.is_null() {
        return Err(FamilyLoadError::EndpointVersion);
    }
    if status == abi::UNSUPPORTED && extension.is_null() {
        if required {
            return Err(FamilyLoadError::ProviderError(FamilyError::new(
                "SHINKI_EMU_FAMILY_ANDROID_CONTEXT_REQUIRED",
                "This Android core must provide AndroidContextV1. Install a compatible core release.",
            )));
        }
        return Ok(());
    }
    let table = extension.cast::<abi::AndroidContextV1>();
    if status != abi::OK || table.is_null() || !table.is_aligned() {
        return Err(FamilyLoadError::AbiLayout);
    }
    let header = unsafe { *table.cast::<abi::Header>() };
    if !header.accepts::<abi::AndroidContextV1>() {
        return Err(FamilyLoadError::AbiLayout);
    }
    let initialize = unsafe { (*table).initialize }.ok_or(FamilyLoadError::AbiLayout)?;
    let mut error = abi::Error::default();
    let status = unsafe { initialize(vm, application, &mut error) };
    checked("android_context.initialize", status, error).map_err(FamilyLoadError::ProviderError)
}

#[derive(Clone, Copy)]
enum CoreSelection<'a> {
    Detected(&'a [EngineDetection]),
    Plugin(&'a str),
}

unsafe fn select_implementation(
    api: abi::CoreApi,
    selection: CoreSelection<'_>,
) -> Result<Option<abi::ImplementationV1>, FamilyLoadError> {
    let Some(directory) = query_optional_table::<abi::MultiCoreV1>(
        &api,
        abi::MULTI_CORE_EXTENSION,
        abi::MultiCoreV1::HEADER,
    )?
    else {
        return Ok(None);
    };
    let entries = unsafe { directory.implementations() }.map_err(|_| FamilyLoadError::AbiLayout)?;
    let candidates;
    let id = match selection {
        CoreSelection::Plugin(id) => {
            if unsafe { directory.package_id.text(128) } == Ok(id) {
                return Ok(None);
            }
            id
        }
        CoreSelection::Detected(hits) => {
            // The dedicated-core preference is constant within a single package.
            candidates = ranked_candidates(
                entries.iter().filter_map(|entry| unsafe {
                    let plugin = entry.plugin_id.text(128).ok()?;
                    let family = entry.family_id.text(128).ok()?;
                    Some((plugin, family, false))
                }),
                hits,
            );
            &candidates.first().ok_or(FamilyLoadError::BindingMismatch)?.plugin_id
        }
    };
    let selected = entries
        .iter()
        .find(|e| unsafe { e.plugin_id.text(128) } == Ok(id))
        .ok_or(FamilyLoadError::Provider)?;
    Ok(Some(*selected))
}

fn supports_pointer_cancel(api: &abi::CoreApi) -> Result<bool, FamilyLoadError> {
    let mut header = std::ptr::null();
    let status = unsafe {
        api.extension.unwrap()(
            abi::Bytes::new(abi::INPUT_POINTER_CANCEL_EXTENSION),
            abi::INPUT_POINTER_CANCEL_VERSION,
            &mut header,
        )
    };
    if status == abi::INCOMPATIBLE && header.is_null() {
        return Err(FamilyLoadError::EndpointVersion);
    }
    if status == abi::UNSUPPORTED && header.is_null() {
        return Ok(false);
    }
    let header = header.cast::<abi::Header>();
    if status != abi::OK
        || header.is_null()
        || !header.is_aligned()
        || !unsafe { (*header).accepts::<abi::Header>() }
    {
        return Err(FamilyLoadError::AbiLayout);
    }
    Ok(true)
}

fn query_patch_transform(
    api: &abi::CoreApi,
) -> Result<Option<abi::PatchTransformV1>, FamilyLoadError> {
    let mut extension = std::ptr::null();
    let status = unsafe {
        api.extension.unwrap()(
            abi::Bytes::new(abi::PATCH_TRANSFORM_EXTENSION),
            abi::PATCH_TRANSFORM_VERSION,
            &mut extension,
        )
    };
    if status == abi::INCOMPATIBLE && extension.is_null() {
        return Err(FamilyLoadError::EndpointVersion);
    }
    if status == abi::UNSUPPORTED && extension.is_null() {
        return Ok(None);
    }
    let table = extension.cast::<abi::PatchTransformV1>();
    if status != abi::OK || table.is_null() || !table.is_aligned() {
        return Err(FamilyLoadError::AbiLayout);
    }
    let header = unsafe { *table.cast::<abi::Header>() };
    if header.version != abi::PatchTransformV1::HEADER.version
        || header.size < abi::PatchTransformV1::HEADER.size
    {
        return Err(FamilyLoadError::AbiLayout);
    }
    let table = unsafe { *table };
    if table.transform.is_none() {
        return Err(FamilyLoadError::AbiLayout);
    }
    Ok(Some(table))
}

fn supports_android_context(api: &abi::CoreApi) -> Result<bool, FamilyLoadError> {
    let mut extension = std::ptr::null();
    let status = unsafe {
        api.extension.unwrap()(
            abi::Bytes::new(abi::ANDROID_CONTEXT_EXTENSION),
            abi::ANDROID_CONTEXT_VERSION,
            &mut extension,
        )
    };
    if status == abi::INCOMPATIBLE && extension.is_null() {
        return Err(FamilyLoadError::EndpointVersion);
    }
    if status == abi::UNSUPPORTED && extension.is_null() {
        return Ok(false);
    }
    let table = extension.cast::<abi::AndroidContextV1>();
    if status != abi::OK || table.is_null() || !table.is_aligned() {
        return Err(FamilyLoadError::AbiLayout);
    }
    let header = unsafe { *table.cast::<abi::Header>() };
    if !header.accepts::<abi::AndroidContextV1>() || unsafe { (*table).initialize }.is_none() {
        return Err(FamilyLoadError::AbiLayout);
    }
    Ok(true)
}

fn query_optional_table<T: Copy>(
    api: &abi::CoreApi,
    name: &[u8],
    expected: abi::Header,
) -> Result<Option<T>, FamilyLoadError> {
    // All callers pair a fixed CoreKit extension ID with its declared table.
    unsafe { api.table(name, expected) }.map_err(|status| match status {
        abi::INCOMPATIBLE => FamilyLoadError::EndpointVersion,
        _ => FamilyLoadError::AbiLayout,
    })
}

fn query_input(api: &abi::CoreApi) -> Result<Option<abi::InputV1>, FamilyLoadError> {
    let mut raw = std::ptr::null();
    let status = unsafe {
        api.extension.unwrap()(
            abi::Bytes::new(abi::INPUT_EXTENSION),
            abi::INPUT_VERSION,
            &mut raw,
        )
    };
    if status == abi::INCOMPATIBLE && raw.is_null() {
        return Err(FamilyLoadError::EndpointVersion);
    }
    if status == abi::UNSUPPORTED && raw.is_null() {
        return Ok(None);
    }
    let table = raw.cast::<abi::InputV1>();
    if status != abi::OK
        || table.is_null()
        || !table.is_aligned()
        || !unsafe { (*table.cast::<abi::Header>()).accepts::<abi::InputV1>() }
    {
        return Err(FamilyLoadError::AbiLayout);
    }
    let profile = unsafe { *table };
    profile
        .valid()
        .then_some(Some(profile))
        .ok_or(FamilyLoadError::AbiLayout)
}

#[path = "native_browser.rs"]
mod browser;
pub use browser::{BrowserSession, Entry, Format};

struct NativeModule {
    input: Option<abi::InputV1>,
    probe: Option<abi::ProbeV1>,
    control: Option<abi::SessionControlV1>,
    frame: Option<abi::CpuFrameV1>,
    api: abi::CoreApi,
    pointer_cancel: bool,
    gamepad: bool,
    pause: Option<abi::SessionPauseV1>,
    pacing: Option<abi::FramePacingV1>,
    dynamic_extent: Option<abi::DynamicRenderExtentV1>,
    resources: Option<crate::native_module_owner::ModuleResources>,
    closed: bool,
}

struct HostDirectories {
    cache: Arc<str>,
    data: Arc<str>,
}
pub struct LoadedFamilyPlugin {
    inner: Rc<NativeModule>,
    descriptor: FamilyPluginDescriptor,
    configuration: Vec<ConfigField>,
    path_rules: BTreeMap<String, ConfigPathRule>,
    extensions: Vec<FamilyExtension>,
    location: PathBuf,
    menu: Vec<SessionMenuEntry>,
    directories: Option<HostDirectories>,
}
impl LoadedFamilyPlugin {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, FamilyLoadError> {
        Self::load_with(path.as_ref(), None, |_| Ok(()))
    }

    /// Load a signed HAP core from its installed path. Verify the resolved query
    /// belongs to that exact image before invoking any core code.
    #[cfg(target_env = "ohos")]
    pub fn load_ohos_bundled(
        path: &Path,
        plugin_id: &str,
        cache: Arc<str>,
        data: Arc<str>,
        query_from_bundle: impl FnOnce(*const std::ffi::c_void) -> bool,
    ) -> Result<Self, String> {
        use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
        use std::{ffi::c_void, os::unix::ffi::OsStrExt};

        if !path.is_absolute() || path.as_os_str().as_bytes().contains(&0) {
            return Err("SHINKI_EMU_OHOS_BUNDLED_CORE_ORIGIN".into());
        }
        // Keep the module resident even when the symbol or ABI is rejected.
        let library = ManuallyDrop::new(
            unsafe { Library::open(Some(path), RTLD_NOW | RTLD_LOCAL) }
                .map_err(|error| format!("SHINKI_EMU_OHOS_BUNDLED_CORE_OPEN: {error}"))?,
        );
        let invalid = "SHINKI_EMU_OHOS_BUNDLED_CORE_QUERY_ORIGIN";
        let symbol =
            unsafe { library.get::<*mut c_void>(abi::QUERY_SYMBOL) }.map_err(|_| invalid)?;
        let address = *symbol;
        if address.is_null() || !query_from_bundle(address.cast_const()) {
            return Err(invalid.into());
        }
        let query = unsafe { std::mem::transmute::<*mut c_void, abi::Query>(address) };
        let mut core = unsafe {
            Self::from_query_for_game(query, Some(CoreSelection::Plugin(plugin_id)), |_| Ok(()))
        }
        .map_err(|error| error.to_string())?;
        core.location = path.to_owned();
        core.directories = Some(HostDirectories { cache, data });
        Ok(core)
    }

    /// Select an installed Android core by logical ID and supply its private
    /// native module with the Java context before ABI initialization.
    /// `cache` and `data` are the application's private directories.
    ///
    /// # Safety
    /// `vm` is the process's JavaVM, and `application` is a JNI global
    /// reference to its Application context. Both must live until process exit.
    #[cfg(target_os = "android")]
    pub unsafe fn load_android(
        path: &Path,
        plugin_id: &str,
        vm: *mut std::ffi::c_void,
        application: *mut std::ffi::c_void,
        requires_context: bool,
        cache: Arc<str>,
        data: Arc<str>,
    ) -> Result<Self, FamilyLoadError> {
        if !path.is_absolute() {
            return Err(FamilyLoadError::InvalidPath);
        }
        let mut core =
            Self::load_with(path, Some(CoreSelection::Plugin(plugin_id)), |api| unsafe {
                initialize_android_context(api, vm, application, requires_context)
            })?;
        core.directories = Some(HostDirectories { cache, data });
        Ok(core)
    }

    /// Apply Manager recognition to the supplied library without a saved binding.
    pub fn load_for_game(path: impl AsRef<Path>, game: &Path) -> Result<Self, FamilyLoadError> {
        let mut hits = detect_game_directory(game, &crate::NativeCancellation::new(0))
            .map_err(|error| FamilyLoadError::PolicyError(error.to_string()))?;
        hits.retain(EngineDetection::is_builtin_family);
        if hits.is_empty() {
            return Err(FamilyLoadError::Unrecognized);
        }
        Self::load_with(path.as_ref(), Some(CoreSelection::Detected(&hits)), |_| {
            Ok(())
        })
    }

    /// Select a registered logical plugin by its package catalog identity.
    pub fn load_for_plugin(path: impl AsRef<Path>, id: &str) -> Result<Self, FamilyLoadError> {
        Self::load_with(path.as_ref(), Some(CoreSelection::Plugin(id)), |_| Ok(()))
    }

    fn load_with(
        path: &Path,
        selection: Option<CoreSelection<'_>>,
        setup: impl FnOnce(&abi::CoreApi) -> Result<(), FamilyLoadError>,
    ) -> Result<Self, FamilyLoadError> {
        if !path.is_file() {
            return Err(FamilyLoadError::InvalidPath);
        }
        // Deliberately resident on every subsequent failure path as well.
        #[cfg(target_os = "windows")]
        let loaded = {
            use libloading::os::windows::{
                LOAD_LIBRARY_SEARCH_DEFAULT_DIRS, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, Library,
            };
            let absolute = std::fs::canonicalize(path).map_err(|_| FamilyLoadError::InvalidPath)?;
            // A core's app-local dependencies live beside its DLL, not beside
            // Manager or in the process working directory. Do not mutate PATH.
            unsafe {
                Library::load_with_flags(
                    absolute,
                    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
                )
            }
            .map(libloading::Library::from)
        };
        #[cfg(not(target_os = "windows"))]
        let loaded = unsafe { libloading::Library::new(path) };
        let library = ManuallyDrop::new(loaded.map_err(|_| FamilyLoadError::Library)?);
        let query = unsafe { library.get::<abi::Query>(abi::QUERY_SYMBOL) }
            .map_err(|_| FamilyLoadError::AbiLayout)?;
        let mut core = unsafe { Self::from_query_for_game(*query, selection, setup) }?;
        core.location = path.to_owned();
        Ok(core)
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    #[doc(hidden)]
    /// # Safety
    /// The test query and its returned functions and storage must remain valid until process exit.
    pub unsafe fn from_test_query(query: abi::Query) -> Result<Self, FamilyLoadError> {
        unsafe { Self::from_query_with(query, |_| Ok(())) }
    }

    #[cfg(any(test, feature = "test-fixtures"))]
    unsafe fn from_query_with(
        query: abi::Query,
        setup: impl FnOnce(&abi::CoreApi) -> Result<(), FamilyLoadError>,
    ) -> Result<Self, FamilyLoadError> {
        unsafe { Self::from_query_for_game(query, None, setup) }
    }

    unsafe fn from_query_for_game(
        query: abi::Query,
        selection: Option<CoreSelection<'_>>,
        setup: impl FnOnce(&abi::CoreApi) -> Result<(), FamilyLoadError>,
    ) -> Result<Self, FamilyLoadError> {
        let mut api = unsafe { abi::query_core(query) }.map_err(|_| FamilyLoadError::AbiLayout)?;
        let selected = match selection {
            Some(selection) => unsafe { select_implementation(api, selection) }?,
            None => None,
        };
        if let Some(entry) = selected {
            // MultiCoreV1::implementations validated every API table.
            api = unsafe { *entry.api };
        }
        setup(&api)?;
        if let Some(diagnostics) = query_optional_table::<abi::DiagnosticsSinkV1>(
            &api,
            abi::DIAGNOSTICS_EXTENSION,
            abi::DiagnosticsSinkV1::HEADER,
        )? {
            let init = diagnostics.initialize.ok_or(FamilyLoadError::AbiLayout)?;
            let mut error = abi::Error::default();
            checked(
                "initialize",
                unsafe { init(crate::family_diagnostics::sink(), &mut error) },
                error,
            )
            .map_err(|_| FamilyLoadError::Diagnostics)?;
        }
        let probe =
            query_optional_table::<abi::ProbeV1>(&api, abi::PROBE_EXTENSION, abi::ProbeV1::HEADER)?;
        let control = query_optional_table::<abi::SessionControlV1>(
            &api,
            abi::SESSION_CONTROL_EXTENSION,
            abi::SessionControlV1::HEADER,
        )?;
        let frame = query_optional_table::<abi::CpuFrameV1>(
            &api,
            abi::CPU_FRAME_EXTENSION,
            abi::CpuFrameV1::HEADER,
        )?;
        if probe.is_some_and(|p| p.probe.is_none())
            || control.is_some_and(|p| p.control.is_none())
            || frame.is_some_and(|p| p.frame.is_none())
        {
            return Err(FamilyLoadError::AbiLayout);
        }
        let mut descriptor = MaybeUninit::uninit();
        let mut error = abi::Error::default();
        checked(
            "describe",
            unsafe { api.describe.unwrap()(descriptor.as_mut_ptr(), &mut error) },
            error,
        )
        .map_err(FamilyLoadError::DescriptorError)?;
        let (descriptor, configuration) =
            unsafe { super::native_config::descriptor(descriptor.assume_init()) }
                .map_err(FamilyLoadError::DescriptorError)?;
        if let Some(entry) = selected {
            if unsafe { entry.plugin_id.text(128) } != Ok(descriptor.plugin_id.as_str())
                || unsafe { entry.family_id.text(128) } != Ok(descriptor.family_id.as_str())
            {
                return Err(FamilyLoadError::BindingMismatch);
            }
        } else if let Some(CoreSelection::Detected(hits)) = selection
            && !hits.iter().any(|hit| hit.family_id == descriptor.family_id)
        {
            return Err(FamilyLoadError::BindingMismatch);
        }
        if descriptor.has_capability(crate::FamilyCapability::CpuFrame) && frame.is_none() {
            return Err(FamilyLoadError::AbiLayout);
        }
        let (path_rules, has_config_paths) = native_config::path_rules(&api, &configuration)?;
        let input = query_input(&api)?;
        let pointer_cancel = supports_pointer_cancel(&api)?;
        let resources = crate::native_module_owner::ModuleResources::discover(&api)
            .map_err(FamilyLoadError::ProviderError)?;
        let has_patch_transform = query_patch_transform(&api)?.is_some();
        let has_android_context = supports_android_context(&api)?;
        let mut extension = std::ptr::null();
        let status = unsafe {
            api.extension.unwrap()(
                abi::Bytes::new(abi::SESSION_MENU_EXTENSION),
                abi::SESSION_MENU_VERSION,
                &mut extension,
            )
        };
        if status == abi::INCOMPATIBLE && extension.is_null() {
            return Err(FamilyLoadError::EndpointVersion);
        }
        let (menu, has_session_menu) = if status == abi::UNSUPPORTED && extension.is_null() {
            (Vec::new(), false)
        } else {
            if status != abi::OK
                || extension.is_null()
                || !extension.cast::<abi::SessionMenuApi>().is_aligned()
            {
                return Err(FamilyLoadError::AbiLayout);
            }
            let header = unsafe { *extension.cast::<abi::Header>() };
            if header.version != abi::SESSION_MENU_VERSION
                || header.size < abi::SessionMenuApi::HEADER.size
            {
                return Err(FamilyLoadError::AbiLayout);
            }
            let table = unsafe { *extension.cast::<abi::SessionMenuApi>() };
            table.validate().map_err(|_| FamilyLoadError::AbiLayout)?;
            let items = unsafe {
                abi::borrowed_array(table.items, table.count, abi::SESSION_MENU_MAX_ITEMS)
            }
            .map_err(|_| FamilyLoadError::AbiLayout)?;
            let mut menu = Vec::with_capacity(items.len());
            let mut seen = Vec::with_capacity(items.len());
            for item in items {
                if item.control < abi::CONTROL_CORE_BASE || seen.contains(&item.control) {
                    return Err(FamilyLoadError::AbiLayout);
                }
                seen.push(item.control);
                let label = unsafe { text(item.label, abi::SESSION_MENU_LABEL_MAX) }
                    .map_err(|_| FamilyLoadError::AbiLayout)?;
                if label.is_empty() {
                    return Err(FamilyLoadError::AbiLayout);
                }
                let icon = if item.icon > abi::MENU_ICON_SETTINGS {
                    abi::MENU_ICON_GENERIC
                } else {
                    item.icon
                };
                menu.push(SessionMenuEntry {
                    control: item.control,
                    icon,
                    label,
                });
            }
            (menu, true)
        };
        let pause = query_optional_table::<abi::SessionPauseV1>(
            &api,
            abi::SESSION_PAUSE_EXTENSION,
            abi::SessionPauseV1::HEADER,
        )?;
        let pacing = query_optional_table::<abi::FramePacingV1>(
            &api,
            abi::FRAME_PACING_EXTENSION,
            abi::FramePacingV1::HEADER,
        )?;
        let dynamic_extent = query_optional_table::<abi::DynamicRenderExtentV1>(
            &api,
            abi::DYNAMIC_RENDER_EXTENT_EXTENSION,
            abi::DynamicRenderExtentV1::HEADER,
        )?;
        if pause.is_some_and(|table| table.set_paused.is_none())
            || pacing.is_some_and(|table| table.update.is_none())
            || dynamic_extent.is_some_and(|table| table.request.is_none())
        {
            return Err(FamilyLoadError::AbiLayout);
        }

        let mut extensions = Vec::new();
        let gamepad=query_optional_table::<abi::Header>(&api,b"shinki.emu.gamepad",abi::Header{
            size:std::mem::size_of::<abi::Header>() as u32,version:1,
        })?.is_some();
        if gamepad { extensions.push(FamilyExtension::Gamepad); }
        if query_optional_table::<abi::Header>(
            &api,
            abi::AUDIO_OUTPUT_EXTENSION,
            abi::AUDIO_OUTPUT_MARKER,
        )?
        .is_some()
        {
            extensions.push(FamilyExtension::AudioOutput);
        }
        if pause.is_some() {
            extensions.push(FamilyExtension::SessionPause);
        }
        if pacing.is_some() {
            extensions.push(FamilyExtension::FramePacing);
        }
        if dynamic_extent.is_some() {
            extensions.push(FamilyExtension::DynamicRenderExtent);
        }
        if resources.is_some() {
            extensions.push(FamilyExtension::ModuleOwner);
        }
        if has_session_menu {
            extensions.push(FamilyExtension::SessionMenu);
        }
        if has_config_paths {
            extensions.push(FamilyExtension::ConfigPaths);
        }
        if has_patch_transform {
            extensions.push(FamilyExtension::PatchTransform);
        }
        if pointer_cancel {
            extensions.push(FamilyExtension::InputPointerCancel);
        }
        if has_android_context {
            extensions.push(FamilyExtension::AndroidContext);
        }
        Ok(Self {
            inner: Rc::new(NativeModule {
                probe,
                control,
                frame,
                api,
                input,
                pointer_cancel,
                gamepad,
                pause,
                pacing,
                dynamic_extent,
                resources,
                closed: false,
            }),
            descriptor,
            configuration,
            path_rules,
            extensions,
            location: PathBuf::new(),
            directories: None,
            menu,
        })
    }
    pub fn location(&self) -> &Path {
        &self.location
    }
    pub fn manager_descriptor(&self) -> &FamilyPluginDescriptor {
        &self.descriptor
    }
    pub fn configuration(&self) -> &[ConfigField] {
        &self.configuration
    }
    pub fn input_profile(&self) -> shinki_emu_input::Profile {
        self.inner
            .input
            .as_ref()
            .map(Into::into)
            .unwrap_or_default()
    }
    pub fn extensions(&self) -> &[FamilyExtension] {
        &self.extensions
    }
    pub(super) fn config_path_options(
        &self,
    ) -> impl Iterator<Item = (&String, &crate::ConfigPathOptions)> {
        self.path_rules.iter().map(|(id, rule)| (id, &rule.options))
    }

    pub(super) fn validate_config_path(&self, field_id: &str, path: &Path) -> FamilyResult<()> {
        self.path_rules
            .get(field_id)
            .ok_or_else(|| {
                FamilyError::invalid("SHINKI_EMU_CORE_CONFIG", "no rules for this path field")
            })?
            .validate(path)
    }

    pub(super) fn patch_transform(&self) -> Result<Option<abi::PatchTransformV1>, FamilyLoadError> {
        if self.inner.closed {
            return Err(FamilyLoadError::Provider);
        }
        query_patch_transform(&self.inner.api)
    }

    pub fn session_menu(&self) -> &[SessionMenuEntry] {
        &self.menu
    }
    /// Consume cross-session resources only when every native session has
    /// released its module reference. The dynamic library remains resident.
    pub fn shutdown(&mut self) -> FamilyResult<()> {
        let module = Rc::get_mut(&mut self.inner).ok_or_else(|| {
            FamilyError::invalid(
                "SHINKI_EMU_MODULE_OWNER_BUSY",
                "native sessions still retain this module",
            )
        })?;
        if module.closed {
            return Ok(());
        }
        module.closed = true;
        module
            .resources
            .take()
            .map_or(Ok(()), |mut resources| resources.close())
    }
    pub fn probe(&self, request: ProbeRequest) -> FamilyResult<Option<ProbeReport>> {
        self.probe_source(request, None)
    }

    fn tree_probe_table(&self) -> FamilyResult<Option<crate::file_tree::ProbeTreeV1>> {
        if self.inner.closed {
            return Err(FamilyError::invalid(
                "SHINKI_EMU_MODULE_CLOSED",
                "module closed",
            ));
        }
        use crate::file_tree::{PROBE_TREE, ProbeTreeV1};
        query_optional_table::<ProbeTreeV1>(
            &self.inner.api,
            PROBE_TREE,
            abi::Header {
                version: 1,
                ..abi::Header::of::<ProbeTreeV1>()
            },
        )
        .map_err(|_| FamilyError::invalid("SHINKI_EMU_FILE_TREE_ABI", "invalid file probe table"))
    }

    pub fn supports_file_tree(&self) -> FamilyResult<bool> {
        Ok(self
            .tree_probe_table()?
            .is_some_and(|table| table.probe.is_some()))
    }

    pub fn probe_tree(&self, tree: &crate::NativeFileTree) -> FamilyResult<Option<ProbeReport>> {
        self.probe_source(
            ProbeRequest {
                game_path: tree.name().to_owned(),
            },
            Some(tree),
        )
    }

    fn probe_source(
        &self,
        request: ProbeRequest,
        tree: Option<&crate::NativeFileTree>,
    ) -> FamilyResult<Option<ProbeReport>> {
        if self.inner.closed {
            return Err(FamilyError::invalid(
                "SHINKI_EMU_MODULE_CLOSED",
                "native module resources have been closed",
            ));
        }
        request.validate()?;
        let mut out = MaybeUninit::uninit();
        let mut error = abi::Error::default();
        let status = if let Some(tree) = tree {
            let probe = self
                .tree_probe_table()?
                .and_then(|t| t.probe)
                .ok_or_else(|| {
                    FamilyError::invalid(
                        "SHINKI_EMU_FILE_TREE_UNSUPPORTED",
                        "core requires a native path",
                    )
                })?;
            unsafe { probe(&tree.table(), out.as_mut_ptr(), &mut error) }
        } else {
            let Some(probe) = self.inner.probe.and_then(|p| p.probe) else {
                return Ok(None);
            };
            unsafe {
                probe(
                    abi::Bytes::new(request.game_path.as_bytes()),
                    out.as_mut_ptr(),
                    &mut error,
                )
            }
        };
        if status == abi::NO_MATCH {
            return Ok(None);
        }
        checked("probe", status, error)?;
        let out: abi::ProbeResult = unsafe { out.assume_init() };
        let report = ProbeReport {
            family_id: self.descriptor.family_id.clone(),
            game_id: unsafe { text(out.game_id, 256) }?,
            format: unsafe { text(out.format, 256) }?,
            confidence_permyriad: u16::try_from(out.confidence_permyriad).map_err(|_| {
                FamilyError::invalid("SHINKI_EMU_PROBE_CONFIDENCE", "invalid probe confidence")
            })?,
        };
        report.validate()?;
        if !self.descriptor.supported_formats.contains(&report.format) {
            return Err(FamilyError::invalid(
                "SHINKI_EMU_PROBE_FORMAT",
                "undeclared format",
            ));
        }
        Ok(Some(report))
    }
    pub fn open(&mut self, request: NativeOpenRequest) -> FamilyResult<NativeSession> {
        self.open_source(request, None)
    }

    pub fn open_source(
        &mut self,
        mut request: NativeOpenRequest,
        tree: Option<Box<crate::NativeFileTree>>,
    ) -> FamilyResult<NativeSession> {
        if let Some(grant) = &tree {
            if self.probe_tree(grant)?.is_none() {
                return Err(FamilyError::invalid(
                    "SHINKI_EMU_FILE_TREE_NO_MATCH",
                    "core rejected granted file",
                ));
            }
            request.game_path = grant.name().to_owned();
        }
        if self.inner.closed {
            return Err(FamilyError::invalid(
                "SHINKI_EMU_MODULE_CLOSED",
                "native module resources have been closed",
            ));
        }
        request.initial_window.validate()?;
        if request.session_epoch == 0
            || request.cancellation.epoch() != request.session_epoch
            || request.cancellation.is_cancelled()
        {
            return Err(FamilyError::invalid(
                "SHINKI_EMU_CORE_CANCELLED",
                "open context cancelled or invalid",
            ));
        }
        crate::model::validate_game_path(&request.game_path)?;
        let resolved = resolve_config(&self.configuration, &request.configuration)?;
        let entries = super::native_config::entries(&resolved);
        let audio = self
            .extensions
            .contains(&FamilyExtension::AudioOutput)
            .then(|| crate::audio::Output::open(request.null_audio))
            .transpose()?;
        let output_table = audio.as_ref().map(|a| a.service());
        let audio_control = audio.as_ref().map(|a| a.control());
        let callbacks = query_optional_table::<abi::CallbackV1>(
            &self.inner.api,
            abi::CALLBACK_EXTENSION,
            abi::CallbackV1::HEADER,
        )
        .map_err(|_| FamilyError::invalid("SHINKI_EMU_CALLBACK_LAYOUT", "invalid endpoint"))?
        .map(|ep| crate::callbacks::Port::new(request.session_epoch, ep))
        .transpose()
        .map_err(|_| {
            FamilyError::invalid("SHINKI_EMU_CALLBACK_LAYOUT", "invalid callback declaration")
        })?;
        let sink = callbacks.as_ref().map(|cb| cb.sink());
        let mut services = Vec::with_capacity(11);
        if let Some(view) = &request.view {
            services.push(abi::ServiceEntry::new(abi::CAPTION_SERVICE,2,view));
        }
        if let Some(caption) = &request.caption {
            services.push(abi::ServiceEntry::new(abi::CAPTION_SERVICE,1,caption));
        }
        if let Some(table) = &sink {
            services.push(abi::ServiceEntry::new(abi::CALLBACK_EXTENSION, 1, table));
        }
        if let Some(audio) = &output_table {
            services.push(abi::ServiceEntry::new(
                abi::AUDIO_OUTPUT_EXTENSION,
                abi::AUDIO_OUTPUT_VERSION,
                audio,
            ));
        }
        if let Some(control) = &audio_control {
            services.push(abi::ServiceEntry::new(
                abi::AUDIO_OUTPUT_CONTROL_SERVICE,
                abi::AUDIO_OUTPUT_CONTROL_VERSION,
                control,
            ));
        }
        if let Some(text) = request.text_async.as_ref() {
            services.push(abi::ServiceEntry::new(abi::TEXT_ASYNC_SERVICE, 1, text));
        }
        if let Some(gpu) = request.gpu_scene.as_ref() {
            services.push(abi::ServiceEntry::new(
                abi::GPU_SCENE_SERVICE,
                1,
                &gpu.scene,
            ));
            if let Some(table) = &gpu.interop {
                services.push(abi::ServiceEntry::new(abi::GPU_INTEROP_SERVICE, 1, table));
                services.push(abi::ServiceEntry::new(
                    abi::GPU_INTEROP_IDENTITY_SERVICE,
                    1,
                    &abi::GPU_INTEROP_IDENTITY_MARKER,
                ));
            }
            if let Some(table) = &gpu.interop_d3d12 {
                services.push(abi::ServiceEntry::new(
                    abi::GPU_INTEROP_D3D12_SERVICE,
                    1,
                    table,
                ));
            }
            if let Some(shared) = &gpu.shared_texture {
                services.push(abi::ServiceEntry::new(
                    abi::SHARED_TEXTURE_SERVICE,
                    1,
                    shared,
                ));
            }
            if let Some(feedback) = &gpu.feedback {
                services.push(abi::ServiceEntry::new(abi::GPU_PRESENTATION_SERVICE, 1, feedback));
            }
            if gpu.sprite_sampling {
                services.push(abi::ServiceEntry::new(abi::GPU_SPRITE_SAMPLING_SERVICE, 1, &abi::GPU_SPRITE_SAMPLING_MARKER));
            }
            if let Some(mesh) = &gpu.mesh2d {
                services.push(abi::ServiceEntry::new(abi::GPU_MESH2D_SERVICE, 1, mesh));
            }
            if let Some(upscale) = &gpu.upscale {
                services.push(abi::ServiceEntry::new(
                    abi::ASSET_UPSCALE_SERVICE,
                    1,
                    upscale,
                ));
            }
        }
        let file_table = tree.as_ref().map(|grant| grant.table());
        if let Some(table) = &file_table {
            services.push(abi::ServiceEntry::new(abi::FILE_TREE_SERVICE, 1, table));
        }
        let directories = if let Some(grant) = &tree {
            Some(abi::HostDirectoriesV1 {
                cache_directory: abi::Bytes::EMPTY,
                data_directory: abi::Bytes::new(grant.data.as_bytes()),
            })
        } else {
            self.directories
                .as_ref()
                .map(|paths| abi::HostDirectoriesV1 {
                    cache_directory: abi::Bytes::new(paths.cache.as_bytes()),
                    data_directory: abi::Bytes::new(paths.data.as_bytes()),
                })
        };
        if let Some(dirs) = &directories {
            services.push(abi::ServiceEntry::new(abi::DIRECTORIES_SERVICE, 1, dirs));
        }
        let raw = abi::OpenRequest {
            header: abi::Header::of::<abi::OpenRequest>(),
            game_path: abi::Bytes::new(request.game_path.as_bytes()),
            session_epoch: request.session_epoch,
            configuration: entries.as_ptr(),
            configuration_count: entries.len(),
            window: native_window(request.initial_window),
            host: request.host,
            module_owner: self
                .inner
                .resources
                .as_ref()
                .map_or(std::ptr::null_mut(), |r| r.handle()),
            render_extent: request.render_extent.map_or(
                abi::Extent::default(),
                |(width, height)| abi::Extent { width, height },
            ),
            services: services.as_ptr(),
            service_count: services.len(),
        };
        let mut output = MaybeUninit::<abi::OpenResult>::zeroed();
        let mut error = abi::Error::default();
        let status = unsafe {
            self.inner.api.open.unwrap()(
                std::ptr::from_ref(&raw).cast(),
                output.as_mut_ptr(),
                &mut error,
            )
        };
        let output = unsafe { output.assume_init() };
        if status != abi::OK {
            if let Some(ref a) = audio {
                a.stop();
            }
            if !output.session.is_null() {
                unsafe {
                    self.inner.api.cancel.unwrap()(output.session);
                    self.inner.api.close.unwrap()(output.session, &mut abi::Error::default());
                }
            }
            return checked("open", status, error).and_then(|_| unreachable!());
        }
        let session = NativeSession {
            file_tree: tree,
            escape_consumed: false,
            back_fallback: false,
            callbacks,
            audio,
            surface: shinki_emu_manager_core::SurfaceRecord {
                logical_width: output.surface.logical.width,
                logical_height: output.surface.logical.height,
                raster_width: output.surface.raster.width,
                raster_height: output.surface.raster.height,
            },
            inner: Some(Rc::clone(&self.inner)),
            handle: output.session,
            session_epoch: request.session_epoch,
            window: request.initial_window,
            pointer: (0.0, 0.0),
            poisoned: false,
            cancellation: request.cancellation,
        };
        if !session.cancellation.publish() {
            drop(session);
            return Err(FamilyError::invalid(
                "SHINKI_EMU_CORE_CANCELLED",
                "open cancelled before handle publication",
            ));
        }
        if output.session.is_null()
            || output.context_epoch == 0
            || output.output_epoch == 0
            || output.surface.validate().is_err()
        {
            drop(session);
            return Err(FamilyError::invalid(
                "SHINKI_EMU_CORE_OPEN_RESULT",
                "invalid or unsupported surface",
            ));
        }
        Ok(session)
    }
}
pub struct NativeOpenRequest {
    pub null_audio: bool,
    pub game_path: String,
    pub session_epoch: u64,
    pub configuration: Vec<ConfigEntry>,
    pub initial_window: WindowState,
    pub host: abi::HostServices,
    pub text_async: Option<abi::AsyncTextServiceV1>,
    pub gpu_scene: Option<GpuServices>,
    pub caption: Option<abi::CaptionV1>,
    pub view: Option<abi::CaptionV1>,
    pub cancellation: crate::NativeCancellation,
    pub render_extent: Option<(u32, u32)>,
}
pub fn no_host_services(cancellation: &crate::NativeCancellation) -> abi::HostServices {
    abi::HostServices {
        header: abi::Header::of::<abi::HostServices>(),
        text: abi::TextService {
            context: std::ptr::null_mut(),
            request: None,
            acknowledge: None,
            invalidate: None,
        },
        window: abi::WindowService {
            context: std::ptr::null_mut(),
            request: None,
            invalidate: None,
        },
        cancellation: cancellation.service(),
    }
}
fn native_window(state: WindowState) -> abi::WindowState {
    abi::WindowState {
        drawable_width: state.width,
        drawable_height: state.height,
        focused: state.focused as u32,
        suspended: (!state.visible || state.suspended) as u32,
        scale_factor: state.scale_factor,
    }
}
fn native_button(button: PointerButton) -> u32 {
    match button {
        PointerButton::Primary => abi::BUTTON_PRIMARY,
        PointerButton::Secondary => abi::BUTTON_SECONDARY,
        PointerButton::Middle => abi::BUTTON_MIDDLE,
        PointerButton::Back => 4,
        PointerButton::Forward => 5,
    }
}

pub struct NativeSession {
    file_tree: Option<Box<crate::NativeFileTree>>,
    escape_consumed: bool,
    back_fallback: bool,
    callbacks: Option<Box<crate::callbacks::Port>>,
    audio: Option<Box<crate::audio::Output>>,
    inner: Option<Rc<NativeModule>>,
    handle: abi::Session,
    session_epoch: u64,
    window: WindowState,
    pointer: (f64, f64),
    poisoned: bool,
    cancellation: crate::NativeCancellation,
    surface: shinki_emu_manager_core::SurfaceRecord,
}
impl NativeSession {
    /// Start retaining host PCM on first call. Returns generation, played frame clock
    /// and up to `frames` recent played stereo frames at 48 kHz, interleaved.
    pub fn capture_audio(&self, frames: usize) -> Option<(u64, u64, Vec<i16>)> {
        self.audio.as_ref().map(|a| a.capture(frames))
    }
    pub fn callback_queue(&self) -> Option<crate::callbacks::CallQueue> {
        self.callbacks.as_ref().map(|p| p.queue())
    }

    /// Logical and raster extents the core reported when it opened.
    pub fn surface(&self) -> shinki_emu_manager_core::SurfaceRecord {
        self.surface
    }
    fn call(
        &mut self,
        operation: &'static str,
        call: impl FnOnce(abi::CoreApi, abi::Session, &mut abi::Error) -> abi::Status,
    ) -> FamilyResult<()> {
        if self.handle.is_null() || self.poisoned {
            return Err(FamilyError::invalid(
                "SHINKI_EMU_CORE_SESSION_UNAVAILABLE",
                "session is closed or poisoned",
            ));
        }
        let mut error = abi::Error::default();
        let status = call(
            self.inner
                .as_ref()
                .expect("live session retains module")
                .api,
            self.handle,
            &mut error,
        );
        self.poisoned |= status == abi::PANICKED;
        checked(operation, status, error)
    }
    pub fn update_frame_pacing(&mut self, hint: abi::FramePacingHint) -> FamilyResult<()> {
        if let Some(update) = self.inner.as_ref().and_then(|module| module.pacing?.update) {
            self.call("frame_pacing", |_, handle, _| unsafe {
                update(handle, hint)
            })?;
        }
        Ok(())
    }

    pub fn request_render_extent(&mut self, width: u32, height: u32) -> FamilyResult<()> {
        if let Some(request) = self
            .inner
            .as_ref()
            .and_then(|module| module.dynamic_extent?.request)
        {
            self.call("dynamic_render_extent", |_, handle, _| unsafe {
                request(handle, abi::Extent { width, height })
            })?;
        }
        Ok(())
    }

    pub fn take_back_fallback(&mut self) -> bool {
        std::mem::take(&mut self.back_fallback)
    }
    // Only an explicit decline from a negotiated handler requests host fallback.
    fn route_input(
        &mut self,
        mut event: abi::RoutedInput,
        displayed: abi::FrameIdentity,
    ) -> FamilyResult<Option<bool>> {
        let Some(profile) = self.inner.as_ref().and_then(|m| m.input) else {
            return Ok(None);
        };
        let back = event.kind == abi::INPUT_BACK;
        if (back && profile.flags & abi::HANDLE_BACK == 0)
            || (!back && (event.kind != profile.mode || profile.mode == abi::INPUT_LEGACY))
        {
            return Ok(None);
        }
        if event.displayed == abi::FrameIdentity::default() {
            event.displayed = displayed;
        }
        let mut handled = 0;
        self.call("routed_input", |_, session, error| unsafe {
            profile.dispatch.unwrap()(session, &event, &mut handled, error)
        })?;
        Ok(Some(handled == 1))
    }
    pub fn input(
        &mut self,
        events: &[FamilyEvent],
        displayed: Option<FrameIdentity>,
    ) -> FamilyResult<()> {
        crate::model::validate_events(events)?;
        for event in events {
            let mut raw = abi::InputEvent {
                kind: 0,
                pressed: 0,
                repeat: 0,
                button: 0,
                physical_key: abi::Bytes::EMPTY,
                logical_key: abi::Bytes::EMPTY,
                x: self.pointer.0,
                y: self.pointer.1,
                displayed: displayed.map(Into::into).unwrap_or_default(),
                window: native_window(self.window),
            };
            match event {
                FamilyEvent::Routed(event) => {
                    if self.route_input(*event, raw.displayed)? == Some(false)
                        && event.kind == abi::INPUT_BACK
                    {
                        self.back_fallback = true;
                    }
                    continue;
                }
                FamilyEvent::Gamepad{control,value}=>{
                    if !self.inner.as_ref().is_some_and(|m|m.gamepad){continue;}
                    raw.kind=0x10001;
                    raw.button=*control;
                    raw.x=f64::from(*value);
                    raw.y=0.;
                }
                FamilyEvent::Control { command } => {
                    self.control(*command)?;
                    continue;
                }
                FamilyEvent::Key {
                    code,
                    state,
                    logical,
                    ..
                } => {
                    // Preserve the legacy Escape pair when the core declines navigation.
                    if *code == KeyCode::Escape {
                        if *state == KeyState::Pressed {
                            self.escape_consumed = self.route_input(
                                abi::RoutedInput {
                                    kind: abi::INPUT_BACK,
                                    ..Default::default()
                                },
                                raw.displayed,
                            )? == Some(true);
                        }
                        if self.escape_consumed {
                            if *state == KeyState::Released {
                                self.escape_consumed = false;
                            }
                            continue;
                        }
                    }
                    raw.kind = abi::INPUT_KEY;
                    raw.physical_key = abi::Bytes::new(code.physical_name().as_bytes());
                    raw.logical_key = abi::Bytes::new(
                        logical
                            .as_deref()
                            .unwrap_or_else(|| code.logical_name())
                            .as_bytes(),
                    );
                    raw.pressed = (*state != KeyState::Released) as u32;
                    raw.repeat = (*state == KeyState::Repeated) as u32;
                }
                FamilyEvent::TextInput { text } => {
                    raw.kind = abi::INPUT_KEY;
                    raw.logical_key = abi::Bytes::new(text.as_bytes());
                    raw.pressed = 1;
                }
                FamilyEvent::PointerMove {
                    x,
                    y,
                    displayed: event_frame,
                } => {
                    self.pointer = (f64::from(*x), f64::from(*y));
                    raw.kind = abi::INPUT_POINTER_MOVE;
                    raw.x = self.pointer.0;
                    raw.y = self.pointer.1;
                    raw.displayed = event_frame
                        .or(displayed)
                        .map(Into::into)
                        .unwrap_or_default();
                }
                FamilyEvent::PointerButton {
                    button,
                    state,
                    displayed: event_frame,
                } => {
                    raw.kind = abi::INPUT_POINTER_BUTTON;
                    raw.button = native_button(*button);
                    raw.pressed = (*state != KeyState::Released) as u32;
                    raw.displayed = event_frame
                        .or(displayed)
                        .map(Into::into)
                        .unwrap_or_default();
                }
                FamilyEvent::PointerCancel {
                    button,
                    legacy_position,
                    displayed: event_frame,
                } => {
                    raw.displayed = event_frame
                        .or(displayed)
                        .map(Into::into)
                        .unwrap_or_default();
                    raw.button = native_button(*button);
                    raw.kind = if self.inner.as_ref().is_some_and(|m| m.pointer_cancel) {
                        abi::INPUT_POINTER_CANCEL
                    } else {
                        if let Some((x, y)) = *legacy_position {
                            self.pointer = (f64::from(x), f64::from(y));
                            (raw.x, raw.y) = self.pointer;
                            let move_event = abi::InputEvent {
                                kind: abi::INPUT_POINTER_MOVE,
                                button: 0,
                                ..raw
                            };
                            self.call("input", |api, handle, error| unsafe {
                                api.input.unwrap()(handle, &move_event, 1, error)
                            })?;
                        }
                        abi::INPUT_POINTER_BUTTON
                    };
                }
                FamilyEvent::Wheel { delta_x, delta_y } => {
                    raw.kind = abi::INPUT_WHEEL;
                    raw.x = f64::from(*delta_x);
                    raw.y = f64::from(*delta_y);
                }
                FamilyEvent::WindowFocused { focused } => {
                    self.window.focused = *focused;
                    raw.kind = abi::INPUT_WINDOW;
                }
                FamilyEvent::WindowResized { width, height } => {
                    self.window.width = *width;
                    self.window.height = *height;
                    raw.kind = abi::INPUT_WINDOW;
                }
                FamilyEvent::WindowScale { factor } => {
                    self.window.scale_factor = *factor;
                    raw.kind = abi::INPUT_WINDOW;
                }
                FamilyEvent::WindowVisibility { visible } => {
                    self.window.visible = *visible;
                    raw.kind = abi::INPUT_WINDOW;
                }
                FamilyEvent::WindowSuspended { suspended } => {
                    self.window.suspended = *suspended;
                    raw.kind = abi::INPUT_WINDOW;
                }
            }
            raw.window = native_window(self.window);
            self.call("input", |api, handle, error| unsafe {
                api.input.unwrap()(handle, &raw, 1, error)
            })?;
        }
        Ok(())
    }
    pub fn state(&mut self) -> FamilyResult<abi::SessionState> {
        let mut state = MaybeUninit::uninit();
        self.call("state", |api, handle, error| unsafe {
            api.state.unwrap()(handle, state.as_mut_ptr(), error)
        })?;
        let state = unsafe { state.assume_init() };
        state.validate().map_err(|_| {
            FamilyError::invalid(
                "SHINKI_EMU_CORE_STATE",
                "native state or retry flags are invalid",
            )
        })?;
        if let Some(port) = &self.callbacks {
            port.pump(self.handle, state.context_epoch);
        }
        Ok(state)
    }
    pub fn control(&mut self, control: u32) -> FamilyResult<()> {
        if matches!(control, abi::CONTROL_PAUSE | abi::CONTROL_RESUME) {
            let set = self.inner.as_ref().and_then(|m| m.pause?.set_paused);
            return self.call("session_pause", |_, handle, error| match set {
                Some(set) => unsafe {
                    set(handle, u32::from(control == abi::CONTROL_PAUSE), error)
                },
                None => abi::UNSUPPORTED,
            });
        }
        let f = self.inner.as_ref().and_then(|m| m.control?.control);
        self.call("control", |_, handle, error| unsafe {
            f.map_or(abi::UNSUPPORTED, |f| f(handle, control, error))
        })
    }
    pub fn poisoned(&self) -> bool {
        self.poisoned
    }
    pub fn acquire_frame(&mut self, after: Option<FrameIdentity>) -> FamilyResult<FramePoll> {
        let mut surface = MaybeUninit::<abi::FrameSurface>::zeroed();
        let f = self.inner.as_ref().and_then(|m| m.frame?.frame);
        let result = self.call("frame", |_, handle, error| unsafe {
            let Some(frame) = f else {
                return abi::UNSUPPORTED;
            };
            frame(
                handle,
                after.map(Into::into).unwrap_or_default(),
                surface.as_mut_ptr(),
                error,
            )
        });
        let surface = unsafe { surface.assume_init() };
        if let Err(error) = result {
            if let Some(release) = surface.cpu.release {
                unsafe { release(surface.cpu.owner) };
            }
            return Err(error);
        }
        unsafe { super::native_frame::take_surface(surface, self.session_epoch, after) }
    }
    pub fn cancel(&self) {
        self.cancellation.cancel();
        if !self.handle.is_null() {
            unsafe {
                self.inner
                    .as_ref()
                    .expect("live session retains module")
                    .api
                    .cancel
                    .unwrap()(self.handle)
            };
        }
    }
    pub fn close(&mut self) -> FamilyResult<()> {
        if let Some(a) = &self.audio {
            a.stop();
        }
        self.cancellation.cancel();
        let callbacks = self.callbacks.take();
        if let Some(port) = &callbacks {
            port.drain(self.handle, None);
        }
        let handle = std::mem::replace(&mut self.handle, std::ptr::null_mut());
        let module = self.inner.take();
        if handle.is_null() {
            return Ok(());
        }
        let module = module.expect("live session retains module");
        unsafe { module.api.cancel.unwrap()(handle) };
        let mut error = abi::Error::default();
        let result = checked(
            "close",
            unsafe { module.api.close.unwrap()(handle, &mut error) },
            error,
        );
        self.file_tree.take();
        result
    }
}
impl Drop for NativeSession {
    fn drop(&mut self) {
        if let Err(error) = self.close() {
            tracing::error!(event = "shinki.emu.core.close_failed", code = %error.code());
        }
    }
}

#[cfg(test)]
mod android_context_tests {
    use super::*;

    #[test]
    fn reject_experimental_layout_before_calling_describe() {
        use crate::test_native::{Fixture, prepare_query};
        let fixture = Fixture::new("layout", "layout", "fixture");
        let calls = fixture.calls.clone();
        let query = prepare_query(0, fixture);
        let mut raw = std::ptr::null();
        assert_eq!(unsafe { query(abi::ABI_VERSION, &mut raw) }, abi::OK);
        let current = unsafe { *raw };
        assert_eq!(current.validate(), Ok(()));
        let legacy = abi::CoreApi { layout: 0x53484b4900040001, ..current };
        assert_eq!(legacy.validate(), Err(abi::UNSUPPORTED));
        assert!(calls.lock().is_empty());
    }

    #[test]
    fn core_without_android_context_uses_its_declared_policy() {
        use crate::test_native::{Fixture, prepare_query};
        let fixture = Fixture::new("fixture", "fixture", "fixture");
        let calls = fixture.calls.clone();
        let query = prepare_query(0, fixture);
        // The fixture advertises the normal core ABI but not AndroidContextV1.
        // Its extension handler never dereferences either Android handle.
        let load = |required| unsafe {
            LoadedFamilyPlugin::from_query_with(query, |api| {
                initialize_android_context(
                    api,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    required,
                )
            })
        };
        let Err(error) = load(true) else {
            panic!("required context was not enforced")
        };
        assert_eq!(
            error.diagnostic_code(),
            "SHINKI_EMU_FAMILY_ANDROID_CONTEXT_REQUIRED"
        );
        assert!(
            calls.lock().is_empty(),
            "failed negotiation must precede core initialization"
        );

        let core = load(false).unwrap();
        assert_eq!(core.manager_descriptor().plugin_id, "fixture");
        assert!(calls.lock().iter().any(|call| call.name == "initialize"));
    }

    #[test]
    fn selects_logical_core_before_android_context_negotiation() {
        use crate::test_native::{Fixture, prepare_query};
        use std::{ffi::c_void, ptr};

        unsafe extern "C" fn extension(
            id: abi::Bytes,
            version: u32,
            out: *mut *const c_void,
        ) -> abi::Status {
            thread_local! {
                static ROW:abi::ImplementationV1={
                    let query=prepare_query(1,Fixture::new("logical","logical","fixture"));
                    let mut api=ptr::null();
                    unsafe{query(abi::ABI_VERSION,&mut api)};
                    abi::ImplementationV1{plugin_id:abi::Bytes::from_static(b"logical"),
                        family_id:abi::Bytes::from_static(b"logical"),api}
                };
                static MULTI:abi::MultiCoreV1=abi::MultiCoreV1{
                    header:abi::MultiCoreV1::HEADER,package_id:abi::Bytes::from_static(b"package"),
                    entries:ROW.with(ptr::from_ref),count:1,select_game:None
                };
            }
            if version == 1 && unsafe { id.as_slice(64) } == Ok(b"shinki.emu.multi_core".as_slice())
            {
                MULTI.with(|table| unsafe { out.write(ptr::from_ref(table).cast()) });
                abi::OK
            } else {
                // The package router itself cannot supply an Android context.
                abi::CORE_ERROR
            }
        }

        unsafe extern "C" fn query(version: u32, out: *mut *const abi::CoreApi) -> abi::Status {
            thread_local! {
                static ROUTER: abi::CoreApi = {
                    let mut raw = ptr::null();
                    let query = prepare_query(0, Fixture::new("package", "package", "fixture"));
                    unsafe { query(abi::ABI_VERSION, &mut raw) };
                    abi::CoreApi { extension: Some(extension), ..unsafe { *raw } }
                };
            }
            if version != abi::ABI_VERSION {
                unsafe { out.write(ptr::null()) };
                return abi::UNSUPPORTED;
            }
            ROUTER.with(|api| unsafe { out.write(ptr::from_ref(api)) });
            abi::OK
        }

        let core = unsafe {
            LoadedFamilyPlugin::from_query_for_game(
                query,
                Some(CoreSelection::Plugin("logical")),
                |api| initialize_android_context(api, ptr::null_mut(), ptr::null_mut(), false),
            )
        }
        .unwrap();
        assert_eq!(core.manager_descriptor().plugin_id, "logical");

        let by_family = |family: &str| {
            let hits = [EngineDetection {
                disc_id: None,
                family_id: family.into(),
                format: "fixture".into(),
                declared: None,
            }];
            unsafe {
                LoadedFamilyPlugin::from_query_for_game(
                    query,
                    Some(CoreSelection::Detected(&hits)),
                    |_| Ok(()),
                )
            }
        };
        let detected = by_family("logical").unwrap();
        assert_eq!(detected.manager_descriptor(), core.manager_descriptor());
        assert!(matches!(
            by_family("other"),
            Err(FamilyLoadError::BindingMismatch)
        ));
    }
}

#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn restoring_one_window_condition_does_not_clear_another_suspension() {
        let mut state = WindowState {
            width: 1280,
            height: 720,
            scale_factor: 1.0,
            focused: false,
            visible: true,
            suspended: true,
        };
        assert_eq!(native_window(state).suspended, 1);
        state.visible = false;
        state.suspended = false;
        assert_eq!(native_window(state).suspended, 1);
        state.suspended = true;
        state.visible = true;
        assert_eq!(native_window(state).suspended, 1);
        state.suspended = false;
        assert_eq!(native_window(state).suspended, 0);
    }
}
