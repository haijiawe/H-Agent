# scripts/install

把一个已经构建好的 `h-agent` 二进制复制到目标前缀并可选加入 `PATH`。

- `install.ps1`：Windows，支持 `-Source`、`-Prefix`、`-AddToPath`
- `install.sh`：POSIX；本机没有 bash，脚本头注明未在本机实测

从仓库根运行，例如 `pwsh scripts/install/install.ps1`。