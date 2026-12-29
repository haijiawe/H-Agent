# scripts/install

把 `h-agent` 二进制安装到目标前缀并可选加入 `PATH`，支持本地文件或直接下载发布产物。

- `install.ps1`：Windows，支持 `-Source`、`-Url`、`-Sha256`、`-Prefix`、`-AddToPath`、`-Force`
- `install.sh`：POSIX，支持 `--source`、`--url`、`--sha256`、`--prefix`、`--add-to-path`、`--force`

`-Url` / `--url` 只接受 `http://` 或 `https://`，且必须同时提供 `-Sha256` / `--sha256`（64 位十六进制）；
脚本先下载到临时文件、核对 SHA-256 后才写入安装前缀，失败不会创建或覆盖目标。`-Source` / `--source`
与 `-Url` / `--url` 互斥。POSIX 脚本需要 `curl` 或 `wget`，以及 `sha256sum` 或 `shasum`。

从仓库根运行，例如：

```powershell
pwsh scripts/install/install.ps1 -Url https://github.com/haijiawe/H-Agent/releases/download/v1.2.3/h-agent-windows-amd64.exe -Sha256 <64-hex>
```

```sh
sh scripts/install/install.sh --url https://github.com/haijiawe/H-Agent/releases/download/v1.2.3/h-agent-linux-amd64 --sha256 <64-hex>
```

Windows 调用下载场景已用本机回环 HTTP 实测（匹配哈希成功、错哈希/缺哈希/参数互斥失败且不落盘目标）；
POSIX 脚本用 Git for Windows 的 `sh` 实测了同样四条路径。仍不内置自动解析最新版本、代理设置或图形安装器。
