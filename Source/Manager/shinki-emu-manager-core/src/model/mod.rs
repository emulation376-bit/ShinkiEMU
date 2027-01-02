//! Owned Rust data for Manager UI, persistence and presentation. Never an ABI.
mod config;
mod descriptor;
mod frame;
mod input;
mod key_names;
mod modal;
mod window;
pub use config::*;
pub use descriptor::*;
pub use frame::*;
pub use input::*;
pub use modal::*;
pub use window::*;

pub fn validate_dimensions(width: u32, height: u32) -> FamilyResult<()> {
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(FamilyError::invalid(
            "SHINKI_EMU_FRAME_SIZE",
            "invalid dimensions",
        ));
    }
    Ok(())
}

/// Owned by the renderer during open. Each value is published independently.
#[derive(Clone, Copy)]
pub struct GpuServices {
    pub interop: Option<shinki_emu_abi::GpuInteropV1>,
    pub interop_d3d12: Option<shinki_emu_abi::GpuInteropD3D12V1>,
    pub shared_texture: Option<shinki_emu_abi::SharedTextureV1>,
    pub feedback: Option<shinki_emu_abi::GpuPresentationFeedbackV1>,
    pub sprite_sampling: bool,
    pub mesh2d: Option<shinki_emu_abi::GpuMesh2dServiceV1>,
    pub scene: shinki_emu_abi::GpuSceneServiceV2,
    pub upscale: Option<shinki_emu_abi::AssetUpscaleV1>,
}
