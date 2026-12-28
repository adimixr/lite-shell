//! D3D11 device, swap chain and DirectComposition plumbing.

use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::{Error, Interface, Result};

use crate::desktop::Target;

pub struct Gfx {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    composition: IDCompositionDevice,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        let (device, context) = engine_glass::create_device(true)?;
        let composition = unsafe { DCompositionCreateDevice(&device.cast::<IDXGIDevice>()?)? };
        Ok(Self { device, context, composition })
    }

    /// True after a driver update, reset or crash, or when a GPU is removed.
    /// Media Foundation can report other codes then, so the device is asked too.
    pub fn is_lost(&self, error: &Error) -> bool {
        let codes = [
            DXGI_ERROR_DEVICE_REMOVED,
            DXGI_ERROR_DEVICE_RESET,
            DXGI_ERROR_DEVICE_HUNG,
            DXGI_ERROR_DRIVER_INTERNAL_ERROR,
        ];
        codes.contains(&error.code()) || unsafe { self.device.GetDeviceRemovedReason() }.is_err()
    }

    /// Returns memory that the driver keeps for reuse.
    pub fn release_memory(&self) {
        unsafe {
            self.context.ClearState();
            self.context.Flush();
            if let Ok(device) = self.device.cast::<IDXGIDevice3>() {
                device.Trim();
            }
        }
    }

    /// A texture that can be drawn to and read by shaders.
    pub fn texture(&self, size: (u32, u32)) -> Result<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: size.0,
            Height: size.1,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            ..Default::default()
        };
        let mut texture = None;
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture))? };
        Ok(texture.unwrap())
    }

    pub fn view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
        let mut view = None;
        unsafe { self.device.CreateShaderResourceView(texture, None, Some(&mut view))? };
        Ok(view.unwrap())
    }

    pub fn upload(&self, size: (u32, u32), pixels: &[u8]) -> Result<ID3D11Texture2D> {
        let texture = self.texture(size)?;
        self.update(&texture, size, pixels);
        Ok(texture)
    }

    /// `size` must be the size of the texture, and `pixels` hold that many
    /// BGRA values.
    pub fn update(&self, texture: &ID3D11Texture2D, size: (u32, u32), pixels: &[u8]) {
        assert_eq!(pixels.len(), size.0 as usize * size.1 as usize * 4);
        unsafe {
            let data = pixels.as_ptr().cast();
            self.context.UpdateSubresource(texture, 0, None, data, size.0 * 4, 0);
        }
    }
}

/// Everything tied to one window. Rebuilt when Explorer restarts.
pub struct Surface {
    pub size: (u32, u32),
    swap_chain: IDXGISwapChain1,
    // Dropping these detaches the content from the window.
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

impl Surface {
    pub fn new(gfx: &Gfx, target: Target) -> Result<Self> {
        unsafe {
            let factory: IDXGIFactory2 =
                gfx.device.cast::<IDXGIDevice>()?.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: target.width,
                Height: target.height,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                AlphaMode: DXGI_ALPHA_MODE_IGNORE,
                ..Default::default()
            };
            let swap_chain = factory.CreateSwapChainForComposition(&gfx.device, &desc, None)?;
            let dcomp_target = gfx.composition.CreateTargetForHwnd(HWND(target.hwnd as _), true)?;
            let visual = gfx.composition.CreateVisual()?;
            visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&visual)?;
            gfx.composition.Commit()?;
            let size = (target.width, target.height);
            Ok(Self { size, swap_chain, _target: dcomp_target, _visual: visual })
        }
    }

    pub fn back_buffer(&self) -> Result<ID3D11Texture2D> {
        unsafe { self.swap_chain.GetBuffer(0) }
    }

    pub fn present(&self) -> Result<()> {
        unsafe { self.swap_chain.Present(1, DXGI_PRESENT(0)).ok() }
    }
}
