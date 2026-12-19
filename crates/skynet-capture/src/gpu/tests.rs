use super::*;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, D3D11_SUBRESOURCE_DATA, D3D11CreateDevice,
};
use windows::Win32::Graphics::Dxgi::IDXGIAdapter;

const BGRA: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;

fn warp_device() -> (ID3D11Device, ID3D11DeviceContext) {
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    // SAFETY: out pointers are valid; WARP is available on every Windows 10/11 system.
    unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_WARP,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .expect("WARP device should be created");
    (device.expect("device"), context.expect("context"))
}

fn source_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    pixels: &[u8],
) -> ID3D11Texture2D {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: BGRA,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: 0,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let init = D3D11_SUBRESOURCE_DATA {
        pSysMem: pixels.as_ptr().cast::<c_void>(),
        SysMemPitch: width * 4,
        SysMemSlicePitch: 0,
    };
    let mut texture: Option<ID3D11Texture2D> = None;
    // SAFETY: `pixels` holds `width * height * 4` bytes and outlives the upload.
    unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut texture)) }
        .expect("source texture");
    texture.expect("texture")
}

fn pixel(bgra: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let offset = ((y * width + x) * 4) as usize;
    [
        bgra[offset],
        bgra[offset + 1],
        bgra[offset + 2],
        bgra[offset + 3],
    ]
}

#[test]
fn gpu_downscale_preserves_orientation_channels_and_handles_fractional_ratios() {
    let (device, context) = warp_device();
    let mut scaler = GpuScaler::new(device.clone(), context).expect("GPU scaler");
    // 16x12 source: TL red, TR green, BL blue, BR white (BGRA bytes).
    let (width, height) = (16u32, 12u32);
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let top = y < height / 2;
            let left = x < width / 2;
            let bgra = match (left, top) {
                (true, true) => [0, 0, 255, 255],       // red
                (false, true) => [0, 255, 0, 255],      // green
                (true, false) => [255, 0, 0, 255],      // blue
                (false, false) => [255, 255, 255, 255], // white
            };
            pixels.extend_from_slice(&bgra);
        }
    }
    let source = source_texture(&device, width, height, &pixels);
    // 16x12 -> 10x8 (fractional 1.6x / 1.5x) exercises arbitrary render-target sizes.
    let (out_w, out_h) = (10u32, 8u32);
    let scaled = scaler
        .scale(&source, width, height, out_w, out_h, BGRA)
        .expect("scale");
    assert_eq!(scaled.len(), (out_w * out_h * 4) as usize);

    let near = |p: [u8; 4], expected: [u8; 4]| {
        p.iter()
            .zip(expected.iter())
            .all(|(a, b)| a.abs_diff(*b) <= 6)
    };
    let named = |name: &str, got: [u8; 4], want: [u8; 4]| {
        assert!(near(got, want), "{name}: got {got:?}, want ~{want:?}");
    };
    named("top-left", pixel(&scaled, out_w, 2, 1), [0, 0, 255, 255]);
    named("top-right", pixel(&scaled, out_w, 7, 1), [0, 255, 0, 255]);
    named("bottom-left", pixel(&scaled, out_w, 2, 6), [255, 0, 0, 255]);
    named(
        "bottom-right",
        pixel(&scaled, out_w, 7, 6),
        [255, 255, 255, 255],
    );
}

#[test]
#[ignore = "needs a real GPU"]
fn hardware_gpu_scaler_benchmark() {
    use std::time::Instant;
    use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    // SAFETY: standard D3D11 device creation with valid out pointers.
    unsafe {
        D3D11CreateDevice(
            None::<&IDXGIAdapter>,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
    }
    .expect("hardware device");
    let device = device.expect("device");
    let context = context.expect("context");
    let mut scaler = GpuScaler::new(device.clone(), context).expect("GPU scaler");
    let (width, height) = (1920u32, 1080u32);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for (i, px) in pixels.chunks_exact_mut(4).enumerate() {
        let x = (i as u32) % width;
        let y = (i as u32) / width;
        px[0] = (x & 0xFF) as u8;
        px[1] = (y & 0xFF) as u8;
        px[2] = ((x + y) & 0xFF) as u8;
        px[3] = 255;
    }
    let source = source_texture(&device, width, height, &pixels);
    let mut timings = Vec::new();
    for iteration in 0..30 {
        let started = Instant::now();
        let scaled = scaler
            .scale(&source, width, height, 1280, 720, BGRA)
            .expect("scale");
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(scaled.len(), 1280 * 720 * 4);
        if iteration >= 3 {
            timings.push(ms);
        }
    }
    timings.sort_by(f64::total_cmp);
    println!(
        "hardware 1920x1080 -> 1280x720 scale: min {:.2} ms, median {:.2} ms, max {:.2} ms",
        timings[0],
        timings[timings.len() / 2],
        timings[timings.len() - 1]
    );
}

#[test]
fn gpu_downscale_rejects_growing_or_empty_targets() {
    let (device, context) = warp_device();
    let mut scaler = GpuScaler::new(device.clone(), context).expect("GPU scaler");
    let pixels = vec![0u8; 8 * 8 * 4];
    let source = source_texture(&device, 8, 8, &pixels);
    for (w, h) in [(0, 4), (4, 0), (9, 4), (4, 9)] {
        assert!(matches!(
            scaler.scale(&source, 8, 8, w, h, BGRA),
            Err(CaptureError::InvalidFrame(_))
        ));
    }
    // Only BGRA8 is interpreted correctly; any other format falls back to the CPU path.
    assert!(matches!(
        scaler.scale(&source, 8, 8, 4, 4, DXGI_FORMAT(28)),
        Err(CaptureError::Platform(_))
    ));
}
