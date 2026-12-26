#![windows_subsystem = "windows"]

//! strata-cn-source — 不开代理：Strata 国内模型源 + GitHub 直连 hosts 修复。
//!
//! 零外部 crate，纯 Rust + Win32 FFI；用 `rustc -O src/main.rs -o strata-cn-source.exe` 即可编译。
//!
//! 用法：
//!   strata-cn-source.exe            打开图形界面（默认，双击即用）
//!   strata-cn-source.exe --check    只诊断，不改动任何文件/注册表
//!   strata-cn-source.exe --undo     撤销本工具所做的全部改动
//!   strata-cn-source.exe --github-only   只修复 GitHub 直连
//!   strata-cn-source.exe --strata-only   只修复 Strata 国内源
//!   strata-cn-source.exe --hf-only       只修复 HuggingFace 国内源（HF_ENDPOINT）
//!   strata-cn-source.exe --strata-dir "D:\Some\Strata"   追加扫描目录（可重复）
//!   strata-cn-source.exe --help          显示命令行帮助

mod donate;
mod gui;

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::Duration;

static GUI_MODE: AtomicBool = AtomicBool::new(false);
static LOG_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// 统一输出：GUI 模式收集到日志缓冲，命令行模式直接打印
macro_rules! out {
    ($($arg:tt)*) => {{
        let line = format!($($arg)*);
        if GUI_MODE.load(Ordering::Relaxed) {
            if let Ok(mut q) = LOG_LINES.lock() {
                q.push(line);
            }
        } else {
            std::println!("{line}");
        }
    }};
}

#[derive(Clone, Copy)]
pub enum Mode {
    Apply,
    Check,
    Undo,
    GithubOnly,
    StrataOnly,
    HfOnly,
}

// ---------------------------------------------------------------------------
// Win32 FFI（注册表用户环境变量 + 广播环境变更）
// ---------------------------------------------------------------------------

type HANDLE = isize;
type DWORD = u32;
type LPCWSTR = *const u16;

const HKEY_CURRENT_USER: HANDLE = 0x8000_0001usize as isize;
const KEY_QUERY_VALUE: DWORD = 0x0001;
const KEY_SET_VALUE: DWORD = 0x0002;
const REG_SZ: DWORD = 1;
const REG_EXPAND_SZ: DWORD = 2;
const REG_DWORD: DWORD = 4;
const HWND_BROADCAST: HANDLE = 0xffff;
const WM_SETTINGCHANGE: u32 = 0x001A;
const SMTO_ABORTIFHUNG: u32 = 0x0002;

#[link(name = "advapi32")]
extern "system" {
    fn RegOpenKeyExW(
        hKey: HANDLE,
        lpSubKey: LPCWSTR,
        ulOptions: DWORD,
        samDesired: DWORD,
        phkResult: *mut HANDLE,
    ) -> i32;
    fn RegSetValueExW(
        hKey: HANDLE,
        lpValueName: LPCWSTR,
        dwReserved: DWORD,
        dwType: DWORD,
        lpData: *const u8,
        cbData: DWORD,
    ) -> i32;
    fn RegQueryValueExW(
        hKey: HANDLE,
        lpValueName: LPCWSTR,
        lpReserved: *mut DWORD,
        lpType: *mut DWORD,
        lpData: *mut u8,
        lpcbData: *mut DWORD,
    ) -> i32;
    fn RegDeleteValueW(hKey: HANDLE, lpValueName: LPCWSTR) -> i32;
    fn RegCloseKey(hKey: HANDLE) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn SendMessageTimeoutW(
        hWnd: HANDLE,
        Msg: u32,
        wParam: usize,
        lParam: LPCWSTR,
        fuFlags: u32,
        uTimeout: u32,
        lpdwResult: *mut usize,
    ) -> usize;
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn reg_query(root: HANDLE, subkey: &str, name: &str) -> Option<(DWORD, Vec<u8>)> {
    let mut key: HANDLE = 0;
    let sub = wide(subkey);
    if unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) } != 0 {
        return None;
    }
    let wname = wide(name);
    let mut ty: DWORD = 0;
    let mut size: DWORD = 0;
    let rc = unsafe {
        RegQueryValueExW(key, wname.as_ptr(), std::ptr::null_mut(), &mut ty, std::ptr::null_mut(), &mut size)
    };
    if rc != 0 || size == 0 {
        unsafe { RegCloseKey(key) };
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    let rc = unsafe {
        RegQueryValueExW(key, wname.as_ptr(), std::ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut size)
    };
    unsafe { RegCloseKey(key) };
    if rc != 0 {
        return None;
    }
    buf.truncate(size as usize);
    Some((ty, buf))
}

fn user_env(name: &str) -> Option<String> {
    let (ty, buf) = reg_query(HKEY_CURRENT_USER, "Environment", name)?;
    if ty != REG_SZ && ty != REG_EXPAND_SZ {
        return None;
    }
    let words: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let words = words.into_iter().take_while(|&w| w != 0).collect::<Vec<u16>>();
    Some(String::from_utf16_lossy(&words))
}

fn proxy_enabled() -> Option<u32> {
    let (ty, buf) = reg_query(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        "ProxyEnable",
    )?;
    if ty == REG_DWORD && buf.len() >= 4 {
        Some(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))
    } else {
        None
    }
}

fn set_user_env(name: &str, value: &str) -> Result<(), String> {
    let mut key: HANDLE = 0;
    let sub = wide("Environment");
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
    if rc != 0 {
        return Err(format!("RegOpenKeyExW(HKCU\\Environment) 失败: {rc}"));
    }
    let wname = wide(name);
    let wval = wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(wval.as_ptr() as *const u8, wval.len() * 2) };
    let rc = unsafe {
        RegSetValueExW(key, wname.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as DWORD)
    };
    unsafe { RegCloseKey(key) };
    if rc != 0 {
        return Err(format!("RegSetValueExW({name}) 失败: {rc}"));
    }
    broadcast_env();
    Ok(())
}

fn delete_user_env(name: &str) -> Result<(), String> {
    let mut key: HANDLE = 0;
    let sub = wide("Environment");
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
    if rc != 0 {
        return Err(format!("RegOpenKeyExW(HKCU\\Environment) 失败: {rc}"));
    }
    let wname = wide(name);
    let rc = unsafe { RegDeleteValueW(key, wname.as_ptr()) };
    unsafe { RegCloseKey(key) };
    if rc != 0 && rc != 2 {
        return Err(format!("RegDeleteValueW({name}) 失败: {rc}"));
    }
    broadcast_env();
    Ok(())
}

fn broadcast_env() {
    let text = wide("Environment");
    let mut result: usize = 0;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            text.as_ptr(),
            SMTO_ABORTIFHUNG,
            3000,
            &mut result,
        );
    }
}

// ---------------------------------------------------------------------------
// 网络诊断（无代理直连）
// ---------------------------------------------------------------------------

fn tcp_probe(host: &str, port: u16) -> (bool, Vec<SocketAddr>, String) {
    let addrs: Vec<SocketAddr> = match (host, port).to_socket_addrs() {
        Ok(it) => it.collect(),
        Err(e) => return (false, Vec::new(), format!("DNS 失败: {e}")),
    };
    let mut detail = Vec::new();
    for addr in &addrs {
        match TcpStream::connect_timeout(addr, Duration::from_millis(2000)) {
            Ok(_) => {
                detail.push(format!("{addr} OK"));
                return (true, addrs, detail.join(", "));
            }
            Err(e) => detail.push(format!("{addr} {e}")),
        }
    }
    (false, addrs, detail.join(" | "))
}

/// 创建不弹出控制台窗口的子进程命令（CREATE_NO_WINDOW），避免 GUI 修复时闪烁黑框
fn hidden_command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.creation_flags(0x0800_0000);
    cmd
}

fn curl_https(url: &str) -> Option<String> {
    let out = hidden_command("curl.exe")
        .args(["--noproxy", "*", "-sS", "-I", "-L", "-o", "NUL", "-w", "%{http_code} %{speed_download}"])
        .args(["--connect-timeout", "5", "--max-time", "12", url])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() { None } else { Some(s) }
}

fn show_network() {
    out!("=== 1. 网络诊断（全部禁用代理）===");
    for host in ["github.com", "huggingface.co", "hf-mirror.com", "www.modelscope.cn"] {
        let (ok, addrs, detail) = tcp_probe(host, 443);
        let ips: Vec<String> = addrs.iter().map(|a| a.ip().to_string()).collect();
        out!(
            "  {:<22} TCP443={:<4} DNS=[{}]  {}",
            host,
            if ok { "OK" } else { "FAIL" },
            ips.join(", "),
            if ok { String::new() } else { detail }
        );
    }
    if let Some(r) = curl_https("https://github.com") {
        out!("  github.com HTTPS HEAD/GET -> {r}");
    }
    if let Some(r) = curl_https("https://hf-mirror.com") {
        out!("  hf-mirror.com HTTPS HEAD/GET -> {r}");
    }
    if let Some(r) = curl_https("https://www.modelscope.cn") {
        out!("  www.modelscope.cn HTTPS HEAD/GET -> {r}");
    }
    let ie_proxy = env::var("HTTPS_PROXY").unwrap_or_default();
    let sys_proxy = proxy_enabled().map(|v| v.to_string()).unwrap_or_else(|| "未设置".into());
    out!("  系统代理 ProxyEnable={sys_proxy}（当前进程 HTTPS_PROXY={}）", if ie_proxy.is_empty() { "无" } else { &ie_proxy });
}

/// GitHub 专项诊断（不测 HuggingFace / 国内模型源，避免与「只修 GitHub」无关耗时）
fn show_github_network() {
    out!("=== 1. GitHub 网络诊断（全部禁用代理）===");
    for host in GH_REQUIRED {
        let (ok, addrs, detail) = tcp_probe(host, 443);
        let ips: Vec<String> = addrs.iter().map(|a| a.ip().to_string()).collect();
        out!(
            "  {:<22} TCP443={:<4} DNS=[{}]  {}",
            host,
            if ok { "OK" } else { "FAIL" },
            ips.join(", "),
            if ok { String::new() } else { detail }
        );
    }
    if let Some(r) = curl_https("https://github.com") {
        out!("  github.com HTTPS HEAD/GET -> {r}");
    }
    let ie_proxy = env::var("HTTPS_PROXY").unwrap_or_default();
    let sys_proxy = proxy_enabled().map(|v| v.to_string()).unwrap_or_else(|| "未设置".into());
    out!("  系统代理 ProxyEnable={sys_proxy}（当前进程 HTTPS_PROXY={}）", if ie_proxy.is_empty() { "无" } else { &ie_proxy });
}

/// HuggingFace 专项诊断（不测 GitHub，避免与「只修 HuggingFace」无关耗时）
fn show_hf_network() {
    out!("=== 1. HuggingFace 网络诊断（全部禁用代理）===");
    for host in ["huggingface.co", "hf-mirror.com", "www.modelscope.cn"] {
        let (ok, addrs, detail) = tcp_probe(host, 443);
        let ips: Vec<String> = addrs.iter().map(|a| a.ip().to_string()).collect();
        out!(
            "  {:<22} TCP443={:<4} DNS=[{}]  {}",
            host,
            if ok { "OK" } else { "FAIL" },
            ips.join(", "),
            if ok { String::new() } else { detail }
        );
    }
    if let Some(r) = curl_https("https://huggingface.co") {
        out!("  huggingface.co HTTPS HEAD/GET -> {r}");
    } else {
        out!("  huggingface.co HTTPS HEAD/GET -> 失败（国内直连易卡住，需走国内镜像）");
    }
    if let Some(r) = curl_https("https://hf-mirror.com") {
        out!("  hf-mirror.com HTTPS HEAD/GET -> {r}");
    } else {
        out!("  hf-mirror.com HTTPS HEAD/GET -> 失败（请检查网络）");
    }
    let sys_proxy = proxy_enabled().map(|v| v.to_string()).unwrap_or_else(|| "未设置".into());
    out!("  系统代理 ProxyEnable={sys_proxy}（本工具测试不使用代理）");
}

// ---------------------------------------------------------------------------
// 文件发现与修复
// ---------------------------------------------------------------------------

const BACKUP_EXT: &str = "strata-cn-source.bak";
const MS_ENTRY: &str = r#"{"kind": "http", "site": "modelscope.cn", "base": "https://www.modelscope.cn/models/ISTA-DASLab/NemoChonk-Nano-95B-A7B-Preview-GSQ-RCO-GGUF/resolve/master"}"#;
const HF_ENDPOINT: &str = "https://hf-mirror.com";

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn push_unique(list: &mut Vec<PathBuf>, path: PathBuf) {
    if !list.iter().any(|p| same_path(p, &path)) {
        list.push(path);
    }
}

fn read_install_paths(path: &Path) -> Vec<String> {
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    // 从 JSON 的 "installs": [ ... ] 里提取路径字符串，避免引入 serde
    let mut out = Vec::new();
    if let Some(at) = text.find("\"installs\"") {
        let rest = &text[at..];
        let bytes = rest.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'"' {
                let start = i + 1;
                let mut j = start;
                while j < bytes.len() {
                    if bytes[j] == b'\\' { j += 2; continue; }
                    if bytes[j] == b'"' { break; }
                    j += 1;
                }
                if j < bytes.len() {
                    let raw = &rest[start..j];
                    let unescaped = raw.replace("\\\\", "\\");
                    if unescaped.starts_with(":\\") || unescaped.contains(":\\") || unescaped.starts_with('/') {
                        out.push(unescaped);
                    }
                    i = j + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
    out
}

fn discover_roots(extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Ok(local) = env::var("LOCALAPPDATA") {
        push_unique(&mut roots, PathBuf::from(local).join("Strata"));
    }
    if let Ok(appdata) = env::var("APPDATA") {
        push_unique(&mut roots, PathBuf::from(appdata).join("Strata"));
    }
    for extra_dir in extra {
        push_unique(&mut roots, extra_dir.clone());
    }
    // 从 app-settings.json 的 installs 数组补充安装目录（例如 D:\、F:\ 上的 Strata）
    let settings = roots.iter().find(|r| r.join("app-settings.json").exists()).map(|r| r.join("app-settings.json"));
    if let Some(sp) = settings {
        for inst in read_install_paths(&sp) {
            push_unique(&mut roots, PathBuf::from(inst));
        }
    }
    roots
}

fn discover_sources(roots: &[PathBuf], extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut bases: Vec<PathBuf> = Vec::new();
    for root in roots.iter().chain(extra.iter()) {
        push_unique(&mut bases, root.clone());
        for sub in ["components", "control", "install"] {
            push_unique(&mut bases, root.join(sub));
        }
    }
    for base in &bases {
        // <base>/data/nemochonk-sources.json
        let direct = base.join("data").join("nemochonk-sources.json");
        if direct.is_file() { push_unique(&mut found, direct); }
        // <base>/control/*/data/nemochonk-sources.json
        let ctrl = base.join("control");
        if let Ok(entries) = fs::read_dir(&ctrl) {
            for e in entries.flatten() {
                let p = e.path().join("data").join("nemochonk-sources.json");
                if p.is_file() { push_unique(&mut found, p); }
            }
        }
    }
    found
}

fn backup_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_string_lossy().into_owned();
    s.push('.');
    s.push_str(BACKUP_EXT);
    PathBuf::from(s)
}

fn backup_once(path: &Path, apply: bool) -> Result<PathBuf, String> {
    let bak = backup_path(path);
    if !bak.exists() {
        if apply {
            fs::copy(path, &bak).map_err(|e| format!("备份失败 {}: {e}", bak.display()))?;
        }
    }
    Ok(bak)
}

/// 返回 gsqrco_sources 数组的字节范围 (start_of_'[', end_after_']')，或 None。
fn gsqrco_array(text: &str) -> Option<(usize, usize)> {
    let key = text.find("\"gsqrco_sources\"")?;
    let rest = &text[key..];
    let open = rest.find('[')? + key;
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    for i in open..bytes.len() {
        let c = bytes[i];
        if in_str {
            if esc { esc = false; }
            else if c == b'\\' { esc = true; }
            else if c == b'"' { in_str = false; }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' => depth += 1,
            b']' => {
                depth -= 1;
                if depth == 0 { return Some((open, i + 1)); }
            }
            _ => {}
        }
    }
    None
}

fn patch_nemochonk(path: &Path, apply: bool, undo: bool) {
    let bak = backup_path(path);
    if undo {
        if bak.exists() {
            if apply {
                match fs::copy(&bak, path) {
                    Ok(_) => { let _ = fs::remove_file(&bak); out!("  [恢复] {}", path.display()); }
                    Err(e) => out!("  [失败] 恢复 {} : {e}", path.display()),
                }
            } else {
                out!("  [可恢复] {} <- {}", path.display(), bak.display());
            }
        } else {
            out!("  [跳过] 无备份: {}", path.display());
        }
        return;
    }
    let text = match fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => { out!("  [失败] 读取 {} : {e}", path.display()); return; }
    };
    let (open, close) = match gsqrco_array(&text) {
        Some(r) => r,
        None => { out!("  [跳过] 无 gsqrco_sources: {}", path.display()); return; }
    };
    let array = &text[open..close];
    if array.contains("\"modelscope.cn\"") && array.contains("ISTA-DASLab/NemoChonk-Nano-95B-A7B-Preview-GSQ-RCO-GGUF") {
        out!("  [已是国内源] {}", path.display());
        return;
    }
    let inner = &text[open + 1..close - 1];
    let empty = inner.trim().is_empty();
    let insert = if empty { MS_ENTRY.to_string() } else { format!("{MS_ENTRY},") };
    let mut patched = String::with_capacity(text.len() + insert.len() + 4);
    patched.push_str(&text[..open + 1]);
    patched.push_str(&insert);
    patched.push_str(&text[open + 1..]);
    if apply {
        match backup_once(path, true).and_then(|_| fs::write(path, &patched).map_err(|e| e.to_string())) {
            Ok(_) => out!("  [已修复] {}  (备份: {})", path.display(), bak.display()),
            Err(e) => out!("  [失败] {} : {e}", path.display()),
        }
    } else {
        out!("  [待修复] {}  (将插入 ModelScope 源)", path.display());
    }
}

fn download_source_path(root: &Path) -> Option<PathBuf> {
    let p = root.join("download-source.json");
    if p.exists() { Some(p) } else { None }
}

fn patch_download_source(root: &Path, apply: bool, undo: bool) {
    let path = match download_source_path(root) {
        Some(p) => p,
        None => return,
    };
    let bak = backup_path(&path);
    if undo {
        if bak.exists() {
            if apply {
                match fs::copy(&bak, &path) {
                    Ok(_) => { let _ = fs::remove_file(&bak); out!("  [恢复] {}", path.display()); }
                    Err(e) => out!("  [失败] 恢复 {} : {e}", path.display()),
                }
            } else {
                out!("  [可恢复] {}", path.display());
            }
        }
        return;
    }
    let text = fs::read_to_string(&path).unwrap_or_default();
    let already = text.contains("\"download_source\"") && text.to_ascii_lowercase().contains("modelscope");
    if already {
        out!("  [已是 modelscope] {}", path.display());
        return;
    }
    let new_text = "{\"download_source\":\"modelscope\"}\n";
    if apply {
        match backup_once(&path, true).and_then(|_| fs::write(&path, new_text).map_err(|e| e.to_string())) {
            Ok(_) => out!("  [已修复] {}  (备份: {})", path.display(), bak.display()),
            Err(e) => out!("  [失败] {} : {e}", path.display()),
        }
    } else {
        out!("  [待修复] {} -> modelscope", path.display());
    }
}

fn patch_env(apply: bool, undo: bool) {
    let current = user_env("HF_ENDPOINT");
    if undo {
        match current.as_deref() {
            Some(v) if v == HF_ENDPOINT => {
                if apply {
                    match delete_user_env("HF_ENDPOINT") {
                        Ok(_) => out!("  [已删除] 用户级 HF_ENDPOINT"),
                        Err(e) => out!("  [失败] {e}"),
                    }
                } else {
                    out!("  [可删除] 用户级 HF_ENDPOINT");
                }
            }
            Some(v) => out!("  [保留] HF_ENDPOINT={v}（非本工具设置）"),
            None => out!("  [跳过] HF_ENDPOINT 未设置"),
        }
        return;
    }
    match current.as_deref() {
        Some(v) if v == HF_ENDPOINT => out!("  [已是国内源] 用户级 HF_ENDPOINT={HF_ENDPOINT}"),
        Some(v) => {
            out!("  [注意] 已存在 HF_ENDPOINT={v}，保持原值不动");
        }
        None => {
            if apply {
                match set_user_env("HF_ENDPOINT", HF_ENDPOINT) {
                    Ok(_) => out!("  [已设置] 用户级 HF_ENDPOINT={HF_ENDPOINT}（重启 Strata 后生效）"),
                    Err(e) => out!("  [失败] {e}"),
                }
            } else {
                out!("  [待设置] 用户级 HF_ENDPOINT={HF_ENDPOINT}");
            }
        }
    }
}

/// HuggingFace 专项修复：只配置用户级 HF_ENDPOINT，不改 hosts / Strata 文件
fn patch_hf_only(apply: bool, undo: bool) {
    out!("  目标：HuggingFace 国内镜像 {HF_ENDPOINT}");
    patch_env(apply, undo);
    if let Some(1) = proxy_enabled() {
        out!("  [提示] 系统代理处于开启状态；若程序仍卡在 huggingface.co，请确认该程序支持 HF_ENDPOINT。");
    }
    if apply && !undo {
        out!("  [提示] 完全退出 Strata / Python 等程序再重新打开，HF_ENDPOINT 才会生效。");
    }
}

// ---------------------------------------------------------------------------
// GitHub 直连修复（hosts + 无代理实测，自动适配其他电脑）
// ---------------------------------------------------------------------------

const GH_START: &str = "# GitHub Hosts Start";
const GH_END: &str = "# GitHub Hosts End";

const GH_DOMAINS: &[&str] = &[
    "github.com",
    "api.github.com",
    "codeload.github.com",
    "uploads.github.com",
    "raw.githubusercontent.com",
    "objects.githubusercontent.com",
    "avatars.githubusercontent.com",
    "media.githubusercontent.com",
    "user-images.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github.githubassets.com",
];
const GH_REQUIRED: &[&str] = &[
    "github.com",
    "api.github.com",
    "raw.githubusercontent.com",
    "codeload.github.com",
];
const FASTLY_133: &[&str] = &[
    "185.199.108.133",
    "185.199.109.133",
    "185.199.110.133",
    "185.199.111.133",
];
const ASSETS_ALL: &[&str] = &[
    "185.199.108.215",
    "185.199.109.215",
    "185.199.110.215",
    "185.199.111.215",
    "185.199.108.154",
    "185.199.109.154",
    "185.199.110.154",
    "185.199.111.154",
];
/// 当 DoH 不可用时用于兜底探测的 GitHub 官方/现行段 IP（多备 IP 便于系统自动切换）
const GH_FALLBACK: &[&str] = &[
    // 通用前端：实测可同时服务 github.com / api / raw / codeload（200/301）
    "140.82.112.3",
    "140.82.113.3",
    "140.82.114.3",
    "140.82.116.3",
    "20.27.177.113",
    "20.247.166.64",
    "20.6.7.17",
    "20.200.245.247",
    "140.82.115.3",
    "140.82.118.4",
    "20.205.243.166",
    "20.205.243.168",
    "20.205.243.165",
    "20.205.243.161",
    "57.155.223.240",
    "20.6.7.10",
    "20.6.7.16",
];

fn hosts_path() -> PathBuf {
    let root = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    PathBuf::from(root)
        .join("System32")
        .join("drivers")
        .join("etc")
        .join("hosts")
}

fn is_gh_domain(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    h == "github.com" || h.ends_with(".github.com") || h.ends_with(".githubusercontent.com")
}

fn is_ipv4(s: &str) -> bool {
    s.parse::<std::net::Ipv4Addr>().is_ok()
}

/// 解析 hosts 中的非注释行，返回 (ip, host) 列表
fn parse_hosts(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        let mut it = line.split_whitespace();
        let ip = match it.next() {
            Some(s) if is_ipv4(s) => s.to_string(),
            _ => continue,
        };
        for host in it {
            out.push((ip.clone(), host.to_ascii_lowercase()));
        }
    }
    out
}

/// 用 curl --resolve 强制指定 IP，验证 TCP + TLS 证书 + HTTP 可达性（禁用任何代理）
fn probe_resolve(host: &str, ip: &str) -> Option<(u32, f64)> {
    let resolve = format!("{host}:443:{ip}");
    let url = format!("https://{host}/");
    let out = hidden_command("curl.exe")
        .args([
            "--noproxy", "*", "-sS", "-I", "-L", "-o", "NUL",
            "-w", "%{http_code} %{time_total}",
            "--resolve", &resolve,
            "--connect-timeout", "3", "--max-time", "6", &url,
        ])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let mut it = s.split_whitespace();
    let code: u32 = it.next()?.parse().ok()?;
    let secs: f64 = it.next()?.parse().ok()?;
    // 400 表示 TLS 虽通但被 GitHub 其他服务前端拒绝，不能算可用；raw 等根路径 404 属正常
    if (200..400).contains(&code) || code == 404 {
        Some((code, secs))
    } else {
        None
    }
}

/// 最多 12 路并行探测，返回 (ip, host, Option<(http_code, seconds)>)
fn probe_many(tasks: &[(String, String)]) -> Vec<(String, String, Option<(u32, f64)>)> {
    let mut out = Vec::new();
    for chunk in tasks.chunks(12) {
        let (tx, rx) = mpsc::channel();
        let mut handles = Vec::new();
        for (ip, host) in chunk {
            let tx = tx.clone();
            let ip = ip.clone();
            let host = host.clone();
            handles.push(thread::spawn(move || {
                let r = probe_resolve(&host, &ip);
                let _ = tx.send((ip, host, r));
            }));
        }
        drop(tx);
        for r in rx {
            out.push(r);
        }
        for h in handles {
            let _ = h.join();
        }
    }
    out
}

/// 阿里 / 公共 DoH 获取 A 记录，失败返回空列表
fn doh_a(host: &str) -> Vec<String> {
    let urls = [
        format!("https://dns.alidns.com/resolve?name={host}&type=A"),
        format!("https://223.5.5.5/resolve?name={host}&type=A"),
        format!("https://cloudflare-dns.com/dns-query?name={host}&type=A"),
    ];
    for url in &urls {
        let out = match hidden_command("curl.exe")
            .args(["--noproxy", "*", "-sS", "--max-time", "6", url])
            .output()
        {
            Ok(o) if o.status.success() => o,
            _ => continue,
        };
        let s = String::from_utf8_lossy(&out.stdout);
        let mut ips: Vec<String> = Vec::new();
        for seg in s.split("\"data\"") {
            let rest = seg.trim_start();
            if let Some(rest) = rest.strip_prefix(':') {
                let rest = rest.trim_start();
                if let Some(end) = rest.find('"') {
                    let ip = &rest[..end];
                    if is_ipv4(ip) && !ips.iter().any(|x| x == ip) {
                        ips.push(ip.to_string());
                    }
                }
            }
        }
        if !ips.is_empty() {
            return ips;
        }
    }
    Vec::new()
}

fn candidate_ips(host: &str) -> Vec<String> {
    let mut out = doh_a(host);
    let fallback: &[&str] = match host {
        "github.com" => GH_FALLBACK,
        "github.githubassets.com" => ASSETS_ALL,
        h if h.ends_with(".githubusercontent.com") => FASTLY_133,
        "api.github.com" => &[
            "20.205.243.168", "140.82.112.5", "140.82.113.5", "140.82.114.5",
            "20.27.177.116", "20.6.7.10",
            "140.82.112.3", "140.82.116.3", "20.27.177.113", "20.247.166.64", "20.200.245.247",
        ],
        "codeload.github.com" => &[
            "20.247.166.65", "57.155.223.241", "20.6.7.16", "140.82.112.9", "140.82.113.9",
            "140.82.112.3", "140.82.116.3", "20.27.177.113", "20.247.166.64", "20.200.245.247",
        ],
        "uploads.github.com" => &["20.205.243.161"],
        _ => GH_FALLBACK,
    };
    for ip in fallback {
        let s = (*ip).to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out
}

fn target_count(host: &str) -> usize {
    if host == "github.com" { 12 } else { 6 }
}

fn flush_dns() {
    let _ = hidden_command("ipconfig").args(["/flushdns"]).status();
}

/// hosts 备份候选路径：优先用户目录（System32\drivers\etc 通常禁止普通用户新建文件）
fn host_backup_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(local) = env::var("LOCALAPPDATA") {
        out.push(
            PathBuf::from(local)
                .join("strata-cn-source")
                .join("hosts.strata-cn-source.bak"),
        );
    }
    out.push(backup_path(&hosts_path()));
    out
}

fn backup_hosts_once() -> Result<PathBuf, String> {
    let cands = host_backup_candidates();
    // 每次修改前刷新备份为「本次修改前」的 hosts，保证 --undo 精确回退
    for b in &cands {
        if let Some(parent) = b.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::copy(hosts_path(), b).is_ok() {
            return Ok(b.clone());
        }
    }
    Err("无法创建 hosts 备份（需可写的 %LOCALAPPDATA% 或管理员权限）".into())
}

fn write_hosts(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(hosts_path())
        .map_err(|e| format!("打开 hosts 失败: {e}（需管理员权限）"))?;
    f.write_all(text.as_bytes())
        .map_err(|e| format!("写入 hosts 失败: {e}"))?;
    Ok(())
}

/// 移除所有 github 相关行（无论是否在标记块内），保留用户其他 hosts 条目
fn clean_gh_lines(text: &str) -> String {
    let mut kept: Vec<&str> = Vec::new();
    for line in text.lines() {
        let body = line.split('#').next().unwrap_or("").trim();
        let mut it = body.split_whitespace();
        let ip = it.next().unwrap_or("");
        let gh = it.any(is_gh_domain);
        if !gh || !is_ipv4(ip) {
            kept.push(line);
        }
    }
    let mut out = kept.join("\r\n");
    if !out.is_empty() && !out.ends_with('\n') {
        out.push_str("\r\n");
    }
    out
}

fn replace_gh_block(text: &str, block: &str) -> String {
    let cleaned = clean_gh_lines(text);
    let start = cleaned.find(GH_START);
    let end = cleaned.find(GH_END);
    if let (Some(s), Some(e)) = (start, end) {
        if s < e {
            let e = e + GH_END.len();
            let e = cleaned[e..].find('\n').map(|n| e + n + 1).unwrap_or(e);
            let mut out = String::with_capacity(cleaned.len() + block.len());
            out.push_str(&cleaned[..s]);
            out.push_str(block);
            out.push_str(&cleaned[e..]);
            return out;
        }
    }
    cleaned + block
}

fn patch_github(apply: bool, undo: bool) {
    let path = hosts_path();
    if undo {
        match host_backup_candidates().into_iter().find(|b| b.exists()) {
            Some(bak) => {
                if apply {
                    let r = fs::read_to_string(&bak)
                        .map_err(|e| e.to_string())
                        .and_then(|t| write_hosts(&t));
                    match r {
                        Ok(_) => {
                            let _ = fs::remove_file(&bak);
                            flush_dns();
                            out!("  [已恢复] {} <- {} 并刷新 DNS", path.display(), bak.display());
                        }
                        Err(e) => out!("  [失败] 恢复 hosts : {e}（需管理员权限）"),
                    }
                } else {
                    out!("  [可恢复] {} <- {}", path.display(), bak.display());
                }
            }
            None => out!("  [跳过] 无 hosts 备份"),
        }
        return;
    }

    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => { out!("  [失败] 读取 {} : {e}", path.display()); return; }
    };
    let entries = parse_hosts(&text);
    let gh_entries: Vec<(String, String)> = entries
        .into_iter()
        .filter(|(_, h)| is_gh_domain(h))
        .collect();
    let tasks: Vec<(String, String)> = gh_entries
        .iter()
        .map(|(ip, host)| (ip.clone(), host.clone()))
        .collect();
    let probed = probe_many(&tasks);
    let mut ok_info: HashMap<(String, String), (u32, f64)> = HashMap::new();
    let mut bad: Vec<(String, String)> = Vec::new();
    for (ip, host, res) in &probed {
        if let Some(r) = res {
            ok_info.insert((ip.clone(), host.clone()), *r);
        } else {
            bad.push((ip.clone(), host.clone()));
        }
    }
    for dom in GH_REQUIRED {
        let n = ok_info.keys().filter(|(_, h)| h == dom).count();
        out!("  {:<42} 可用 IP={} {}", dom, n, if n == 0 { "[需修复]" } else { "" });
    }
    if !bad.is_empty() {
        out!("  失效条目 {} 条: {}", bad.len(),
            bad.iter().take(6).map(|(ip, h)| format!("{ip} {h}")).collect::<Vec<_>>().join(", "));
    }
    let healthy = bad.is_empty()
        && GH_REQUIRED.iter().all(|dom| ok_info.keys().any(|(_, h)| h == dom));
    if healthy {
        out!("  [已是直连可用] hosts 无需修改（{} 条 GitHub 条目全部实测通过）", gh_entries.len());
        return;
    }

    // 增量修复：保留已实测可用的条目，只为缺口域名补 IP（避免瞬时抖动误删好条目）
    let mut chosen: Vec<(String, String)> = ok_info.keys().cloned().collect();
    let mut need: Vec<&str> = Vec::new();
    for dom in GH_DOMAINS {
        let n = chosen.iter().filter(|(_, h)| h == dom).count();
        let min = if *dom == "github.com" {
            3
        } else if GH_REQUIRED.contains(dom) {
            1
        } else {
            0
        };
        let had = gh_entries.iter().any(|(_, h)| h == dom);
        if n < min || (had && n == 0) {
            need.push(dom);
        }
    }
    if !need.is_empty() {
        let mut all_tasks: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for dom in &need {
            for ip in candidate_ips(dom).into_iter().take(20) {
                let key = (ip.clone(), (*dom).to_string());
                if seen.insert(key) {
                    all_tasks.push((ip, (*dom).to_string()));
                }
            }
        }
        out!("  正在无代理实测 {} 个候选 IP（TLS 证书 + HTTPS）...", all_tasks.len());
        let results = probe_many(&all_tasks);
        for dom in &need {
            let mut good: Vec<(u32, f64, String)> = results
                .iter()
                .filter_map(|(ip, h, r)| {
                    if h == dom {
                        r.map(|(code, secs)| (code, secs, ip.clone()))
                    } else {
                        None
                    }
                })
                .collect();
            good.sort_by(|a, b| {
                let ka = (if a.0 == 200 { 0 } else { 1 }, a.1);
                let kb = (if b.0 == 200 { 0 } else { 1 }, b.1);
                ka.0.cmp(&kb.0).then_with(|| {
                    ka.1.partial_cmp(&kb.1)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
            });
            let have = chosen.iter().filter(|(_, h)| h == dom).count();
            let add = target_count(dom).saturating_sub(have);
            for (code, secs, ip) in good.into_iter().take(add) {
                let key = (ip.clone(), (*dom).to_string());
                ok_info.insert(key.clone(), (code, secs));
                if !chosen.contains(&key) {
                    chosen.push(key);
                }
            }
        }
    }
    // 链路波动时实测通过数可能偏少：补足已核实的 GitHub 官方前端 IP 作为备选，
    // 便于系统在前几条不通时自动切换（备选排在所有实测通过 IP 之后）
    const GH_WELL_KNOWN: &[&str] = &[
        "140.82.112.3", "140.82.113.3", "140.82.114.3", "140.82.116.3",
        "20.27.177.113", "20.247.166.64", "20.6.7.17", "20.200.245.247",
        "20.205.243.166", "20.205.243.168",
    ];
    const API_WELL_KNOWN: &[&str] = &[
        "140.82.112.5", "140.82.113.5", "140.82.114.5", "20.27.177.116", "20.205.243.168",
    ];
    let mut fill_backup = |dom: &str, pool: &[&str], want: usize| {
        for ip in pool {
            if chosen.iter().filter(|(_, h)| h == dom).count() >= want {
                break;
            }
            let key = ((*ip).to_string(), dom.to_string());
            if !chosen.contains(&key) {
                chosen.push(key);
            }
        }
    };
    fill_backup("github.com", GH_WELL_KNOWN, 10);
    fill_backup("api.github.com", API_WELL_KNOWN, 4);

    // 按域名固定顺序输出；同域名内按实测耗时升序（200 优先），把最快的 IP 放首位便于优先连接
    let mut ordered: Vec<(String, String)> = Vec::new();
    for dom in GH_DOMAINS {
        let mut group: Vec<(String, String)> = chosen
            .iter()
            .filter(|(_, h)| h == dom)
            .cloned()
            .collect();
        group.sort_by(|a, b| {
            let ka = ok_info.get(a).map(|&(c, s)| (if c == 200 { 0 } else { 1 }, s)).unwrap_or((2, 999.0));
            let kb = ok_info.get(b).map(|&(c, s)| (if c == 200 { 0 } else { 1 }, s)).unwrap_or((2, 999.0));
            ka.0.cmp(&kb.0).then_with(|| ka.1.partial_cmp(&kb.1).unwrap_or(std::cmp::Ordering::Equal))
        });
        ordered.append(&mut group);
    }
    let chosen = ordered;
    if !chosen.iter().any(|(_, h)| h == "github.com") {
        out!("  [失败] 未找到任何可直连的 github.com IP，请稍后重试或检查网络");
        return;
    }
    let mut block = String::new();
    block.push_str("# GitHub Hosts Start (strata-cn-source, direct-connect verified, no proxy)\r\n");
    for (ip, host) in &chosen {
        block.push_str(ip);
        block.push(' ');
        block.push_str(host);
        block.push_str("\r\n");
    }
    block.push_str("# GitHub Hosts End\r\n");
    let new_text = replace_gh_block(&text, &block);
    if !apply {
        out!("  [待修复] 将写入 {} 条实测可用条目到 {}", chosen.len(), path.display());
        for (ip, host) in chosen.iter().filter(|(_, h)| *h == "github.com").take(3) {
            out!("      {ip} {host}");
        }
        return;
    }
    // 写权限预检
    if let Err(e) = fs::OpenOptions::new().write(true).open(&path) {
        out!("  [失败] 无 hosts 写权限: {e}；请右键「以管理员身份运行」本程序");
        return;
    }
    match backup_hosts_once().and_then(|bak| write_hosts(&new_text).map(|_| bak)) {
        Ok(bak) => {
            flush_dns();
            out!("  [已修复] 写入 {} 条实测可用条目并刷新 DNS（备份: {}）", chosen.len(), bak.display());
        }
        Err(e) => out!("  [失败] {e}"),
    }
}

/// 核心诊断与修复流程，GUI 与命令行共用
pub fn run_task(mode: Mode, extra: &[PathBuf]) {
    let check = matches!(mode, Mode::Check);
    let undo = matches!(mode, Mode::Undo);
    let github_only = matches!(mode, Mode::GithubOnly);
    let hf_only = matches!(mode, Mode::HfOnly);
    let apply = !check;
    out!("strata-cn-source | 模式: {}", if check {
        "仅诊断"
    } else if undo {
        "撤销"
    } else if github_only {
        "只修 GitHub"
    } else if matches!(mode, Mode::StrataOnly) {
        "只修 Strata 国内源"
    } else if hf_only {
        "只修 HuggingFace 国内源"
    } else {
        "诊断并修复"
    });

    if hf_only {
        show_hf_network();
        out!("\n=== 2. HuggingFace 国内源 (HF_ENDPOINT) ===");
        patch_hf_only(apply, undo);
        out!("\n完成。{}", if check {
            "以上仅为诊断，未做任何修改。点「只修 HuggingFace」或去掉 --check 即可应用。"
        } else if undo {
            "已撤销本工具设置的 HF_ENDPOINT；重启相关程序后生效。"
        } else {
            "HF_ENDPOINT 已指向 hf-mirror.com；完全退出 Strata 等程序再打开即可生效，无需代理，也不动 hosts。"
        });
        return;
    }

    if github_only {
        show_github_network();
    } else {
        show_network();
    }

    if !github_only {
        out!("\n=== 2. 发现 Strata 安装 ===");
        let roots = discover_roots(extra);
        for r in &roots {
            out!("  根目录: {}", r.display());
        }
        let sources = discover_sources(&roots, extra);
        out!("  找到 {} 个 nemochonk-sources.json", sources.len());

        out!("\n=== 3. NemoChonk 模型源清单 ===");
        if sources.is_empty() {
            out!("  未找到源清单；若 Strata 装在非标准位置，用 --strata-dir 指定其目录。");
        }
        for p in &sources {
            patch_nemochonk(p, apply, undo);
        }

        out!("\n=== 4. 下载源设置 (download-source.json) ===");
        let mut seen = Vec::new();
        for root in roots.iter().chain(extra.iter()) {
            if let Some(p) = download_source_path(root) {
                if !seen.iter().any(|q: &PathBuf| same_path(q, &p)) {
                    seen.push(p);
                }
            }
        }
        for p in &seen {
            patch_download_source(p.parent().unwrap_or(Path::new(".")), apply, undo);
        }
        if seen.is_empty() {
            out!("  未找到 download-source.json（Strata 默认 auto，会在设置里保存）");
        }

        out!("\n=== 5. HF_ENDPOINT 用户环境变量 ===");
        patch_env(apply, undo);
    }

    out!("\n=== {}. GitHub 直连 (hosts) ===", if github_only { 2 } else { 6 });
    patch_github(apply, undo);

    out!("\n完成。{}", if check {
        "以上仅为诊断，未做任何修改。点「一键修复」或去掉 --check 即可应用修复。"
    } else if undo {
        "已撤销本工具的改动；重启 Strata 后生效。"
    } else if github_only {
        "GitHub hosts 已更新并刷新 DNS，无需代理即可访问。"
    } else {
        "直接回 Strata 点「重试下载」即可；完全退出 Strata 再打开可让 HF_ENDPOINT 生效。"
    });
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    // 双击 / 无参数启动 → 图形界面
    if args.is_empty() {
        GUI_MODE.store(true, Ordering::Relaxed);
        gui::run();
        return;
    }

    let mut check = false;
    let mut undo = false;
    let mut github_only = false;
    let mut strata_only = false;
    let mut hf_only = false;
    let mut extra = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--check" | "-c" => check = true,
            "--undo" | "-u" => undo = true,
            "--github-only" => github_only = true,
            "--strata-only" => strata_only = true,
            "--hf-only" | "--huggingface-only" => hf_only = true,
            "--strata-dir" | "-d" => {
                if i + 1 < args.len() {
                    extra.push(PathBuf::from(&args[i + 1]));
                    i += 1;
                } else {
                    eprintln!("--strata-dir 需要一个目录参数");
                    std::process::exit(2);
                }
            }
            "--help" | "-h" => {
                out!("strata-cn-source — 不开代理：Strata 国内模型源 + GitHub 直连修复\n");
                out!("用法:");
                out!("  strata-cn-source.exe              打开图形界面（默认）");
                out!("  strata-cn-source.exe [选项]       命令行模式\n");
                out!("选项:");
                out!("  --check, -c              只诊断，不修改任何文件/注册表");
                out!("  --undo, -u               撤销本工具所做的修改（含 hosts 备份恢复）");
                out!("  --github-only            只修复 GitHub 直连（hosts）");
                out!("  --strata-only            只修复 Strata 国内模型源");
                out!("  --hf-only, --huggingface-only   只修复 HuggingFace 国内源（HF_ENDPOINT）");
                out!("  --strata-dir <目录>, -d   追加扫描 Strata 安装目录（可重复）");
                out!("  --help, -h               显示帮助");
                out!("\n说明: 若提示 hosts 无写入权限，请右键「以管理员身份运行」；仅修 Strata / HuggingFace 国内源无需管理员。");
                return;
            }
            other => {
                eprintln!("未知参数: {other}（用 --help 查看用法）");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    let only_count = [github_only, strata_only, hf_only].iter().filter(|&&v| v).count();
    if only_count > 1 {
        eprintln!("--github-only / --strata-only / --hf-only 只能选一个");
        std::process::exit(2);
    }
    let mode = if check {
        Mode::Check
    } else if undo {
        Mode::Undo
    } else if github_only {
        Mode::GithubOnly
    } else if strata_only {
        Mode::StrataOnly
    } else if hf_only {
        Mode::HfOnly
    } else {
        Mode::Apply
    };
    run_task(mode, &extra);
}
