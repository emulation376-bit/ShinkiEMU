use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use std::time::Instant;

#[cfg(target_env = "ohos")]
use crate::{SoftwareFrameBuffer, StageImageUpdate};
use crate::{FilterApplyState, FilterEvent, ShinkiUnderlayRenderer, StageTextureUpdate, WgpuFrameContext};
use shinki_emu_filter::{
    FilterError, FilterOptions, Lanczos3, PreparedFilter, gpu_checked,
    filter_perf::{FilterPerfCapture, FilterPerfSnapshot},
};
use shinki_emu_manager_core::{FilterSettings, model::FrameIdentity};
use roukaku_media_core::Viewport2D;
use wgpu::{Extent3d, TextureUsages};

const DEFAULT_STAGE_WIDTH: u32 = 800;
const DEFAULT_STAGE_HEIGHT: u32 = 600;

#[path = "stage_filter.rs"]
mod filter;
#[path = "stage_frame.rs"]
mod frame;
#[path = "stage_gpu.rs"]
mod gpu;
#[path = "stage_gpu_assets.rs"]
mod gpu_assets;
#[path = "stage_pixels.rs"]
mod pixels;
#[cfg(target_env = "ohos")]
#[path = "stage_software.rs"]
mod software;
use filter::{ActiveFilter, PendingFilter};
pub use frame::FrameMailbox;
use frame::{GpuFrame, StageFrame};

#[path = "stage_offscreen.rs"]
mod headless;
pub use headless::OffscreenStage;

pub struct ManagerStageRenderer {
    wait_for_offscreen_output: bool,
    mailbox: FrameMailbox,
    device: Option<wgpu::Device>,
    vulkan_stage_sampling: bool,
    input_texture: Option<wgpu::Texture>,
    output_texture: Option<wgpu::Texture>,
    window_scale: Option<Lanczos3>,
    window_output: Option<wgpu::Texture>,
    window_scaled: bool,
    window_scale_dirty: bool,
    presented_input: Option<wgpu::Texture>,
    presented_gpu: Option<GpuFrame>,
    retired_gpu: Option<GpuFrame>,
    pixel_presentation: pixels::PixelPresentation,
    input_width: u32,
    input_height: u32,
    logical_width: u32,
    logical_height: u32,
    uploaded_identity: Option<FrameIdentity>,
    texture_dirty: bool,
    dxc_path: PathBuf,
    filter_options: FilterOptions,
    active_filter: Option<ActiveFilter>,
    pending_filter: Option<(PendingFilter, FilterSettings)>,
    accepted_filter_settings: FilterSettings,
    failed_filter_extent: Option<(u64, u32, u32)>,
    filter_event: Option<FilterEvent>,
    profile_enabled: bool,
    profile_capture: Option<Box<FilterPerfCapture>>,
    #[cfg(target_env = "ohos")]
    software: software::SoftwarePresentation,
    #[cfg(target_env = "ohos")]
    offscreen: Option<(wgpu::Device, wgpu::Queue)>,
}

enum DrawError {
    Host(String),
    Filter(FilterError),
}

impl ManagerStageRenderer {
    pub fn new(mailbox: FrameMailbox, dxc_path: PathBuf, filter_options: FilterOptions) -> Self {
        Self {
            mailbox,
            wait_for_offscreen_output: false,
            device: None,
            vulkan_stage_sampling: false,
            input_texture: None,
            output_texture: None,
            window_scale: None,
            window_output: None,
            window_scaled: false,
            window_scale_dirty: true,
            presented_input: None,
            presented_gpu: None,
            retired_gpu: None,
            pixel_presentation: pixels::PixelPresentation::default(),
            input_width: DEFAULT_STAGE_WIDTH,
            input_height: DEFAULT_STAGE_HEIGHT,
            logical_width: DEFAULT_STAGE_WIDTH,
            logical_height: DEFAULT_STAGE_HEIGHT,
            uploaded_identity: None,
            texture_dirty: false,
            dxc_path,
            filter_options,
            active_filter: None,
            pending_filter: None,
            accepted_filter_settings: FilterSettings::default(),
            failed_filter_extent: None,
            filter_event: None,
            profile_enabled: false,
            profile_capture: None,
            #[cfg(target_env = "ohos")]
            software: software::SoftwarePresentation::default(),
            #[cfg(target_env = "ohos")]
            offscreen: None,
        }
    }

    fn configure_filter_inner(&mut self, settings: &FilterSettings) -> Result<FilterApplyState, String> {
        let prepared = PreparedFilter::prepare(&settings.stages, &self.filter_options).map_err(|error| error.to_string())?;
        let asset_filter_active = !prepared.is_bypass();
        // Validate external checkpoints before accepting the preset. Heavy
        // resource stages must never run on every video or software frame.
        let prepared = if settings.stages.iter().any(|stage| stage.asset_only()) {
            let display: Vec<_> = settings.stages.iter().filter(|stage| !stage.asset_only()).cloned().collect();
            PreparedFilter::prepare(&display, &self.filter_options).map_err(|error| error.to_string())?
        } else { prepared };
        let pending = if let (Some(device), Some(_)) = (&self.device, self.uploaded_identity) {
            PendingFilter::Ready(
                ActiveFilter::build(device, &self.dxc_path, prepared, self.input_width, self.input_height)
                    .map_err(|error| error.to_string())?,
            )
        } else {
            PendingFilter::Prepared(prepared)
        };
        self.mailbox.configure_gpu_filter(settings, &self.dxc_path, asset_filter_active, self.filter_options)?;
        self.pending_filter = Some((pending, settings.clone()));
        Ok(FilterApplyState::Deferred)
    }

    fn render_frame(&mut self, context: WgpuFrameContext<'_>, frame: &StageFrame) -> Result<(), String> {
        let identity = frame.identity();
        let info = frame.info();
        let size = (info.width, info.height);
        let extent = (identity.session_epoch, info.width, info.height);
        validate_dimensions(context.device, size.0, size.1)?;
        if let Some((pending, settings)) = self.pending_filter.take() {
            let candidate = match pending {
                PendingFilter::Prepared(prepared) => {
                    ActiveFilter::build(context.device, &self.dxc_path, prepared, size.0, size.1)
                }
                PendingFilter::Ready(filter) => Ok(filter),
            };
            match candidate {
                Ok(mut candidate) => {
                    let previous_capture = self.profile_capture.take();
                    match self.draw_frame(&context, frame, Some(&mut candidate)) {
                        Ok(()) => {
                            self.active_filter = (!candidate.targets.is_bypass()).then_some(candidate);
                            self.accepted_filter_settings = settings;
                            self.failed_filter_extent = None;
                            self.filter_event = Some(FilterEvent::Activated);
                        }
                        Err(DrawError::Filter(error)) => {
                            self.profile_capture = previous_capture;
                            self.filter_event = Some(FilterEvent::Rejected(error.to_string()));
                        }
                        Err(DrawError::Host(error)) => return Err(error),
                    }
                }
                Err(error) => self.filter_event = Some(FilterEvent::Rejected(error.to_string())),
            }
            if matches!(self.filter_event, Some(FilterEvent::Rejected(_))) {
                self.mailbox.configure_gpu_filter(
                    &self.accepted_filter_settings,
                    &self.dxc_path,
                    self.active_filter.is_some() || self.accepted_filter_settings.stages.iter().any(|stage|stage.asset_only()),
                    self.filter_options,
                )?;
            }
            return Ok(());
        }
        if (Some(identity) == self.uploaded_identity && !self.gpu_input_changed(frame))
            || self.failed_filter_extent == Some(extent)
        {
            return Ok(());
        }
        match self.draw_frame(&context, frame, None) {
            Ok(()) => self.failed_filter_extent = None,
            Err(DrawError::Filter(error)) => {
                self.profile_capture = None;
                self.failed_filter_extent = Some(extent);
                self.filter_event = Some(FilterEvent::RenderFailed(error.to_string()));
            }
            Err(DrawError::Host(error)) => return Err(error),
        }
        Ok(())
    }

    fn gpu_input_changed(&self, frame: &StageFrame) -> bool {
        match frame {
            StageFrame::Gpu(gpu) => self.presented_gpu.as_ref().is_none_or(|last| last.texture != gpu.texture),
            _ => false,
        }
    }

    fn draw_frame(
        &mut self,
        context: &WgpuFrameContext<'_>,
        frame: &StageFrame,
        candidate: Option<&mut ActiveFilter>,
    ) -> Result<(), DrawError> {
        let info = frame.info();
        let identity = frame.identity();
        let gpu = match frame {
            StageFrame::Gpu(gpu) => Some(gpu),
            StageFrame::Cpu(..) => None,
            StageFrame::PendingScene(_) => unreachable!("resolve scenes on the render thread"),
        };
        let gpu_input_changed = self.gpu_input_changed(frame);
        let active = if gpu.is_some_and(|gpu| gpu.has_filtered_assets) {
            None
        } else {
            candidate.or(self.active_filter.as_mut())
        };
        let active = if let Some(active) = active {
            active.resize(context.device, info.width, info.height).map_err(DrawError::Filter)?;
            (!active.targets.is_bypass()).then_some(active)
        } else {
            None
        };
        let capture = if self.profile_enabled && let Some(active) = &active {
            Some(self.profile_capture.get_or_insert_with(|| {
                Box::new(FilterPerfCapture::new(context.device, context.queue, &active.engine, identity, info.width, info.height))
            }))
        } else {
            None
        };
        let mut capture = capture.map(|capture| (capture, Instant::now()));
        let format = pixels::input_format(info.format);
        let replacement = if gpu.is_none() && self.input_texture.as_ref().is_none_or(|texture| {
            texture.width() != info.width || texture.height() != info.height || texture.format() != format
        }) {
            Some(create_input_texture(context.device, info.width, info.height, format).map_err(DrawError::Host)?)
        } else {
            None
        };
        let input = gpu.map(|gpu| &gpu.texture)
            .or(replacement.as_ref()).or(self.input_texture.as_ref()).unwrap();
        let fresh = replacement.is_some() || Some(identity) != self.uploaded_identity || gpu_input_changed;
        let convert = fresh && pixels::requires_conversion(info);
        let baseline = if fresh {
            input
        } else {
            self.presented_input.as_ref().ok_or_else(|| DrawError::Host("SHINKI_EMU_HOST_FRAME_BASELINE".into()))?
        };
        let (baseline, output, command) = if convert || active.is_some() {
            gpu_checked(context.device, || {
                let mut encoder = context.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("shinki.emu.stage.frame"),
                });
                let baseline = if convert {
                    self.pixel_presentation.encode(context.device, context.queue, &mut encoder, input, info)
                } else {
                    baseline.clone()
                };
                let output = if let Some(active) = active {
                    if let Some((capture, _)) = &mut capture {
                        capture.encode(&mut active.engine, context.device, &mut encoder, &baseline, &active.targets)?.clone()
                    } else {
                        active.engine.encode(context.device, &mut encoder, &baseline, &active.targets)?.clone()
                    }
                } else {
                    baseline.clone()
                };
                if self.vulkan_stage_sampling {
                    prepare_stage_sampling(&mut encoder, &output);
                }
                Ok((baseline, output, Some(encoder.finish())))
            }).map_err(DrawError::Filter)?
        } else {
            (baseline.clone(), baseline.clone(), None)
        };
        if let (true, StageFrame::Cpu(cpu, _)) = (fresh, frame) {
            let data = cpu.pixels().ok_or_else(|| DrawError::Host("SHINKI_EMU_HOST_FRAME_PIXELS".into()))?;
            let data = info.required_bytes().and_then(|length| data.get(..length))
                .ok_or_else(|| DrawError::Host("SHINKI_EMU_HOST_FRAME_SIZE".into()))?;
            context.queue.write_texture(
                input.as_image_copy(),
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(info.stride),
                    rows_per_image: Some(info.height),
                },
                Extent3d {
                    width: info.width,
                    height: info.height,
                    depth_or_array_layers: 1,
                },
            );
        }
        if let Some(command) = command {
            context.queue.submit([command]);
        } else if fresh && self.vulkan_stage_sampling {
            // Submit the deferred write_texture and the sampling barrier
            // together; there was no conversion/filter encoder to reuse.
            let mut encoder =
                context.device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("shinki.emu.stage.sampling"),
                });
            prepare_stage_sampling(&mut encoder, &output);
            context.queue.submit([encoder.finish()]);
        }
        if self.wait_for_offscreen_output {
            // Fence the final offscreen render before the normal Manager receipt.
            // Waiting on this submission does not wait for later producer frames.
            let fence = context.queue.submit([]);
            context.device.poll(wgpu::PollType::Wait {
                submission_index: Some(fence),
                timeout: Some(std::time::Duration::from_secs(5)),
            }).map_err(|e| DrawError::Host(format!("offscreen frame did not complete: {e}")))?;
        }
        self.mailbox.presented(frame.origin(), identity, info).map_err(DrawError::Host)?;
        if let Some((capture, start)) = capture {
            capture.presented(start, fresh);
        }
        if let Some(input) = replacement {
            self.input_texture = Some(input);
        }
        if fresh {
            // Slint installs the returned replacement after render() returns.
            // Keep the previous target leased through that UI render pass.
            self.retired_gpu = self.presented_gpu.take();
            self.presented_gpu = gpu.cloned();
        }
        self.presented_input = Some(baseline);
        // Slint drops its image on leave, including when the next session
        // takes over the same filter output without an intervening render.
        if self.uploaded_identity.is_none_or(|previous| previous.session_epoch != identity.session_epoch)
            || self.output_texture.as_ref() != Some(&output)
            || (self.logical_width, self.logical_height) != (info.logical_width, info.logical_height)
            || (self.input_width, self.input_height) != (info.width, info.height)
        {
            self.output_texture = Some(output);
            self.logical_width = info.logical_width;
            self.logical_height = info.logical_height;
            self.input_width = info.width;
            self.input_height = info.height;
            self.texture_dirty = true;
        }
        self.uploaded_identity = Some(identity);
        self.window_scale_dirty = true;
        #[cfg(target_env = "ohos")]
        {
            // The software presenter reads fresh contents even when the texture
            // allocation survives across frames.
            self.texture_dirty = true;
        }
        Ok(())
    }
}

pub fn dxc_path_for_executable(executable: &Path) -> PathBuf {
    let filename = format!(
        "{}dxcompiler.{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_EXTENSION
    );
    match executable.parent() {
        Some(directory) => directory.join(filename),
        None => PathBuf::from(filename),
    }
}

impl ShinkiUnderlayRenderer for ManagerStageRenderer {
    fn configure_filter(&mut self, settings: &FilterSettings) -> Result<FilterApplyState, String> {
        #[cfg(target_env = "ohos")]
        if self.device.is_none() {
            if settings.stages.iter().all(|stage| {
                matches!(
                    stage,
                    shinki_emu_manager_core::FilterStage::Format4 { disabled: true, .. }
                )
            }) {
                self.mailbox
                    .configure_gpu_filter(settings, &self.dxc_path, false, self.filter_options)?;
                return Ok(FilterApplyState::Applied);
            }
            let (device, queue) = software::compute_device()?;
            self.setup(WgpuFrameContext {
                device: &device,
                queue: &queue,
            })?;
            self.offscreen = Some((device, queue));
        }
        self.configure_filter_inner(settings)
    }

    fn take_filter_event(&mut self) -> Option<FilterEvent> {
        self.filter_event.take()
    }

    fn supports_filter_perf(&self) -> bool {
        #[cfg(target_env = "ohos")]
        return self.device.as_ref().is_some_and(|device| {
            device.limits().max_compute_workgroups_per_dimension > 0
        });
        #[cfg(not(target_env = "ohos"))]
        true
    }

    fn has_pending_frame(&self) -> bool {
        self.texture_dirty
            || self.pending_filter.is_some()
            || self.mailbox.has_unpresented_frame()
    }

    fn displayed_frame_count(&self) -> Option<u64> {
        self.mailbox.displayed_count()
    }

    fn displayed_frame_size(&self) -> Option<(u32, u32)> {
        self.mailbox
            .displayed()
            .ok()
            .flatten()
            .map(|(_, info)| (info.width, info.height))
    }

    fn set_filter_perf_enabled(&mut self, enabled: bool) {
        self.profile_enabled = enabled && self.supports_filter_perf();
        if !self.profile_enabled {
            self.profile_capture = None;
        }
    }

    fn filter_perf_snapshot(&mut self) -> Option<FilterPerfSnapshot> {
        Some(self.profile_capture.as_mut()?.snapshot(self.device.as_ref()?))
    }

    fn setup(&mut self, context: WgpuFrameContext<'_>) -> Result<(), String> {
        if let Some(previous) = &self.device {
            if previous == context.device {
                return Err("SHINKI_EMU_HOST_RENDERER_DUPLICATE_SETUP".into());
            }
            self.teardown()?;
        }
        let adapter = context.device.adapter_info();
        tracing::info!(
            event = "shinki.emu.host.gpu.created",
            backend = ?adapter.backend,
            device_type = ?adapter.device_type,
            device = %adapter.name,
            vendor_id = adapter.vendor,
            device_id = adapter.device,
            driver = %adapter.driver,
        );
        // Android uses Skia's native Vulkan sampler; desktop FemtoVG's
        // texture reads are already tracked by wgpu.
        self.vulkan_stage_sampling =
            cfg!(target_os = "android") && adapter.backend == wgpu::Backend::Vulkan;
        self.mailbox.setup_gpu(&context)?;
        self.device = Some(context.device.clone());
        Ok(())
    }

    fn take_stage_texture_update(&mut self) -> Result<Option<StageTextureUpdate>, String> {
        if !self.texture_dirty {
            return Ok(None);
        }
        let texture = if self.window_scaled {
            self.window_output.clone()
        } else {
            self.output_texture.clone()
        }
            .ok_or_else(|| "SHINKI_EMU_HOST_RENDERER_OUTPUT_MISSING".to_owned())?;
        let content = content_viewport_for_output(
            self.logical_width,
            self.logical_height,
            self.input_width,
            self.input_height,
            texture.width(),
            texture.height(),
        )?;
        self.texture_dirty = false;
        Ok(Some(StageTextureUpdate {
            raster_width: texture.width(),
            raster_height: texture.height(),
            texture,
            logical_width: self.logical_width,
            logical_height: self.logical_height,
            content,
        }))
    }

    fn scale_stage_for_window(
        &mut self,
        context: WgpuFrameContext<'_>,
        viewport: Option<(u32, u32)>,
    ) {
        let target = self
            .output_texture
            .as_ref()
            .zip(viewport)
            .and_then(|(input, (w, h))| {
                let factor = (f64::from(w) / f64::from(input.width()))
                    .min(f64::from(h) / f64::from(input.height()));
                let width = (f64::from(input.width()) * factor).round() as u32;
                let height = (f64::from(input.height()) * factor).round() as u32;
                let limit = context.device.limits().max_texture_dimension_2d;
                (input.format() == wgpu::TextureFormat::Rgba8Unorm
                    && (width, height) != (input.width(), input.height())
                    && width > 0
                    && height > 0
                    && width <= limit
                    && height <= limit)
                    .then_some((input, width, height))
            });

        let Some((input, width, height)) = target else {
            self.texture_dirty |=
                std::mem::take(&mut self.window_scaled) && self.output_texture.is_some();
            return;
        };
        let needs_target = self
            .window_output
            .as_ref()
            .is_none_or(|t| (t.width(), t.height()) != (width, height));
        if !needs_target && self.window_scaled && !self.window_scale_dirty {
            return;
        }
        if needs_target {
            self.window_output = Some(context.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("shinki.emu.stage.window_scale"),
                size: Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING
                    | TextureUsages::STORAGE_BINDING
                    | TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            }));
        }
        let output = self.window_output.as_ref().unwrap();
        let scaler = self
            .window_scale
            .get_or_insert_with(|| Lanczos3::new(context.device));
        let mut encoder = context
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("shinki.emu.stage.window_scale"),
            });
        match scaler.encode(context.device, &mut encoder, input, output) {
            Ok(()) => {
                if self.vulkan_stage_sampling {
                    prepare_stage_sampling(&mut encoder, output);
                }
                context.queue.submit([encoder.finish()]);
                self.texture_dirty |= needs_target || !self.window_scaled;
                self.window_scaled = true;
                self.window_scale_dirty = false;
            }
            Err(error) => {
                tracing::warn!(%error, "Window scaling failed");
                self.texture_dirty |= std::mem::take(&mut self.window_scaled);
            }
        }
    }

    fn render(&mut self, context: WgpuFrameContext<'_>) -> Result<(), String> {
        self.retired_gpu = None;
        let Some(frame) = self.mailbox.stage_snapshot()? else {
            self.profile_capture = None;
            if self.uploaded_identity.take().is_some() {
                // The host clears the Slint image when the game exits. Drop the
                // presentation binding even when a filter still owns the texture.
                self.output_texture = None;
                self.texture_dirty = false;
                self.input_texture = None;
                self.presented_input = None;
                self.retired_gpu = self.presented_gpu.take();
                self.pixel_presentation = pixels::PixelPresentation::default();
            }
            self.failed_filter_extent = None;
            return Ok(());
        };
        let frame = if let StageFrame::PendingScene(pending) = frame {
            let Some(frame) = self.mailbox.resolve_pending(&pending)? else { return Ok(()) };
            StageFrame::Gpu(frame)
        } else {
            frame
        };
        if let Some(capture) = &self.profile_capture {
            let info = frame.info();
            if !capture.matches(frame.identity(), info.width, info.height) {
                self.profile_capture = None;
            }
        }
        self.render_frame(context, &frame)
    }

    #[cfg(target_env = "ohos")]
    fn take_stage_image_update(
        &mut self,
        buffer: &mut dyn SoftwareFrameBuffer,
    ) -> Result<Option<StageImageUpdate>, String> {
        if let Some((device, queue)) = self.offscreen.clone() {
            let was_displaying = self.uploaded_identity.is_some();
            self.render(WgpuFrameContext {
                device: &device,
                queue: &queue,
            })?;
            if let Some(update) = self.take_stage_texture_update()? {
                return self.software.read_gpu(&device, &queue, update, buffer).map(Some);
            }
            if was_displaying && self.uploaded_identity.is_none() {
                return Ok(self.software.clear());
            }
            return Ok(None);
        }
        self.software.update(&self.mailbox, buffer)
    }

    fn teardown(&mut self) -> Result<(), String> {
        self.window_scale = None;
        self.window_output = None;
        self.window_scaled = false;
        self.window_scale_dirty = true;
        self.mailbox.teardown_gpu();
        self.presented_gpu = None;
        self.retired_gpu = None;
        self.input_texture = None;
        self.output_texture = None;
        self.presented_input = None;
        self.pixel_presentation = pixels::PixelPresentation::default();
        self.device = None;
        self.vulkan_stage_sampling = false;
        self.input_width = DEFAULT_STAGE_WIDTH;
        self.input_height = DEFAULT_STAGE_HEIGHT;
        self.logical_width = DEFAULT_STAGE_WIDTH;
        self.logical_height = DEFAULT_STAGE_HEIGHT;
        self.uploaded_identity = None;
        self.texture_dirty = false;
        self.active_filter = None;
        self.pending_filter = None;
        self.failed_filter_extent = None;
        self.filter_event = None;
        self.profile_capture = None;
        #[cfg(target_env = "ohos")]
        {
            self.software = software::SoftwarePresentation::default();
            self.offscreen = None;
        }
        Ok(())
    }
}

// Skia samples imported Vulkan images on the native queue, outside wgpu's
// usage tracker. Slint transitions on import, not when a cached image's
// texture is rewritten. Return the same texture in sampled state after every
// write, ordered with that write in one submission.
fn prepare_stage_sampling(encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) {
    encoder.transition_resources(
        std::iter::empty(),
        std::iter::once(wgpu::TextureTransition {
            texture,
            selector: None,
            state: wgpu::TextureUses::RESOURCE,
        }),
    );
}

fn validate_dimensions(device: &wgpu::Device, width: u32, height: u32) -> Result<(), String> {
    let max = device.limits().max_texture_dimension_2d;
    if width == 0 || height == 0 || width > max || height > max {
        return Err(format!(
            "SHINKI_EMU_HOST_FRAME_DIMENSIONS: requested {width}x{height}, device limit {max}"
        ));
    }
    Ok(())
}

pub fn content_viewport_for_output(
    logical_width: u32,
    logical_height: u32,
    input_width: u32,
    input_height: u32,
    output_width: u32,
    output_height: u32,
) -> Result<Viewport2D, String> {
    if [
        logical_width,
        logical_height,
        input_width,
        input_height,
        output_width,
        output_height,
    ]
    .contains(&0)
    {
        return Err("SHINKI_EMU_HOST_FRAME_DIMENSIONS".into());
    }
    // A native surface already includes the core's own scene/UI/letterboxing.
    // Host V is the complete filtered raster; only the core maps pixels to L.
    Ok(Viewport2D {
        x: 0,
        y: 0,
        width: output_width,
        height: output_height,
    })
}

fn create_input_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
) -> Result<wgpu::Texture, String> {
    validate_dimensions(device, width, height)?;
    let error_scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shinki-emu-manager-stage-input"),
        size: Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_DST
            | TextureUsages::COPY_SRC
            | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    if let Some(error) = pollster::block_on(error_scope.pop()) {
        return Err(format!("SHINKI_EMU_HOST_RENDERER_TEXTURE: {error}"));
    }
    Ok(texture)
}

#[cfg(test)]
mod window_scaling_tests {
    use super::*;

    #[test]
    fn lanczos_window_output_is_importable_and_reuses_stable_size() {
        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())) else {
            eprintln!("skipped: no WGPU adapter");
            return;
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let context = WgpuFrameContext { device: &device, queue: &queue };
        let mut renderer = ManagerStageRenderer::new(FrameMailbox::new(), PathBuf::new(), FilterOptions::default());
        renderer.output_texture = Some(create_input_texture(&device, 4, 2, wgpu::TextureFormat::Rgba8Unorm).unwrap());
        renderer.scale_stage_for_window(context, Some((12, 10)));
        let update = renderer.take_stage_texture_update().unwrap().unwrap();
        assert_eq!((update.raster_width, update.raster_height), (12, 6));
        slint::Image::try_from(update.texture).unwrap();

        renderer.scale_stage_for_window(context, Some((12, 10)));
        assert!(renderer.take_stage_texture_update().unwrap().is_none());

        renderer.scale_stage_for_window(context, None);
        let update = renderer.take_stage_texture_update().unwrap().unwrap();
        assert_eq!((update.raster_width, update.raster_height), (4, 2));
    }
}
