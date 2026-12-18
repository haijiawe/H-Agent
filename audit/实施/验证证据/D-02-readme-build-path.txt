## 快速开始

### 环境

- Windows 10/11 + MSVC（当前主开发平台）
- Rust 2021，MSRV **1.100.1**
- Node.js **22.12.0+**（构建 Web UI；CI 用 26.14.0）
- Git

源仓库路径可以包含中文，但 cargo 的 **target 目录**必须是 ASCII；如果 checkout 路径含中文，把 `CARGO_TARGET_DIR` 指到一个 ASCII 目录（`check.ps1` 会自动设置；本机暖缓存可用 `C:\h-agent-target\rust-target`）。构建必须使用 MSVC 与 `--offline`。

首次建环境或缓存被清时，先在联网状态跑一次 `cargo fetch`（或 `make deps`）把依赖拉进本地缓存；之后 `cargo fetch --offline --target x86_64-pc-windows-msvc` 可做离线缓存自检。

```powershell
git clone https://github.com/haijiawe/H-Agent.git
cd H-Agent

# 路径含非 ASCII 时执行；纯 ASCII 路径可以跳过
