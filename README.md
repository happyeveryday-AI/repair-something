# strata-cn-source

[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11%20x64-0078D6?logo=windows&logoColor=white)](README.md#下载与运行要求)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20Me%20a%20Coffee-%E8%AF%B7%E6%88%91%E5%96%9D%E6%9D%AF%E5%92%96%E5%95%A1-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black)](#请作者喝杯咖啡)

不开代理，让 **Strata** 的模型下载走国内镜像，并顺手修复 **GitHub 直连** 与 **HuggingFace 镜像**的 Windows 小工具。

纯 Rust + Win32 FFI 实现，**零外部 crate**，单个源码目录即可编译，单文件 exe 可直接拷到其他 Windows 电脑使用。

> **适用系统：Windows 10 / 11 64 位（x64）**。开发与实际测试环境为 **Windows 10 专业版 64 位（10.0.19045）**；不支持 32 位系统、macOS 与 Linux。
>
> 本工具完全免费、开源，不打赏也可正常使用；右上角收款码仅为自愿请作者喝杯咖啡，绝非付费软件。

---

## 功能一览

| 功能 | 作用 | 是否改 hosts | 是否需要管理员 |
|---|---|---|---|
| 一键修复 | 完整体检并修复 Strata 国内源、HF 镜像与 GitHub hosts | 是 | 可能需要 |
| 仅体检 | 只做无代理网络与配置检查，不修改任何文件或注册表 | 否 | 否 |
| 撤销改动 | 恢复本工具备份的 hosts 与 Strata 配置，删除 `HF_ENDPOINT` | 是 | 可能需要 |
| 只修 GitHub | 用 DoH 与实测可用 IP 增量更新 GitHub hosts 并刷新 DNS | 是 | 可能需要 |
| 只修 Strata | 给 Strata 补 ModelScope 模型源并设为默认下载源 | 否 | 否 |
| 只修 HuggingFace | 仅设置用户级 `HF_ENDPOINT=https://hf-mirror.com` | 否 | 否 |
| 清空日志 | 清空 GUI 日志框，不影响任何系统设置 | 否 | 否 |

GUI 中把鼠标移到任意按钮上，会弹出完整说明，按钮下方同时显示一行精简说明。

## 下载与运行要求

Releases 页面**仅提供一个文件：`strata-cn-source.exe`**（约 5.3 MB，无需安装、无需解压、无附带依赖包），下载后双击即可使用。

| 项目 | 要求 |
|---|---|
| 操作系统 | **Windows 10 / Windows 11，64 位（x64）**；实测环境 Windows 10 专业版 64 位（build 19045） |
| CPU 架构 | x86-64（exe 为 PE32+ x64） |
| 运行库 | 无需 .NET、无需 Visual C++ 运行库、无需安装 Rust（Win32 API 直接调用，零外部 crate） |
| 系统命令 | 使用 Windows 自带的 `curl.exe`（Win10 1803 及以上内置）与 `ipconfig.exe` |
| 权限 | 仅修 Strata / HuggingFace 国内源与体检无需管理员；修改 hosts 时若被拒绝，请右键「以管理员身份运行」 |

> 不支持 Windows 32 位、Windows 7/8（未验证）、macOS、Linux。

## 使用方式

### 图形界面（默认）

双击 `strata-cn-source.exe` 即打开原生 Win32 GUI，不需要安装任何依赖。

### 命令行

```text
strata-cn-source.exe              打开图形界面（默认）
strata-cn-source.exe [选项]       命令行模式

选项:
  --check, -c              只诊断，不修改任何文件/注册表
  --undo, -u               撤销本工具所做的全部改动（含 hosts 备份恢复）
  --github-only            只修复 GitHub 直连（hosts）
  --strata-only            只修复 Strata 国内模型源
  --hf-only, --huggingface-only   只修复 HuggingFace 国内源（HF_ENDPOINT）
  --strata-dir <目录>, -d   追加扫描 Strata 安装目录（可重复）
  --help, -h               显示帮助
```

若提示 hosts 无写入权限，请右键「以管理员身份运行」；仅修 Strata / HuggingFace 国内源无需管理员权限。

## 编译

只需 Rust 工具链（`rustc`，无需 Cargo 依赖、无需联网拉 crate）：

```bash
rustc -O src/main.rs -o strata-cn-source.exe
```

也可直接用仓库自带的 `Cargo.toml`：

```bash
cargo build --release
target\release\strata-cn-source.exe
```

`src/donate.png` 通过 `include_bytes!` 内嵌进 exe；若把任意 `donate.png` 放在 exe 同目录，则优先使用外部图片，无需重新编译。

## 工作原理

1. **HuggingFace 镜像**：设置用户级环境变量 `HF_ENDPOINT=https://hf-mirror.com`，并广播 `WM_SETTINGCHANGE`。完全退出 Strata 等程序后重开即可生效。
2. **Strata 国内模型源**：自动发现 Strata 安装目录下的 `data/nemochonk-sources.json` 与 `download-source.json`，为 `ISTA-DASLab/NemoChonk-Nano-95B-A7B-Preview-GSQ-RCO-GGUF` 补充 ModelScope 下载源，并将 `download_source` 设为 `modelscope`。
3. **GitHub 直连 hosts**：通过阿里 / Cloudflare DoH 获取 `github.com` 相关域名的 A 记录，用 `curl --noproxy '*' --resolve` 实测 TCP/TLS/HTTP 可用性，仅剔除失效条目、补齐缺口（增量修复），写入 `# GitHub Hosts Start/End` 标记块并执行 `ipconfig /flushdns`。
4. **备份与撤销**：修改前先备份 hosts 与 Strata 配置文件，备份位于 `%LOCALAPPDATA%\strata-cn-source\`，`--undo` 可完整恢复。

## ☕ 请作者喝杯咖啡

如果这个工具帮你省下了折腾代理和模型下载的时间，欢迎请作者喝杯咖啡 ☕

<p align="center">
  <img src="src/donate.png" width="220" alt="微信收款码 — 请作者喝杯咖啡">
</p>

<p align="center">微信扫码 · 金额随意 · 完全自愿，不打赏也可正常使用全部功能</p>

> 本工具永久免费开源，收款码仅用于自愿打赏，绝非付费软件或功能解锁门槛。

## 许可

- 许可：[MIT](LICENSE)，可自由使用、修改与分发。

## 免责声明

本工具修改本机 hosts、用户环境变量与 Strata 配置文件，使用前建议先运行 `--check` 体检。作者不对因网络环境变化、第三方服务调整或用户自行修改造成的问题承担责任。
