//! Added by Microman (see README.md): pictures that another Direct3D device
//! draws, taken into the atlas on the graphics card.
//!
//! An image is painted as usual, with `gpui::RenderImage`. If it was offered
//! here, its pixels come from the shared texture and its own bytes are ignored.

use std::{
    collections::HashMap,
    sync::{
        Arc, LazyLock, Weak,
        atomic::{AtomicBool, AtomicI64, Ordering},
    },
};

use gpui::ImageId;
use parking_lot::Mutex;
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Graphics::{
            Direct3D11::{ID3D11Device, ID3D11Device1, ID3D11DeviceContext, ID3D11Texture2D},
            Dxgi::IDXGIKeyedMutex,
        },
    },
    core::Interface,
};

/// How long the other side may keep the texture before this picture is skipped.
const PATIENCE: u32 = 50;

static OFFERED: LazyLock<Mutex<HashMap<usize, Weak<SharedPicture>>>> =
    LazyLock::new(Default::default);
static CARD: AtomicI64 = AtomicI64::new(0);

/// A texture (B8G8R8A8, keyed mutex with key 0) that is shared by an NT handle.
pub struct SharedPicture {
    handle: isize,
    /// It cannot be opened here, so the picture has to go through memory.
    failed: AtomicBool,
}

impl SharedPicture {
    /// Takes over the handle.
    pub fn new(handle: HANDLE) -> Self {
        Self {
            handle: handle.0 as isize,
            failed: AtomicBool::new(false),
        }
    }

    /// Whether taking it has failed.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }
}

impl Drop for SharedPicture {
    fn drop(&mut self) {
        // SAFETY: the handle is ours.
        let _ = unsafe { CloseHandle(HANDLE(self.handle as _)) };
    }
}

/// The offer of a picture for one image. It ends when this is dropped.
pub struct Offer(usize);

impl Drop for Offer {
    fn drop(&mut self) {
        OFFERED.lock().remove(&self.0);
    }
}

/// Lets the image `id` show what `picture` holds when it is painted first.
pub fn offer(id: ImageId, picture: &Arc<SharedPicture>) -> Offer {
    OFFERED.lock().insert(id.0, Arc::downgrade(picture));
    Offer(id.0)
}

/// The graphics card that windows are drawn with, as its LUID. 0: none yet.
pub fn card() -> i64 {
    CARD.load(Ordering::Relaxed)
}

pub(crate) fn set_card(luid: i64) {
    CARD.store(luid, Ordering::Relaxed);
}

pub(crate) fn offered(id: ImageId) -> Option<Arc<SharedPicture>> {
    OFFERED.lock().get(&id.0)?.upgrade()
}

/// Textures that were opened on the windows' device.
#[derive(Default)]
pub(crate) struct Opened(Vec<(Weak<SharedPicture>, ID3D11Texture2D, IDXGIKeyedMutex)>);

impl Opened {
    /// Copies the picture into `to`, which has the same format.
    pub(crate) fn copy(
        &mut self,
        picture: &Arc<SharedPicture>,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        to: &ID3D11Texture2D,
    ) -> anyhow::Result<()> {
        let result = self.try_copy(picture, device, context, to);
        if result.is_err() {
            picture.failed.store(true, Ordering::Relaxed);
        }
        result
    }

    fn try_copy(
        &mut self,
        picture: &Arc<SharedPicture>,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        to: &ID3D11Texture2D,
    ) -> anyhow::Result<()> {
        self.0.retain(|(p, ..)| p.strong_count() > 0);
        if !self.0.iter().any(|(p, ..)| p.as_ptr() == Arc::as_ptr(picture)) {
            // SAFETY: the handle lives as long as `picture`.
            let texture: ID3D11Texture2D = unsafe {
                device
                    .cast::<ID3D11Device1>()?
                    .OpenSharedResource1(HANDLE(picture.handle as _))?
            };
            let lock = texture.cast()?;
            self.0.push((Arc::downgrade(picture), texture, lock));
        }
        let (_, from, lock) = self
            .0
            .iter()
            .find(|(p, ..)| p.as_ptr() == Arc::as_ptr(picture))
            .expect("opened above");
        // SAFETY: both textures belong to this device. A box is not needed, as
        // Direct3D ignores a copy between textures of different sizes.
        unsafe {
            // A timeout is a success code here, so it is compared.
            let taken = (Interface::vtable(lock).AcquireSync)(Interface::as_raw(lock), 0, PATIENCE);
            anyhow::ensure!(taken.0 == 0, "the shared picture is busy ({:#x})", taken.0);
            context.CopyResource(to, from);
            lock.ReleaseSync(0)?;
        }
        Ok(())
    }
}
