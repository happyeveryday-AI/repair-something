//! 原生 Win32 图形界面（零外部 crate）。
//! 双击 exe 默认进入本界面；带命令行参数时仍走原始终端模式。

#![allow(non_snake_case, dead_code)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::thread;

use crate::{donate, run_task, Mode, LOG_LINES};

type HANDLE = isize;
type HWND = isize;
type HDC = isize;
type HBRUSH = isize;
type HFONT = isize;
type LRESULT = isize;
type WPARAM = usize;
type LPARAM = isize;
type UINT = u32;
type DWORD = u32;
type BOOL = i32;
type COLORREF = u32;
type LPCWSTR = *const u16;

const WM_DESTROY: UINT = 0x0002;
const WM_CLOSE: UINT = 0x0010;
const WM_PAINT: UINT = 0x000F;
const WM_LBUTTONDOWN: UINT = 0x0201;
const WM_COMMAND: UINT = 0x0111;
const WM_TIMER: UINT = 0x0113;
const WM_ERASEBKGND: UINT = 0x0014;
const WM_CTLCOLOREDIT: UINT = 0x0133;
const WM_CTLCOLORSTATIC: UINT = 0x0138;
const WM_DRAWITEM: UINT = 0x002B;
const WM_KEYDOWN: UINT = 0x0100;
const WM_SETFONT: UINT = 0x0030;
const WM_SETTEXT: UINT = 0x000C;

const VK_ESCAPE: WPARAM = 0x1B;

const WS_CHILD: DWORD = 0x4000_0000;
const WS_VISIBLE: DWORD = 0x1000_0000;
const WS_TABSTOP: DWORD = 0x0001_0000;
const WS_OVERLAPPED: DWORD = 0x0000_0000;
const WS_CAPTION: DWORD = 0x00C0_0000;
const WS_SYSMENU: DWORD = 0x0008_0000;
const WS_MINIMIZEBOX: DWORD = 0x0002_0000;
const WS_THICKFRAME: DWORD = 0x0004_0000;
const WS_VSCROLL: DWORD = 0x0020_0000;
const WS_HSCROLL: DWORD = 0x0010_0000;
const WS_BORDER: DWORD = 0x0080_0000;
const SS_CENTER: DWORD = 0x0001;
const SS_NOTIFY: DWORD = 0x0100;

const BS_OWNERDRAW: DWORD = 0x0000_000B;
const ES_MULTILINE: DWORD = 0x0004;
const ES_AUTOVSCROLL: DWORD = 0x0040;
const ES_READONLY: DWORD = 0x0800;

const EM_SETSEL: UINT = 0x00B1;
const EM_REPLACESEL: UINT = 0x00C2;
const EM_SCROLLCARET: UINT = 0x00B7;

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const TRUE: BOOL = 1;
const TRANSPARENT: i32 = 1;
const DEFAULT_CHARSET: DWORD = 1;
const CLEARTYPE_QUALITY: DWORD = 5;
const FW_NORMAL: i32 = 400;
const FW_BOLD: i32 = 700;
const ODS_SELECTED: u32 = 0x0001;
const ODS_DISABLED: u32 = 0x0004;
const DT_CENTER: UINT = 0x0001;
const DT_VCENTER: UINT = 0x0004;
const DT_SINGLELINE: UINT = 0x0020;
const DT_WORDBREAK: UINT = 0x0010;
const DT_CALCRECT: UINT = 0x0400;
const MB_OK: UINT = 0x0000;
const MB_ICONINFORMATION: UINT = 0x0040;

// 自绘悬停提示窗常量
const WS_POPUP: DWORD = 0x8000_0000;
const WS_EX_TOPMOST: DWORD = 0x0008;
const WS_EX_TOOLWINDOW: DWORD = 0x0080;
const HWND_TOPMOST: HWND = -1;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_SHOWWINDOW: u32 = 0x0040;
const TIP_W: i32 = 340;
const TIP_PAD: i32 = 10;

const ID_BTN_APPLY: usize = 101;
const ID_BTN_CHECK: usize = 102;
const ID_BTN_UNDO: usize = 103;
const ID_BTN_GITHUB: usize = 104;
const ID_BTN_STRATA: usize = 105;
const ID_BTN_CLEAR: usize = 107;
const ID_BTN_HF: usize = 108;
const ID_EDIT: usize = 201;
const ID_STATUS: usize = 202;
const ID_HINT: usize = 203;
const ID_QR_TIP1: usize = 205;
const ID_QR_TIP2: usize = 206;
const ID_TIMER: usize = 1;
const ID_TASK_DONE: usize = 0x9000;

// 右上角收款码卡片（静态展示，不弹窗）
const QR_X: i32 = 716;
const QR_Y: i32 = 12;
const QR_SIZE: i32 = 136;

const BTN_IDS: &[usize] = &[
    ID_BTN_APPLY, ID_BTN_CHECK, ID_BTN_UNDO, ID_BTN_GITHUB,
    ID_BTN_STRATA, ID_BTN_HF, ID_BTN_CLEAR,
];
const BTN_LABELS: &[&str] = &[
    "一键修复", "仅体检", "撤销改动", "只修 GitHub",
    "只修 Strata", "只修 HuggingFace", "清空日志",
];
const BTN_HINTS: &[&str] = &[
    "一键修复：完整修复 Strata 模型源、HF 镜像与 GitHub hosts（需管理员权限）",
    "仅体检：只做无代理网络与配置检查，不修改任何文件或注册表",
    "撤销改动：恢复备份的 hosts 与 Strata 配置，并删除 HF_ENDPOINT",
    "只修 GitHub：实测可用 IP 增量更新 GitHub hosts 并刷新 DNS",
    "只修 Strata：补 ModelScope 模型源并设为默认，不改 hosts",
    "只修 HuggingFace：仅设 HF_ENDPOINT=https://hf-mirror.com，不改 hosts",
    "清空日志：只清空下方日志框，不影响任何系统设置",
];
const BTN_DESCS: &[&str] = &[
    "一键修复：完整体检并修复 Strata 模型源、HF 国内镜像与 GitHub hosts（改 hosts 可能需要管理员权限）。",
    "仅体检：只做无代理网络与配置检查，不修改任何文件或注册表。",
    "撤销改动：恢复本工具备份的 hosts 与 Strata 配置，并删除 HF_ENDPOINT 环境变量。",
    "只修 GitHub：用 DoH 与实测可用 IP 增量更新 GitHub hosts 并刷新 DNS，无需代理直连。",
    "只修 Strata：给 Strata 补 ModelScope 模型源并设为默认下载源，不改 hosts。",
    "只修 HuggingFace：仅设置用户级 HF_ENDPOINT=https://hf-mirror.com，不改 hosts 或 Strata 文件。",
    "清空日志：清空下方日志框内容，不影响任何系统设置。",
];
const DEFAULT_HINT: &str = "提示：把鼠标移到上方按钮上，可查看该功能的详细说明。";

// 暗色配色 (COLORREF = 0x00BBGGRR)
const BG: COLORREF = 0x00201A18;       // rgb(24,26,32)
const PANEL: COLORREF = 0x002B2320;    // rgb(32,35,43)
const LOG_BG: COLORREF = 0x00181412;   // rgb(18,20,24)
const TEXT: COLORREF = 0x00F0EAE8;     // rgb(232,234,240)
const MUTED: COLORREF = 0x00A89C94;    // rgb(148,156,168)
const ACCENT: COLORREF = 0x00D47A2B;   // rgb(43,122,212)
const ACCENT_HOVER: COLORREF = 0x00E58C3B;
const BTN_BG: COLORREF = 0x003A322E;   // rgb(46,50,58)
const BTN_HOVER: COLORREF = 0x004A4039;
const BORDER: COLORREF = 0x00403836;
const GOLD: COLORREF = 0x006EBEFF;   // rgb(255,190,110) 暖金色
const HINT_FG: COLORREF = 0x00B9AFA0; // rgb(160,175,185) 说明栏文字

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[repr(C)]
struct PaintStruct {
    hdc: HDC,
    fErase: BOOL,
    rcPaint: Rect,
    fRestore: BOOL,
    fIncUpdate: BOOL,
    rgbReserved: [u8; 32],
}

#[repr(C)]
struct WndClassExW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: usize,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: HANDLE,
    hIcon: HANDLE,
    hCursor: HANDLE,
    hbrBackground: HANDLE,
    lpszMenuName: LPCWSTR,
    lpszClassName: LPCWSTR,
    hIconSm: HANDLE,
}

#[repr(C)]
struct Msg {
    hwnd: HWND,
    message: UINT,
    wParam: WPARAM,
    lParam: LPARAM,
    time: DWORD,
    pt: Point,
}

#[repr(C)]
struct DrawItemStruct {
    ctlType: u32,
    ctlID: u32,
    itemID: u32,
    itemAction: u32,
    itemState: u32,
    hwndItem: HANDLE,
    hDC: HDC,
    rcItem: Rect,
    itemData: usize,
}

#[link(name = "user32")]
extern "system" {
    fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
    fn CreateWindowExW(
        dwExStyle: DWORD,
        lpClassName: LPCWSTR,
        lpWindowName: LPCWSTR,
        dwStyle: DWORD,
        x: i32, y: i32, nWidth: i32, nHeight: i32,
        hwndParent: HWND, hMenu: HANDLE, hInstance: HANDLE, lpParam: *mut u8,
    ) -> HWND;
    fn DefWindowProcW(hwnd: HWND, msg: UINT, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
    fn BeginPaint(hwnd: HWND, lpPaint: *mut PaintStruct) -> HDC;
    fn EndPaint(hwnd: HWND, lpPaint: *const PaintStruct) -> BOOL;
    fn GetMessageW(lpMsg: *mut Msg, hwnd: HWND, wMsgFilterMin: UINT, wMsgFilterMax: UINT) -> i32;
    fn TranslateMessage(lpMsg: *const Msg) -> BOOL;
    fn DispatchMessageW(lpMsg: *const Msg) -> LRESULT;
    fn PostQuitMessage(nExitCode: i32);
    fn PostMessageW(hwnd: HWND, msg: UINT, wParam: WPARAM, lParam: LPARAM) -> BOOL;
    fn SendMessageW(hwnd: HWND, msg: UINT, wParam: WPARAM, lParam: LPARAM) -> LRESULT;
    fn ShowWindow(hwnd: HWND, nCmdShow: i32) -> BOOL;
    fn UpdateWindow(hwnd: HWND) -> BOOL;
    fn SetTimer(hwnd: HWND, nIDEvent: usize, uElapse: u32, lpfnTimer: usize) -> usize;
    fn KillTimer(hwnd: HWND, uIDEvent: usize) -> BOOL;
    fn EnableWindow(hwnd: HWND, bEnable: BOOL) -> BOOL;
    fn GetConsoleWindow() -> HWND;
    fn GetSystemMetrics(nIndex: i32) -> i32;
    fn MessageBoxW(hwnd: HWND, lpText: LPCWSTR, lpCaption: LPCWSTR, uType: UINT) -> i32;
    fn GetDlgCtrlID(hwnd: HWND) -> i32;
    fn GetDlgItem(hDlg: HWND, nIDDlgItem: i32) -> HWND;
    fn GetClientRect(hWnd: HWND, lpRect: *mut Rect) -> BOOL;
    fn GetWindowRect(hWnd: HWND, lpRect: *mut Rect) -> BOOL;
    fn GetCursorPos(lpPoint: *mut Point) -> BOOL;
    fn ScreenToClient(hWnd: HWND, lpPoint: *mut Point) -> BOOL;
    fn InvalidateRect(hWnd: HWND, lpRect: *const Rect, bErase: BOOL) -> BOOL;
    fn SetWindowPos(hWnd: HWND, hWndInsertAfter: HWND, x: i32, y: i32, cx: i32, cy: i32, uFlags: u32) -> BOOL;
    fn GetDC(hWnd: HWND) -> HDC;
    fn ReleaseDC(hWnd: HWND, hDC: HDC) -> i32;
}

#[link(name = "gdi32")]
extern "system" {
    fn CreateSolidBrush(crColor: COLORREF) -> HBRUSH;
    fn DeleteObject(hObject: HANDLE) -> BOOL;
    fn FillRect(hDC: HDC, lprc: *const Rect, hbr: HBRUSH) -> i32;
    fn FrameRect(hDC: HDC, lprc: *const Rect, hbr: HBRUSH) -> i32;
    fn SetTextColor(hdc: HDC, crColor: COLORREF) -> COLORREF;
    fn SetBkColor(hdc: HDC, crColor: COLORREF) -> COLORREF;
    fn SetBkMode(hdc: HDC, iBkMode: i32) -> i32;
    fn DrawTextW(hdc: HDC, lpString: LPCWSTR, nCount: i32, lpRect: *mut Rect, uFormat: UINT) -> i32;
    fn CreateFontW(
        cHeight: i32, cWidth: i32, cEscapement: i32, cOrientation: i32,
        cWeight: i32, bItalic: DWORD, bUnderline: DWORD, bStrikeOut: DWORD,
        iCharSet: DWORD, iOutPrecision: DWORD, iClipPrecision: DWORD,
        iQuality: DWORD, iPitchAndFamily: DWORD, pszFaceName: LPCWSTR,
    ) -> HFONT;
    fn SelectObject(hdc: HDC, h: HANDLE) -> HANDLE;
}

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static WORKING: AtomicBool = AtomicBool::new(false);
static HOT_BTN: AtomicIsize = AtomicIsize::new(-1);
static TIP_HWND: AtomicIsize = AtomicIsize::new(0);
static TIP_TEXT: Mutex<String> = Mutex::new(String::new());

fn w(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    (b as u32) << 16 | (g as u32) << 8 | (r as u32)
}

fn brush(color: COLORREF) -> HBRUSH {
    unsafe { CreateSolidBrush(color) }
}

fn font(height: i32, weight: i32, face: &str) -> HFONT {
    let f = w(face);
    unsafe {
        CreateFontW(
            height, 0, 0, 0, weight, 0, 0, 0,
            DEFAULT_CHARSET, 0, 0, CLEARTYPE_QUALITY, 0, f.as_ptr(),
        )
    }
}

fn set_text(hwnd: HWND, s: &str) {
    let t = w(s);
    unsafe { SendMessageW(hwnd, WM_SETTEXT, 0, t.as_ptr() as LPARAM); }
}

fn set_status(s: &str) {
    let h = MAIN_HWND.load(Ordering::Relaxed);
    if h == 0 { return; }
    let status = unsafe { GetDlgItem(h, ID_STATUS as i32) };
    if status != 0 {
        set_text(status, s);
    }
}

fn set_hint(hwnd: HWND, s: &str) {
    let hint = unsafe { GetDlgItem(hwnd, ID_HINT as i32) };
    if hint != 0 {
        set_text(hint, s);
    }
}

unsafe extern "system" fn tip_wnd_proc(hwnd: HWND, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let mut rc = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(hwnd, &mut rc);
            let br = brush(PANEL);
            FillRect(wparam as HDC, &rc, br);
            DeleteObject(br);
            TRUE as LRESULT
        }
        WM_PAINT => {
            let mut ps = PaintStruct {
                hdc: 0, fErase: 0,
                rcPaint: Rect { left: 0, top: 0, right: 0, bottom: 0 },
                fRestore: 0, fIncUpdate: 0, rgbReserved: [0; 32],
            };
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(hwnd, &mut rc);
            let br = brush(PANEL);
            FillRect(hdc, &rc, br);
            DeleteObject(br);
            let bd = brush(ACCENT);
            FrameRect(hdc, &rc, bd);
            DeleteObject(bd);

            let msg_text = TIP_TEXT.lock().map(|s| s.clone()).unwrap_or_default();
            let txt = w(&msg_text);
            let f = font(-13, FW_NORMAL, "Microsoft YaHei UI");
            let old = SelectObject(hdc, f);
            SetTextColor(hdc, TEXT);
            SetBkMode(hdc, TRANSPARENT);
            let mut tr = Rect {
                left: TIP_PAD, top: TIP_PAD,
                right: rc.right - TIP_PAD, bottom: rc.bottom - TIP_PAD,
            };
            DrawTextW(hdc, txt.as_ptr(), -1, &mut tr, DT_WORDBREAK);
            SelectObject(hdc, old);
            DeleteObject(f);
            EndPaint(hwnd, &ps);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

/// 创建隐藏的暗色自绘提示窗（鼠标悬停按钮时在光标旁弹出）
unsafe fn setup_tooltips(hwnd: HWND) {
    let cls = w("StrataCnSourceTipClass");
    let wc = WndClassExW {
        cbSize: std::mem::size_of::<WndClassExW>() as u32,
        style: 0,
        lpfnWndProc: tip_wnd_proc as *const () as usize,
        cbClsExtra: 0, cbWndExtra: 0,
        hInstance: 0, hIcon: 0, hCursor: 0, hbrBackground: 0,
        lpszMenuName: ptr::null(), lpszClassName: cls.as_ptr(), hIconSm: 0,
    };
    if RegisterClassExW(&wc) == 0 { return; }
    let empty = w("");
    let tip = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW, cls.as_ptr(), empty.as_ptr(),
        WS_POPUP, 0, 0, TIP_W, 40, hwnd, 0, 0, ptr::null_mut(),
    );
    if tip != 0 {
        ShowWindow(tip, SW_HIDE);
        TIP_HWND.store(tip, Ordering::Relaxed);
    }
}

/// 悬停按钮时在光标旁显示/隐藏提示窗
unsafe fn update_track_tip(_hwnd: HWND, hot: isize, pt: &Point) {
    let tip = TIP_HWND.load(Ordering::Relaxed);
    if tip == 0 { return; }
    let idx = BTN_IDS.iter().position(|&id| id == hot as usize);
    let text = match idx {
        Some(i) => BTN_DESCS[i].to_string(),
        None => {
            ShowWindow(tip, SW_HIDE);
            return;
        }
    };
    if let Ok(mut slot) = TIP_TEXT.lock() { *slot = text; }

    // 通过 DrawTextW + DT_CALCRECT 计算自动换行后的高度
    let hdc = GetDC(0);
    let f = font(-13, FW_NORMAL, "Microsoft YaHei UI");
    let old = SelectObject(hdc, f);
    let wide_text = w(&TIP_TEXT.lock().map(|s| s.clone()).unwrap_or_default());
    let mut rc = Rect { left: 0, top: 0, right: TIP_W - TIP_PAD * 2, bottom: 0 };
    DrawTextW(hdc, wide_text.as_ptr(), -1, &mut rc, DT_WORDBREAK | DT_CALCRECT);
    SelectObject(hdc, old);
    DeleteObject(f);
    ReleaseDC(0, hdc);
    let th = (rc.bottom + TIP_PAD * 2).clamp(44, 160);

    let sw = GetSystemMetrics(0);
    let sh = GetSystemMetrics(1);
    let x = (pt.x + 14).min(sw - TIP_W - 8).max(8);
    let y = (pt.y + 24).min(sh - th - 8).max(8);
    SetWindowPos(tip, HWND_TOPMOST, x, y, TIP_W, th, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    InvalidateRect(tip, ptr::null(), 1);
    UpdateWindow(tip);
}

fn btn_enabled(enabled: bool) {
    let h = MAIN_HWND.load(Ordering::Relaxed);
    if h == 0 { return; }
    for &id in BTN_IDS {
        let b = unsafe { GetDlgItem(h, id as i32) };
        if b != 0 {
            unsafe { EnableWindow(b, if enabled { TRUE } else { 0 }); }
        }
    }
}

fn append_log(hwnd: HWND, lines: &[String]) {
    if lines.is_empty() { return; }
    let edit = unsafe { GetDlgItem(hwnd, ID_EDIT as i32) };
    if edit == 0 { return; }
    let text = lines.join("\r\n") + "\r\n";
    let wide = w(&text);
    unsafe {
        SendMessageW(edit, EM_SETSEL, -1isize as WPARAM, -1isize as LPARAM);
        SendMessageW(edit, EM_REPLACESEL, 0, wide.as_ptr() as LPARAM);
        SendMessageW(edit, EM_SCROLLCARET, 0, 0);
    }
}

fn drain_log(hwnd: HWND) {
    let lines: Vec<String> = match LOG_LINES.lock() {
        Ok(mut q) => q.drain(..).collect(),
        Err(_) => return,
    };
    append_log(hwnd, &lines);
}

fn draw_button(hdc: HDC, rc: &Rect, id: usize, pressed: bool, disabled: bool) {
    let hot = HOT_BTN.load(Ordering::Relaxed) == id as isize;
    let accent = id == ID_BTN_APPLY;
    let base = if accent { ACCENT } else { BTN_BG };
    let color = if disabled {
        PANEL
    } else if pressed {
        rgb(
            ((base & 0xFF) as u8).saturating_sub(28),
            (((base >> 8) & 0xFF) as u8).saturating_sub(28),
            (((base >> 16) & 0xFF) as u8).saturating_sub(28),
        )
    } else if hot {
        if accent { ACCENT_HOVER } else { BTN_HOVER }
    } else {
        base
    };
    let br = brush(color);
    unsafe {
        FillRect(hdc, rc, br);
        let border = brush(BORDER);
        FrameRect(hdc, rc, border);
        DeleteObject(border as HANDLE);
        DeleteObject(br as HANDLE);
        SetTextColor(hdc, if disabled { MUTED } else { TEXT });
        SetBkMode(hdc, TRANSPARENT);
        let idx = BTN_IDS.iter().position(|&x| x == id).unwrap_or(0);
        let label = w(BTN_LABELS[idx]);
        DrawTextW(hdc, label.as_ptr(), -1, rc as *const Rect as *mut Rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
    }
}

unsafe fn create_control(
    parent: HWND, class: &str, text: &str, id: usize,
    style: DWORD, x: i32, y: i32, w_: i32, h_: i32,
) -> HWND {
    let c = w(class);
    let t = w(text);
    CreateWindowExW(
        0, c.as_ptr(), t.as_ptr(), style,
        x, y, w_, h_,
        parent, id as HANDLE, 0, ptr::null_mut(),
    )
}

unsafe fn build_ui(hwnd: HWND) {
    let f_title = font(-22, FW_BOLD, "Microsoft YaHei UI");
    let f_sub = font(-13, FW_NORMAL, "Microsoft YaHei UI");
    let f_btn = font(-14, FW_NORMAL, "Microsoft YaHei UI");
    let f_log = font(-14, FW_NORMAL, "Consolas");

    let title = create_control(
        hwnd, "STATIC", "Strata 国内源 · GitHub 直连修复工具", 0,
        WS_CHILD | WS_VISIBLE, 20, 14, 600, 32,
    );
    SendMessageW(title, WM_SETFONT, f_title as WPARAM, 0);

    let sub = create_control(
        hwnd, "STATIC", "不开代理 · 自动体检并修复 Strata 模型下载源与 GitHub hosts · 完全免费", 0,
        WS_CHILD | WS_VISIBLE, 20, 48, 630, 20,
    );
    SendMessageW(sub, WM_SETFONT, f_sub as WPARAM, 0);

    let btn_w = 136;
    let btn_h = 34;
    let gap = 10;
    for (i, &id) in BTN_IDS.iter().enumerate() {
        let row = i / 4;
        let col = i % 4;
        let x = 20 + (col as i32) * (btn_w + gap);
        let y = 78 + (row as i32) * (btn_h + gap);
        let b = create_control(
            hwnd, "BUTTON", BTN_LABELS[i], id,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | BS_OWNERDRAW,
            x, y, btn_w, btn_h,
        );
        SendMessageW(b, WM_SETFONT, f_btn as WPARAM, 0);
    }

    let hint = create_control(
        hwnd, "STATIC", DEFAULT_HINT, ID_HINT,
        WS_CHILD | WS_VISIBLE, 20, 158, 610, 30,
    );
    SendMessageW(hint, WM_SETFONT, f_sub as WPARAM, 0);

    let tip1 = create_control(
        hwnd, "STATIC", "觉得好用", ID_QR_TIP1,
        WS_CHILD | WS_VISIBLE | SS_CENTER, 674, 150, 220, 18,
    );
    SendMessageW(tip1, WM_SETFONT, f_sub as WPARAM, 0);

    let tip2 = create_control(
        hwnd, "STATIC", "打赏作者一杯咖啡呗", ID_QR_TIP2,
        WS_CHILD | WS_VISIBLE | SS_CENTER, 654, 168, 260, 18,
    );
    SendMessageW(tip2, WM_SETFONT, f_sub as WPARAM, 0);

    let status = create_control(
        hwnd, "STATIC",
        "就绪 — 点击「一键修复」开始；修改 hosts 若提示无权限，请右键「以管理员身份运行」。",
        ID_STATUS, WS_CHILD | WS_VISIBLE, 20, 194, 840, 22,
    );
    SendMessageW(status, WM_SETFONT, f_sub as WPARAM, 0);

    let edit = create_control(
        hwnd, "EDIT", "", ID_EDIT,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WS_HSCROLL | WS_BORDER
            | ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY,
        20, 222, 840, 364,
    );
    SendMessageW(edit, WM_SETFONT, f_log as WPARAM, 0);

    let footer = create_control(
        hwnd, "STATIC",
        "本工具完全免费 · 命令行参数：--check / --undo / --github-only / --strata-only / --hf-only / --help",
        0, WS_CHILD | WS_VISIBLE, 20, 594, 860, 20,
    );
    SendMessageW(footer, WM_SETFONT, f_sub as WPARAM, 0);
    setup_tooltips(hwnd);
}

unsafe fn update_hover(hwnd: HWND) {
    // 光标与按钮矩形统一使用屏幕坐标，避免 DPI / 窗口偏移导致悬停错位
    let mut pt = Point { x: 0, y: 0 };
    if GetCursorPos(&mut pt) == 0 { return; }
    let mut hot: isize = -1;
    for &id in BTN_IDS {
        let b = GetDlgItem(hwnd, id as i32);
        if b == 0 { continue; }
        let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        if GetWindowRect(b, &mut r) != 0
            && pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom
        {
            hot = id as isize;
            break;
        }
    }
    let prev = HOT_BTN.swap(hot, Ordering::Relaxed);
    if prev != hot {
        let desc = BTN_IDS.iter().position(|&id| id == hot as usize)
            .map(|i| BTN_HINTS[i]).unwrap_or(DEFAULT_HINT);
        set_hint(hwnd, desc);
        update_track_tip(hwnd, hot, &pt);
    }
    for id in [prev, hot] {
        if id >= 0 {
            let b = GetDlgItem(hwnd, id as i32);
            if b != 0 { InvalidateRect(b, ptr::null(), 0); }
        }
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: UINT, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => {
            let mut rc = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(hwnd, &mut rc);
            let br = brush(BG);
            FillRect(wparam as HDC, &rc, br);
            DeleteObject(br as HANDLE);
            TRUE as LRESULT
        }
        WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC => {
            let hdc = wparam as HDC;
            let is_edit = msg == WM_CTLCOLOREDIT;
            let id = GetDlgCtrlID(lparam as HWND) as usize;
            if is_edit {
                SetTextColor(hdc, TEXT);
                SetBkColor(hdc, LOG_BG);
                return brush(LOG_BG) as LRESULT;
            }
            let fg = match id {
                ID_STATUS => TEXT,
                ID_HINT => HINT_FG,
                ID_QR_TIP1 => GOLD,
                _ => MUTED,
            };
            SetTextColor(hdc, fg);
            SetBkColor(hdc, BG);
            brush(BG) as LRESULT
        }
        WM_PAINT => {
            let mut ps = PaintStruct {
                hdc: 0, fErase: 0,
                rcPaint: Rect { left: 0, top: 0, right: 0, bottom: 0 },
                fRestore: 0, fIncUpdate: 0, rgbReserved: [0; 32],
            };
            let hdc = BeginPaint(hwnd, &mut ps);
            let card = Rect {
                left: QR_X, top: QR_Y,
                right: QR_X + QR_SIZE, bottom: QR_Y + QR_SIZE,
            };
            if !donate::draw_qr_preview(hdc, QR_X, QR_Y, QR_SIZE) {
                let white = brush(0x00FFFFFF);
                FillRect(hdc, &card, white);
                DeleteObject(white as HANDLE);
            }
            let border = brush(BORDER);
            FrameRect(hdc, &card, border);
            DeleteObject(border as HANDLE);
            EndPaint(hwnd, &ps);
            0
        }
        WM_DRAWITEM => {
            let di = &*(lparam as *const DrawItemStruct);
            draw_button(di.hDC, &di.rcItem, di.ctlID as usize,
                (di.itemState & ODS_SELECTED) != 0,
                (di.itemState & ODS_DISABLED) != 0);
            TRUE as LRESULT
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            match id {
                ID_BTN_APPLY | ID_BTN_CHECK | ID_BTN_UNDO | ID_BTN_GITHUB | ID_BTN_STRATA | ID_BTN_HF => {
                    if WORKING.load(Ordering::Relaxed) { return 0; }
                    let mode = match id {
                        ID_BTN_CHECK => Mode::Check,
                        ID_BTN_UNDO => Mode::Undo,
                        ID_BTN_GITHUB => Mode::GithubOnly,
                        ID_BTN_STRATA => Mode::StrataOnly,
                        ID_BTN_HF => Mode::HfOnly,
                        _ => Mode::Apply,
                    };
                    let label = match id {
                        ID_BTN_CHECK => "仅体检",
                        ID_BTN_UNDO => "撤销改动",
                        ID_BTN_GITHUB => "只修 GitHub",
                        ID_BTN_STRATA => "只修 Strata",
                        ID_BTN_HF => "只修 HuggingFace",
                        _ => "一键修复",
                    };
                    WORKING.store(true, Ordering::Relaxed);
                    btn_enabled(false);
                    set_status(&format!("正在执行「{label}」，请稍候（含无代理 IP 实测，可能需要几十秒）..."));
                    append_log(hwnd, &[format!("\n>>> 开始执行：{label}")]);
                    thread::spawn(move || {
                        run_task(mode, &[]);
                        let h = MAIN_HWND.load(Ordering::Relaxed);
                        if h != 0 {
                            PostMessageW(h, WM_COMMAND, ID_TASK_DONE, 0);
                        }
                    });
                }
                ID_BTN_CLEAR => {
                    let edit = GetDlgItem(hwnd, ID_EDIT as i32);
                    if edit != 0 {
                        let empty = w("");
                        SendMessageW(edit, WM_SETTEXT, 0, empty.as_ptr() as LPARAM);
                    }
                }
                ID_TASK_DONE => {
                    WORKING.store(false, Ordering::Relaxed);
                    btn_enabled(true);
                    drain_log(hwnd);
                    set_status("已完成。若修改了 hosts 已自动刷新 DNS；回 Strata 点「重试下载」即可。");
                }
                _ => {}
            }
            0
        }
        WM_TIMER => {
            if wparam == ID_TIMER {
                drain_log(hwnd);
                update_hover(hwnd);
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE && !WORKING.load(Ordering::Relaxed) {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
            }
            0
        }
        WM_CLOSE => {
            if WORKING.load(Ordering::Relaxed) {
                let t = w("正在执行修复，请等待完成后再关闭窗口。");
                let c = w("请稍候");
                MessageBoxW(hwnd, t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
                return 0;
            }
            KillTimer(hwnd, ID_TIMER);
            PostQuitMessage(0);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run() {
    unsafe {
        let con = GetConsoleWindow();
        if con != 0 {
            ShowWindow(con, SW_HIDE);
        }
    }

    let cls = w("StrataCnSourceGuiClass");
    let title = w("Strata 国内源 & GitHub 直连修复工具（无需代理）");
    unsafe {
        let wc = WndClassExW {
            cbSize: std::mem::size_of::<WndClassExW>() as u32,
            style: 0,
            lpfnWndProc: wnd_proc as *const () as usize,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: 0,
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: 0,
        };
        if RegisterClassExW(&wc) == 0 {
            println!("[警告] GUI 窗口类注册失败，回退到命令行模式");
            run_task(Mode::Apply, &[]);
            return;
        }
        let sw = GetSystemMetrics(0);
        let sh = GetSystemMetrics(1);
        let win_w = 880;
        let win_h = 675;
        let x = (sw - win_w) / 2;
        let y = (sh - win_h) / 2;
        let hwnd = CreateWindowExW(
            0, cls.as_ptr(), title.as_ptr(),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_THICKFRAME,
            x, y, win_w, win_h,
            0, 0, 0, ptr::null_mut(),
        );
        if hwnd == 0 {
            println!("[警告] GUI 窗口创建失败，回退到命令行模式");
            run_task(Mode::Apply, &[]);
            return;
        }
        MAIN_HWND.store(hwnd, Ordering::Relaxed);
        build_ui(hwnd);
        ShowWindow(hwnd, SW_SHOW);
        UpdateWindow(hwnd);
        SetTimer(hwnd, ID_TIMER, 100, 0);
        append_log(hwnd, &[
            "Strata 国内源 & GitHub 直连修复工具 已就绪。".to_string(),
            "本工具完全免费；不开启任何代理。".to_string(),
            "点击「一键修复」自动完成：网络体检 → Strata 补 ModelScope 源 → 设置 HF_ENDPOINT → 修复 GitHub hosts。".to_string(),
            "提示：若修改 hosts 时提示无权限，请关闭窗口后右键「以管理员身份运行」本程序。".to_string(),
        ]);

        let mut msg = Msg {
            hwnd: 0, message: 0, wParam: 0, lParam: 0, time: 0,
            pt: Point { x: 0, y: 0 },
        };
        loop {
            let rc = GetMessageW(&mut msg, 0, 0, 0);
            if rc <= 0 { break; }
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
