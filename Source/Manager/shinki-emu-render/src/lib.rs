//! Stage rendering and native frame exchange.
use std::sync::Arc;

use roukaku_media_core::Viewport2D;
use shinki_emu_manager_core::FilterSettings;

mod stage_renderer;
pub use stage_renderer::OffscreenStage;
pub use stage_renderer::{
    FrameMailbox, ManagerStageRenderer, content_viewport_for_output, dxc_path_for_executable,
};

/// Wakes the host after a worker publishes a frame or completion.
pub type HostWake = Arc<dyn Fn() + Send + Sync + 'static>;

#[derive(Clone, Copy)]
pub struct WgpuFrameContext<'a> {
    pub device: &'a wgpu::Device,
    pub queue: &'a wgpu::Queue,
}

/// A rendered stage plus the content rectangle in the texture shown by the
/// Manager. The rectangle is in output-texture pixels, so it remains valid
/// when a final-frame filter changes the texture dimensions.
pub struct StageTextureUpdate {
    pub texture: wgpu::Texture,
    pub logical_width: u32,
    pub logical_height: u32,
    pub raster_width: u32,
    pub raster_height: u32,
    pub content: Viewport2D,
}

/// A software-presented stage with CPU pixels, with the same
/// geometry as [`StageTextureUpdate`].
#[cfg(target_env = "ohos")]
pub struct StageImageUpdate {
    pub has_pixels: bool,
    pub logical_width: u32,
    pub logical_height: u32,
    pub raster_width: u32,
    pub raster_height: u32,
    pub content: Viewport2D,
}

/// Writable RGBA8 storage owned by the software presenter.
#[cfg(target_env = "ohos")]
pub trait SoftwareFrameBuffer {
    /// Returns exactly `width * height * 4` writable bytes.
    fn rgba8(&mut self, width: u32, height: u32) -> &mut [u8];
}

pub trait ShinkiUnderlayRenderer: 'static {
    fn configure_filter(&mut self, _settings: &FilterSettings) -> Result<FilterApplyState, String> {
        Err("SHINKI_EMU_FILTER_RENDERER_NOT_CONFIGURED".into())
    }
    fn take_filter_event(&mut self) -> Option<FilterEvent> {
        None
    }
    fn supports_filter_perf(&self) -> bool {
        false
    }
    fn has_pending_frame(&self) -> bool {
        false
    }
    fn displayed_frame_count(&self) -> Option<u64> {
        None
    }
    fn scale_stage_for_window(
        &mut self,
        _context: WgpuFrameContext<'_>,
        _viewport: Option<(u32, u32)>,
    ) {
    }
    fn displayed_frame_size(&self) -> Option<(u32, u32)> {
        None
    }
    fn set_filter_perf_enabled(&mut self, _enabled: bool) {}
    fn filter_perf_snapshot(
        &mut self,
    ) -> Option<shinki_emu_filter::filter_perf::FilterPerfSnapshot> {
        None
    }
    fn setup(&mut self, context: WgpuFrameContext<'_>) -> Result<(), String>;
    fn take_stage_texture_update(&mut self) -> Result<Option<StageTextureUpdate>, String> {
        Ok(None)
    }
    fn render(&mut self, context: WgpuFrameContext<'_>) -> Result<(), String>;
    /// Converts the newest stage frame for the software renderer; None when
    /// the shown image is current.
    #[cfg(target_env = "ohos")]
    fn take_stage_image_update(
        &mut self,
        buffer: &mut dyn SoftwareFrameBuffer,
    ) -> Result<Option<StageImageUpdate>, String>;
    fn teardown(&mut self) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterApplyState {
    Applied,
    Deferred,
}

pub enum FilterEvent {
    Activated,
    Rejected(String),
    RenderFailed(String),
}
