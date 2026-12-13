//! 用 Windows Imaging Component（WIC）解码图片文件。
//!
//! 剪贴板里的位图由 `clipboard` 模块处理；这里只负责资源管理器里复制的
//! jpg/png/bmp/gif/webp 等文件，把它们转成 8 位 RGBA 供缩略图使用。

use std::path::Path;

use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICBitmapSource, IWICImagingFactory,
    IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::core::{HSTRING, Interface};

/// 解码上限，避免异常文件占用过多内存。
const MAX_PIXEL_BYTES: u64 = 256 * 1024 * 1024;

/// 把图片文件解码成自上而下的 8 位 RGBA。失败时返回可展示的中文错误。
pub fn decode(path: &Path) -> Result<(u32, u32, Vec<u8>), String> {
    unsafe {
        // 已初始化（S_FALSE）或线程是 MTA 都不影响后续调用；不做 CoUninitialize，
        // 以免破坏 CPUI 自己建立的 COM 状态。
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                .map_err(|err| format!("WIC 初始化失败：{err}"))?;
        let name = HSTRING::from(path.to_string_lossy().as_ref());
        let decoder = factory
            .CreateDecoderFromFilename(&name, None, GENERIC_READ, WICDecodeMetadataCacheOnLoad)
            .map_err(|err| format!("无法打开图片文件：{err}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|err| format!("无法读取图片帧：{err}"))?;
        let converter = factory
            .CreateFormatConverter()
            .map_err(|err| format!("无法创建图片转换器：{err}"))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppRGBA,
                WICBitmapDitherTypeNone,
                None::<&IWICPalette>,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|err| format!("无法转换图片格式：{err}"))?;
        let source: IWICBitmapSource = converter
            .cast()
            .map_err(|err| format!("图片接口不可用：{err}"))?;
        let (mut width, mut height) = (0u32, 0u32);
        source
            .GetSize(&mut width, &mut height)
            .map_err(|err| format!("无法读取图片尺寸：{err}"))?;
        if width == 0 || height == 0 {
            return Err("图片尺寸无效".into());
        }
        let stride = width.checked_mul(4).ok_or("图片过大")?;
        let length = u64::from(stride)
            .checked_mul(u64::from(height))
            .ok_or("图片过大")?;
        if length > MAX_PIXEL_BYTES {
            return Err("图片过大".into());
        }
        let mut rgba = vec![0u8; length as usize];
        source
            .CopyPixels(std::ptr::null(), stride, &mut rgba)
            .map_err(|err| format!("无法读取图片像素：{err}"))?;
        Ok((width, height, rgba))
    }
}
