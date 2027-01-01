//! Surface-free Manager stage: same scene targets, rendering, and feedback as the GUI.
use super::*;
use shinki_emu_manager_core::model::{
    FrameAlpha, FrameFormat, FrameInfo, FrameLease, FrameRowOrder, GpuServices,
};

pub struct OffscreenStage {
    renderer: ManagerStageRenderer,
    device: wgpu::Device,
    queue: wgpu::Queue,
    epoch: u64,
    timing: Option<OffscreenTiming>,
}

#[derive(Default)]
struct OffscreenTiming {
    frames: u64,
    identities: u64,
    render_us: u128,
    fence_us: u128,
    render_max_us: u128,
    fence_max_us: u128,
}
impl OffscreenTiming {
    fn record(&mut self, render: std::time::Duration, fence: std::time::Duration, new_identity: bool) {
        let (render, fence) = (render.as_micros(), fence.as_micros());
        self.frames += 1;
        if new_identity { self.identities += 1; }
        self.render_us += render;
        self.fence_us += fence;
        self.render_max_us = self.render_max_us.max(render);
        self.fence_max_us = self.fence_max_us.max(fence);
        if self.frames == 120 { self.report(); }
    }
    fn report(&mut self) {
        if self.frames == 0 { return; }
        use std::io::Write;
        // Opt-in aggregated diagnostic only; stdout belongs to MCP stdio.
        let _ = writeln!(std::io::stderr().lock(),
            "SHINKI_EMU_OFFSCREEN_TIMING rendered={} new_identities={} render_total_us={} fence_total_us={} render_max_us={} fence_max_us={}",
            self.frames, self.identities, self.render_us, self.fence_us, self.render_max_us, self.fence_max_us);
        *self = Self::default();
    }
}

fn offscreen_adapter() -> Result<wgpu::Adapter, String> {
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .map_err(|e| format!("no offscreen adapter: {e}"))
}

fn offscreen_required_limits(adapter_limits: wgpu::Limits) -> wgpu::Limits {
    // Match the selected adapter's texture resolution as in the native window.
    // Keep the ordinary device's other resource and compute requirements.
    wgpu::Limits::default().using_resolution(adapter_limits)
}

impl OffscreenStage {
    pub fn new(epoch: u64) -> Result<Self, String> {
        Self::with_adapter(epoch, &offscreen_adapter()?)
    }

    fn with_adapter(epoch: u64, adapter: &wgpu::Adapter) -> Result<Self, String> {
        let descriptor = wgpu::DeviceDescriptor {
            required_limits: offscreen_required_limits(adapter.limits()),
            ..Default::default()
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&descriptor))
            .map_err(|e| format!("offscreen device unavailable: {e}"))?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let mailbox = FrameMailbox::new();
        mailbox.activate(epoch).map_err(|e| e.to_string())?;
        let mut renderer =
            ManagerStageRenderer::new(mailbox, dxc_path_for_executable(&exe), Default::default());
        renderer.wait_for_offscreen_output = true;
        renderer.setup(WgpuFrameContext {
            device: &device,
            queue: &queue,
        })?;
        if renderer.mailbox.gpu_scene_service().is_none() {
            return Err("adapter does not meet Manager GPU Scene requirements".into());
        }
        Ok(Self {
            renderer,
            device,
            queue,
            epoch,
            timing: (std::env::var_os("SHINKI_EMU_HEADLESS_GPU_TIMING").as_deref()
                == Some(std::ffi::OsStr::new("1"))).then(OffscreenTiming::default),
        })
    }

    pub fn service(&self) -> Option<GpuServices> {
        self.renderer.mailbox.gpu_scene_service()
    }

    /// Same device-dependent negotiation as the native Manager stage.
    pub fn native_services(&self) -> Option<GpuServices> {
        self.renderer.mailbox.gpu_service()
    }

    pub fn set_wake(&self, wake: crate::HostWake) {
        self.renderer.mailbox.set_wake(wake);
    }

    pub fn commit_open(&self) -> Result<(), String> {
        self.renderer.mailbox.commit_gpu_open(self.epoch)
    }

    pub fn has_scene_output(&self) -> Result<bool, String> {
        Ok(self.renderer.mailbox.scene_identity()?.is_some())
    }

    /// Metadata for real rendered frames. This never reads texture pixels.
    pub fn poll(&mut self) -> Result<Option<(FrameIdentity, FrameInfo)>, String> {
        if !self.renderer.mailbox.has_unpresented_frame() {
            return self.renderer.mailbox.displayed();
        }
        let previous = self.renderer.uploaded_identity;
        let begin = self.timing.as_ref().map(|_| std::time::Instant::now());
        self.renderer.offscreen_fence_time = None;
        self.renderer.render(WgpuFrameContext {
            device: &self.device,
            queue: &self.queue,
        })?;
        let displayed = self.renderer.mailbox.displayed()?;
        if let (Some(timing), Some(begin), Some(fence)) = (
            &mut self.timing, begin, self.renderer.offscreen_fence_time.take(),
        ) {
            timing.record(begin.elapsed(), fence, displayed.map(|(id, _)| id) != previous);
        }
        Ok(displayed)
    }

    pub fn publish_cpu_lease(&self, frame: FrameLease) -> Result<(), String> {
        self.renderer
            .mailbox
            .publish(frame)
            .map_err(|e| e.to_string())
    }

    pub fn accepted_scene_origin(&self, identity: FrameIdentity) -> Option<(u64, u64)> {
        self.renderer.mailbox.accepted_scene_origin(identity)
    }

    pub fn native_scene(&self) -> bool {
        self.renderer.presented_gpu.is_some()
    }

    pub fn capture(&self, wanted: FrameIdentity) -> Result<FrameLease, String> {
        if self.renderer.uploaded_identity != Some(wanted) {
            return Err("offscreen capture identity no longer current".into());
        }
        let texture = self
            .renderer
            .output_texture
            .as_ref()
            .ok_or("offscreen target missing")?;
        if texture.format() != wgpu::TextureFormat::Rgba8Unorm
            || !texture.usage().contains(TextureUsages::COPY_SRC)
        {
            return Err("offscreen output does not support RGBA8 capture".into());
        }
        let info = FrameInfo {
            width: texture.width(),
            height: texture.height(),
            logical_width: self.renderer.logical_width,
            logical_height: self.renderer.logical_height,
            stride: texture
                .width()
                .checked_mul(4)
                .ok_or("offscreen row overflow")?,
            rows: FrameRowOrder::TopToBottom,
            format: FrameFormat::Rgba8Srgb {
                alpha: FrameAlpha::Opaque,
            },
        };
        let mut rgba = vec![0; info.required_bytes().ok_or("offscreen capture too large")?];
        gpu::capture_rgba8(&self.device, &self.queue, texture, &mut rgba)?;
        FrameLease::from_vec(rgba, info, wanted).map_err(|e| e.to_string())
    }
}

impl Drop for OffscreenStage {
    fn drop(&mut self) {
        if let Some(timing) = &mut self.timing { timing.report(); }
        let _ = self.renderer.mailbox.clear(self.epoch);
        let _ = self.renderer.teardown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roukaku_platform::SceneFrame;
    use shinki_emu_abi as abi;

    #[test]
    fn offscreen_limits_vary_only_with_adapter_texture_resolution() {
        let baseline = wgpu::Limits::default();
        for (one, two, three) in [(16384, 32768, 4096), (4096, 4096, 1024)] {
            let adapter = wgpu::Limits {
                max_texture_dimension_1d: one,
                max_texture_dimension_2d: two,
                max_texture_dimension_3d: three,
                max_bind_groups: baseline.max_bind_groups + 1,
                max_buffer_size: baseline.max_buffer_size * 2,
                ..baseline.clone()
            };
            let expected = wgpu::Limits {
                max_texture_dimension_1d: one,
                max_texture_dimension_2d: two,
                max_texture_dimension_3d: three,
                ..baseline.clone()
            };
            assert_eq!(offscreen_required_limits(adapter.clone()), expected);
            assert!(expected.check_limits(&adapter));
        }
    }

    #[test]
    #[ignore = "requires a native GPU supporting a 2D texture wider than the default device limit"]
    fn offscreen_captures_texture_wider_than_default_device_limit() {
        use roukaku_media_core::{BlendMode, RectI, SceneCommand, TextureFilter2D, TextureFrame};

        let adapter = offscreen_adapter().unwrap();
        let adapter_limits = adapter.limits();
        let width = wgpu::Limits::default().max_texture_dimension_2d + 1;
        // The test is explicitly hardware-gated. If invoked on an incapable
        // adapter, report the unmet prerequisite instead of a successful draw.
        assert!(
            adapter_limits.max_texture_dimension_2d >= width,
            "hardware prerequisite not met: adapter cannot create a {width}-wide texture"
        );
        let epoch = 18;
        let mut stage = OffscreenStage::with_adapter(epoch, &adapter).unwrap();
        assert_eq!(
            stage.device.limits().max_texture_dimension_2d,
            adapter_limits.max_texture_dimension_2d
        );

        let tables = stage.service().unwrap();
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
        request.session_epoch = epoch;
        request.services = services.as_ptr();
        request.service_count = services.len();
        let host = unsafe { shinki_emu_sdk::gpu_scene::GpuSceneHost::from_request(&request) }
            .unwrap()
            .unwrap();
        let mut client = host.create().unwrap().unwrap();
        stage.commit_open().unwrap();

        // Only the final texel is green; a cropped or default-limit texture
        // cannot produce the expected result through the true GPU scene path.
        let mut rgba = [255, 0, 0, 255].repeat(width as usize);
        rgba[(width as usize - 1) * 4..].copy_from_slice(&[0, 255, 0, 255]);
        let logical = abi::Extent {
            width: 4,
            height: 2,
        };
        let frame = SceneFrame {
            sequence: 1,
            width: logical.width,
            height: logical.height,
            clear_rgba: [0, 0, 0, 255],
            commands: vec![
                SceneCommand::UploadTexture {
                    resource_id: "wide".into(),
                    frame: TextureFrame::from_vec(width, 1, rgba).unwrap(),
                },
                SceneCommand::SampledSprite {
                    id: "edge".into(),
                    texture_id: "wide".into(),
                    source: Some(RectI::new((width - 1) as i32, 0, 1, 1)),
                    destination: RectI::new(0, 0, logical.width, logical.height),
                    opacity: 1.,
                    blend: BlendMode::Opaque,
                    texture_filter: TextureFilter2D::Nearest,
                    clamp_to_source: true,
                },
            ],
            semantics: None,
        };
        client.submit(&frame, logical).unwrap();
        let (identity, _) = stage.poll().unwrap().unwrap();
        assert_eq!(
            stage.accepted_scene_origin(identity),
            Some((client.target_id(), 1))
        );
        assert_eq!(
            stage.capture(identity).unwrap().pixels().unwrap(),
            [0, 255, 0, 255].repeat(8)
        );
    }

    #[test]
    #[ignore = "requires a native hardware GPU; no game files"]
    fn offscreen_receipt_and_capture_follow_actual_render_not_submission() {
        let epoch = 17;
        let mut stage = OffscreenStage::new(epoch).unwrap();
        let (wake, notification) = std::sync::mpsc::sync_channel(1);
        stage.set_wake(Arc::new(move || { let _ = wake.try_send(()); }));
        stage.timing = Some(OffscreenTiming::default());
        let tables = stage.service().unwrap();
        assert!(tables.interop.is_none());
        assert!(tables.interop_d3d12.is_none());
        assert!(tables.shared_texture.is_none());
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
        let mut req: abi::OpenRequest = unsafe { std::mem::zeroed() };
        req.header = abi::Header::of::<abi::OpenRequest>();
        req.session_epoch = epoch;
        req.services = services.as_ptr();
        req.service_count = services.len();
        let host = unsafe { shinki_emu_sdk::gpu_scene::GpuSceneHost::from_request(&req) }
            .unwrap()
            .unwrap();
        let mut client = host.create().unwrap().unwrap();
        let mut frame = SceneFrame {
            sequence: 1,
            width: 4,
            height: 2,
            clear_rgba: [255, 0, 0, 255],
            commands: vec![],
            semantics: None,
        };
        let logical = abi::Extent {
            width: 8,
            height: 3,
        };
        client.submit(&frame, logical).unwrap();
        assert!(matches!(notification.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
        assert!(stage.poll().unwrap().is_none());
        assert_eq!(stage.timing.as_ref().unwrap().frames, 0);
        stage.commit_open().unwrap();
        assert!(notification.try_recv().is_ok());
        let skipped = stage.renderer.mailbox.scene_identity().unwrap().unwrap();
        frame.sequence = 2;
        frame.clear_rgba = [0, 255, 0, 255];
        client.submit(&frame, logical).unwrap();
        assert!(notification.try_recv().is_ok());
        assert!(client.latest_displayed().unwrap().is_none());
        let (chosen, info) = stage.poll().unwrap().unwrap();
        assert_eq!(stage.timing.as_ref().unwrap().frames, 1);
        assert_eq!(stage.timing.as_ref().unwrap().identities, 1);
        assert_eq!(stage.poll().unwrap().unwrap().0, chosen);
        assert_eq!(stage.timing.as_ref().unwrap().frames, 1);
        assert_eq!(
            (
                info.width,
                info.height,
                info.logical_width,
                info.logical_height
            ),
            (4, 2, 8, 3)
        );
        assert_eq!(
            stage.accepted_scene_origin(chosen),
            Some((client.target_id(), 2))
        );
        assert_eq!(stage.accepted_scene_origin(skipped), None);
        assert_eq!(
            stage.capture(chosen).unwrap().pixels().unwrap(),
            [0, 255, 0, 255].repeat(8)
        );
        assert!(stage.capture(skipped).is_err());
        frame.sequence = 3;
        frame.width = 2;
        client.submit(&frame, logical).unwrap();
        let (next, info) = stage.poll().unwrap().unwrap();
        assert_ne!(next, chosen);
        assert_eq!((info.width, info.logical_width), (2, 8));
        assert!(stage.capture(chosen).is_err());
        assert_eq!(stage.poll().unwrap().unwrap().0, next);
    }
}
