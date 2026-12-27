//! The picture of a VM with graphics acceleration: a texture that the engine
//! shares, copied to one of ours. The window takes that one on the graphics
//! card, without a way through memory.

use anyhow::{Context as _, Result, bail};
use gpui_renderer_d3d11::shared::{SharedPicture, card};
use std::{cell::OnceCell, sync::Arc};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, HMODULE},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_1, D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, Fxc::D3DCompile, ID3DBlob},
            Direct3D11::*,
            Dxgi::{Common::*, CreateDXGIFactory1, DXGI_SHARED_RESOURCE_READ, IDXGIFactory1, IDXGIKeyedMutex, IDXGIResource1},
        },
    },
    core::{Interface as _, PCSTR, s},
};

use crate::screen::{MAX_SIDE, Picture};

/// Copies the VM's part of the engine's texture: the right way up, opaque, and
/// in the window's colour order.
const SHADER: &str = "
Texture2D<float4> from : register(t0);
cbuffer Where : register(b0) { int left; int top; int height; int flip; };
// One triangle over everything, clockwise: the other way round is its back, which is not drawn.
float4 corner(uint n : SV_VertexID) : SV_Position { return float4(n == 2 ? 3 : -1, n == 1 ? 3 : -1, 0, 1); }
float4 pixel(float4 at : SV_Position) : SV_Target {
    int2 p = int2(at.xy);
    return float4(from.Load(int3(left + p.x, top + (flip ? height - 1 - p.y : p.y), 0)).rgb, 1);
}";

pub struct Texture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    engine_lock: Option<IDXGIKeyedMutex>,
    /// The engine's texture.
    view: Option<ID3D11ShaderResourceView>,
    target: Option<ID3D11RenderTargetView>,
    ours: ID3D11Texture2D,
    ours_lock: IDXGIKeyedMutex,
    /// `ours` for the window.
    shared: Arc<SharedPicture>,
    /// The window is drawn by the same graphics card.
    same_card: bool,
    size: (u32, u32),
    /// Readable by the processor, for screenshots.
    readable: OnceCell<ID3D11Texture2D>,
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

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    let mut code = None;
    // SAFETY: the text and its length belong together.
    unsafe { D3DCompile(SHADER.as_ptr() as _, SHADER.len(), None, None, None, entry, target, 0, 0, &mut code, None)? };
    code.context("no shader")
}

fn bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: the blob owns so many bytes.
    unsafe { std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()) }
}

/// Holds a texture that two programs or devices use.
struct Held<'a>(&'a IDXGIKeyedMutex);

impl<'a> Held<'a> {
    fn new(lock: &'a IDXGIKeyedMutex) -> Result<Self> {
        // SAFETY: a live object. Waiting too long is a success code (0x102), so
        // the plain call is used.
        let taken = unsafe { (windows::core::Interface::vtable(lock).AcquireSync)(lock.as_raw(), 0, 100) };
        if taken.0 != 0 { bail!("The picture is in use ({:#x})", taken.0) } else { Ok(Held(lock)) }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.0.ReleaseSync(0) };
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
                let Ok(adapter) = factory.EnumAdapters1(i) else { break };
                let (mut device, mut context) = (None, None);
                let made = D3D11CreateDevice(
                    &adapter,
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
                let Ok(engine) = device.cast::<ID3D11Device1>()?.OpenSharedResource1::<ID3D11Texture2D>(handle.0) else { continue };
                let mut about = D3D11_TEXTURE2D_DESC::default();
                engine.GetDesc(&mut about);
                let format = match about.Format {
                    DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
                    DXGI_FORMAT_B8G8R8X8_UNORM => DXGI_FORMAT_B8G8R8X8_UNORM,
                    other => bail!("The engine sent an unknown picture format ({})", other.0),
                };
                let inside = |from: u32, size: u32, all: u32| size > 0 && size <= MAX_SIDE && from.checked_add(size).is_some_and(|end| end <= all);
                if !inside(x, w, about.Width) || !inside(y, h, about.Height) {
                    bail!("The engine sent a screen size that does not fit its texture");
                }
                let (mut ours, mut view, mut target) = (None, None, None);
                let look = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: format,
                    ViewDimension: windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
                };
                device.CreateShaderResourceView(&engine, Some(&look), Some(&mut view))?;
                let flags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0;
                let bind = D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0;
                device.CreateTexture2D(
                    &D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_DEFAULT, BindFlags: bind as u32, MiscFlags: flags as u32, ..plain((w, h)) },
                    None,
                    Some(&mut ours),
                )?;
                let ours = ours.context("no texture")?;
                device.CreateRenderTargetView(&ours, None, Some(&mut target))?;
                let shared = SharedPicture::new(ours.cast::<IDXGIResource1>()?.CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, None)?);

                let (corner, pixel) = (compile(s!("corner"), s!("vs_4_0"))?, compile(s!("pixel"), s!("ps_4_0"))?);
                let (mut corners, mut pixels, mut place) = (None, None, None);
                device.CreateVertexShader(bytes(&corner), None, Some(&mut corners))?;
                device.CreatePixelShader(bytes(&pixel), None, Some(&mut pixels))?;
                let numbers = [x as i32, y as i32, h as i32, bottom_first as i32];
                device.CreateBuffer(
                    &D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_IMMUTABLE, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() },
                    Some(&D3D11_SUBRESOURCE_DATA { pSysMem: numbers.as_ptr() as _, ..Default::default() }),
                    Some(&mut place),
                )?;
                // The device does nothing else, so this stays.
                context.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                context.VSSetShader(&corners.context("no shader")?, None);
                context.PSSetShader(&pixels.context("no shader")?, None);
                context.PSSetConstantBuffers(0, Some(&[place]));
                context.RSSetViewports(Some(&[D3D11_VIEWPORT { Width: w as f32, Height: h as f32, MaxDepth: 1., ..Default::default() }]));

                let id = adapter.GetDesc1()?.AdapterLuid;
                return Ok(Texture {
                    ours_lock: ours.cast()?,
                    ours,
                    engine_lock: engine.cast().ok(),
                    view,
                    target,
                    shared: Arc::new(shared),
                    same_card: (id.HighPart as i64) << 32 | id.LowPart as i64 == card(),
                    size: (w, h),
                    readable: OnceCell::new(),
                    device,
                    context,
                });
            }
        }
        bail!("The screen's texture could not be opened on any graphics card")
    }

    /// Copies the engine's texture. The engine waits meanwhile, so nothing else
    /// is done here.
    pub fn take(&self) -> Result<()> {
        let _engine = self.engine_lock.as_ref().map(Held::new).transpose()?;
        let _ours = Held::new(&self.ours_lock)?;
        // SAFETY: everything belongs to this device. A texture with a lock is
        // unbound when the lock is let go, so these two are bound every time.
        unsafe {
            self.context.PSSetShaderResources(0, Some(std::slice::from_ref(&self.view)));
            self.context.OMSetRenderTargets(Some(std::slice::from_ref(&self.target)), None);
            self.context.Draw(3, 0);
            self.context.Flush();
        }
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// For the window, if it can take it on the graphics card.
    pub fn shared(&self) -> Option<Arc<SharedPicture>> {
        (self.same_card && !self.shared.failed()).then(|| self.shared.clone())
    }

    /// Through memory: slow for a large screen.
    pub fn picture(&self) -> Result<Picture> {
        let (width, height) = self.size;
        let row = width as usize * 4;
        let mut pixels = Vec::with_capacity(row * height as usize);
        // SAFETY: Direct3D guarantees `height` rows of `RowPitch` bytes until Unmap.
        unsafe {
            if self.readable.get().is_none() {
                let mut copy = None;
                let about = D3D11_TEXTURE2D_DESC { Usage: D3D11_USAGE_STAGING, CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32, ..plain(self.size) };
                self.device.CreateTexture2D(&about, None, Some(&mut copy))?;
                let _ = self.readable.set(copy.context("no texture")?);
            }
            let copy = self.readable.get().unwrap();
            {
                let _ours = Held::new(&self.ours_lock)?;
                self.context.CopyResource(copy, &self.ours);
            }
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(copy, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
            for y in 0..height as usize {
                pixels.extend_from_slice(std::slice::from_raw_parts((map.pData as *const u8).add(y * map.RowPitch as usize), row));
            }
            self.context.Unmap(copy, 0);
        }
        Ok(Picture { width, height, pixels })
    }
}

fn plain((w, h): (u32, u32)) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A texture like the engine's: 4 x 4, red above and blue below.
    fn engine() -> (ID3D11Device, ID3D11Texture2D, HANDLE) {
        unsafe {
            let factory: IDXGIFactory1 = CreateDXGIFactory1().unwrap();
            let adapter = factory.EnumAdapters1(0).unwrap();
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, Some(&[D3D_FEATURE_LEVEL_11_1]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context)).unwrap();
            let device: ID3D11Device = device.unwrap();
            let mut pixels = [0xFF0000FFu32; 16];
            pixels[8..].fill(0xFFFF0000);
            let misc = D3D11_RESOURCE_MISC_SHARED_NTHANDLE.0 | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX.0;
            let about = D3D11_TEXTURE2D_DESC {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                MiscFlags: misc as u32,
                ..plain((4, 4))
            };
            let mut texture = None;
            device.CreateTexture2D(&about, None, Some(&mut texture)).unwrap();
            let (texture, context): (ID3D11Texture2D, ID3D11DeviceContext) = (texture.unwrap(), context.unwrap());
            let lock = texture.cast::<IDXGIKeyedMutex>().unwrap();
            {
                let _held = Held::new(&lock).unwrap();
                context.UpdateSubresource(&texture, 0, None, pixels.as_ptr() as _, 16, 0);
                context.Flush();
            }
            let handle = texture.cast::<IDXGIResource1>().unwrap().CreateSharedHandle(None, DXGI_SHARED_RESOURCE_READ.0, None).unwrap();
            (device, texture, handle)
        }
    }

    #[test]
    fn takes_every_picture_in_the_right_order() {
        const RED: [u8; 4] = [0, 0, 255, 255];
        const BLUE: [u8; 4] = [255, 0, 0, 255];
        for flip in [false, true] {
            let (_device, _texture, handle) = engine();
            let t = Texture::open(handle.0 as u64, flip, (0, 0, 4, 4)).unwrap();
            for turn in 0..3 {
                t.take().unwrap();
                let p = t.picture().unwrap();
                let (first, last) = if flip { (BLUE, RED) } else { (RED, BLUE) };
                assert_eq!((&p.pixels[..4], &p.pixels[60..]), (&first[..], &last[..]), "flip {flip}, picture {turn}");
            }
        }
    }
}
