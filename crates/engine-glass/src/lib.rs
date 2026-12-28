//! Draws "liquid glass" areas on top of a picture that is already in a texture.
//!
//! Everything is drawn into the wallpaper itself: the taskbar and the notch
//! are transparent there, so the glass shows through them. Pixels of other
//! apps are never read.

mod device;

pub use device::create_device;

use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Result;

/// Each level halves the size; three give a wide, smooth blur.
const LEVELS: usize = 3;
/// Extra picture around a region, so blur and refraction have something to use.
const PADDING: i32 = 48;

/// A glass shape in target pixels. It may extend past the target: only edges
/// that are inside get a rim.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub radius: f32,
}

/// All values run from 0.0 to 1.0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Style {
    pub blur: f32,
    pub tint: f32,
    pub rim: f32,
    pub refraction: f32,
}

impl Default for Style {
    fn default() -> Self {
        Self { blur: 0.5, tint: 0.35, rim: 0.6, refraction: 0.5 }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Params {
    region: [f32; 4],
    source: [f32; 4],
    look: [f32; 4],
    sampling: [f32; 4],
    crop: [f32; 4],
}

/// A texture that can be both drawn to and read from.
struct Layer {
    texture: ID3D11Texture2D,
    input: ID3D11ShaderResourceView,
    output: ID3D11RenderTargetView,
    width: u32,
    height: u32,
}

/// The blur steps for one region size, kept between frames.
struct Chain {
    layers: Vec<Layer>,
}

pub struct Glass {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vertex: ID3D11VertexShader,
    copy: ID3D11PixelShader,
    down: ID3D11PixelShader,
    up: ID3D11PixelShader,
    glass: ID3D11PixelShader,
    params: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    chains: Vec<Chain>,
}

macro_rules! shader {
    ($name:literal) => {
        include_bytes!(concat!(env!("OUT_DIR"), "/", $name, ".cso"))
    };
}

impl Glass {
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext) -> Result<Self> {
        unsafe {
            let mut vertex = None;
            device.CreateVertexShader(shader!("vs_main"), None, Some(&mut vertex))?;
            let pixel = |code: &[u8]| -> Result<ID3D11PixelShader> {
                let mut shader = None;
                device.CreatePixelShader(code, None, Some(&mut shader))?;
                Ok(shader.unwrap())
            };
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            let mut params = None;
            device.CreateBuffer(&desc, None, Some(&mut params))?;
            let desc = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            device.CreateSamplerState(&desc, Some(&mut sampler))?;
            let mut desc = D3D11_BLEND_DESC::default();
            desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device.CreateBlendState(&desc, Some(&mut blend))?;
            Ok(Self {
                vertex: vertex.unwrap(),
                copy: pixel(shader!("ps_copy"))?,
                down: pixel(shader!("ps_down"))?,
                up: pixel(shader!("ps_up"))?,
                glass: pixel(shader!("ps_glass"))?,
                params: params.unwrap(),
                sampler: sampler.unwrap(),
                blend: blend.unwrap(),
                device: device.clone(),
                context: context.clone(),
                chains: Vec::new(),
            })
        }
    }

    /// Fills the target with a part of `image`. `crop` is x, y, width, height,
    /// each from 0.0 to 1.0.
    pub fn copy(
        &self,
        image: &ID3D11ShaderResourceView,
        crop: [f32; 4],
        target: &ID3D11Texture2D,
        size: (u32, u32),
    ) -> Result<()> {
        let output = self.view(target)?;
        self.begin();
        let params = Params { crop, ..Default::default() };
        self.pass(&self.copy, image, &output, (0, 0, size.0, size.1), &params);
        self.end();
        Ok(())
    }

    /// Turns each region of `target` into glass.
    pub fn draw(
        &mut self,
        target: &ID3D11Texture2D,
        size: (u32, u32),
        regions: &[Region],
        style: Style,
    ) -> Result<()> {
        self.chains.truncate(regions.len());
        if regions.is_empty() {
            return Ok(());
        }
        let output = self.view(target)?;
        // Read every background first, so one region never blurs another.
        let mut areas = Vec::with_capacity(regions.len());
        for (i, region) in regions.iter().enumerate() {
            let area = padded(region, size);
            if let Some(area) = area {
                self.prepare(i, area.2, area.3)?;
                let source = D3D11_BOX {
                    left: area.0,
                    top: area.1,
                    front: 0,
                    right: area.0 + area.2,
                    bottom: area.1 + area.3,
                    back: 1,
                };
                let layer = &self.chains[i].layers[0];
                unsafe {
                    self.context.CopySubresourceRegion(
                        &layer.texture,
                        0,
                        0,
                        0,
                        0,
                        target,
                        0,
                        Some(&source),
                    )
                };
            } else if self.chains.len() == i {
                self.chains.push(Chain { layers: Vec::new() });
            }
            areas.push(area);
        }
        self.begin();
        for ((region, area), chain) in regions.iter().zip(areas).zip(&self.chains) {
            if let Some(area) = area {
                self.blur(chain, style.blur);
                self.shape(chain, region, area, style, &output, size);
            }
        }
        self.end();
        Ok(())
    }

    fn blur(&self, chain: &Chain, blur: f32) {
        let spread = 0.5 + blur.clamp(0.0, 1.0) * 1.5;
        let step = |shader, from: &Layer, to: &Layer| {
            let sampling = [0.5 / from.width as f32, 0.5 / from.height as f32, spread, 0.0];
            let params = Params { sampling, ..Default::default() };
            self.pass(shader, &from.input, &to.output, (0, 0, to.width, to.height), &params);
        };
        for i in 0..LEVELS {
            step(&self.down, &chain.layers[i], &chain.layers[i + 1]);
        }
        for i in (0..LEVELS).rev() {
            step(&self.up, &chain.layers[i + 1], &chain.layers[i]);
        }
    }

    fn shape(
        &self,
        chain: &Chain,
        region: &Region,
        area: (u32, u32, u32, u32),
        style: Style,
        output: &ID3D11RenderTargetView,
        size: (u32, u32),
    ) {
        let params = Params {
            region: [
                region.left as f32,
                region.top as f32,
                (region.right - region.left) as f32,
                (region.bottom - region.top) as f32,
            ],
            source: [area.0 as f32, area.1 as f32, area.2 as f32, area.3 as f32],
            look: [region.radius, style.tint, style.rim, style.refraction * 24.0],
            ..Default::default()
        };
        let left = region.left.clamp(0, size.0 as i32) as u32;
        let top = region.top.clamp(0, size.1 as i32) as u32;
        let right = region.right.clamp(0, size.0 as i32) as u32;
        let bottom = region.bottom.clamp(0, size.1 as i32) as u32;
        let area = (left, top, right - left, bottom - top);
        unsafe { self.context.OMSetBlendState(&self.blend, None, u32::MAX) };
        self.pass(&self.glass, &chain.layers[0].input, output, area, &params);
        unsafe { self.context.OMSetBlendState(None, None, u32::MAX) };
    }

    fn begin(&self) {
        let c = &self.context;
        unsafe {
            c.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.VSSetShader(&self.vertex, None);
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.params.clone())]));
        }
    }

    /// Lets go of the target, which the swap chain needs back.
    fn end(&self) {
        unsafe {
            self.context.OMSetRenderTargets(None, None);
            self.context.PSSetShaderResources(0, Some(&[None]));
        }
    }

    fn pass(
        &self,
        shader: &ID3D11PixelShader,
        input: &ID3D11ShaderResourceView,
        output: &ID3D11RenderTargetView,
        (x, y, width, height): (u32, u32, u32, u32),
        params: &Params,
    ) {
        let c = &self.context;
        unsafe {
            c.UpdateSubresource(&self.params, 0, None, (params as *const Params).cast(), 0, 0);
            // Unbind first: a texture cannot be input and output at once.
            c.PSSetShaderResources(0, Some(&[None]));
            c.OMSetRenderTargets(Some(&[Some(output.clone())]), None);
            c.PSSetShaderResources(0, Some(&[Some(input.clone())]));
            c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                TopLeftX: x as f32,
                TopLeftY: y as f32,
                Width: width as f32,
                Height: height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            }]));
            c.PSSetShader(shader, None);
            c.Draw(3, 0);
        }
    }

    fn view(&self, texture: &ID3D11Texture2D) -> Result<ID3D11RenderTargetView> {
        let mut view = None;
        unsafe { self.device.CreateRenderTargetView(texture, None, Some(&mut view))? };
        Ok(view.unwrap())
    }

    /// Makes sure region `i` has blur layers of the right size.
    fn prepare(&mut self, i: usize, width: u32, height: u32) -> Result<()> {
        let fits =
            |c: &Chain| c.layers.first().is_some_and(|l| (l.width, l.height) == (width, height));
        if self.chains.get(i).is_some_and(fits) {
            return Ok(());
        }
        let layers = (0..=LEVELS)
            .map(|level| self.layer((width >> level).max(1), (height >> level).max(1)))
            .collect::<Result<_>>()?;
        let chain = Chain { layers };
        if i < self.chains.len() {
            self.chains[i] = chain;
        } else {
            self.chains.push(chain);
        }
        Ok(())
    }

    fn layer(&self, width: u32, height: u32) -> Result<Layer> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
            ..Default::default()
        };
        unsafe {
            let mut texture = None;
            self.device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            let texture = texture.unwrap();
            let mut input = None;
            self.device.CreateShaderResourceView(&texture, None, Some(&mut input))?;
            let output = self.view(&texture)?;
            Ok(Layer { texture, input: input.unwrap(), output, width, height })
        }
    }
}

/// The region plus padding, cut to the target: x, y, width, height.
fn padded(region: &Region, size: (u32, u32)) -> Option<(u32, u32, u32, u32)> {
    let (width, height) = (size.0 as i32, size.1 as i32);
    let visible = region.left.max(0) < region.right.min(width)
        && region.top.max(0) < region.bottom.min(height);
    if !visible {
        return None;
    }
    let left = (region.left - PADDING).max(0);
    let top = (region.top - PADDING).max(0);
    let right = (region.right + PADDING).min(width);
    let bottom = (region.bottom + PADDING).min(height);
    Some((left as u32, top as u32, (right - left) as u32, (bottom - top) as u32))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (u32, u32) = (320, 200);

    fn region(left: i32, top: i32, right: i32, bottom: i32) -> Region {
        Region { left, top, right, bottom, radius: 12.0 }
    }

    #[test]
    fn padding_stays_inside_the_target() {
        assert_eq!(padded(&region(-50, 150, 400, 260), SIZE), Some((0, 102, 320, 98)));
        assert_eq!(padded(&region(100, 0, 200, 24), SIZE), Some((52, 0, 196, 72)));
    }

    #[test]
    fn regions_outside_the_target_are_skipped() {
        for r in [region(400, 0, 500, 50), region(0, -90, 50, -10), region(50, 50, 50, 80)] {
            assert_eq!(padded(&r, SIZE), None);
        }
    }

    /// Draws glass over a hard black/white edge and reads the pixels back.
    #[test]
    fn glass_blurs_inside_and_leaves_the_rest_alone() {
        let (device, context) = create_device(false).unwrap();
        let mut glass = Glass::new(&device, &context).unwrap();
        let row = |x: u32| if x < SIZE.0 / 2 { [0, 0, 0, 255] } else { [255, 255, 255, 255] };
        let pixels: Vec<u8> = (0..SIZE.1).flat_map(|_| (0..SIZE.0).flat_map(row)).collect();
        let target = glass.layer(SIZE.0, SIZE.1).unwrap().texture;
        let style = Style { tint: 0.0, rim: 0.0, ..Style::default() };
        let out = unsafe {
            context.UpdateSubresource(&target, 0, None, pixels.as_ptr().cast(), SIZE.0 * 4, 0);
            glass
                .draw(&target, SIZE, &[region(60, 60, 260, 140), region(900, 0, 950, 9)], style)
                .unwrap();
            read(&device, &context, &target)
        };
        let gray = |x: u32, y: u32| out[((y * SIZE.0 + x) * 4 + 1) as usize];
        assert_eq!((gray(158, 20), gray(162, 20)), (0, 255), "outside is untouched");
        assert!((60..200).contains(&gray(160, 100)), "the edge is soft: {}", gray(160, 100));
        assert!(gray(80, 100) < 40 && gray(240, 100) > 215, "far from the edge it is not");
    }

    unsafe fn read(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        texture: &ID3D11Texture2D,
    ) -> Vec<u8> {
        unsafe {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            desc.Usage = D3D11_USAGE_STAGING;
            desc.BindFlags = 0;
            desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
            let mut staging = None;
            device.CreateTexture2D(&desc, None, Some(&mut staging)).unwrap();
            let staging = staging.unwrap();
            context.CopyResource(&staging, texture);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            context.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut map)).unwrap();
            let mut out = Vec::new();
            for y in 0..desc.Height {
                let line = map.pData.cast::<u8>().add((y * map.RowPitch) as usize);
                out.extend_from_slice(std::slice::from_raw_parts(line, desc.Width as usize * 4));
            }
            context.Unmap(&staging, 0);
            out
        }
    }
}
