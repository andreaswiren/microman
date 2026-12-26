//! The picture of a VM with graphics acceleration: a texture that the engine
//! shares, copied to ordinary memory.

use anyhow::{Result, bail};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HMODULE},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_1},
            Direct3D11::*,
            Dxgi::{Common::*, CreateDXGIFactory1, IDXGIFactory1, IDXGIKeyedMutex},
        },
    },
    core::Interface as _,
};

use crate::screen::{MAX_SIDE, Picture};

pub struct Texture {
    context: ID3D11DeviceContext,
    shared: ID3D11Texture2D,
    lock: Option<IDXGIKeyedMutex>,
    /// Our copy, readable by the processor.
    copy: ID3D11Texture2D,
    part: D3D11_BOX,
    /// The first row in memory is the bottom one on the screen.
    upside_down: bool,
    red_first: bool,
}

// SAFETY: used by one thread at a time, under the lock around it. The device is
// not marked single-threaded.
unsafe impl Send for Texture {}

/// Closes the handle whatever happens.
struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Texture {
    /// Takes over `handle`. `part` is x, y, width and height.
    pub fn open(handle: u64, bottom_first: bool, (x, y, w, h): (u32, u32, u32, u32)) -> Result<Self> {
        let handle = Owned(HANDLE(handle as _));
        // SAFETY: plain Direct3D calls. Sizes are checked before they are used.
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
            // A texture opens only on the graphics card that made it.
            for i in 0.. {
                let Ok(card) = factory.EnumAdapters1(i) else { break };
                let (mut device, mut context) = (None, None);
                let made = D3D11CreateDevice(
                    &card,
                    D3D_DRIVER_TYPE_UNKNOWN,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&[D3D_FEATURE_LEVEL_11_1]),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    Some(&mut context),
                );
                let (Ok(()), Some(device), Some(context)) = (made, device, context) else { continue };
                let Ok(shared) = device.cast::<ID3D11Device1>()?.OpenSharedResource1::<ID3D11Texture2D>(handle.0) else { continue };
                let mut about = D3D11_TEXTURE2D_DESC::default();
                shared.GetDesc(&mut about);
                let red_first = match about.Format {
                    DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_TYPELESS => true,
                    DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8X8_UNORM => false,
                    other => bail!("The engine sent an unknown picture format ({})", other.0),
                };
                let inside = |from: u32, size: u32, all: u32| size > 0 && size <= MAX_SIDE && from.checked_add(size).is_some_and(|end| end <= all);
                if !inside(x, w, about.Width) || !inside(y, h, about.Height) {
                    bail!("The engine sent a screen size that does not fit its texture");
                }
                let mut copy = None;
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC {
                        Width: w,
                        Height: h,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: about.Format,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_STAGING,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        ..Default::default()
                    },
                    None,
                    Some(&mut copy),
                )?;
                return Ok(Texture {
                    context,
                    lock: shared.cast().ok(),
                    shared,
                    copy: copy.unwrap(),
                    part: D3D11_BOX { left: x, top: y, front: 0, right: x + w, bottom: y + h, back: 1 },
                    upside_down: bottom_first,
                    red_first,
                });
            }
        }
        bail!("The screen's texture could not be opened on any graphics card")
    }

    /// Copies the engine's texture. The engine waits meanwhile, so nothing else
    /// is done here.
    pub fn take(&self) -> Result<()> {
        // SAFETY: both textures belong to this device and the box is inside both.
        unsafe {
            if let Some(lock) = &self.lock {
                lock.AcquireSync(0, 100)?;
            }
            self.context.CopySubresourceRegion(&self.copy, 0, 0, 0, 0, &self.shared, 0, Some(&self.part));
            self.context.Flush();
            if let Some(lock) = &self.lock {
                lock.ReleaseSync(0)?;
            }
        }
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        (self.part.right - self.part.left, self.part.bottom - self.part.top)
    }

    pub fn picture(&self) -> Result<Picture> {
        let (width, height) = self.size();
        let row = width as usize * 4;
        let mut pixels = Vec::with_capacity(row * height as usize);
        // SAFETY: Direct3D guarantees `height` rows of `RowPitch` bytes until Unmap.
        unsafe {
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(&self.copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            for y in 0..height as usize {
                let y = if self.upside_down { height as usize - 1 - y } else { y };
                pixels.extend_from_slice(std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), row));
            }
            self.context.Unmap(&self.copy, 0);
        }
        if self.red_first {
            pixels.chunks_exact_mut(4).for_each(|p| p.swap(0, 2));
        }
        Ok(Picture { width, height, pixels })
    }
}
