//! Scene commands use integer target IDs. The separate optional GPU interop
//! service exchanges backend-specific native objects, never Rust handles.
use super::frame::{FrameMailboxInner, GpuFrame, PendingScene};
use super::gpu_assets::{AssetFilter, Assets};
use roukaku_media_core::SceneCommand;
use roukaku_platform::SceneFrame;
use roukaku_platform_common::WgpuSharedSceneRenderer;
use shinki_emu_abi as abi;
use shinki_emu_manager_core::model::{FrameAlpha, FrameFormat, FrameInfo, FrameRowOrder};
use std::collections::{BTreeMap, VecDeque};
use std::{ffi::c_void, panic::AssertUnwindSafe, ptr, sync::Arc};

// Latest mailbox frame, UI snapshot, displayed texture, old UI texture until
// the replacement takes effect, and one writer. Idle slots are reused.
const SLOT_COUNT: usize = 5;
#[cfg(windows)]
#[path = "shared_dx12.rs"]
mod shared_dx12;

pub(super) struct GpuStage {
    device: Option<(wgpu::Device, wgpu::Queue)>,
    #[cfg(windows)]
    shared: shared_dx12::Pool,
    next_id: u64,
    deferred: bool,
    pub(super) filter: AssetFilter,
    // Load opens a replacement scene before it commits and drops the old one.
    targets: [Option<Target>; 2],
}

struct Target {
    id: u64,
    deferred: bool,
    epoch: u64,
    sequence: u64,
    pending: VecDeque<PendingScene>,
    assets: Assets,
    resources: BTreeMap<String, SceneCommand>,
    latest: Option<PendingScene>,
    rendered: Option<GpuFrame>,
    gpu: Option<RenderTarget>,
}

struct RenderTarget {
    scene: WgpuSharedSceneRenderer,
    slots: [Option<Slot>; SLOT_COUNT],
    last: Option<usize>,
    opaque_alpha: wgpu::RenderPipeline,
}

struct Slot {
    texture: wgpu::Texture,
    lease: Arc<()>,
}

impl Default for GpuStage {
    fn default() -> Self {
        Self {
            device: None,
            #[cfg(windows)]
            shared: Default::default(),
            next_id: 0,
            deferred: cfg!(any(target_os = "android", target_env = "ohos")),
            filter: AssetFilter::default(),
            targets: Default::default(),
        }
    }
}

impl GpuStage {
    pub(super) fn setup(&mut self, device: &wgpu::Device, queue: &wgpu::Queue) {
        if self.device.as_ref().is_some_and(|(old, _)| old == device) {
            return;
        }
        self.teardown();
        let mobile = cfg!(any(
            target_os = "android",
            target_os = "ios",
            target_env = "ohos"
        ));
        let kind = device.adapter_info().device_type;
        if matches!(
            kind,
            wgpu::DeviceType::IntegratedGpu | wgpu::DeviceType::DiscreteGpu
        ) || (mobile && kind == wgpu::DeviceType::Other)
        {
            self.device = Some((device.clone(), queue.clone()));
        }
    }

    pub(super) fn teardown(&mut self) {
        for slot in &mut self.targets {
            if let Some(target) = slot
                && (self.deferred || target.deferred)
            {
                target.gpu = None;
                target.rendered = None;
                target.assets.reset_device();
            } else {
                *slot = None;
            }
        }
        #[cfg(windows)]
        {
            self.shared = Default::default();
        }
        self.device = None;
    }

    pub(super) fn offer_interop(
        &self,
        context: &Arc<FrameMailboxInner>,
        services: &mut shinki_emu_manager_core::model::GpuServices,
    ) {
        #[cfg(windows)]
        if let Some((device, _)) = &self.device
            && device.adapter_info().backend == wgpu::Backend::Dx12
        {
            shared_dx12::offer(device, context, services);
        }
        let _ = (context, services);
    }

    pub(super) fn shared_service(
        &self,
        context: &Arc<FrameMailboxInner>,
    ) -> Option<abi::SharedTextureV1> {
        #[cfg(windows)]
        if self.device.as_ref()?.0.adapter_info().backend == wgpu::Backend::Dx12 {
            return Some(shared_dx12::service(context));
        }
        let _ = context;
        None
    }

    pub(super) fn available(&self) -> bool {
        self.device.is_some()
    }

    pub(super) fn assets_ready(&mut self, id: u64) -> bool {
        self.targets.iter_mut().flatten().any(|t| t.id == id && t.assets.poll())
    }

    pub(super) fn render_pending(
        &mut self,
        pending: &PendingScene,
    ) -> Result<Option<GpuFrame>, String> {
        let Some((device, queue)) = &self.device else {
            return Ok(None);
        };
        let Some(slot) = self.targets.iter_mut().find(|slot| {
            slot.as_ref().is_some_and(|target| target.id == pending.target)
        }) else {
            return Ok(None);
        };
        let result = (|| {
            let target = slot.as_mut().unwrap();
        if target.gpu.is_none() {
            let mut gpu = RenderTarget::new(device);
            target.assets.restore(device, queue, &mut gpu.scene);
            if !target.resources.is_empty() {
                let bootstrap = SceneFrame {
                    sequence: 0,
                    width: 1,
                    height: 1,
                    clear_rgba: [0; 4],
                    commands: target.resources.values().cloned().collect(),
                    semantics: None,
                };
                gpu.render(device, queue, &bootstrap)
                    .map_err(Failure::describe)?;
            }
            target.gpu = Some(gpu);
        }
        // The mailbox can skip presentations, but the scene protocol carries
        // incremental resource mutations. Consume them in submit order.
        while target
            .pending
            .front()
            .is_some_and(|frame| frame.scene.sequence <= pending.scene.sequence)
        {
            let frame = target.pending.pop_front().unwrap();
            target
                .apply(device, queue, &self.filter, &frame)
                .map_err(Failure::describe)?;
            target.remember_resources(&frame.scene);
            target.latest = Some(frame);
        }
        if (target.assets.poll()
            || target.rendered.is_none()
            || target.assets.needs_refresh(&self.filter))
            && let Some(latest) = &target.latest
        {
            let frame = PendingScene {
                scene: Arc::new(SceneFrame {
                    sequence: latest.scene.sequence,
                    width: latest.scene.width,
                    height: latest.scene.height,
                    clear_rgba: latest.scene.clear_rgba,
                    commands: latest
                        .scene
                        .commands
                        .iter()
                        .filter(|command| resource_mutation(command).is_none())
                        .cloned()
                        .collect(),
                    semantics: None,
                }),
                ..latest.clone()
            };
            target
                .apply(device, queue, &self.filter, &frame)
                .map_err(Failure::describe)?;
        }
        Ok(target
            .rendered
            .as_ref()
            .filter(|frame| frame.identity == pending.identity)
            .cloned())
        })();
        // A failed predecessor was already removed from the queue. Retire the
        // target so later retained mutations cannot bypass that failure.
        if result.is_err() {
            *slot = None;
        }
        result
    }
}

pub(super) fn service(
    context: &Arc<FrameMailboxInner>,
) -> shinki_emu_manager_core::model::GpuServices {
    shinki_emu_manager_core::model::GpuServices {
        interop: None,
        interop_d3d12: None,
        shared_texture: None,
        sprite_sampling: true,
        mesh2d: Some(abi::GpuMesh2dServiceV1 {
            header: abi::Header {
                size: std::mem::size_of::<abi::GpuMesh2dServiceV1>() as u32,
                version: 1,
            },
            submit: Some(submit_mesh2d),
        }),
        feedback: Some(abi::GpuPresentationFeedbackV1 {
            header: abi::GpuPresentationFeedbackV1::HEADER,
            context: Arc::as_ptr(context).cast_mut().cast(),
            query: Some(query_presentation),
        }),
        scene: abi::GpuSceneServiceV2 {
            base: abi::GpuSceneServiceV1 {
                version: abi::GPU_SCENE_VERSION,
                size: std::mem::size_of::<abi::GpuSceneServiceV2>() as u32,
                context: Arc::as_ptr(context).cast_mut().cast(),
                create: Some(create),
                submit: Some(submit),
                capture: Some(capture),
                destroy: Some(destroy),
            },
            present_raster: Some(present_raster),
        },
        upscale: Some(abi::AssetUpscaleV1 {
            register_filtered_asset: Some(register_filtered_asset),
        }),
    }
}

#[derive(Debug)]
pub(super) struct Failure(abi::Status, &'static str, String);
impl Failure {
    fn describe(self) -> String {
        if self.2.is_empty() {
            format!("{} ({})", self.1, self.0)
        } else {
            format!("{} ({}) {}", self.1, self.0, self.2)
        }
    }

    pub(super) fn status(status: abi::Status) -> Self {
        Self(status, "SHINKI_EMU_GPU_SCENE_ABI", String::new())
    }
    fn render(cause: roukaku_platform::PlatformError) -> Self {
        Self(
            abi::CORE_ERROR,
            "SHINKI_EMU_GPU_SCENE_RENDER",
            cause.to_string(),
        )
    }
}

fn boundary(error: *mut abi::Error, run: impl FnOnce() -> Result<(), Failure>) -> abi::Status {
    let result = std::panic::catch_unwind(AssertUnwindSafe(run))
        .unwrap_or_else(|_| Err(Failure::status(abi::PANICKED)));
    let Err(Failure(status, code, message)) = result else {
        return abi::OK;
    };
    if let Some(error) = unsafe { error.as_mut() } {
        error.set(code, &message);
    }
    status
}

unsafe fn context<'a>(pointer: *mut c_void) -> Result<&'a FrameMailboxInner, Failure> {
    // Manager keeps a mailbox clone through open and through native close.
    unsafe { pointer.cast::<FrameMailboxInner>().as_ref() }
        .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))
}

unsafe extern "C" fn create(
    pointer: *mut c_void,
    epoch: u64,
    id: *mut u64,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let id = unsafe { id.as_mut() }.ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?;
        *id = 0;
        let context = unsafe { context(pointer) }?;
        let mut gpu = context
            .gpu
            .lock()
            .map_err(|_| Failure::status(abi::PANICKED))?;
        let gpu = &mut *gpu;
        let (device, _) = gpu
            .device
            .as_ref()
            .ok_or_else(|| Failure::status(abi::UNSUPPORTED))?;
        context.require_epoch(epoch).map_err(Failure::status)?;
        let slot = gpu
            .targets
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or_else(|| Failure::status(abi::CAPACITY))?;
        let next = gpu
            .next_id
            .checked_add(1)
            .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
        let mut target = Target::new(next, epoch);
        target.deferred = gpu.deferred || (gpu.filter.cnn() && gpu.filter.wake.is_some());
        if !target.deferred {
            target.gpu = Some(RenderTarget::new(device));
        }
        *slot = Some(target);
        gpu.next_id = next;
        *id = next;
        tracing::debug!(
            event = "shinki.emu.host.gpu_scene.created",
            session_epoch = epoch,
            target = next
        );
        Ok(())
    })
}

unsafe extern "C" fn query_presentation(
    pointer: *mut c_void,
    epoch: u64,
    id: *const abi::FrameIdentity,
    out: *mut abi::GpuPresentationInfoV1,
) -> abi::Status {
    boundary(std::ptr::null_mut(), || {
        if !id.is_aligned() || out.is_null() || !out.is_aligned() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let context = unsafe { context(pointer) }?;
        let value = context
            .feedback(epoch, unsafe { id.as_ref() }.copied())
            .map_err(Failure::status)?;
        unsafe { out.write(value) };
        Ok(())
    })
}

unsafe extern "C" fn submit(
    pointer: *mut c_void,
    id: u64,
    frame: *const abi::GpuSceneFrameV1,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let context = unsafe { context(pointer) }?;
        if !frame.is_aligned() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let header = unsafe { frame.cast::<abi::Header>().as_ref() }
            .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?;
        if !header.accepts::<abi::GpuSceneFrameV1>() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let frame = unsafe { &*frame };
        submit_scene(context, id, frame, |commands| unsafe {
            shinki_emu_sdk::gpu_scene::decode(frame, commands)
        })
    })
}

unsafe extern "C" fn submit_mesh2d(
    pointer: *mut c_void,
    id: u64,
    frame: *const abi::GpuMeshSceneFrameV1,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        let context = unsafe { context(pointer) }?;
        if !frame.is_aligned() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        unsafe { frame.cast::<abi::Header>().as_ref() }
            .filter(|header| header.accepts::<abi::GpuMeshSceneFrameV1>())
            .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?;
        let frame = unsafe { &*frame };
        if !frame.scene.header.accepts::<abi::GpuSceneFrameV1>() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        submit_scene(context, id, &frame.scene, |commands| unsafe {
            shinki_emu_sdk::gpu_scene::decode_mesh_scene(frame, commands)
        })
    })
}

fn submit_scene(
    context: &FrameMailboxInner,
    id: u64,
    frame: &abi::GpuSceneFrameV1,
    decode: impl FnOnce(&mut Vec<SceneCommand>) -> Result<(), abi::Status>,
) -> Result<(), Failure> {
    let info = FrameInfo {
        width: frame.raster.width,
        height: frame.raster.height,
        logical_width: frame.logical.width,
        logical_height: frame.logical.height,
        stride: frame
            .raster
            .width
            .checked_mul(4)
            .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?,
        format: FrameFormat::Rgba8Srgb {
            alpha: FrameAlpha::Opaque,
        },
        rows: FrameRowOrder::TopToBottom,
    };
    info.validate()
        .map_err(|_| Failure::status(abi::INVALID_ARGUMENT))?;
    if info
        .required_bytes()
        .is_none_or(|size| size > abi::GPU_MAX_IMAGE_BYTES)
    {
        return Err(Failure::status(abi::INVALID_ARGUMENT));
    }
    let mut gpu = context
        .gpu
        .lock()
        .map_err(|_| Failure::status(abi::PANICKED))?;
    let gpu = &mut *gpu;
    let target = gpu
        .targets
        .iter_mut()
        .flatten()
        .find(|target| target.id == id)
        .ok_or_else(|| Failure::status(abi::STALE_CONTEXT))?;
    context
        .require_epoch(target.epoch)
        .map_err(Failure::status)?;
    if frame.sequence <= target.sequence {
        return Err(Failure::status(abi::STALE_CONTEXT));
    }
    if gpu.device.as_ref().is_some_and(|(device, _)| {
        let max = device.limits().max_texture_dimension_2d;
        info.width > max || info.height > max
    }) {
        return Err(Failure::status(abi::INVALID_ARGUMENT));
    }
    let mut commands = Vec::new();
    decode(&mut commands).map_err(Failure::status)?;
    if gpu.deferred || target.deferred {
        // Pending scenes and the recovery snapshot can outlive native close.
        // Keep their pixel storage entirely within the host module.
        for command in &mut commands {
            own_pixels(command);
        }
    }
    let scene = Arc::new(SceneFrame {
        sequence: frame.sequence,
        width: info.width,
        height: info.height,
        clear_rgba: frame.clear_rgba,
        commands,
        semantics: None,
    });
    if gpu.deferred || target.deferred {
        let pending = context
            .publish_pending(target.epoch, target.id, info, scene)
            .map_err(Failure::status)?;
        // Only frames with retained resource mutations must be replayed
        // after a newer scene replaces them in the mailbox.
        if target.pending.back().is_some_and(|previous| {
            !previous.scene.commands.iter().any(|command| resource_mutation(command).is_some())
        }) {
            target.pending.pop_back();
        }
        target.pending.push_back(pending);
    } else {
        let (device, queue) = gpu
            .device
            .as_ref()
            .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
        let (texture, lease, filtered) = target.draw(device, queue, &gpu.filter, &scene)?;
        context
            .publish_gpu((target.id, frame.sequence), target.epoch, info, texture, lease, filtered, None)
            .map_err(Failure::status)?;
    }
    target.sequence = frame.sequence;
    Ok(())
}

unsafe extern "C" fn present_raster(
    pointer: *mut c_void,
    id: u64,
    frame: *const abi::GpuRasterFrameV2,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !frame.is_aligned() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let header = unsafe { frame.cast::<abi::Header>().as_ref() }
            .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?;
        if !header.accepts::<abi::GpuRasterFrameV2>() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let frame = unsafe { &*frame };
        let context = unsafe { context(pointer) }?;
        let mut gpu = context
            .gpu
            .lock()
            .map_err(|_| Failure::status(abi::PANICKED))?;
        let target = gpu
            .targets
            .iter_mut()
            .flatten()
            .find(|target| target.id == id)
            .ok_or_else(|| Failure::status(abi::STALE_CONTEXT))?;
        context
            .require_epoch(target.epoch)
            .map_err(Failure::status)?;
        if frame.sequence <= target.sequence {
            return Err(Failure::status(abi::STALE_CONTEXT));
        }
        let raster = frame.image.extent;
        let info = FrameInfo {
            width: raster.width,
            height: raster.height,
            logical_width: frame.logical.width,
            logical_height: frame.logical.height,
            stride: raster
                .width
                .checked_mul(4)
                .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?,
            format: FrameFormat::Rgba8Srgb {
                alpha: FrameAlpha::Ignored,
            },
            rows: FrameRowOrder::TopToBottom,
        };
        let pixels =
            unsafe { shinki_emu_sdk::gpu_scene::decode_raster(frame) }.map_err(Failure::status)?;
        context
            .publish_native_raster((target.id, frame.sequence), target.epoch, info, pixels)
            .map_err(Failure::status)?;
        target.sequence = frame.sequence;
        Ok(())
    })
}

unsafe extern "C" fn register_filtered_asset(
    pointer: *mut c_void,
    id: u64,
    request: *const abi::GpuAssetScaleRequestV3,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if !request.is_aligned() {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        unsafe { request.cast::<abi::Header>().as_ref() }
            .filter(|header| header.accepts::<abi::GpuAssetScaleRequestV3>())
            .ok_or_else(|| Failure::status(abi::INVALID_ARGUMENT))?;
        let context = unsafe { context(pointer) }?;
        let mut gpu = context
            .gpu
            .lock()
            .map_err(|_| Failure::status(abi::PANICKED))?;
        let gpu = &mut *gpu;
        let target = gpu
            .targets
            .iter_mut()
            .flatten()
            .find(|target| target.id == id)
            .ok_or_else(|| Failure::status(abi::STALE_CONTEXT))?;
        context
            .require_epoch(target.epoch)
            .map_err(Failure::status)?;
        let asset = unsafe { shinki_emu_sdk::gpu_scene::decode_asset_scale(&*request) }
            .map_err(Failure::status)?;
        if !gpu.filter.accepts(&asset) {
            return Err(Failure::status(abi::UNSUPPORTED));
        }
        if gpu.filter.cnn() && gpu.filter.wake.is_some() {
            target.deferred = true;
        }
        if gpu.deferred || target.deferred {
            if gpu.device.as_ref().is_some_and(|(device, _)| {
                let limit = device.limits().max_texture_dimension_2d;
                asset.source.width > limit || asset.source.height > limit
            }) {
                return Err(Failure::status(abi::UNSUPPORTED));
            }
            target.assets.queue(target.sequence, asset);
        } else {
            let (device, queue) = gpu
                .device
                .as_ref()
                .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
            let scene = &mut target.gpu.as_mut().unwrap().scene;
            target
                .assets
                .register(device, queue, scene, &gpu.filter, asset)?;
        }
        Ok(())
    })
}

impl Target {
    fn new(id: u64, epoch: u64) -> Self {
        Self {
            id,
            deferred: false,
            epoch,
            sequence: 0,
            pending: VecDeque::new(),
            assets: Assets::default(),
            resources: BTreeMap::new(),
            latest: None,
            rendered: None,
            gpu: None,
        }
    }

    fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        filter: &AssetFilter,
        frame: &SceneFrame,
    ) -> Result<(wgpu::Texture, Arc<()>, bool), Failure> {
        let gpu = self.gpu.as_mut().unwrap();
        self.assets
            .prepare(device, queue, &mut gpu.scene, filter, frame);
        let filtered = self.assets.used_by(frame);
        let (texture, lease) = gpu.render(device, queue, frame)?;
        self.assets.commit(frame);
        Ok((texture, lease, filtered))
    }

    fn apply(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        filter: &AssetFilter,
        frame: &PendingScene,
    ) -> Result<(), Failure> {
        self.rendered = None;
        let (texture, lease, has_filtered_assets) =
            self.draw(device, queue, filter, &frame.scene)?;
        self.rendered = Some(GpuFrame {
            origin: (frame.target, frame.scene.sequence),
            identity: frame.identity,
            info: frame.info,
            texture,
            _lease: lease,
            has_filtered_assets,
        });
        Ok(())
    }

    fn remember_resources(&mut self, frame: &SceneFrame) {
        for command in &frame.commands {
            let Some(id) = resource_mutation(command) else {
                continue;
            };
            match command {
                SceneCommand::ReleaseResource { .. } => {
                    self.resources.remove(id);
                }
                SceneCommand::UpdateTextureRegion {
                    x,
                    y,
                    width,
                    height,
                    rgba8,
                    ..
                } => {
                    if let Some(SceneCommand::UploadTexture { frame, .. }) =
                        self.resources.get_mut(id)
                    {
                        // Keep pending and displayed scenes immutable. Once detached,
                        // subsequent patches reuse the recovery buffer.
                        let pixels = frame.rgba8.make_mut_for_update();
                        let row = *width as usize * 4;
                        for (offset, source) in rgba8
                            .as_slice()
                            .chunks_exact(row)
                            .take(*height as usize)
                            .enumerate()
                        {
                            let start =
                                ((*y as usize + offset) * frame.width as usize + *x as usize) * 4;
                            pixels[start..start + row].copy_from_slice(source);
                        }
                    }
                }
                _ => {
                    self.resources.insert(id.to_owned(), command.clone());
                }
            }
        }
    }
}

fn resource_mutation(command: &SceneCommand) -> Option<&str> {
    match command {
        SceneCommand::UploadTexture { resource_id, .. }
        | SceneCommand::UpdateTextureRegion { resource_id, .. }
        | SceneCommand::UploadGlyph { resource_id, .. }
        | SceneCommand::ReleaseResource { resource_id } => Some(resource_id),
        _ => None,
    }
}

fn own_pixels(command: &mut SceneCommand) {
    match command {
        SceneCommand::UploadTexture { frame, .. }
        | SceneCommand::Texture { frame, .. }
        | SceneCommand::VideoFrame { frame, .. } => {
            frame.rgba8 = frame.rgba8.as_slice().to_vec().into()
        }
        SceneCommand::UploadGlyph { glyph, .. } | SceneCommand::Glyph { glyph, .. } => {
            glyph.pixels = glyph.pixels.as_slice().to_vec().into();
        }
        SceneCommand::UpdateTextureRegion { rgba8, .. } => {
            *rgba8 = rgba8.as_slice().to_vec().into()
        }
        SceneCommand::MaskReveal { frame, mask, .. } => {
            frame.rgba8 = frame.rgba8.as_slice().to_vec().into();
            mask.rgba8 = mask.rgba8.as_slice().to_vec().into();
        }
        _ => {}
    }
}

impl RenderTarget {
    fn new(device: &wgpu::Device) -> Self {
        Self {
            scene: WgpuSharedSceneRenderer::new(device, wgpu::TextureFormat::Rgba8UnormSrgb),
            slots: Default::default(),
            last: None,
            opaque_alpha: opaque_alpha_pipeline(device),
        }
    }

    fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &SceneFrame,
    ) -> Result<(wgpu::Texture, Arc<()>), Failure> {
        let max = device.limits().max_texture_dimension_2d;
        if frame.width > max || frame.height > max {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let matching = |slot: &Slot| {
            slot.texture.width() == frame.width && slot.texture.height() == frame.height
        };
        let idle = |slot: &Slot| Arc::strong_count(&slot.lease) == 1;
        let index = self
            .slots
            .iter()
            .position(|slot| {
                slot.as_ref()
                    .is_some_and(|slot| idle(slot) && matching(slot))
            })
            .or_else(|| {
                self.slots
                    .iter()
                    .position(|slot| slot.as_ref().is_none_or(idle))
            })
            .ok_or_else(|| Failure::status(abi::CAPACITY))?;
        let entry = &mut self.slots[index];
        if entry.as_ref().is_none_or(|slot| !matching(slot)) {
            *entry = Some(Slot {
                texture: device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("shinki.emu.stage.scene"),
                    size: wgpu::Extent3d {
                        width: frame.width,
                        height: frame.height,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                        | wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_SRC,
                    view_formats: &[wgpu::TextureFormat::Rgba8UnormSrgb],
                }),
                lease: Arc::new(()),
            });
        }
        let slot = entry.as_ref().unwrap();
        let view = slot.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(wgpu::TextureFormat::Rgba8UnormSrgb),
            ..Default::default()
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        self.scene
            .render_with_encoder(device, queue, frame, &view, &mut encoder)
            .map_err(Failure::render)?;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("shinki.emu.stage.opaque-alpha"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.opaque_alpha);
            pass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        self.last = Some(index);
        Ok((slot.texture.clone(), slot.lease.clone()))
    }
}

unsafe extern "C" fn capture(
    pointer: *mut c_void,
    id: u64,
    bytes: *mut u8,
    len: usize,
    error: *mut abi::Error,
) -> abi::Status {
    boundary(error, || {
        if bytes.is_null() || len == 0 || len > abi::GPU_MAX_IMAGE_BYTES {
            return Err(Failure::status(abi::INVALID_ARGUMENT));
        }
        let context = unsafe { context(pointer) }?;
        let mut gpu = context
            .gpu
            .lock()
            .map_err(|_| Failure::status(abi::PANICKED))?;
        if gpu.deferred {
            return Err(Failure::status(abi::UNSUPPORTED));
        }
        let target = gpu
            .targets
            .iter()
            .flatten()
            .find(|target| target.id == id)
            .ok_or_else(|| Failure::status(abi::STALE_CONTEXT))?;
        context
            .require_epoch(target.epoch)
            .map_err(Failure::status)?;
        // A desktop capture may precede the UI's first draw of a deferred scene.
        if target.deferred {
            let pending = target
                .pending
                .back()
                .or(target.latest.as_ref())
                .cloned()
                .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
            let frame = gpu
                .render_pending(&pending)
                .map_err(|_| Failure::status(abi::CORE_ERROR))?
                .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
            let (device, queue) = gpu.device.as_ref().unwrap();
            return capture_texture(device, queue, &frame.texture, bytes, len);
        }
        let (device, queue) = gpu
            .device
            .as_ref()
            .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
        let target = target.gpu.as_ref().unwrap();
        let slot = target
            .last
            .and_then(|index| target.slots[index].as_ref())
            .ok_or_else(|| Failure::status(abi::INVALID_STATE))?;
        capture_texture(device, queue, &slot.texture, bytes, len)
    })
}

pub(super) fn capture_rgba8(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    output: &mut [u8],
) -> Result<(), String> {
    capture_texture(device, queue, texture, output.as_mut_ptr(), output.len())
        .map_err(Failure::describe)
}

fn capture_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    bytes: *mut u8,
    len: usize,
) -> Result<(), Failure> {
    let row = texture.width() * 4;
    let padded = row.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    if len != row as usize * texture.height() as usize {
        return Err(Failure::status(abi::INVALID_ARGUMENT));
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("shinki.emu.stage.capture"),
        size: u64::from(padded) * u64::from(texture.height()),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    let submission = queue.submit([encoder.finish()]);
    let (done, result) = std::sync::mpsc::channel();
    buffer
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            let _ = done.send(result);
        });
    device
        .poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: None,
        })
        .map_err(|_| Failure::status(abi::CORE_ERROR))?;
    result
        .recv()
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Failure::status(abi::CORE_ERROR))?;
    let mapped = buffer
        .slice(..)
        .get_mapped_range()
        .map_err(|_| Failure::status(abi::CORE_ERROR))?;
    for (index, source) in mapped.chunks_exact(padded as usize).enumerate() {
        // The ABI permits uninitialized output storage.
        unsafe {
            ptr::copy_nonoverlapping(
                source.as_ptr(),
                bytes.add(index * row as usize),
                row as usize,
            )
        };
    }
    Ok(())
}

unsafe extern "C" fn destroy(pointer: *mut c_void, id: u64) {
    let _ = boundary(ptr::null_mut(), || {
        let context = unsafe { context(pointer) }?;
        // A render panic still must release the core's retained asset owners.
        let mut gpu = context
            .gpu
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(slot) = gpu
            .targets
            .iter_mut()
            .find(|slot| slot.as_ref().is_some_and(|t| t.id == id))
        {
            *slot = None;
        }
        Ok(())
    });
}

#[cfg(test)]
mod tests {
    #[test]
    fn recovery_patches_detach_once_and_preserve_old_frames() {
        use super::{SceneCommand, SceneFrame, Target};
        use roukaku_media_core::TextureFrame;
        let mut target = Target::new(1, 1);
        let upload = TextureFrame::from_vec(3, 2, vec![0; 24]).unwrap();
        let mut scene = SceneFrame {
            sequence: 1,
            width: 3,
            height: 2,
            clear_rgba: [0; 4],
            semantics: None,
            commands: vec![SceneCommand::UploadTexture {
                resource_id: "ui".into(),
                frame: upload.clone(),
            }],
        };
        target.remember_resources(&scene);
        fn pixels(target: &Target) -> &[u8] {
            let SceneCommand::UploadTexture { frame, .. } = &target.resources["ui"] else {
                panic!("missing recovery texture")
            };
            frame.rgba8.as_slice()
        }
        let mut expected = [0; 24];
        let mut previous = None;
        for (x, value) in [(1, 5u8), (2, 8), (1, 9)] {
            scene.sequence += 1;
            scene.commands[0] = SceneCommand::UpdateTextureRegion {
                resource_id: "ui".into(),
                x,
                y: 0,
                width: 1,
                height: 2,
                rgba8: vec![value; 8].into(),
            };
            target.remember_resources(&scene);
            for row in expected.chunks_exact_mut(12) {
                let start = x as usize * 4;
                row[start..start + 4].fill(value);
            }
            assert_eq!(pixels(&target), expected);
            assert_eq!(upload.rgba8.as_slice(), &[0; 24]);
            let ptr = pixels(&target).as_ptr();
            if let Some(old) = previous.replace(ptr) {
                assert_eq!(old, ptr);
            }
        }
    }

    use super::*;
    use crate::stage_renderer::{FrameMailbox, frame::StageFrame};
    use shinki_emu_manager_core::{FilterSettings, FilterStage};
    use std::path::Path;

    unsafe extern "C" fn retain_test_pixels(owner: *const c_void) -> *mut c_void {
        owner.cast_mut()
    }
    unsafe extern "C" fn release_test_pixels(_: *mut c_void) {}

    #[test]
    fn asset_registration_uses_filter_or_explicit_upscale() {
        let mailbox = FrameMailbox::new();
        mailbox.activate(7).unwrap();
        let context = mailbox.inner_for_test();
        let service = service(context);
        assert_eq!(
            service.scene.base.size as usize,
            std::mem::size_of::<abi::GpuSceneServiceV2>()
        );
        assert_eq!(service.scene.base.version, abi::GPU_SCENE_VERSION);
        {
            let mut gpu = context.gpu.lock().unwrap();
            gpu.deferred = true;
            gpu.targets[0] = Some(Target::new(1, 7));
        }
        let register = service.upscale.unwrap().register_filtered_asset.unwrap();
        let pixels = [255; 4];
        let source = abi::Extent {
            width: 1,
            height: 1,
        };
        let status = |size, resource: &str| {
            let request = abi::GpuAssetScaleRequestV3 {
                header: abi::Header::of::<abi::GpuAssetScaleRequestV3>(),
                resource: abi::Bytes::new(resource.as_bytes()),
                image: abi::GpuImageV1 {
                    extent: source,
                    format: abi::GPU_IMAGE_RGBA8,
                    pixels: abi::Bytes::new(&pixels),
                    owner: pixels.as_ptr().cast(),
                    retain: Some(retain_test_pixels),
                    release: Some(release_test_pixels),
                    ..Default::default()
                },
                target: size,
                flags: abi::GPU_ASSET_FILTER_OPAQUE,
                reserved: 0,
            };
            unsafe { register(service.scene.base.context, 1, &request, ptr::null_mut()) }
        };
        assert_eq!(status(source, "native"), abi::UNSUPPORTED);
        assert_eq!(
            status(
                abi::Extent {
                    width: 2,
                    height: 1
                },
                "upscale"
            ),
            abi::OK
        );
        mailbox
            .configure_gpu_filter(
                &FilterSettings {
                    stages: vec![FilterStage::Scale2x],
                },
                Path::new(""),
                true,
                shinki_emu_filter::FilterOptions::default(),
            )
            .unwrap();
        assert_eq!(status(abi::Extent::default(), "active"), abi::OK);
        let gpu = context.gpu.lock().unwrap();
        let target = gpu.targets[0].as_ref().unwrap();
        assert_eq!(target.assets.pending_count(), 2);
        assert!(target.gpu.is_none());
    }

    #[test]
    #[ignore = "requires a native wgpu adapter"]
    fn sdk_feedback_tracks_displayed_sampled_sprite_across_replacement() {
        use roukaku_media_core::{BlendMode, RectI, TextureFilter2D, TextureFrame};
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mailbox = FrameMailbox::new();
        mailbox.activate(17).unwrap();
        let context = mailbox.inner_for_test();
        let tables = service(context);
        let feedback = tables.feedback.unwrap();
        let services = [
            abi::ServiceEntry::new(abi::GPU_SCENE_SERVICE, 1, &tables.scene),
            abi::ServiceEntry::new(abi::GPU_PRESENTATION_SERVICE, 1, &feedback),
            abi::ServiceEntry::new(
                abi::GPU_SPRITE_SAMPLING_SERVICE,
                1,
                &abi::GPU_SPRITE_SAMPLING_MARKER,
            ),
        ];
        let mut request: abi::OpenRequest = unsafe { std::mem::zeroed() };
        request.header = abi::Header::of::<abi::OpenRequest>();
        request.session_epoch = 17;
        request.services = services.as_ptr();
        request.service_count = services.len();
        let host = unsafe { shinki_emu_sdk::gpu_scene::GpuSceneHost::from_request(&request) }
            .unwrap()
            .unwrap();
        mailbox.commit_gpu_open(17).unwrap();
        for deferred in [false, true] {
            {
                let mut gpu = context.gpu.lock().unwrap();
                gpu.device = Some((device.clone(), queue.clone()));
                gpu.deferred = deferred;
            }
            let mut client = host.create().unwrap().unwrap();
            let mut frame = SceneFrame {
                sequence: 101,
                width: 4,
                height: 1,
                clear_rgba: [0; 4],
                semantics: None,
                commands: vec![
                    SceneCommand::UploadTexture {
                        resource_id: "ui".into(),
                        frame: TextureFrame::from_vec(2, 1, vec![255, 0, 0, 255, 0, 0, 255, 255])
                            .unwrap(),
                    },
                    SceneCommand::SampledSprite {
                        id: "button".into(),
                        texture_id: "ui".into(),
                        source: Some(RectI::new(0, 0, 1, 1)),
                        destination: RectI::new(0, 0, 4, 1),
                        opacity: 1.,
                        blend: BlendMode::Opaque,
                        texture_filter: TextureFilter2D::Linear,
                        clamp_to_source: true,
                    },
                ],
            };
            let size = abi::Extent {
                width: 4,
                height: 1,
            };
            client.submit(&frame, size).unwrap();
            let skipped = mailbox.scene_identity().unwrap().unwrap();
            frame.commands.remove(0);
            frame.sequence = 109;
            client.submit(&frame, size).unwrap();
            let selected = mailbox.stage_snapshot().unwrap().unwrap();
            let gpu = match &selected {
                StageFrame::Gpu(f) => f.clone(),
                StageFrame::PendingScene(p) => mailbox.resolve_pending(p).unwrap().unwrap(),
                _ => unreachable!(),
            };
            let mut pixels = [0; 16];
            capture_rgba8(&device, &queue, &gpu.texture, &mut pixels).unwrap();
            assert_eq!(&pixels[..], [255, 0, 0, 255].repeat(4));
            assert_eq!(client.resolve_displayed(skipped.into()).unwrap(), None);
            assert_eq!(client.resolve_displayed(gpu.identity.into()).unwrap(), None);
            mailbox
                .presented(Some(gpu.origin), gpu.identity, gpu.info)
                .unwrap();
            let displayed = client.latest_displayed().unwrap().unwrap();
            assert_eq!(
                (displayed.target, displayed.sequence),
                (client.target_id(), 109)
            );
            assert_eq!(
                client.resolve_displayed(gpu.identity.into()).unwrap(),
                Some(displayed)
            );
        }
    }

    #[test]
    #[ignore = "requires a native wgpu adapter"]
    fn deferred_failed_predecessor_retires_mesh_successor() {
        use roukaku_media_core::{
            BlendMode, MeshMaterial2D, MeshVertex2D, TextureFilter2D, TextureFrame,
        };
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mailbox = FrameMailbox::new();
        mailbox.activate(9).unwrap();
        let context = mailbox.inner_for_test();
        {
            let mut gpu = context.gpu.lock().unwrap();
            gpu.device = Some((device, queue));
            gpu.deferred = true;
        }
        let tables = service(context);
        let mesh_table = tables.mesh2d.unwrap();
        let feedback = tables.feedback.unwrap();
        let services = [
            abi::ServiceEntry::new(abi::GPU_SCENE_SERVICE, 1, &tables.scene),
            abi::ServiceEntry::new(abi::GPU_MESH2D_SERVICE, 1, &mesh_table),
            abi::ServiceEntry::new(abi::GPU_PRESENTATION_SERVICE, 1, &feedback),
        ];
        let mut req: abi::OpenRequest = unsafe { std::mem::zeroed() };
        req.header = abi::Header::of::<abi::OpenRequest>();
        req.session_epoch = 9;
        req.services = services.as_ptr();
        req.service_count = services.len();
        let host = unsafe { shinki_emu_sdk::gpu_scene::GpuSceneHost::from_request(&req) }
            .unwrap()
            .unwrap();
        let mut client = host.create().unwrap().unwrap();
        mailbox.commit_gpu_open(9).unwrap();
        let size = abi::Extent {
            width: 2,
            height: 2,
        };
        // Wire-valid predecessors are queued. An absent texture reference
        // fails on the actual renderer; the retained upload must not be
        // silently skipped to present the otherwise valid successor.
        let mut frame = SceneFrame {
            sequence: 1,
            width: 2,
            height: 2,
            clear_rgba: [0; 4],
            semantics: None,
            commands: vec![
                SceneCommand::UploadTexture {
                    resource_id: "queued".into(),
                    frame: TextureFrame::from_vec(1, 1, vec![255; 4]).unwrap(),
                },
            ],
        };
        let mesh = |texture: &str| SceneCommand::Mesh2D {
            id: "mesh".into(),
            texture_id: Some(texture.into()),
            vertices: Arc::from([[0., 0.], [2., 0.], [0., 2.]].map(|position| MeshVertex2D {
                position, uv: [0., 0.], premultiplied_rgba: [255; 4],
            })),
            indices: Arc::from([0, 1, 2]),
            material: MeshMaterial2D::ColorTexture,
            texture_filter: TextureFilter2D::Nearest,
            blend: BlendMode::Opaque, opacity: 1.,
        };
        frame.commands.push(mesh("absent"));
        client.submit(&frame, size).unwrap();
        frame.sequence = 2;
        frame.commands = vec![mesh("queued")];
        client.submit(&frame, size).unwrap();
        assert!(client.latest_displayed().unwrap().is_none());
        let Some(StageFrame::PendingScene(pending)) = mailbox.stage_snapshot().unwrap() else {
            panic!("expected queued successor");
        };
        assert!(mailbox.resolve_pending(&pending).is_err());
        assert!(
            context
                .gpu
                .lock()
                .unwrap()
                .targets
                .iter()
                .all(Option::is_none)
        );
        // No second application or receipt for a predecessor that failed.
        assert!(mailbox.resolve_pending(&pending).unwrap().is_none());
        assert!(client.latest_displayed().unwrap().is_none());
        frame.sequence = 3;
        assert!(client.submit(&frame, size).is_err());
    }

    #[test]
    fn mesh_submission_rejects_bad_wire_and_copies_ordered_spans() {
        let mailbox = FrameMailbox::new();
        mailbox.activate(7).unwrap();
        mailbox.commit_gpu_open(7).unwrap();
        let context = mailbox.inner_for_test();
        let tables = service(context);
        let old = tables.scene.base;
        let submit = tables.mesh2d.unwrap().submit.unwrap();
        {
            let mut gpu = context.gpu.lock().unwrap();
            gpu.deferred = true;
            gpu.targets[0] = Some(Target::new(1, 7));
        }

        let size = abi::Extent {
            width: 1,
            height: 1,
        };
        let pixels = [255; 4];
        let upload = abi::GpuSceneCommandV1 {
            op: abi::GPU_UPLOAD_TEXTURE,
            resource: abi::Bytes::new(b"texture"),
            image: abi::GpuImageV1 {
                extent: size,
                format: abi::GPU_IMAGE_RGBA8,
                pixels: abi::Bytes::new(&pixels),
                owner: pixels.as_ptr().cast(),
                retain: Some(retain_test_pixels),
                release: Some(release_test_pixels),
            },
            ..Default::default()
        };
        let mesh = abi::GpuSceneCommandV1 {
            op: abi::GPU_MESH_2D,
            id: abi::Bytes::new(b"mesh"),
            resource: abi::Bytes::new(b"texture"),
            mode: abi::GPU_BLEND_OPAQUE,
            opacity: 1.0,
            ..Default::default()
        };
        let rect = abi::GpuSceneCommandV1 {
            op: abi::GPU_RECT,
            id: abi::Bytes::new(b"overlay"),
            rect: abi::GpuRectV1 {
                width: 1,
                height: 1,
                ..Default::default()
            },
            color: [0, 255, 0, 255],
            ..Default::default()
        };
        let mut vertices = [[0., 0.], [1., 0.], [0., 1.]].map(|position| abi::GpuMeshVertexV1 {
            position,
            uv: position,
            premultiplied_rgba: [255; 4],
        });
        let mut indices = [0, 1, 2];
        let send = |sequence,
                    target,
                    commands: &[abi::GpuSceneCommandV1],
                    command_index,
                    verts: &[abi::GpuMeshVertexV1],
                    idx: &[u32]| {
            let sidecar = abi::GpuMeshCommandV1 {
                command_index,
                material: abi::GPU_MESH_COLOR_TEXTURE,
                texture_filter: abi::GPU_SAMPLE_NEAREST,
                vertices: verts.as_ptr(),
                vertex_count: verts.len(),
                indices: idx.as_ptr(),
                index_count: idx.len(),
            };
            let frame = abi::GpuMeshSceneFrameV1 {
                header: abi::Header::of::<abi::GpuMeshSceneFrameV1>(),
                scene: abi::GpuSceneFrameV1 {
                    header: abi::Header::of::<abi::GpuSceneFrameV1>(),
                    sequence,
                    raster: size,
                    logical: size,
                    clear_rgba: [0; 4],
                    commands: commands.as_ptr(),
                    command_count: commands.len(),
                },
                meshes: &sidecar,
                mesh_count: 1,
            };
            unsafe { submit(old.context, target, &frame, ptr::null_mut()) }
        };
        assert_eq!(
            send(1, 1, &[upload, mesh], 1, &vertices, &[0, 4, 2]),
            abi::INVALID_ARGUMENT
        );
        assert_eq!(
            send(1, 2, &[upload, mesh], 1, &vertices, &indices),
            abi::STALE_CONTEXT
        );
        assert!(mailbox.stage_snapshot().unwrap().is_none());
        {
            let gpu = context.gpu.lock().unwrap();
            let target = gpu.targets[0].as_ref().unwrap();
            assert!(target.pending.is_empty());
            assert_eq!(target.sequence, 0);
        }
        // Same command in the old V1 stride must not gain Mesh2D admission.
        let old_frame = abi::GpuSceneFrameV1 {
            header: abi::Header::of::<abi::GpuSceneFrameV1>(),
            sequence: 1,
            raster: size,
            logical: size,
            clear_rgba: [0; 4],
            commands: &mesh,
            command_count: 1,
        };
        assert_ne!(
            unsafe { old.submit.unwrap()(old.context, 1, &old_frame, ptr::null_mut()) },
            abi::OK
        );
        assert_eq!(
            send(1, 1, &[upload, mesh, rect], 1, &vertices, &indices),
            abi::OK
        );
        assert_eq!(
            send(1, 1, &[mesh], 0, &vertices, &indices),
            abi::STALE_CONTEXT
        );
        // Borrowed arrays can disappear immediately after callback return.
        vertices[0].position = [999., 999.];
        indices[0] = 99;
        let Some(StageFrame::PendingScene(pending)) = mailbox.stage_snapshot().unwrap() else {
            panic!("expected queued mesh frame");
        };
        assert!(matches!(
            pending.scene.commands[0],
            SceneCommand::UploadTexture { .. }
        ));
        match &pending.scene.commands[1] {
            SceneCommand::Mesh2D {
                vertices, indices, ..
            } => {
                assert_eq!(vertices[0].position, [0., 0.]);
                assert_eq!(indices.as_ref(), &[0, 1, 2]);
            }
            _ => panic!("mesh order lost"),
        }
        assert!(matches!(
            pending.scene.commands[2],
            SceneCommand::Rect { .. }
        ));
        vertices[0].position = [0., 0.];
        indices[0] = 0;
        assert_eq!(send(2, 1, &[mesh], 0, &vertices, &indices), abi::OK);
        // Retained upload in the older queued frame must precede the mesh-only successor.
        let gpu = context.gpu.lock().unwrap();
        let target = gpu.targets[0].as_ref().unwrap();
        assert_eq!(target.sequence, 2);
        assert_eq!(target.pending.len(), 2);
        drop(gpu);
        unsafe { old.destroy.unwrap()(old.context, 1) };
        assert_eq!(send(3, 1, &[mesh], 0, &vertices, &indices), abi::STALE_CONTEXT);
    }

    #[test]
    fn deferred_submit_publishes_owned_scene_after_open_commits() {
        let mailbox = FrameMailbox::new();
        mailbox.activate(7).unwrap();
        let context = mailbox.inner_for_test();
        let tables = service(context);
        let feedback = tables.feedback.unwrap();
        let service = tables.scene.base;
        {
            let mut gpu = context.gpu.lock().unwrap();
            gpu.deferred = true;
            gpu.targets[0] = Some(Target::new(1, 7));
        }
        let extent = abi::Extent {
            width: 16,
            height: 16,
        };
        let mut frame = abi::GpuSceneFrameV1 {
            header: abi::Header::of::<abi::GpuSceneFrameV1>(),
            sequence: 5,
            raster: extent,
            logical: extent,
            clear_rgba: [1, 2, 3, 255],
            commands: ptr::null(),
            command_count: 0,
        };
        assert_eq!(
            unsafe { service.submit.unwrap()(service.context, 1, &frame, ptr::null_mut()) },
            abi::OK
        );
        assert!(mailbox.stage_snapshot().unwrap().is_none());
        frame.clear_rgba = [0; 4];
        mailbox.commit_gpu_open(7).unwrap();
        let Some(StageFrame::PendingScene(pending)) = mailbox.stage_snapshot().unwrap() else {
            panic!("expected an owned pending scene");
        };
        assert_ne!(pending.scene.clear_rgba, frame.clear_rgba);
        assert_eq!(pending.scene.sequence, 5);
        assert_eq!(pending.identity.generation, 1);
        let query = |id: Option<abi::FrameIdentity>| {
            let mut out = abi::GpuPresentationInfoV1::default();
            let status = unsafe {
                feedback.query.unwrap()(
                    feedback.context,
                    7,
                    id.as_ref().map_or(ptr::null(), ptr::from_ref),
                    &mut out,
                )
            };
            if status == abi::OK {
                Ok(out)
            } else {
                Err(status)
            }
        };
        assert_eq!(query(None), Err(abi::PENDING));
        for sequence in [8, 19] {
            frame.sequence = sequence;
            assert_eq!(
                unsafe { service.submit.unwrap()(service.context, 1, &frame, ptr::null_mut()) },
                abi::OK
            );
        }
        // The renderer can still be drawing an older snapshot when 19 arrives.
        mailbox
            .presented(
                Some((pending.target, pending.scene.sequence)),
                pending.identity,
                pending.info,
            )
            .unwrap();
        let first = query(None).unwrap();
        assert_eq!((first.target, first.sequence), (1, 5));
        let latest = mailbox.stage_snapshot().unwrap().unwrap();
        mailbox
            .presented(latest.origin(), latest.identity(), latest.info())
            .unwrap();
        assert_eq!(query(None).unwrap().sequence, 19);
        assert_eq!(query(Some(first.identity)), Ok(first));
        assert_eq!(
            query(Some(abi::FrameIdentity {
                generation: 2,
                ..first.identity
            })),
            Err(abi::PENDING)
        );
        assert_eq!(
            query(Some(abi::FrameIdentity {
                session_epoch: 6,
                ..first.identity
            })),
            Err(abi::STALE_CONTEXT)
        );
        for generation in 4..=259 {
            mailbox
                .presented(
                    Some((2, generation + 100)),
                    shinki_emu_manager_core::model::FrameIdentity {
                        generation,
                        ..pending.identity
                    },
                    pending.info,
                )
                .unwrap();
        }
        assert_eq!(query(None).unwrap().target, 2);
        assert_eq!(query(Some(first.identity)), Err(abi::PENDING));
        mailbox.clear(7).unwrap();
        assert_eq!(query(None), Err(abi::STALE_CONTEXT));
        assert!(
            context.gpu.lock().unwrap().targets[0]
                .as_ref()
                .unwrap()
                .gpu
                .is_none()
        );
    }
}
fn opaque_alpha_pipeline(device: &wgpu::Device) -> wgpu::RenderPipeline {
    const LABEL: &str = "shinki.emu.stage.opaque-alpha";
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(LABEL),
        source: wgpu::ShaderSource::Wgsl(
            r#"
@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    let p = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0));
    return vec4(p[i], 0.0, 1.0);
}

@fragment fn fs() -> @location(0) vec4<f32> {
    return vec4(0.0, 0.0, 0.0, 1.0);
}
"#
            .into(),
        ),
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(LABEL),
        layout: None,
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                blend: None,
                write_mask: wgpu::ColorWrites::ALPHA,
            })],
        }),
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
pub(super) fn verify_deferred_asset_render(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    frame: SceneFrame,
) {
    use shinki_emu_manager_core::model::FrameIdentity;

    let mut gpu = GpuStage {
        deferred: true,
        device: Some((device.clone(), queue.clone())),
        ..GpuStage::default()
    };
    let mut target = Target::new(1, 1);
    target.assets.queue(
        0,
        shinki_emu_sdk::gpu_scene::DecodedAssetScale {
            resource: "filtered".into(),
            source: abi::Extent {
                width: 1,
                height: 1,
            },
            target: abi::Extent {
                width: 2,
                height: 2,
            },
            flags: abi::GPU_ASSET_FILTER_ALPHA_SAFE,
            pixels: vec![180, 90, 37, 255].into(),
        },
    );
    let pending = PendingScene {
        identity: FrameIdentity {
            session_epoch: 1,
            output_epoch: 1,
            generation: 1,
        },
        info: FrameInfo {
            width: 1,
            height: 1,
            logical_width: 1,
            logical_height: 1,
            stride: 4,
            format: FrameFormat::Rgba8Srgb {
                alpha: FrameAlpha::Opaque,
            },
            rows: FrameRowOrder::TopToBottom,
        },
        target: 1,
        scene: Arc::new(frame),
    };
    target.pending.push_back(pending.clone());
    gpu.targets[0] = Some(target);
    let rendered = gpu.render_pending(&pending).unwrap().unwrap();
    assert!(rendered.has_filtered_assets);
    let mut pixels = [0; 4];
    capture_texture(
        device,
        queue,
        &rendered.texture,
        pixels.as_mut_ptr(),
        pixels.len(),
    )
    .unwrap();
    assert_eq!(pixels, [180, 90, 37, 255]);

    let mut immediate = Target::new(2, 1);
    immediate.gpu = Some(RenderTarget::new(device));
    let mut filter = AssetFilter::default();
    filter.configure(
        &shinki_emu_manager_core::FilterSettings {
            stages: vec![
                shinki_emu_manager_core::FilterStage::Xbrz { scale: 2 },
                shinki_emu_manager_core::FilterStage::Fsr1 {
                    scale: 1.5,
                    strength: 0.35,
                },
                shinki_emu_manager_core::FilterStage::Deband { strength: 0.5 },
            ],
        },
        std::path::Path::new(""),
        true,
        shinki_emu_filter::FilterOptions::default(),
    );
    immediate
        .assets
        .register(
            device,
            queue,
            &mut immediate.gpu.as_mut().unwrap().scene,
            &filter,
            shinki_emu_sdk::gpu_scene::DecodedAssetScale {
                resource: "filtered".into(),
                source: abi::Extent {
                    width: 1,
                    height: 1,
                },
                target: abi::Extent {
                    width: 3,
                    height: 3,
                },
                flags: abi::GPU_ASSET_FILTER_OPAQUE,
                pixels: vec![90, 180, 37, 255].into(),
            },
        )
        .unwrap();
    let (texture, _lease, has_filtered_assets) = immediate
        .draw(device, queue, &filter, &pending.scene)
        .unwrap();
    assert!(has_filtered_assets);
    capture_texture(device, queue, &texture, pixels.as_mut_ptr(), pixels.len()).unwrap();
    assert_eq!(pixels, [90, 180, 37, 255]);

    gpu.teardown();
    let (replacement, replacement_queue) = pollster::block_on(
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env())
            .request_adapter(&wgpu::RequestAdapterOptions::default()),
    )
    .map(|adapter| {
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap()
    })
    .unwrap();
    gpu.device = Some((replacement.clone(), replacement_queue.clone()));
    let restored = gpu.render_pending(&pending).unwrap().unwrap();
    assert!(!restored.has_filtered_assets);
    capture_texture(
        &replacement,
        &replacement_queue,
        &restored.texture,
        pixels.as_mut_ptr(),
        pixels.len(),
    )
    .unwrap();
    assert_eq!(pixels, [180, 90, 37, 255]);
}
