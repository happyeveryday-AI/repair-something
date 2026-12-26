//! 右上角静态收款码预览：内嵌 PNG，零外部 crate，Win32 GDI + 动态加载 GDI+ 绘制。
//!
//! 替换收款码：直接用新的 PNG 覆盖 src/donate.png 后重新编译即可；
//! 也可以把任意 donate.png 放在 exe 同目录，运行时会优先使用外部图片。

#![allow(non_snake_case, dead_code)]

use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

const EMBEDDED_PNG: &[u8] = include_bytes!("donate.png");

type HMODULE = isize;
type HDC = isize;
type HANDLE = isize;
type LPCWSTR = *const u16;
type COLORREF = u32;

#[repr(C)]
#[derive(Clone, Copy)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct GdiplusStartupInput {
    version: u32,
    debug_cb: usize,
    suppress_bg: i32,
    suppress_ext: i32,
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(lpLibFileName: LPCWSTR) -> HMODULE;
    fn FreeLibrary(hModule: HMODULE) -> i32;
    fn GetProcAddress(hModule: HMODULE, lpProcName: *const u8) -> usize;
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(crColor: COLORREF) -> HANDLE;
    fn FillRect(hDC: HDC, lprc: *const Rect, hbr: HANDLE) -> i32;
    fn DeleteObject(hObject: HANDLE) -> i32;
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (r as COLORREF) | ((g as COLORREF) << 8) | ((b as COLORREF) << 16)
}

type FnStartup = extern "system" fn(*mut usize, *const GdiplusStartupInput, *mut usize) -> i32;
type FnShutdown = extern "system" fn(usize);
type FnLoadImage = extern "system" fn(LPCWSTR, *mut isize) -> i32;
type FnDisposeImage = extern "system" fn(isize) -> i32;
type FnGetWidth = extern "system" fn(isize, *mut u32) -> i32;
type FnGetHeight = extern "system" fn(isize, *mut u32) -> i32;
type FnCreateGraphics = extern "system" fn(HDC, *mut isize) -> i32;
type FnDeleteGraphics = extern "system" fn(isize) -> i32;
type FnDrawImageRect = extern "system" fn(isize, isize, i32, i32, i32, i32) -> i32;

struct Gdip {
    dll: HMODULE,
    startup: FnStartup,
    shutdown: FnShutdown,
    load_image: FnLoadImage,
    dispose_image: FnDisposeImage,
    get_width: FnGetWidth,
    get_height: FnGetHeight,
    create_graphics: FnCreateGraphics,
    delete_graphics: FnDeleteGraphics,
    draw_image_rect: FnDrawImageRect,
}

unsafe fn sym<T>(dll: HMODULE, name: &[u8]) -> Option<T> {
    assert_eq!(std::mem::size_of::<T>(), std::mem::size_of::<usize>());
    let a = GetProcAddress(dll, name.as_ptr());
    if a == 0 { None } else { Some(std::mem::transmute_copy(&a)) }
}

impl Gdip {
    fn load() -> Option<Self> {
        unsafe {
            let dll = LoadLibraryW(wide("gdiplus.dll").as_ptr());
            if dll == 0 { return None; }
            macro_rules! get {
                ($n:literal) => { match sym(dll, concat!($n, "\0").as_bytes()) {
                    Some(f) => f,
                    None => { FreeLibrary(dll); return None; }
                }};
            }
            Some(Self {
                dll,
                startup: get!("GdiplusStartup"),
                shutdown: get!("GdiplusShutdown"),
                load_image: get!("GdipLoadImageFromFile"),
                dispose_image: get!("GdipDisposeImage"),
                get_width: get!("GdipGetImageWidth"),
                get_height: get!("GdipGetImageHeight"),
                create_graphics: get!("GdipCreateFromHDC"),
                delete_graphics: get!("GdipDeleteGraphics"),
                draw_image_rect: get!("GdipDrawImageRectI"),
            })
        }
    }
}

impl Drop for Gdip {
    fn drop(&mut self) {
        unsafe { FreeLibrary(self.dll); }
    }
}

fn donate_bytes() -> Vec<u8> {
    // 同目录若放置了 donate.png，优先使用，方便不重编译就更换收款码
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            let external = dir.join("donate.png");
            if let Ok(b) = fs::read(&external) {
                if !b.is_empty() {
                    return b;
                }
            }
        }
    }
    EMBEDDED_PNG.to_vec()
}

fn temp_png(bytes: &[u8]) -> Option<PathBuf> {
    let p = env::temp_dir().join(format!("strata-cn-source-donate-{}.png", unsafe { GetCurrentProcessId() }));
    fs::write(&p, bytes).ok()?;
    Some(p)
}

/// 在主窗口右上角绘制静态收款码卡片（不弹窗）
pub fn draw_qr_preview(hdc: isize, x: i32, y: i32, size: i32) -> bool {
    let png = match temp_png(&donate_bytes()) {
        Some(p) => p,
        None => return false,
    };
    let g = match Gdip::load() {
        Some(g) => g,
        None => return false,
    };
    unsafe {
        let white = CreateSolidBrush(rgb(255, 255, 255));
        let card = Rect { left: x, top: y, right: x + size, bottom: y + size };
        FillRect(hdc, &card, white);
        DeleteObject(white);

        let mut token: usize = 0;
        let input = GdiplusStartupInput { version: 1, debug_cb: 0, suppress_bg: 0, suppress_ext: 0 };
        if (g.startup)(&mut token, &input, std::ptr::null_mut()) != 0 {
            return false;
        }
        let mut image: isize = 0;
        let path = wide(&png.to_string_lossy());
        let ok = (g.load_image)(path.as_ptr(), &mut image) == 0;
        if ok {
            let mut iw: u32 = 0;
            let mut ih: u32 = 0;
            (g.get_width)(image, &mut iw);
            (g.get_height)(image, &mut ih);
            if iw > 0 && ih > 0 {
                let pad = 6;
                let inner = size - pad * 2;
                let scale = (inner as f32 / iw as f32).min(inner as f32 / ih as f32);
                let dw = (iw as f32 * scale) as i32;
                let dh = (ih as f32 * scale) as i32;
                let dx = x + pad + (inner - dw) / 2;
                let dy = y + pad + (inner - dh) / 2;
                let mut graphics: isize = 0;
                if (g.create_graphics)(hdc, &mut graphics) == 0 {
                    (g.draw_image_rect)(graphics, image, dx, dy, dw, dh);
                    (g.delete_graphics)(graphics);
                }
            }
            (g.dispose_image)(image);
        }
        (g.shutdown)(token);
        let _ = fs::remove_file(&png);
        ok
    }
}
