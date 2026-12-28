use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP,
};
use windows::Win32::Graphics::Direct3D11::*;
use windows::core::{Interface, Result};

/// The GPU, or Windows' software renderer on systems without a usable one.
/// `video` asks for hardware decoding, which only a GPU offers.
pub fn create_device(video: bool) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let bgra = D3D11_CREATE_DEVICE_BGRA_SUPPORT;
    if video
        && let Ok(created) =
            create(D3D_DRIVER_TYPE_HARDWARE, bgra | D3D11_CREATE_DEVICE_VIDEO_SUPPORT)
    {
        // Media Foundation uses the device from its own threads.
        let _ = unsafe { created.1.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true) };
        return Ok(created);
    }
    create(D3D_DRIVER_TYPE_HARDWARE, bgra).or_else(|_| create(D3D_DRIVER_TYPE_WARP, bgra))
}

fn create(
    driver: D3D_DRIVER_TYPE,
    flags: D3D11_CREATE_DEVICE_FLAG,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let (mut device, mut context) = (None, None);
    unsafe {
        D3D11CreateDevice(
            None,
            driver,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )?;
    }
    Ok((device.unwrap(), context.unwrap()))
}
