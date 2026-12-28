//! Compiles the shaders with the compiler that ships with Windows.

use std::path::Path;

use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::core::{PCSTR, s};

fn main() {
    let path = "src/glass.hlsl";
    println!("cargo:rerun-if-changed={path}");
    let source = std::fs::read(path).unwrap();
    let out = std::env::var("OUT_DIR").unwrap();
    for (entry, target) in [
        ("vs_main", s!("vs_4_0")),
        ("ps_copy", s!("ps_4_0")),
        ("ps_down", s!("ps_4_0")),
        ("ps_up", s!("ps_4_0")),
        ("ps_glass", s!("ps_4_0")),
    ] {
        let code = compile(&source, entry, target);
        std::fs::write(Path::new(&out).join(format!("{entry}.cso")), code).unwrap();
    }
}

fn compile(source: &[u8], entry: &str, target: PCSTR) -> Vec<u8> {
    let name = format!("{entry}\0");
    let (mut code, mut errors) = (None, None);
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("glass.hlsl"),
            None,
            None,
            PCSTR(name.as_ptr()),
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    let bytes = |blob: &windows::Win32::Graphics::Direct3D::ID3DBlob| unsafe {
        std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
            .to_vec()
    };
    if result.is_err() {
        let text = errors.as_ref().map(bytes).unwrap_or_default();
        panic!("{entry}: {}", String::from_utf8_lossy(&text));
    }
    bytes(&code.unwrap())
}
