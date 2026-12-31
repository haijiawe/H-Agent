# scripts/install

把 `h-agent` 二进制安装到目标前缀并可选加入 `PATH`，支持本地文件或直接下载发布产物。

- `install.ps1`：Windows，支持 `-Source`、`-Url`、`-Version`、`-Sha256`、`-Proxy`、`-Prefix`、`-AddToPath`、`-Force`
- `install.sh`：POSIX，支持 `--source`、`--url`、`--version`、`--sha256`、`--proxy`、`--prefix`、`--add-to-path`、`--force`

`-Url` / `--url` 只接受 `http://` 或 `https://`，且必须同时提供 `-Sha256` / `--sha256`（64 位十六进制）；
脚本先下载到临时文件、核对 SHA-256 后才写入安装前缀，失败不会创建或覆盖目标。`-Source` / `--source`、
`-Url` / `--url` 与 `-Version` / `--version` 三者互斥。POSIX 脚本需要 `curl` 或 `wget`，以及 `sha256sum` 或 `shasum`。

`-Version` / `--version` 接受发布 tag（如 `v1.2.3`）或 `latest`：`latest` 从 releases API 解析 `tag_name`，
再按平台选择资产（Windows `h-agent-windows-amd64.exe`；Linux amd64 `h-agent-linux-amd64`；
macOS arm64 `h-agent-darwin-arm64`，其他组合请用 `-Url` / `--url`），下载同一 tag 的 `SHA256SUMS`
取出对应哈希后走 URL 下载校验路径。可用 `H_AGENT_INSTALL_API_BASE` 与
`H_AGENT_INSTALL_RELEASE_BASE` 覆盖 API/下载基址（镜像或本地测试）。

`-Proxy` / `--proxy` 接受 `http://` 或 `https://` 代理地址，作用于 releases API、`SHA256SUMS` 与产物下载；
不传时沿用系统代理（POSIX 的 `curl`/`wget` 还会读取 `https_proxy`/`http_proxy` 环境变量）。

从仓库根运行，例如：

```powershell
pwsh scripts/install/install.ps1 -Version latest
```

```sh
sh scripts/install/install.sh --version latest
```

下载场景已用本机回环 HTTP 实测：URL 匹配哈希成功、错哈希/缺哈希/参数互斥失败且不落盘目标；
`-Version` / `--version` 的 latest 与指定 tag 在模拟 releases API + `SHA256SUMS` 下安装成功，缺 tag 失败且不创建目标。
POSIX 脚本用 Git for Windows 的 `sh` 实测（Windows 上用 shim `uname` 模拟 Linux）。代理已用本机回环代理实测
（PowerShell 与 POSIX 均通过显式 `-Proxy`/`--proxy` 下载校验成功，非法代理地址拒绝）。
`wix/Product.wxs` 与 `macos-dmg.sh` 供 release 工作流产出 Windows MSI 与 macOS 拖拽式 DMG
（临时目录生成/清理，DMG 用 ad-hoc 签名；两者尚未在本地或真实 release 实跑），不影响上面脚本的安装前缀路径。
