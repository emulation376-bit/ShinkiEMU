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
}

impl OffscreenStage {
    pub fn new(epoch: u64) -> Result<Self, String> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .map_err(|e| format!("no offscreen adapter: {e}"))?;
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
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
        if renderer.mailbox.gpu_service().is_none() {
            return Err("adapter does not meet Manager GPU Scene requirements".into());
        }
        Ok(Self {
            renderer,
            device,
            queue,
            epoch,
        })
    }

    pub fn service(&self) -> Option<GpuServices> {
        self.renderer.mailbox.gpu_service()
    }

    pub fn commit_open(&self) -> Result<(), String> {
        self.renderer.mailbox.commit_gpu_open(self.epoch)
    }

    pub fn has_scene_output(&self) -> Result<bool, String> {
        Ok(self.renderer.mailbox.scene_identity()?.is_some())
    }

    /// Metadata for real rendered frames. This never reads texture pixels.
    pub fn poll(&mut self) -> Result<Option<(FrameIdentity, FrameInfo)>, String> {
        if self.renderer.mailbox.has_unpresented_frame() {
            self.renderer.render(WgpuFrameContext {
                device: &self.device,
                queue: &self.queue,
            })?;
        }
        self.renderer.mailbox.displayed()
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
    #[ignore = "requires a native hardware GPU; no game files"]
    fn offscreen_receipt_and_capture_follow_actual_render_not_submission() {
        let epoch = 17;
        let mut stage = OffscreenStage::new(epoch).unwrap();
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
        assert!(stage.poll().unwrap().is_none());
        stage.commit_open().unwrap();
        let skipped = stage.renderer.mailbox.scene_identity().unwrap().unwrap();
        frame.sequence = 2;
        frame.clear_rgba = [0, 255, 0, 255];
        client.submit(&frame, logical).unwrap();
        assert!(client.latest_displayed().unwrap().is_none());
        let (chosen, info) = stage.poll().unwrap().unwrap();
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
