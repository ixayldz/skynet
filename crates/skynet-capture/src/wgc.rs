//! Windows.Graphics.Capture session backed by Direct3D 11 and CPU staging copies.
//!
//! All COM/WinRT objects are created and used on the dedicated capture thread that owns
//! [`PlatformCapture`]; the `FrameArrived` handler only posts a wake-up event.

use std::ffi::c_void;
use std::mem::size_of;
use std::time::Instant;

use tokio::sync::mpsc;
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Foundation::{HMODULE, HWND, POINT, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device,
    ID3D11DeviceContext, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowRect, IsWindow};
use windows::core::{IInspectable, Interface, factory};

use crate::error::CaptureError;
use crate::gpu::{GpuScaler, copy_mapped_rows};
use crate::process::{RawFrame, fit_max_edge};
use crate::{CaptureTarget, DriverEvent};

const FRAME_BUFFERS: i32 = 2;

/// Owns the RoInitialize call for the dedicated capture thread.
struct WinRtApartment;

impl WinRtApartment {
    fn init() -> Result<Self, CaptureError> {
        // SAFETY: called once on the dedicated capture thread before any WinRT object is
        // created; Drop calls RoUninitialize on the same thread.
        unsafe { RoInitialize(RO_INIT_MULTITHREADED) }
            .map_err(|err| CaptureError::WinRt(CaptureError::hresult(&err)))?;
        Ok(Self)
    }
}

impl Drop for WinRtApartment {
    fn drop(&mut self) {
        // SAFETY: balances the successful RoInitialize in `init` on this thread.
        unsafe { RoUninitialize() };
    }
}

enum ResolvedTarget {
    Monitor { origin_x: i32, origin_y: i32 },
    Window { hwnd: HWND },
}

struct StagingTexture {
    width: u32,
    height: u32,
    format: DXGI_FORMAT,
    texture: ID3D11Texture2D,
}

/// One grabbed frame plus the time spent grabbing it.
pub(crate) enum Grab {
    Ready { raw: RawFrame, grab_ms: f64 },
    NotReady,
}

/// Live Windows.Graphics.Capture session. Must be created and used on one thread.
pub(crate) struct PlatformCapture {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    winrt_device: IDirect3DDevice,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    _item: GraphicsCaptureItem,
    frame_arrived_token: i64,
    pool_size: SizeInt32,
    staging: Option<StagingTexture>,
    max_edge: u32,
    /// GPU downscale pipeline, built in `new` when the pool needs downscaling and
    /// rebuilt lazily if a later frame has a different size.
    scaler: Option<GpuScaler>,
    /// Set after a GPU setup or draw failure so later frames use the CPU path.
    gpu_failed: bool,
    target: ResolvedTarget,
    // Declared last so WinRT is uninitialized after every COM object above is released.
    _apartment: WinRtApartment,
}

fn platform_err(context: &str) -> impl Fn(windows::core::Error) -> CaptureError + '_ {
    move |err| CaptureError::Platform(format!("{context}: {}", CaptureError::hresult(&err)))
}

impl PlatformCapture {
    pub(crate) fn new(
        target: CaptureTarget,
        event_tx: mpsc::Sender<DriverEvent>,
        max_edge: u32,
    ) -> Result<Self, CaptureError> {
        let apartment = WinRtApartment::init()?;
        let (resolved, item) = create_item(target)?;
        let (device, context) = create_d3d_device()?;
        let dxgi_device: IDXGIDevice = device.cast().map_err(platform_err("dxgi device"))?;
        // SAFETY: `dxgi_device` is a live DXGI device created above.
        let winrt_device: IDirect3DDevice =
            unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi_device) }
                .and_then(|inspectable| inspectable.cast())
                .map_err(platform_err("WinRT Direct3D device"))?;

        let pool_size = item.Size().map_err(platform_err("capture item size"))?;
        if pool_size.Width <= 0 || pool_size.Height <= 0 {
            return Err(CaptureError::Platform(
                "capture target has no visible area".to_owned(),
            ));
        }
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            FRAME_BUFFERS,
            pool_size,
        )
        .map_err(platform_err("frame pool"))?;

        let handler = TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |_sender, _args| {
                // Only wake the capture thread; the frame is fetched there.
                let _ = event_tx.try_send(DriverEvent::FrameArrived);
                Ok(())
            },
        );
        let frame_arrived_token = pool
            .FrameArrived(&handler)
            .map_err(platform_err("frame arrived handler"))?;

        let session = pool
            .CreateCaptureSession(&item)
            .map_err(platform_err("capture session"))?;
        session
            .SetIsCursorCaptureEnabled(false)
            .map_err(platform_err("cursor capture setting"))?;
        // Windows 11 only; on Windows 10 the yellow capture border stays (fails with E_NOINTERFACE).
        let _ = session.SetIsBorderRequired(false);
        session
            .StartCapture()
            .map_err(platform_err("start capture"))?;

        // Build the downscale pipeline up front (compiles the shaders once per process)
        // so the first captured frame does not pay for it.
        let (out_width, out_height) =
            fit_max_edge(pool_size.Width as u32, pool_size.Height as u32, max_edge);
        let mut scaler = None;
        let mut gpu_failed = false;
        if (out_width, out_height) != (pool_size.Width as u32, pool_size.Height as u32) {
            match GpuScaler::new(device.clone(), context.clone()) {
                Ok(ready) => scaler = Some(ready),
                Err(err) => {
                    tracing::debug!(
                        error = %err,
                        "GPU downscale unavailable; using CPU downscale"
                    );
                    gpu_failed = true;
                }
            }
        }

        tracing::debug!(
            target = ?target,
            width = pool_size.Width,
            height = pool_size.Height,
            gpu_downscale = scaler.is_some(),
            "screen capture session started"
        );
        Ok(Self {
            device,
            context,
            winrt_device,
            pool,
            session,
            _item: item,
            frame_arrived_token,
            pool_size,
            staging: None,
            max_edge,
            scaler,
            gpu_failed,
            target: resolved,
            _apartment: apartment,
        })
    }

    /// Copies the newest ready frame, if any. Older ready frames are released uncopied.
    pub(crate) fn grab(&mut self) -> Result<Grab, CaptureError> {
        let started = Instant::now();
        let mut newest: Option<Direct3D11CaptureFrame> = None;
        // The pool holds at most FRAME_BUFFERS frames, so this loop is short.
        while let Ok(frame) = self.pool.TryGetNextFrame() {
            if let Some(older) = newest.replace(frame) {
                let _ = older.Close();
            }
        }
        let Some(frame) = newest else {
            return Ok(Grab::NotReady);
        };
        let copied = self.copy_frame(&frame);
        let _ = frame.Close();
        let raw = match copied? {
            Some(raw) => raw,
            None => return Ok(Grab::NotReady),
        };
        Ok(Grab::Ready {
            raw,
            grab_ms: started.elapsed().as_secs_f64() * 1000.0,
        })
    }

    /// Copies the frame texture into CPU memory through a staging texture.
    ///
    /// Returns `Ok(None)` when the pool had to be recreated at a new size and the caller
    /// should wait for the next frame.
    fn copy_frame(
        &mut self,
        frame: &Direct3D11CaptureFrame,
    ) -> Result<Option<RawFrame>, CaptureError> {
        let content = frame
            .ContentSize()
            .map_err(platform_err("frame content size"))?;
        if content.Width != self.pool_size.Width || content.Height != self.pool_size.Height {
            if content.Width <= 0 || content.Height <= 0 {
                return Ok(None);
            }
            self.pool
                .Recreate(
                    &self.winrt_device,
                    DirectXPixelFormat::B8G8R8A8UIntNormalized,
                    FRAME_BUFFERS,
                    content,
                )
                .map_err(platform_err("recreate frame pool"))?;
            self.pool_size = content;
            self.staging = None;
            return Ok(None);
        }

        // SAFETY: `frame` is a live frame owned by this call; the returned surface and
        // the DXGI interface are released when they go out of scope.
        let texture: ID3D11Texture2D = unsafe {
            let surface = frame.Surface().map_err(platform_err("frame surface"))?;
            let access: IDirect3DDxgiInterfaceAccess = surface
                .cast()
                .map_err(platform_err("DXGI surface access"))?;
            access.GetInterface().map_err(platform_err("frame texture"))
        }?;

        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `texture` is a live Direct3D texture and `desc` is a valid out pointer.
        unsafe { texture.GetDesc(&mut desc) };
        if desc.Width == 0 || desc.Height == 0 {
            return Ok(None);
        }
        let (out_width, out_height) = fit_max_edge(desc.Width, desc.Height, self.max_edge);
        if (out_width, out_height) != (desc.Width, desc.Height) {
            if let Some(raw) = self.gpu_downscale(
                &texture,
                desc.Width,
                desc.Height,
                out_width,
                out_height,
                desc.Format,
            ) {
                return Ok(Some(raw));
            }
        }
        let staging = self.ensure_staging(desc.Width, desc.Height, desc.Format)?;
        // SAFETY: both textures are live on this thread and have matching dimensions/format.
        unsafe { self.context.CopyResource(&staging, &texture) };

        let mut mapped = windows::Win32::Graphics::Direct3D11::D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: `staging` is a staging texture; `mapped` is a valid out pointer.
        unsafe {
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        }
        .map_err(platform_err("map staging texture"))?;
        // SAFETY: `mapped` describes the full-size staging texture mapped just above
        // (`desc.Width`×`desc.Height`), which stays mapped until the Unmap below.
        let copy_result = unsafe { copy_mapped_rows(&mapped, desc.Width, desc.Height) };
        // SAFETY: balances the successful Map call above; every path unmaps exactly once.
        unsafe { self.context.Unmap(&staging, 0) };
        let bgra = copy_result?;
        let (origin_x, origin_y) = self.origin();
        Ok(Some(RawFrame {
            width: desc.Width,
            height: desc.Height,
            source_width: desc.Width,
            source_height: desc.Height,
            bgra,
            origin_x,
            origin_y,
        }))
    }

    /// Downscales the frame texture on the GPU, returning `None` when the scaler is
    /// unavailable or fails (the caller then copies the full texture and the CPU
    /// pipeline downscales it instead).
    #[allow(clippy::too_many_arguments)]
    fn gpu_downscale(
        &mut self,
        texture: &ID3D11Texture2D,
        source_width: u32,
        source_height: u32,
        out_width: u32,
        out_height: u32,
        format: DXGI_FORMAT,
    ) -> Option<RawFrame> {
        if self.gpu_failed {
            return None;
        }
        if self.scaler.is_none() {
            match GpuScaler::new(self.device.clone(), self.context.clone()) {
                Ok(scaler) => self.scaler = Some(scaler),
                Err(err) => {
                    tracing::debug!(
                        error = %err,
                        "GPU downscale unavailable; falling back to CPU downscale"
                    );
                    self.gpu_failed = true;
                    return None;
                }
            }
        }
        let scaler = self.scaler.as_mut()?;
        match scaler.scale(
            texture,
            source_width,
            source_height,
            out_width,
            out_height,
            format,
        ) {
            Ok(bgra) => {
                let (origin_x, origin_y) = self.origin();
                Some(RawFrame {
                    width: out_width,
                    height: out_height,
                    source_width,
                    source_height,
                    bgra,
                    origin_x,
                    origin_y,
                })
            }
            Err(err) => {
                tracing::debug!(
                    error = %err,
                    "GPU downscale failed; falling back to CPU downscale"
                );
                self.scaler = None;
                self.gpu_failed = true;
                None
            }
        }
    }

    fn ensure_staging(
        &mut self,
        width: u32,
        height: u32,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Texture2D, CaptureError> {
        if let Some(staging) = &self.staging {
            if staging.width == width && staging.height == height && staging.format == format {
                return Ok(staging.texture.clone());
            }
        }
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
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture: Option<ID3D11Texture2D> = None;
        // SAFETY: `desc` is a valid local descriptor and the device is live on this thread.
        unsafe { self.device.CreateTexture2D(&desc, None, Some(&mut texture)) }
            .map_err(platform_err("create staging texture"))?;
        let texture = texture
            .ok_or_else(|| CaptureError::Platform("no staging texture was created".to_owned()))?;
        self.staging = Some(StagingTexture {
            width,
            height,
            format,
            texture: texture.clone(),
        });
        Ok(texture)
    }

    /// Physical screen coordinates of the captured region's top-left corner.
    fn origin(&self) -> (i32, i32) {
        match self.target {
            ResolvedTarget::Monitor { origin_x, origin_y } => (origin_x, origin_y),
            ResolvedTarget::Window { hwnd } => {
                let rect = window_bounds(hwnd);
                (rect.left, rect.top)
            }
        }
    }
}

impl Drop for PlatformCapture {
    fn drop(&mut self) {
        // These COM objects were created on this thread and are released here; failures
        // during shutdown are ignored.
        let _ = self.pool.RemoveFrameArrived(self.frame_arrived_token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn create_item(
    target: CaptureTarget,
) -> Result<(ResolvedTarget, GraphicsCaptureItem), CaptureError> {
    // SAFETY: activates the WinRT GraphicsCaptureItem factory and requests its interop interface.
    let interop: IGraphicsCaptureItemInterop =
        factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(platform_err("capture item interop"))?;
    let (resolved, item) = match target {
        CaptureTarget::PrimaryMonitor => {
            // SAFETY: MONITOR_DEFAULTTOPRIMARY returns the primary display for any point.
            let monitor =
                unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
            if monitor.0.is_null() {
                return Err(CaptureError::Platform(
                    "no primary monitor was found".to_owned(),
                ));
            }
            // SAFETY: `monitor` is a valid HMONITOR; the struct is fully initialized first.
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..MONITORINFO::default()
            };
            unsafe { GetMonitorInfoW(monitor, &raw mut info) }
                .ok()
                .map_err(|err| {
                    CaptureError::Platform(format!("monitor info: {}", CaptureError::hresult(&err)))
                })?;
            // SAFETY: `monitor` is valid and the out pointer receives a live WinRT item.
            let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor) }
                .map_err(platform_err("monitor capture item"))?;
            (
                ResolvedTarget::Monitor {
                    origin_x: info.rcMonitor.left,
                    origin_y: info.rcMonitor.top,
                },
                item,
            )
        }
        CaptureTarget::ForegroundWindow => {
            // SAFETY: returns the foreground window or null when there is none.
            let hwnd = unsafe { GetForegroundWindow() };
            if hwnd.0.is_null() {
                return Err(CaptureError::NoForegroundWindow);
            }
            create_window_item(&interop, hwnd)?
        }
        CaptureTarget::Window(raw) => {
            let hwnd = HWND(raw as *mut c_void);
            // SAFETY: IsWindow only inspects the handle value.
            if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
                return Err(CaptureError::InvalidWindow(raw));
            }
            create_window_item(&interop, hwnd)?
        }
    };
    Ok((resolved, item))
}

fn create_window_item(
    interop: &IGraphicsCaptureItemInterop,
    hwnd: HWND,
) -> Result<(ResolvedTarget, GraphicsCaptureItem), CaptureError> {
    // SAFETY: `hwnd` is a valid top-level window and the out pointer receives a live item.
    let item: GraphicsCaptureItem =
        unsafe { interop.CreateForWindow(hwnd) }.map_err(platform_err("window capture item"))?;
    Ok((ResolvedTarget::Window { hwnd }, item))
}

fn create_d3d_device() -> Result<(ID3D11Device, ID3D11DeviceContext), CaptureError> {
    let mut last_error = None;
    for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        // SAFETY: no adapter is required; the out pointers receive live COM objects on success.
        let result = unsafe {
            D3D11CreateDevice(
                None::<&IDXGIAdapter>,
                driver,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        };
        match (result, device, context) {
            (Ok(()), Some(device), Some(context)) => return Ok((device, context)),
            (Err(err), _, _) => last_error = Some(CaptureError::hresult(&err)),
            _ => {}
        }
    }
    Err(CaptureError::Platform(format!(
        "Direct3D 11 device creation failed: {}",
        last_error.unwrap_or_else(|| "no device returned".to_owned())
    )))
}

/// Visible screen rectangle of a top-level window (DWM extended frame bounds fallback).
fn window_bounds(hwnd: HWND) -> RECT {
    let mut rect = RECT::default();
    // SAFETY: `rect` is a valid out buffer of the given size for this attribute.
    let dwm = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
    };
    if dwm.is_ok() {
        return rect;
    }
    // SAFETY: `rect` is a valid out pointer; failure leaves a zero rectangle.
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        rect = RECT::default();
    }
    rect
}
