use super::*;
use shinki_emu_manager_core::model::{FamilyResult, FrameIdentity, FrameInfo, FrameLease};

/// Latest complete frame; CPU bytes and GPU targets both remain leased.
#[derive(Clone, Default)]
pub struct FrameMailbox {
    inner: Arc<FrameMailboxInner>,
}

#[derive(Default)]
pub(super) struct FrameMailboxInner {
    state: Mutex<FrameMailboxState>,
    pub(super) gpu: Mutex<super::gpu::GpuStage>,
}

#[derive(Clone)]
pub(super) struct PendingScene {
    pub(super) identity: FrameIdentity,
    pub(super) info: FrameInfo,
    pub(super) target: u64,
    pub(super) scene: Arc<roukaku_platform::SceneFrame>,
}

#[derive(Clone)]
pub(super) struct GpuFrame {
    pub(super) origin: (u64, u64),
    pub(super) identity: FrameIdentity,
    pub(super) info: FrameInfo,
    pub(super) texture: wgpu::Texture,
    pub(super) _lease: Arc<()>,
    pub(super) has_filtered_assets: bool,
}

#[derive(Clone)]
pub(super) enum StageFrame {
    Cpu(FrameLease, Option<(u64, u64)>),
    Gpu(GpuFrame),
    PendingScene(PendingScene),
}

impl StageFrame {
    pub(super) fn origin(&self) -> Option<(u64, u64)> {
        match self {
            Self::Cpu(_, origin) => *origin,
            Self::Gpu(frame) => Some(frame.origin),
            Self::PendingScene(frame) => Some((frame.target, frame.scene.sequence)),
        }
    }

    pub(super) fn identity(&self) -> FrameIdentity {
        match self {
            Self::Cpu(frame, _) => frame.identity,
            Self::Gpu(frame) => frame.identity,
            Self::PendingScene(frame) => frame.identity,
        }
    }

    pub(super) fn info(&self) -> FrameInfo {
        match self {
            Self::Cpu(frame, _) => frame.info,
            Self::Gpu(frame) => frame.info,
            Self::PendingScene(frame) => frame.info,
        }
    }
}

impl FrameMailboxInner {
    pub(super) fn feedback(&self, epoch: u64, id: Option<shinki_emu_abi::FrameIdentity>)
        -> Result<shinki_emu_abi::GpuPresentationInfoV1, shinki_emu_abi::Status> {
        use shinki_emu_abi as abi;
        let state = self.state.lock().map_err(|_| abi::PANICKED)?;
        if state.session_epoch != Some(epoch) || id.is_some_and(|i| i.session_epoch != epoch) {
            return Err(abi::STALE_CONTEXT);
        }
        let wanted = id.or_else(|| state.displayed.map(|(i, _)| i.into())).ok_or(abi::PENDING)?;
        state.history.iter().rev().find(|p| p.identity == wanted).copied().ok_or(abi::PENDING)
    }

    pub(super) fn require_epoch(&self, epoch: u64) -> Result<(), shinki_emu_abi::Status> {
        let state = self.state.lock().map_err(|_| shinki_emu_abi::PANICKED)?;
        if state.session_epoch != Some(epoch) {
            return Err(shinki_emu_abi::STALE_CONTEXT);
        }
        Ok(())
    }

    pub(super) fn publish_gpu(
        &self,
        origin: (u64, u64),
        session_epoch: u64,
        info: FrameInfo,
        texture: wgpu::Texture,
        lease: Arc<()>,
        has_filtered_assets: bool,
    ) -> Result<(), shinki_emu_abi::Status> {
        let wake = {
            let mut state = self.state.lock().map_err(|_| shinki_emu_abi::PANICKED)?;
            let identity = state.next_scene_identity(session_epoch)?;
            state.frame = Some(StageFrame::Gpu(GpuFrame { origin, identity, info, texture, _lease: lease, has_filtered_assets }));
            state.scene_output = true;
            state.gpu_committed.then(|| state.wake.clone()).flatten()
        };
        if let Some(wake) = wake {
            wake();
        }
        Ok(())
    }

    pub(super) fn publish_pending(
        &self,
        epoch: u64,
        target: u64,
        info: FrameInfo,
        scene: Arc<roukaku_platform::SceneFrame>,
    ) -> Result<PendingScene, shinki_emu_abi::Status> {
        let (pending, wake) = {
            let mut state = self.state.lock().map_err(|_| shinki_emu_abi::PANICKED)?;
            let identity = state.next_scene_identity(epoch)?;
            let pending = PendingScene { identity, info, target, scene };
            state.frame = Some(StageFrame::PendingScene(pending.clone()));
            state.scene_output = true;
            (pending, state.gpu_committed.then(|| state.wake.clone()).flatten())
        };
        if let Some(wake) = wake {
            wake();
        }
        Ok(pending)
    }

    pub(super) fn publish_native_raster(
        &self,
        origin: (u64, u64),
        session_epoch: u64,
        info: FrameInfo,
        pixels: roukaku_media_core::OwnedPixelBuffer,
    ) -> Result<(), shinki_emu_abi::Status> {
        let wake = {
            let mut state = self.state.lock().map_err(|_| shinki_emu_abi::PANICKED)?;
            let identity = state.next_scene_identity(session_epoch)?;
            let frame = FrameLease::from_owner(pixels, |pixels| pixels.as_slice(), info, identity)
                .map_err(|_| shinki_emu_abi::INVALID_ARGUMENT)?;
            state.frame = Some(StageFrame::Cpu(frame, Some(origin)));
            state.scene_output = true;
            state.gpu_committed.then(|| state.wake.clone()).flatten()
        };
        if let Some(wake) = wake {
            wake();
        }
        Ok(())
    }
}

#[derive(Default)]
struct FrameMailboxState {
    caption: Option<String>,
    pending_caption: Option<String>,
    views: shinki_emu_manager_core::captions::Captions,
    caption_position: (u64,u64,bool),
    session_epoch: Option<u64>,
    gpu_committed: bool,
    scene_output: bool,
    frame: Option<StageFrame>,
    displayed: Option<(FrameIdentity, FrameInfo)>,
    displayed_count: u64,
    scene_generation: u64,
    history: std::collections::VecDeque<shinki_emu_abi::GpuPresentationInfoV1>,
    wake: Option<crate::HostWake>,
}

impl FrameMailboxState {
    fn visible_frame(&self) -> Option<&StageFrame> {
        self.frame.as_ref().filter(|_| self.gpu_committed || !self.scene_output)
    }

    fn next_scene_identity(&mut self, session_epoch: u64) -> Result<FrameIdentity, shinki_emu_abi::Status> {
        use shinki_emu_abi as abi;
        if self.session_epoch != Some(session_epoch) {
            return Err(abi::STALE_CONTEXT);
        }
        if self.frame.is_some() && !self.scene_output { return Err(abi::INVALID_STATE); }
        let generation = self.scene_generation.checked_add(1).ok_or(abi::INVALID_STATE)?;
        self.scene_generation = generation;
        Ok(FrameIdentity { session_epoch, output_epoch: 1, generation })
    }
}

impl FrameMailbox {
    #[cfg(test)]
    pub(super) fn inner_for_test(&self) -> &Arc<FrameMailboxInner> {
        &self.inner
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// The active owner holds the mailbox until the producer has closed.
    pub fn caption_service(&self) -> shinki_emu_abi::CaptionV1 {
        shinki_emu_abi::CaptionV1{
            context:Arc::as_ptr(&self.inner).cast_mut().cast(),
            publish:Some(caption::<true>),preview:Some(caption::<false>),
        }
    }
    pub fn view_service(&self)->shinki_emu_abi::CaptionV1{
        shinki_emu_abi::CaptionV1{
            context:Arc::as_ptr(&self.inner).cast_mut().cast(),
            publish:Some(view::<true>),preview:Some(view::<false>),
        }
    }

    pub fn pending_lines(&self)->Vec<(u64,bool,shinki_emu_manager_core::captions::Line)>{
        self.inner.state.lock().map(|mut s|s.views.take_work()).unwrap_or_default()
    }

    pub fn resolve_line(&self,session:u64,epoch:u64,line:&shinki_emu_manager_core::captions::Line,translation:Option<String>){
        let wake={
            let Ok(mut state)=self.inner.state.lock() else{return};
            if state.session_epoch!=Some(session)||!state.views.complete(epoch,line,translation){return}
            state.caption=Some(state.views.render());
            state.wake.clone()
        };
        if let Some(wake)=wake{wake()}
    }

    pub fn pending_caption(&self) -> Option<(u64,u64,String)> {
        let mut state = self.inner.state.lock().ok()?;
        let (context,sequence,_) = state.caption_position;
        Some((context,sequence,state.pending_caption.take()?))
    }

    pub fn take_caption(&self)->Option<String>{
        self.inner.state.lock().ok()?.caption.take()
    }

    pub fn set_wake(&self, wake: crate::HostWake) {
        if let Ok(mut gpu) = self.inner.gpu.lock() {
            gpu.filter.wake = Some(wake.clone());
        }
        if let Ok(mut state) = self.inner.state.lock() {
            state.wake = Some(wake);
        }
    }

    pub(super) fn has_unpresented_frame(&self) -> bool {
        let pending = {
            let Ok(state) = self.inner.state.lock() else { return false };
            let Some(frame) = state.visible_frame() else { return false };
            if Some(frame.identity()) != state.displayed.map(|(id, _)| id) {
                return true;
            }
            let StageFrame::PendingScene(pending) = frame else { return false };
            pending.target
        };
        self.inner.gpu.lock().is_ok_and(|mut gpu| gpu.assets_ready(pending))
    }

    pub fn activate(&self, session_epoch: u64) -> FamilyResult<()> {
        FrameIdentity {
            session_epoch,
            output_epoch: 0,
            generation: 0,
        }
        .validate(false)?;
        let mut state = self.inner.state.lock().map_err(|_| lock_error())?;
        state.session_epoch = Some(session_epoch);
        state.scene_generation = 0;
        state.history.clear();
        state.views=Default::default();
        state.caption_position = (0,0,false);
        state.pending_caption = None;
        state.caption = Some(String::new());
        state.gpu_committed = false;
        state.scene_output = false;
        state.frame = None;
        state.displayed = None;
        Ok(())
    }

    pub fn publish(&self, frame: FrameLease) -> FamilyResult<()> {
        frame.validate()?;
        let wake = {
            let mut state = self.inner.state.lock().map_err(|_| lock_error())?;
            if state.session_epoch != Some(frame.identity.session_epoch) {
                return Err(shinki_emu_manager_core::model::FamilyError::invalid(
                    "SHINKI_EMU_HOST_FRAME_EPOCH",
                    "frame belongs to an inactive session",
                ));
            }
            if state.scene_output {
                return Err(shinki_emu_manager_core::model::FamilyError::invalid(
                    "SHINKI_EMU_HOST_FRAME_TRANSPORT",
                    "frame transport changed during the session",
                ));
            }
            if let Some(StageFrame::Cpu(previous, _)) = &state.frame {
                if frame.identity.output_epoch < previous.identity.output_epoch
                    || (frame.identity.output_epoch == previous.identity.output_epoch
                        && frame.identity.generation < previous.identity.generation)
                {
                    return Err(shinki_emu_manager_core::model::FamilyError::invalid(
                        "SHINKI_EMU_HOST_FRAME_GENERATION",
                        "completed frame generation moved backwards",
                    ));
                }
                if frame.identity == previous.identity {
                    if frame.info != previous.info || !frame.same_storage(previous) {
                        return Err(shinki_emu_manager_core::model::FamilyError::invalid(
                            "SHINKI_EMU_HOST_FRAME_GENERATION",
                            "same frame generation refers to different output",
                        ));
                    }
                    return Ok(());
                }
            }
            state.frame = Some(StageFrame::Cpu(frame, None));
            state.wake.clone()
        };
        if let Some(wake) = wake {
            wake();
        }
        Ok(())
    }

    pub fn identity(&self) -> Result<Option<FrameIdentity>, String> {
        self.inner.state
            .lock()
            .map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK".to_owned())
            .map(|state| state.visible_frame().map(StageFrame::identity))
    }

    pub fn scene_identity(&self) -> Result<Option<FrameIdentity>, String> {
        let state = self.inner.state.lock().map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK")?;
        Ok(state.visible_frame().filter(|_| state.scene_output).map(StageFrame::identity))
    }

    pub fn commit_gpu_open(&self, epoch: u64) -> Result<(), String> {
        let wake = {
            let mut state = self.inner.state.lock().map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK")?;
            if state.session_epoch != Some(epoch) {
                return Err("SHINKI_EMU_HOST_FRAME_EPOCH".into());
            }
            state.gpu_committed = true;
            state.frame.is_some().then(|| state.wake.clone()).flatten()
        };
        if let Some(wake) = wake {
            wake();
        }
        Ok(())
    }

    pub fn gpu_service(&self) -> Option<shinki_emu_manager_core::model::GpuServices> {
        self.inner.gpu.lock().ok()?.available().then(|| super::gpu::service(&self.inner))
    }

    pub(super) fn configure_gpu_filter(&self, settings: &FilterSettings, path: &Path, active: bool, options: FilterOptions) -> Result<(), String> {
        let mut gpu = self.inner.gpu.lock().map_err(|_| "SHINKI_EMU_HOST_GPU_SCENE_LOCK")?;
        gpu.filter.configure(settings, path, active, options);
        Ok(())
    }

    pub(super) fn resolve_pending(&self, pending: &PendingScene) -> Result<Option<GpuFrame>, String> {
        self.inner.gpu.lock().map_err(|_| "SHINKI_EMU_HOST_GPU_SCENE_LOCK")?.render_pending(pending)
    }

    pub(super) fn setup_gpu(&self, context: &WgpuFrameContext<'_>) -> Result<(), String> {
        let mut gpu = self.inner.gpu.lock().map_err(|_| "SHINKI_EMU_HOST_GPU_SCENE_LOCK")?;
        gpu.setup(context.device, context.queue);
        Ok(())
    }

    pub(super) fn teardown_gpu(&self) {
        self.inner.gpu.lock().unwrap_or_else(std::sync::PoisonError::into_inner).teardown();
        let mut state = self.inner.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(&state.frame, Some(StageFrame::Gpu(_))) {
            state.frame = None;
            state.displayed = None;
        }
    }
    pub(super) fn presented(
        &self,
        origin: Option<(u64, u64)>,
        identity: FrameIdentity,
        info: shinki_emu_manager_core::model::FrameInfo,
    ) -> Result<(), String> {
        let first = {
            let mut state = self.inner.state.lock().map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK")?;
            if state.session_epoch != Some(identity.session_epoch) {
                return Ok(());
            }
            let previous = state.displayed.replace((identity, info));
            if previous.is_none_or(|(previous, _)| previous != identity) {
                if let Some((target, sequence)) = origin {
                    if state.history.len() == 256 {
                        state.history.pop_front();
                    }
                    state.history.push_back(shinki_emu_abi::GpuPresentationInfoV1 {
                        identity: identity.into(), target, sequence,
                    });
                }
                state.displayed_count = state.displayed_count.wrapping_add(1);
            }
            previous.is_none()
        };
        if first {
            // This is the renderer's acceptance boundary, not a Slint or
            // display presentation receipt.
            tracing::info!(
                event = "shinki.emu.host.first_stage_frame_accepted",
                session_epoch = identity.session_epoch,
                output_epoch = identity.output_epoch,
                generation = identity.generation,
                width = info.width,
                height = info.height,
                logical_width = info.logical_width,
                logical_height = info.logical_height,
            );
        }
        Ok(())
    }
    pub(super) fn accepted_scene_origin(&self, id: FrameIdentity) -> Option<(u64, u64)> {
        self.inner.feedback(id.session_epoch, Some(id.into())).ok().map(|p| (p.target, p.sequence))
    }

    pub fn displayed_identity(&self) -> Result<Option<FrameIdentity>, String> {
        self.inner.state
            .lock()
            .map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK".to_owned())
            .map(|state| state.displayed.map(|v| v.0))
    }

    pub(super) fn displayed_count(&self) -> Option<u64> {
        self.inner.state.lock().ok().map(|state| state.displayed_count)
    }
    pub fn displayed(
        &self,
    ) -> Result<Option<(FrameIdentity, shinki_emu_manager_core::model::FrameInfo)>, String> {
        self.inner.state
            .lock()
            .map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK".to_owned())
            .map(|state| state.displayed)
    }

    /// Late shutdown from an old owner cannot clear the new session baseline.
    pub fn clear(&self, session_epoch: u64) -> Result<(), String> {
        let mut state = self
            .inner
            .state
            .lock()
            .map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK".to_owned())?;
        if state.session_epoch == Some(session_epoch) {
            state.frame = None;
            state.session_epoch = None;
            state.history.clear();
            state.pending_caption = None;
        state.caption = Some(String::new());
            state.gpu_committed = false;
            state.scene_output = false;
            state.displayed = None;
        }
        Ok(())
    }

    pub(super) fn stage_snapshot(&self) -> Result<Option<StageFrame>, String> {
        self.inner.state
            .lock()
            .map_err(|_| "SHINKI_EMU_HOST_FRAME_LOCK".to_owned())
            .map(|state| state.visible_frame().cloned())
    }

    #[cfg(target_env = "ohos")]
    pub(super) fn snapshot(&self) -> Result<Option<(FrameLease, Option<(u64, u64)>)>, String> {
        Ok(match self.stage_snapshot()? {
            Some(StageFrame::Cpu(frame, origin)) => Some((frame, origin)),
            _ => None,
        })
    }
}

fn lock_error() -> shinki_emu_manager_core::model::FamilyError {
    shinki_emu_manager_core::model::FamilyError::invalid(
        "SHINKI_EMU_HOST_FRAME_LOCK",
        "frame mailbox lock is poisoned",
    )
}

unsafe extern "C" fn view<const COMMIT:bool>(
    context:*mut std::ffi::c_void,session:u64,epoch:u64,sequence:u64,
    payload:shinki_emu_abi::Bytes,_:shinki_emu_abi::Bytes,
){
    let Some(inner)=(unsafe{context.cast::<FrameMailboxInner>().as_ref()}) else{return};
    let Ok(json)=(unsafe{payload.text(65536)}) else{return};
    let wake={
        let Ok(mut state)=inner.state.lock() else{return};
        if state.session_epoch!=Some(session)||!state.views.present(epoch,sequence,COMMIT,json){return}
        state.caption=Some(state.views.render());
        state.wake.clone()
    };
    if let Some(wake)=wake{wake()}
}

unsafe extern "C" fn caption<const COMMIT:bool>(
    context:*mut std::ffi::c_void,session:u64,epoch:u64,sequence:u64,
    source:shinki_emu_abi::Bytes,translated:shinki_emu_abi::Bytes,
){
    let Some(inner)=(unsafe{context.cast::<FrameMailboxInner>().as_ref()}) else{return};
    let (Ok(text),Ok(translation))=(unsafe{source.text(65536)},unsafe{translated.text(65536)}) else{return};
    let wake={
        let Ok(mut state)=inner.state.lock() else{return};
        let pos=(epoch,sequence,COMMIT);
        if state.session_epoch!=Some(session)||pos<state.caption_position{return}
        if pos != state.caption_position || !translation.is_empty() || text.is_empty() {
            state.pending_caption = (COMMIT && !text.is_empty() && translation.is_empty()).then(||text.to_owned());
        }
        state.caption_position=pos;
        state.caption=Some(if text.is_empty()||translation.is_empty()||text==translation{text.to_owned()}else{format!("{text}\n{translation}")});
        state.wake.clone()
    };
    if let Some(wake)=wake{wake()}
}
#[test]
fn caption_watermark_survives_consumption_and_reopen(){
    use shinki_emu_abi::Bytes;
    let m=FrameMailbox::new();
    m.activate(5).unwrap();
    let sink=m.caption_service();
    unsafe{sink.publish.unwrap()(sink.context,5,1,8,Bytes::from_static(b"line"),Bytes::EMPTY)};
    assert_eq!(m.take_caption().as_deref(),Some("line"));
    assert_eq!(m.pending_caption(),Some((1,8,"line".to_owned())));
    assert!(m.pending_caption().is_none());
    unsafe{sink.preview.unwrap()(sink.context,5,1,8,Bytes::from_static(b"old"),Bytes::EMPTY)};
    assert!(m.take_caption().is_none());
    m.activate(6).unwrap();
    unsafe{sink.publish.unwrap()(sink.context,5,1,9,Bytes::from_static(b"late"),Bytes::EMPTY)};
    assert_eq!(m.take_caption().as_deref(),Some(""));
}
