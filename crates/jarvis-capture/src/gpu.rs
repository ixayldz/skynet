//! GPU downscale on the capture thread (`docs/05-WINDOWS-PLATFORM.md` §1, T4.4).
//!
//! A fullscreen triangle with a four-tap bilinear pixel shader samples the captured
//! texture and renders it into a smaller render target; the result is copied into a
//! staging texture and read back at the reduced size. Shaders are compiled once per
//! process from the small HLSL source below; any failure lets the caller fall back to
//! the CPU downscale path.

use std::ffi::c_void;
use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D::Fxc::{D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile};
use windows::Win32::Graphics::Direct3D::{
    D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob, ID3DInclude,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_COMPARISON_NEVER,
    D3D11_CPU_ACCESS_READ, D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SAMPLER_DESC, D3D11_TEXTURE_ADDRESS_CLAMP,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIEWPORT,
    ID3D11ClassLinkage, ID3D11DepthStencilView, ID3D11Device, ID3D11DeviceContext,
    ID3D11PixelShader, ID3D11RenderTargetView, ID3D11SamplerState, ID3D11ShaderResourceView,
    ID3D11Texture2D, ID3D11VertexShader,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
};
use windows::core::PCSTR;

use crate::error::CaptureError;

const SHADER_SOURCE: &str = r"
Texture2D src_tex : register(t0);
SamplerState src_sampler : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv : TEXCOORD0;
};

VSOut VSMain(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    o.uv = uv;
    return o;
}

float4 PSMain(VSOut input) : SV_Target {
    float2 uv = input.uv;
    float2 dx = ddx(uv) * 0.25;
    float2 dy = ddy(uv) * 0.25;
    float4 color = src_tex.Sample(src_sampler, uv + float2(-dx.x, -dy.y));
    color += src_tex.Sample(src_sampler, uv + float2(dx.x, -dy.y));
    color += src_tex.Sample(src_sampler, uv + float2(-dx.x, dy.y));
    color += src_tex.Sample(src_sampler, uv + float2(dx.x, dy.y));
    return color * 0.25;
}
";

const VS_ENTRY: &[u8] = b"VSMain\0";
const PS_ENTRY: &[u8] = b"PSMain\0";
const VS_TARGET: &[u8] = b"vs_4_0\0";
const PS_TARGET: &[u8] = b"ps_4_0\0";

struct Shaders {
    vertex: Vec<u8>,
    pixel: Vec<u8>,
}

fn shader_bytecode() -> Result<&'static Shaders, CaptureError> {
    static SHADERS: OnceLock<Result<Shaders, String>> = OnceLock::new();
    SHADERS
        .get_or_init(|| {
            let vertex = compile_shader(VS_ENTRY, VS_TARGET)?;
            let pixel = compile_shader(PS_ENTRY, PS_TARGET)?;
            Ok(Shaders { vertex, pixel })
        })
        .as_ref()
        .map_err(|message| CaptureError::Platform(format!("GPU downscale shader: {message}")))
}

fn compile_shader(entry: &'static [u8], target: &'static [u8]) -> Result<Vec<u8>, String> {
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: `SHADER_SOURCE` is a valid UTF-8 buffer that outlives the call; the entry
    // point and target are null-terminated static strings; the out pointers are valid.
    let result = unsafe {
        D3DCompile(
            SHADER_SOURCE.as_ptr().cast::<c_void>(),
            SHADER_SOURCE.len(),
            PCSTR::null(),
            None,
            None::<&ID3DInclude>,
            PCSTR::from_raw(entry.as_ptr()),
            PCSTR::from_raw(target.as_ptr()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut blob,
            Some(&mut errors),
        )
    };
    if let Err(err) = result {
        let detail = errors
            .as_ref()
            .map(blob_text)
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| CaptureError::hresult(&err));
        return Err(detail);
    }
    let blob = blob.ok_or_else(|| "the shader compiler returned no bytecode".to_owned())?;
    // SAFETY: `blob` is a live ID3DBlob until this function returns; the pointer and size
    // returned by D3DCompile describe its bytecode buffer.
    let bytes = unsafe {
        let pointer = blob.GetBufferPointer().cast::<u8>();
        let size = blob.GetBufferSize();
        if pointer.is_null() || size == 0 {
            return Err("the shader compiler returned empty bytecode".to_owned());
        }
        std::slice::from_raw_parts(pointer, size).to_vec()
    };
    Ok(bytes)
}

fn blob_text(blob: &ID3DBlob) -> String {
    // SAFETY: the error blob from D3DCompile is a valid UTF-8/ASCII message buffer.
    unsafe {
        let pointer = blob.GetBufferPointer().cast::<u8>();
        let size = blob.GetBufferSize();
        if pointer.is_null() || size == 0 {
            return String::new();
        }
        String::from_utf8_lossy(std::slice::from_raw_parts(pointer, size))
            .trim()
            .to_owned()
    }
}

struct SourceTexture {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    texture: ID3D11Texture2D,
    view: ID3D11ShaderResourceView,
}

struct TargetTextures {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    render_target: ID3D11Texture2D,
    render_view: ID3D11RenderTargetView,
    staging: ID3D11Texture2D,
}

/// Renders captured textures into smaller render targets on the D3D11 device.
///
/// Must be created and used on the thread that owns the device context.
pub(crate) struct GpuScaler {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    vertex_shader: ID3D11VertexShader,
    pixel_shader: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    source: Option<SourceTexture>,
    target: Option<TargetTextures>,
}

fn gpu_err(context: &str) -> impl Fn(windows::core::Error) -> CaptureError + '_ {
    move |err| CaptureError::Platform(format!("{context}: {}", CaptureError::hresult(&err)))
}

impl GpuScaler {
    pub(crate) fn new(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
    ) -> Result<Self, CaptureError> {
        let shaders = shader_bytecode()?;
        let mut vertex_shader: Option<ID3D11VertexShader> = None;
        // SAFETY: bytecode was produced by D3DCompile for this shader model; the out
        // pointer receives a live shader on the live device.
        unsafe {
            device.CreateVertexShader(
                &shaders.vertex,
                None::<&ID3D11ClassLinkage>,
                Some(&mut vertex_shader),
            )
        }
        .map_err(gpu_err("create GPU downscale vertex shader"))?;
        let mut pixel_shader: Option<ID3D11PixelShader> = None;
        // SAFETY: same as above for the pixel shader.
        unsafe {
            device.CreatePixelShader(
                &shaders.pixel,
                None::<&ID3D11ClassLinkage>,
                Some(&mut pixel_shader),
            )
        }
        .map_err(gpu_err("create GPU downscale pixel shader"))?;
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let mut sampler: Option<ID3D11SamplerState> = None;
        // SAFETY: `sampler_desc` is a fully initialized descriptor on the stacking frame.
        unsafe { device.CreateSamplerState(&sampler_desc, Some(&mut sampler)) }
            .map_err(gpu_err("create GPU downscale sampler"))?;
        Ok(Self {
            device,
            context,
            vertex_shader: vertex_shader
                .ok_or_else(|| CaptureError::Platform("no vertex shader returned".to_owned()))?,
            pixel_shader: pixel_shader
                .ok_or_else(|| CaptureError::Platform("no pixel shader returned".to_owned()))?,
            sampler: sampler
                .ok_or_else(|| CaptureError::Platform("no sampler state returned".to_owned()))?,
            source: None,
            target: None,
        })
    }

    /// Downscales `source` to `out_width`×`out_height` and returns packed BGRA pixels.
    ///
    /// Only `DXGI_FORMAT_B8G8R8A8_UNORM` (the format WGC produces for
    /// `B8G8R8A8UIntNormalized`) is accepted: the shader render keeps the
    /// red/green/blue channel order, and the output is read back at the reduced size.
    pub(crate) fn scale(
        &mut self,
        source: &ID3D11Texture2D,
        source_width: u32,
        source_height: u32,
        out_width: u32,
        out_height: u32,
        format: DXGI_FORMAT,
    ) -> Result<Vec<u8>, CaptureError> {
        if out_width == 0
            || out_height == 0
            || out_width > source_width
            || out_height > source_height
        {
            return Err(CaptureError::InvalidFrame(format!(
                "cannot GPU-downscale {source_width}x{source_height} to {out_width}x{out_height}"
            )));
        }
        if format != DXGI_FORMAT_B8G8R8A8_UNORM {
            return Err(CaptureError::Platform(format!(
                "GPU downscale does not support DXGI format {}",
                format.0
            )));
        }
        let source_cache = ensure_source(
            &self.device,
            &mut self.source,
            source_width,
            source_height,
            format,
        )?;
        let target = ensure_target(
            &self.device,
            &mut self.target,
            out_width,
            out_height,
            format,
        )?;
        // SAFETY: both textures are live on this device and have matching dimensions and
        // format (enforced by the caches above).
        unsafe { self.context.CopyResource(&source_cache.texture, source) };

        let viewports = [D3D11_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: out_width as f32,
            Height: out_height as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }];
        let srv = [Some(source_cache.view.clone())];
        let targets = [Some(target.render_view.clone())];
        let samplers = [Some(self.sampler.clone())];
        // SAFETY: all objects are live and created on this device; the pipeline state is
        // set completely before the draw; the source/target sizes match the viewport.
        unsafe {
            self.context
                .OMSetRenderTargets(Some(&targets), None::<&ID3D11DepthStencilView>);
            self.context.RSSetViewports(Some(&viewports));
            self.context
                .IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            self.context.VSSetShader(&self.vertex_shader, None);
            self.context.PSSetShader(&self.pixel_shader, None);
            self.context.PSSetShaderResources(0, Some(&srv));
            self.context.PSSetSamplers(0, Some(&samplers));
            self.context.Draw(3, 0);
            // Unbind before the render target is copied so D3D11 never sees a bound output.
            let null_srv: [Option<ID3D11ShaderResourceView>; 1] = [None];
            self.context.PSSetShaderResources(0, Some(&null_srv));
            self.context.OMSetRenderTargets(
                None::<&[Option<ID3D11RenderTargetView>]>,
                None::<&ID3D11DepthStencilView>,
            );
            self.context
                .CopyResource(&target.staging, &target.render_target);
        }

        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: `staging` is a staging texture created with CPU read access.
        unsafe {
            self.context
                .Map(&target.staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(gpu_err("map GPU downscale staging texture"))?;
        // SAFETY: `mapped` describes the staging texture mapped just above, which is
        // `out_width`×`out_height` and stays mapped until the Unmap below.
        let copy_result = unsafe { copy_mapped_rows(&mapped, out_width, out_height) };
        // SAFETY: balances the successful Map call above; exactly one Unmap per Map.
        unsafe { self.context.Unmap(&target.staging, 0) };
        copy_result
    }
}

fn create_texture(
    device: &ID3D11Device,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
    bind_flags: u32,
    cpu_access: u32,
) -> Result<ID3D11Texture2D, CaptureError> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: width,
        Height: height,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        Usage: usage,
        BindFlags: bind_flags,
        CPUAccessFlags: cpu_access,
        MiscFlags: 0,
    };
    let mut texture: Option<ID3D11Texture2D> = None;
    // SAFETY: `desc` is a valid descriptor and the out pointer is valid.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture)) }
        .map_err(gpu_err("create GPU downscale texture"))?;
    texture.ok_or_else(|| CaptureError::Platform("no GPU downscale texture returned".to_owned()))
}

fn create_shader_resource_view(
    device: &ID3D11Device,
    texture: &ID3D11Texture2D,
) -> Result<ID3D11ShaderResourceView, CaptureError> {
    let mut view: Option<ID3D11ShaderResourceView> = None;
    // SAFETY: `texture` is a live texture on this device; `view` is a valid out pointer.
    unsafe { device.CreateShaderResourceView(texture, None, Some(&mut view)) }
        .map_err(gpu_err("create GPU downscale source view"))?;
    view.ok_or_else(|| CaptureError::Platform("no source view returned".to_owned()))
}

fn ensure_source<'a>(
    device: &ID3D11Device,
    slot: &'a mut Option<SourceTexture>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<&'a mut SourceTexture, CaptureError> {
    let matches = slot.as_ref().is_some_and(|source| {
        source.width == width && source.height == height && source.format == format
    });
    if !matches {
        let texture = create_texture(
            device,
            width,
            height,
            format,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_SHADER_RESOURCE.0 as u32,
            0,
        )?;
        let view = create_shader_resource_view(device, &texture)?;
        *slot = Some(SourceTexture {
            width,
            height,
            format,
            texture,
            view,
        });
    }
    slot.as_mut()
        .ok_or_else(|| CaptureError::Platform("GPU downscale source missing".to_owned()))
}

fn ensure_target<'a>(
    device: &ID3D11Device,
    slot: &'a mut Option<TargetTextures>,
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
) -> Result<&'a mut TargetTextures, CaptureError> {
    let matches = slot.as_ref().is_some_and(|target| {
        target.width == width && target.height == height && target.format == format
    });
    if !matches {
        let render_target = create_texture(
            device,
            width,
            height,
            format,
            D3D11_USAGE_DEFAULT,
            D3D11_BIND_RENDER_TARGET.0 as u32,
            0,
        )?;
        let mut render_view: Option<ID3D11RenderTargetView> = None;
        // SAFETY: `render_target` is live with render-target bind flag.
        unsafe { device.CreateRenderTargetView(&render_target, None, Some(&mut render_view)) }
            .map_err(gpu_err("create GPU downscale render target view"))?;
        let render_view = render_view
            .ok_or_else(|| CaptureError::Platform("no render target view returned".to_owned()))?;
        let staging = create_texture(
            device,
            width,
            height,
            format,
            D3D11_USAGE_STAGING,
            0,
            D3D11_CPU_ACCESS_READ.0 as u32,
        )?;
        *slot = Some(TargetTextures {
            width,
            height,
            format,
            render_target,
            render_view,
            staging,
        });
    }
    slot.as_mut()
        .ok_or_else(|| CaptureError::Platform("GPU downscale target missing".to_owned()))
}

/// Copies tightly packed rows out of a mapped staging texture.
///
/// # Safety
/// `mapped.pData` must point to `height` rows of `mapped.RowPitch` readable bytes (a
/// successfully mapped subresource of at least `height` rows that stays mapped for the
/// duration of the call).
pub(crate) unsafe fn copy_mapped_rows(
    mapped: &D3D11_MAPPED_SUBRESOURCE,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, CaptureError> {
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or_else(|| CaptureError::Platform("frame row size overflow".to_owned()))?;
    let pitch = mapped.RowPitch as usize;
    if mapped.pData.is_null() || pitch < row_bytes {
        return Err(CaptureError::Platform(
            "mapped texture has an unexpected row layout".to_owned(),
        ));
    }
    let total = row_bytes
        .checked_mul(height as usize)
        .ok_or_else(|| CaptureError::Platform("frame size overflow".to_owned()))?;
    let mut bgra = Vec::with_capacity(total);
    // SAFETY: the mapped region holds `height` rows of `pitch` bytes; each row slice
    // stays within the mapped source row.
    unsafe {
        let src = mapped.pData.cast::<u8>();
        for y in 0..height as usize {
            let row = std::slice::from_raw_parts(src.add(y * pitch), row_bytes);
            bgra.extend_from_slice(row);
        }
    }
    Ok(bgra)
}

#[cfg(test)]
mod tests;
