//! Scales a decoded NV12 frame and converts it to RGB on the GPU's video
//! processor, straight into the swap chain.

use std::mem::ManuallyDrop;

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::core::{Interface, Result};

use crate::gfx::Gfx;
use crate::picture::cover;

pub struct VideoPipeline {
    device: ID3D11VideoDevice,
    context: ID3D11VideoContext1,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
}

impl VideoPipeline {
    pub fn new(
        gfx: &Gfx,
        native: &IMFMediaType,
        size: (u32, u32),
        rotation: u32,
        screen: (u32, u32),
    ) -> Result<Self> {
        let device: ID3D11VideoDevice = gfx.device.cast()?;
        let context: ID3D11VideoContext1 = gfx.context.cast()?;
        let color_space = color_space(native, size.1);
        let (enumerator, processor) = create(&device, size, screen)?;
        let pipeline = Self { device, context, enumerator, processor };
        pipeline.configure(size, rotation, screen, color_space);
        Ok(pipeline)
    }

    fn configure(
        &self,
        size: (u32, u32),
        rotation: u32,
        screen: (u32, u32),
        color_space: DXGI_COLOR_SPACE_TYPE,
    ) {
        // The part to show is chosen before turning.
        let (rotation, goal) = match rotation {
            90 => (D3D11_VIDEO_PROCESSOR_ROTATION_90, (screen.1, screen.0)),
            180 => (D3D11_VIDEO_PROCESSOR_ROTATION_180, screen),
            270 => (D3D11_VIDEO_PROCESSOR_ROTATION_270, (screen.1, screen.0)),
            _ => (D3D11_VIDEO_PROCESSOR_ROTATION_IDENTITY, screen),
        };
        let source = cover(size, goal);
        let source = RECT {
            left: source.x as i32,
            top: source.y as i32,
            right: (source.x + source.width) as i32,
            bottom: (source.y + source.height) as i32,
        };
        let screen = RECT { left: 0, top: 0, right: screen.0 as i32, bottom: screen.1 as i32 };
        let (c, p) = (&self.context, &self.processor);
        unsafe {
            c.VideoProcessorSetStreamFrameFormat(p, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            // Keeps the driver from adding its own "enhancements".
            c.VideoProcessorSetStreamAutoProcessingMode(p, 0, false);
            c.VideoProcessorSetStreamRotation(p, 0, true, rotation);
            c.VideoProcessorSetStreamSourceRect(p, 0, true, Some(&source));
            c.VideoProcessorSetStreamDestRect(p, 0, true, Some(&screen));
            c.VideoProcessorSetStreamColorSpace1(p, 0, color_space);
            c.VideoProcessorSetOutputColorSpace1(p, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        }
    }

    pub fn draw(&self, sample: &IMFSample, target: &ID3D11Texture2D) -> Result<()> {
        unsafe {
            // Fails if the frame was decoded in software, which we do not support.
            let buffer: IMFDXGIBuffer = sample.GetBufferByIndex(0)?.cast()?;
            let mut raw = std::ptr::null_mut();
            buffer.GetResource(&ID3D11Texture2D::IID, &mut raw)?;
            let texture = ID3D11Texture2D::from_raw(raw);

            let mut input_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            input_desc.Anonymous.Texture2D =
                D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: buffer.GetSubresourceIndex()? };
            let mut input = None;
            self.device.CreateVideoProcessorInputView(
                &texture,
                &self.enumerator,
                &input_desc,
                Some(&mut input),
            )?;

            let output_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                ..Default::default()
            };
            let mut output = None;
            self.device.CreateVideoProcessorOutputView(
                target,
                &self.enumerator,
                &output_desc,
                Some(&mut output),
            )?;

            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(input),
                ..Default::default()
            };
            let result = self.context.VideoProcessorBlt(
                &self.processor,
                output.as_ref(),
                0,
                std::slice::from_ref(&stream),
            );
            // The struct does not release its view by itself.
            ManuallyDrop::drop(&mut stream.pInputSurface);
            result
        }
    }
}

fn create(
    device: &ID3D11VideoDevice,
    size: (u32, u32),
    screen: (u32, u32),
) -> Result<(ID3D11VideoProcessorEnumerator, ID3D11VideoProcessor)> {
    let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
    let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
        InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
        InputFrameRate: rate,
        InputWidth: size.0,
        InputHeight: size.1,
        OutputFrameRate: rate,
        OutputWidth: screen.0,
        OutputHeight: screen.1,
        Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
    };
    unsafe {
        let enumerator = device.CreateVideoProcessorEnumerator(&desc)?;
        let processor = device.CreateVideoProcessor(&enumerator, 0)?;
        Ok((enumerator, processor))
    }
}

fn color_space(native: &IMFMediaType, height: u32) -> DXGI_COLOR_SPACE_TYPE {
    let read = |key| unsafe { native.GetUINT32(key) }.ok().map(|v| v as i32);
    if read(&MF_MT_VIDEO_NOMINAL_RANGE) == Some(MFNominalRange_0_255.0) {
        return DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709;
    }
    // Untagged files follow the usual convention: standard definition is BT.601.
    let bt601 = match read(&MF_MT_YUV_MATRIX) {
        Some(matrix) if matrix != MFVideoTransferMatrix_Unknown.0 => {
            matrix == MFVideoTransferMatrix_BT601.0
        }
        _ => height <= 576,
    };
    if bt601 {
        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P601
    } else {
        DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709
    }
}
