//! 用 Windows Imaging Component（WIC）按目标尺寸流式解码与缩放图片。
//!
//! 无论是磁盘上的大图片文件还是内存里的 PNG 字节，都能直接按扫描线缩放到缩略图或详情视口尺寸，
//! 避免把几千万像素的全尺寸 RGBA（最高 256 MB）整块展开到进程堆内存。

use std::path::Path;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapFrameDecode, IWICBitmapSource,
    IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{HSTRING, Interface};

/// 单张原图允许的最大像素数（6400 万像素），与剪贴板位图上限保持一致。
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;

/// 单次实际输出到内存的 RGBA 字节上限。
const MAX_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;

pub struct ScaledRgba {
    pub orig_width: u32,
    pub orig_height: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// 等比计算放入 `(max_width, max_height)` 包络框内的目标尺寸；小图不放大。
pub fn fit_within(width: u32, height: u32, max_width: u32, max_height: u32) -> (u32, u32) {
    if width == 0 || height == 0 || max_width == 0 || max_height == 0 {
        return (width, height);
    }
    if width <= max_width && height <= max_height {
        return (width, height);
    }
    let scale_w = max_width as f64 / width as f64;
    let scale_h = max_height as f64 / height as f64;
    let scale = scale_w.min(scale_h);
    let target_w = ((width as f64 * scale).round() as u32).clamp(1, width.min(max_width));
    let target_h = ((height as f64 * scale).round() as u32).clamp(1, height.min(max_height));
    (target_w, target_h)
}

/// 从磁盘文件按需流式缩放解码为自上而下的 8 位 RGBA。
pub fn decode_file_scaled(
    path: &Path,
    max_width: u32,
    max_height: u32,
) -> Result<ScaledRgba, String> {
    unsafe {
        let factory = create_factory()?;
        let name = HSTRING::from(path.to_string_lossy().as_ref());
        let decoder = factory
            .CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .map_err(|err| format!("无法打开图片文件：{err}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|err| format!("无法读取图片帧：{err}"))?;
        read_scaled_frame(&factory, &frame, max_width, max_height)
    }
}

/// 从内存中的编码图片字节（如 PNG）流式缩放解码为 8 位 RGBA。
///
/// `bytes` 在 `CopyPixels` 完成并释放所有 COM 对象后才结束借用，生命周期安全。
pub fn decode_bytes_scaled(
    bytes: &[u8],
    max_width: u32,
    max_height: u32,
) -> Result<ScaledRgba, String> {
    if bytes.is_empty() {
        return Err("图片数据为空".into());
    }
    unsafe {
        let factory = create_factory()?;
        let stream = factory
            .CreateStream()
            .map_err(|err| format!("无法创建图片内存流：{err}"))?;
        stream
            .InitializeFromMemory(bytes)
            .map_err(|err| format!("无法绑定图片内存流：{err}"))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .map_err(|err| format!("无法读取图片：{err}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|err| format!("无法读取图片帧：{err}"))?;
        read_scaled_frame(&factory, &frame, max_width, max_height)
    }
}

unsafe fn create_factory() -> Result<IWICImagingFactory, String> {
    unsafe {
        // 已初始化（S_FALSE）或线程是 MTA 都不影响后续调用；不做 CoUninitialize，
        // 以免破坏 CPUI 自己建立的 COM 状态。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .map_err(|err| format!("WIC 初始化失败：{err}"))
    }
}

unsafe fn read_scaled_frame(
    factory: &IWICImagingFactory,
    frame: &IWICBitmapFrameDecode,
    max_width: u32,
    max_height: u32,
) -> Result<ScaledRgba, String> {
    unsafe {
        let (mut orig_width, mut orig_height) = (0u32, 0u32);
        frame
            .GetSize(&mut orig_width, &mut orig_height)
            .map_err(|err| format!("无法读取图片尺寸：{err}"))?;
        if orig_width == 0 || orig_height == 0 {
            return Err("图片尺寸无效".into());
        }
        if u64::from(orig_width) * u64::from(orig_height) > MAX_IMAGE_PIXELS {
            return Err("图片过大".into());
        }

        let (width, height) = fit_within(orig_width, orig_height, max_width, max_height);
        let converter = factory
            .CreateFormatConverter()
            .map_err(|err| format!("无法创建图片转换器：{err}"))?;

        if (width, height) == (orig_width, orig_height) {
            converter
                .Initialize(
                    frame,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|err| format!("无法转换图片格式：{err}"))?;
        } else {
            // 先转成标准 32bpp RGBA 再做 Fant 区域积分缩放，既保留透明通道又支持扫描线流式输出。
            let pre_converter = factory
                .CreateFormatConverter()
                .map_err(|err| format!("无法创建图片转换器：{err}"))?;
            pre_converter
                .Initialize(
                    frame,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|err| format!("无法转换图片格式：{err}"))?;
            let scaler = factory
                .CreateBitmapScaler()
                .map_err(|err| format!("无法创建图片缩放器：{err}"))?;
            scaler
                .Initialize(
                    &pre_converter,
                    width,
                    height,
                    WICBitmapInterpolationModeFant,
                )
                .map_err(|err| format!("无法缩放图片：{err}"))?;
            converter
                .Initialize(
                    &scaler,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None::<&IWICPalette>,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|err| format!("无法转换缩放后的图片格式：{err}"))?;
        }

        let source: IWICBitmapSource = converter
            .cast()
            .map_err(|err| format!("图片接口不可用：{err}"))?;
        let stride = width.checked_mul(4).ok_or("图片过大")?;
        let length = u64::from(stride)
            .checked_mul(u64::from(height))
            .ok_or("图片过大")?;
        if length > MAX_OUTPUT_BYTES {
            return Err("图片过大".into());
        }
        let mut rgba = vec![0u8; length as usize];
        source
            .CopyPixels(std::ptr::null(), stride, &mut rgba)
            .map_err(|err| format!("无法读取图片像素：{err}"))?;
        Ok(ScaledRgba {
            orig_width,
            orig_height,
            width,
            height,
            rgba,
        })
    }
}
