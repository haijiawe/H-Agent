# 发布产物

本文描述 `.github/workflows/release.yml` 产出的二进制文件、它们主张什么又不主张什么，以及你自己怎么构建和校验。

## 1. 产物

工作流在匹配 `v*` 的标签上触发，也可以 `workflow_dispatch` 手动触发。每次构建都跑在 **原生**的 GitHub 托管 runner 上，并为该宿主编链出一个二进制：

| 产物 | Runner（宿主三元组） | CI 里构建并执行过？ | 内嵌 UI？ |
| --- | --- | --- | --- |
| `h-agent-windows-amd64.exe` | `windows-latest`（`x86_64-pc-windows-msvc`） | 是 | 是，按字节标记校验过 |
| `h-agent-linux-amd64` | `ubuntu-latest`（`x86_64-unknown-linux-gnu`） | 是 | 是，按字节标记校验过 |
| `h-agent-darwin-arm64` | `macos-latest`（`aarch64-apple-darwin`） | 是 | 是，按字节标记校验过 |

`SHA256SUMS` 文件由这三个磁盘上的产物生成，在 CI 里校验；`LICENSE` 与 `NOTICE` 也会随同一份 release 发布，以满足 PolyForm Noncommercial License 1.0.0 的条款随附要求。打标签时用 `gh release create --verify-tag` 创建 release；`workflow_dispatch` 运行只构建、校验并上传产物（它从不发布，即使从 tag 引用手动触发也不发布）。工作流顶层 `permissions` 为只读 `contents: read`，只有 `release` 作业单独声明 `contents: write`。

## 2. 主张与不主张

**主张**（每一条都在每次托管运行中被检查）：

- 上面三个二进制在各自的 runner 上能编译、链接、**运行**（`--version`），并在输出里报出正确的操作系统与架构。
- `web/dist/` 是在 `cargo build` **之前**用 `npm ci && npm run build` 从 `web/` 构建出来的，所以 `crates/server/build.rs` 内嵌的是真 UI，而不是它自带的占位页面。`web/dist/index.html` 非空，`web/dist/assets/` 至少含一个 JS bundle，且链出的二进制里含 `assets/index-` 标记（Vite 带哈希的入口 bundle）。
- `SHA256SUMS` 与上传的文件一致；在发布任何东西之前，校验那一步会用 `sha256sum --check` 再验一遍。
- 打标签发布时，每个构建作业会在上一版 release 存在同平台资产的情况下运行 `h-agent update patch` 生成 `<asset>.patch` 并上传；它与二进制一起进入 `SHA256SUMS` 和 release 资产，供 `h-agent update --install` 自动增量安装（补丁下载/解码失败会回退完整资产）。首次发布或上一版缺少该资产时跳过补丁步骤。
- release 里带着 `LICENSE` 全文与 `NOTICE`，下载者能读到非商业许可条款、版权与商业授权联系方式。
- `h-agent-windows-amd64.exe` 在 `Verify binary (Windows)` 通过后，由 `Sign binary (Windows)` 用作者自签名证书（`CN=HAIJIAWE`）做 SHA-256 代码签名（带 RFC 3161 时间戳）；CI 断言签名者证书主体为 `CN=HAIJIAWE*`，并确认签名后的二进制仍能跑出预期 `--version`。仓库 secret 缺失时该步骤硬失败，不会静默发布未签名的 Windows 二进制。
- 发布只用内置的 `GITHUB_TOKEN`，只有 `push` 事件且 `ref_type == 'tag'` 时才可发布，并保留版本匹配校验；写权限仅授予 `release` 作业，构建作业只有只读权限。`scripts/checks/check-quality.cjs` 会对该发布条件跑离线事件真值表（push/tag、手动 tag、push 分支、手动分支），手动 tag 若会发布则门禁失败。

**不主张**（别从产物里读出比这更多的东西）：

- **不发别的平台。** 特别地，**没有** `windows-arm64`、**没有** `linux-arm64`、**没有** `darwin-amd64`（Intel Mac）二进制。交叉编译目标（`x86_64-unknown-linux-gnu`、`aarch64-apple-darwin`）在开发机上只作为本地的**编译检查**存在（见 Makefile 的 `release` 目标）；两者都没有可用的目标链接器，而 `ring` 需要目标平台的 C 编译器，所以**不主张**有一个能跑起来的交叉链接二进制。`macos-latest` 是 Apple 芯片的 runner，因此只有 `darwin/arm64`。
- **标签本身没有编译进二进制，但版本号和 commit 都来自构建输入。** `VERSION` 是 `env!("CARGO_PKG_VERSION")`；`COMMIT` 来自 `H_AGENT_BUILD_COMMIT`，发布工作流把它设成 tag 指向的 commit 的前 12 位，工作区构建则为 `"unknown"`。发布工作流会拒绝 tag 与 workspace 版本不一致的发布，并核对二进制确实报告了注入的 commit，避免 `v1.0.1` 的包自称别的版本或退回工作区构建。
- **没有包管理源、没有自更新子命令**；图形安装器正在 release 工作流中构建：Windows 产出 WiX MSI（安装到 Program Files、把安装目录加入系统 PATH、建开始菜单快捷方式，并用作者自签名证书签名），macOS 产出拖拽式 DMG（`H-Agent.app` 加 Applications 链接，ad-hoc 签名、不公证）。升级仍可下载新二进制；MSI 与 DMG 尚未在本地或真实 release 实跑。
- **Windows 只有自签名，macOS 没有公证。** `h-agent-windows-amd64.exe` 与 `h-agent-windows-amd64.msi` 使用作者自签名证书签名（见 §7.1），但**不是**商业 CA / EV 证书：公共机器上仍会提示"未知发布者"，只有把该证书装入受信任根/受信任发布者后才被视为受信任。`h-agent-darwin-arm64` 与 `h-agent-darwin-arm64.dmg` 未用 Apple Developer ID 签名、未公证（DMG 内 app 仅 ad-hoc 签名，见 §7）；Linux 二进制不涉及代码签名。
- **CI 里没有运行时/沙箱/性能认证。** 发布作业不跑 provider、工具、沙箱或长会话；那些和打包是两回事。

## 3. 版本字符串

`h-agent --version` 由 `h_agent_cli::version_line()` 打印：

```
agent <VERSION> (<COMMIT>) <os>/<arch> <rustc>
```

对已发布的二进制，`VERSION` 来自 `[workspace.package] version`，`COMMIT` 来自 `H_AGENT_BUILD_COMMIT`。v1.0.1 的发布包前缀形如 `h-agent 1.0.1 (<12位 commit>) `；工作区构建没有注入 commit，所以显示 `h-agent 1.0.1 (unknown) `。`<os>/<arch>` 反映二进制**为哪个平台构建**（`windows/amd64`、`linux/amd64`、`darwin/arm64`），`<rustc>` 是 `crates/cli/build.rs` 捕获的编译器版本。CI 会断言这个形状、预期的 OS/arch、版本号和注入的 commit，并在发布时核对 tag 与 workspace 版本一致。

## 4. 本地构建

### 前置条件

- 带 MSVC 工具链的 Rust（本项目不支持 GNU——见 `AGENTS.md`）。
- 构建 Web UI 需要 Node.js 和 npm。
- Cargo 的 target 目录必须是**ASCII 路径**，通过环境变量设置：`.cargo/config.toml` 刻意什么都不钉（钉死的 `D:/...` 把第一个 Linux CI 作业搞挂了），所以自己把 `$env:CARGO_TARGET_DIR` 导到一个 ASCII 目录，或者让 `check.ps1` 替你推出来一个。非 ASCII 路径会让 `cl.exe` 以 `D8050` 失败。
- 本地 crate 访问走配置好的镜像，是离线的，所以要带 `--offline`。不要把 CI 命令里没有 `--offline` 这一点照搬到本机。

Web 的配方就是：

```
cd web; npm ci; npm run build
```

（`web/package.json` 用 Vite 构建到 `web/dist/`，`crates/server/build.rs` 在下一次 Cargo 构建时取走它。）

### PowerShell（本 workspace）

```powershell
# 从 workspace 根目录（agent）开始：
cd web
npm ci
npm run build
cd ..

# 保持 target 目录是 ASCII。`.cargo/config.toml` 刻意什么都不钉 ——
# 钉死的路径把第一个 Linux runner 搞挂了 —— 所以裸 cargo build 时自己设。
# 非 ASCII 的 checkout 路径会让 MSVC 编 C 失败（错误 D8050），
# 影响的是 bundled SQLite 和 ring。
$env:CARGO_TARGET_DIR = "D:\agent-target\agent"

cargo build --release --offline

# 结果：
#   target\release\h-agent.exe
```

`make web` 现在存在，会在 POSIX shell 里跑 `cd web; npm ci; npm run build`。在本 Windows 主机上，请直接跑上面那几条 `cd web` 命令。Makefile 的 `release` 目标只跑交叉目标的 `cargo check`（它不链接也不打包），所以它**不能**替代本节里的命令。

### Unix（仅供参考）

```sh
cd web && npm ci && npm run build && cd ..
CARGO_TARGET_DIR=/tmp/agent-target cargo build --release --offline
# ./target/release/h-agent
```

想手动在构建好的二进制上复现标记检查：

```sh
grep -aq 'assets/index-' target/release/h-agent   # 退出 0 == 真 UI 已内嵌
```

## 5. 校验下载（SHA256SUMS）

从同一个 release 下载二进制**和** `SHA256SUMS`，然后跑你这平台上的检查。`SHA256SUMS` 是在 Linux runner 上用 `LC_ALL=C sha256sum h-agent-*` 对上传的产物名生成的。

**Linux**

```sh
sha256sum --check SHA256SUMS
```

**macOS**

```sh
shasum -a 256 -c SHA256SUMS
```

**Windows（PowerShell）**

```powershell
Get-Content .\SHA256SUMS | ForEach-Object {
    if ($_ -match '^([0-9a-fA-F]{64})\s+\*?(.+)$') {
        $expected = $matches[1].ToLowerInvariant()
        $file = $matches[2]
        if (-not (Test-Path $file)) {
            Write-Error "missing: $file"; return
        }
        $actual = (Get-FileHash -Algorithm SHA256 -Path $file).Hash.ToLowerInvariant()
        if ($actual -eq $expected) {
            Write-Host "OK   $file"
        } else {
            Write-Error "FAIL $file (expected $expected, got $actual)"
        }
    }
}
```

对不上就意味着这个文件不是 CI 发布的那一个——丢掉它。

## 6. 安装与升级

仓库里有 `scripts/install/install.ps1` 和 `scripts/install/install.sh`，可以把本地二进制复制到 PATH，
也可以用 `-Url` / `--url` 直接下载发布产物到临时文件，核对必填的 `-Sha256` / `--sha256` 后再写入安装前缀
（只接受 http/https，校验失败不会创建或覆盖目标）；或用 `-Version` / `--version` 传 tag 或 `latest`，
脚本从 GitHub releases API 解析 tag、按平台选资产、抓取同一 tag 的 `SHA256SUMS` 并强制校验
（`H_AGENT_INSTALL_API_BASE` / `H_AGENT_INSTALL_RELEASE_BASE` 可指向镜像）。release 工作流另构建 Windows MSI（`h-agent-windows-amd64.msi`，WiX）与 macOS DMG（`h-agent-darwin-arm64.dmg`，`H-Agent.app` 拖入 Applications）；它们尚未实跑验证，Windows MSI 复用自签名证书，macOS app 仅 ad-hoc 签名且未公证。没有 `self-update` 命令。也可以手动下载你平台的产物、校验它（§5）、放进 `PATH`，然后
（在 Unix 上）给它可执行权限：

```powershell
pwsh scripts/install/install.ps1 -Version latest
```

```sh
sh scripts/install/install.sh --version latest
```

或者手动：

```sh
chmod +x h-agent-linux-amd64     # 或者 h-agent-darwin-arm64
mv h-agent-linux-amd64 h-agent
./h-agent --version
```

几条上手好用的命令：

```powershell
h-agent doctor   # 检查配置、数据目录、端点可达性和 key
h-agent web      # 提供内嵌 UI（默认 127.0.0.1:8420）
h-agent chat     # 交互式会话
```

`h-agent --version` 是快路径：它不读配置，所以在什么都没配好之前就能用。数据目录是 `$H_AGENT_HOME`（如果设了），否则是 `~/.h-agent`（Windows 上是 `%USERPROFILE%\.h-agent`）。用户配置在 `$H_AGENT_HOME/config.json`。provider 设置可以通过环境变量给：`H_AGENT_BASE_URL`（默认 `https://api.openai.com/v1`）和 `H_AGENT_API_KEY`；`h-agent doctor` 会报它们的状态。

升级就是对新标签重复一遍下载加校验，然后替换二进制。会话日志住在数据目录里，升级时请留着它。

### 回滚与备份

发布没有数据库迁移，回滚就是换回上一版二进制（MSI 可用安装包卸载/重装，DMG 替换 `.app`）；但新版本可能已经往数据目录写入了旧版本读不懂的内容，所以升级前先留一份备份：

1. **升级前备份**：先停掉正在运行的宿主（有 daemon 时 `h-agent daemon stop`，或 Ctrl+C 结束 `h-agent web`）。把当前二进制另存为带版本号的名字（例如 `h-agent-1.0.1.exe`），再复制整个数据目录（`$H_AGENT_HOME`，未设置时是 `~/.h-agent` / `%USERPROFILE%\.h-agent`，至少包含 `config.json` 和保存会话日志的子目录）到带时间戳的备份目录。记下备份时间、原版本号（`h-agent --version`）和数据目录路径；本文不假定存在自动化备份系统。
2. **回滚步骤**：停掉新版本；用上一版 release 的 `SHA256SUMS` 校验并恢复备份的二进制（Unix 上恢复可执行权限）；如果新版本运行过，删掉或移走当前数据目录，把升级前的数据目录备份复制回去；再启动并用 `h-agent --version` 和 `GET /healthz` 确认版本与存活状态。会话日志是升级时唯一需要跨版本保留的状态，配置文件里若手动改过 provider 设置，请自行确认是否保留新改动。

## 7. 代码签名：Windows 自签名 / macOS 未签名（DMG 内 app 为 ad-hoc）

- **Windows（`h-agent-windows-amd64.exe` 与 `h-agent-windows-amd64.msi`）**：已用作者自签名代码签名证书（主体 `CN=HAIJIAWE, O=HAIJIAWE`）签名，带 DigiCert RFC 3161 时间戳（实现见 §7.1）。签名能证明发布者名并校验二进制未被篡改，但**不会消除 SmartScreen / 安全软件的"未知发布者"提示**——自签名证书的根不受公共信任，除非使用者手动把证书装入"受信任的根证书颁发机构"或"受信任的发布者"。旧版本（v1.0.1 及更早）未签名。
- **macOS（`h-agent-darwin-arm64` 与 `h-agent-darwin-arm64.dmg`）**：**没有 Apple Developer ID 签名、没有公证**；DMG 里的 `H-Agent.app` 只做本地 ad-hoc 签名。Windows 自签名证书不能用于 macOS，要消除 Gatekeeper 提示需要 Apple Developer ID 证书，见 §7.1。

**Windows（SmartScreen / 火绒等安全软件）**：从浏览器下载的 exe 带"来自网络"标记，即使已签名也可能先被拦截。先按 §5 核对 `SHA256SUMS`，确认一致后再放行：

- 在 SmartScreen 对话框点"更多信息" → "仍要运行"；
- 或先去掉下载标记再运行：`Unblock-File .\h-agent-windows-amd64.exe`（只在校验和核对通过之后做）。

**macOS**：Gatekeeper 可能会隔离二进制，报出"无法打开，因为无法验证开发者"。两种办法：

- 右键点文件 → **打开** → 在对话框里确认 **打开**（一次性），或者
- 在终端里去掉隔离属性：

```sh
xattr -d com.apple.quarantine ./h-agent-darwin-arm64
chmod +x ./h-agent-darwin-arm64
```

只在校验完校验和（§5）之后才这么做。

### 7.1 Windows 自签名签名（已实现，含 MSI）与 macOS 签名（未实现）

**Windows（已实现，2026-12-25 接入）**：

- 证书：本机自签名代码签名证书，主体 `CN=HAIJIAWE, O=HAIJIAWE, E=3253932980@qq.com`，RSA 3072 / SHA-256，EKU 为 Code Signing（1.3.6.1.5.5.7.3.3），有效期至 2031-12-25，证书指纹 `12EE51CC57B562E1DD48FC68EE1323473AF2DB4C`。
- 凭据注入：证书 PFX（base64）与口令存放在仓库 secrets `WINDOWS_PFX_BASE64` / `WINDOWS_PFX_PASSWORD`；只有仓库管理员可见，只有本仓库工作流能用。
- 工作流：`.github/workflows/release.yml` 的 `build` 作业在 `Verify binary (Windows)` 之后执行 `Sign binary (Windows)`：
  `signtool sign /f <pfx> /p <pw> /fd sha256 /td sha256 /tr http://timestamp.digicert.com target/release/h-agent-windows-amd64.exe`，
  随后用 `Get-AuthenticodeSignature` 确认签名者证书主体为 `CN=HAIJIAWE*`，并重跑 `--version` 证明签名后的二进制仍可执行。secret 缺失时该步骤直接失败，拒绝发布未签名产物。
- 校验口径：`signtool verify /pa` 与 `Get-AuthenticodeSignature` 会报告"证书链在不受信任的根处终止"（`UnknownError` / `NotTrusted`），这对自签名证书是**预期结果**；判定签名存在与否看签名者证书和摘要，而不是链信任状态。把该证书导入"受信任的根证书颁发机构"或"受信任的发布者"后状态才会变为 `Valid`。
- 轮换证书：在本机生成新的可导出代码签名证书 → `Export-PfxCertificate` 得到 PFX → `gh secret set WINDOWS_PFX_BASE64 < pfx.b64` 与 `gh secret set WINDOWS_PFX_PASSWORD < pfx.pw` → 重新打 tag / 触发 release。

**macOS（未实现）**：Apple Developer ID Application 证书 + App Store Connect API Key。对 `h-agent-darwin-arm64` 先 `codesign --force --options runtime --sign "Developer ID Application: ..."`，再 `xcrun notarytool submit ... --wait`，最后 `xcrun stapler staple`，并用 `spctl -a -vv` 回验。

## 8. 许可证

本 workspace 采用 PolyForm Noncommercial License 1.0.0：`LICENSE` 放着许可证全文，`Cargo.toml` 声明 `license = "PolyForm-Noncommercial-1.0.0"`。
个人学习、研究、实验及非商业组织等非商业用途允许使用、修改与分发；任何商业用途必须另行取得作者授权
（联系 QQ 1391358293 或 https://github.com/haijiawe ）。分发时必须保留许可条款与 `NOTICE` 中的 `Required Notice`；软件按原样提供，不附带任何担保。

本项目源自的 DeepSeek Harness 上游代码仍保留其 MIT 许可；`web/node_modules/`、`web/src/vendor/`
与 `web/src/morrow/` 等目录里的第三方代码也仍属于那些项目，按各自许可证分发。

## 9. CI 验过什么，以及本地从没验过什么

**2026-11-20 端到端演练过**，用的是一次 `workflow_dispatch` 运行
（[44588872748](https://github.com/haijiawe/H-Agent/actions/runs/44588872748)），
那正是工作流文档里写的干跑模式：它构建、校验、上传，但因为 ref 不是标签而跳过 `gh release create`。三个原生作业全部成功；二进制内部命令是 `h-agent`。

| 产物 | 字节数 | sha256（前 16 位） |
| --- | --- | --- |
| `h-agent-windows-amd64.exe` | 4,183,350 | `01984073a5253399` |
| `h-agent-linux-amd64` | 4,584,901 | `b23c70ba319db59d` |
| `h-agent-darwin-arm64` | 3,985,780 | `c4bd1fbfb582b66c` |

每个作业都打印了自己的 `--version`（`… windows/amd64 rustc 1.100.0`、`… linux/amd64 rustc 1.100.0`、`… darwin/arm64 rustc 1.100.0`）并通过了 `assets/index-` 标记检查；随后发布作业生成 `SHA256SUMS`、用 `sha256sum --check` 校验它，并上传了合计 12,754,274 字节的产物集。`Publish GitHub release` 那一步显示为**已跳过**，那正是这道闸在做它该做的事。

**2026-12-25 Windows 自签名签名演练**：`workflow_dispatch` 运行
[51672924291](https://github.com/haijiawe/H-Agent/actions/runs/51672924291) 的
`build h-agent-windows-amd64.exe` 作业里，`Sign binary (Windows)` 步骤成功（位于 `Verify binary (Windows)` 之后、`Upload binary artifact` 之前）。下载该作业产物 `h-agent-windows-amd64.exe` 在本机用 `Get-AuthenticodeSignature` 复核：`SignatureType=Authenticode`，签名者 `CN=HAIJIAWE, O=HAIJIAWE, E=3253932980@qq.com`，证书指纹 `12EE51CC57B562E1DD48FC68EE1323473AF2DB4C`，带 DigiCert RFC 3161 时间戳；由于证书根不受公共信任，链状态为 `UnknownError`（"证书链在不受信任的根处终止"），这是自签名证书的预期结果。

**在开发者的 Windows 主机上从没验过**，因此不主张：Linux 和 macOS 二进制超出 `--version` 之外的执行、任何 `windows-arm64` / `linux-arm64` / `darwin-amd64` 产物（一个都没产出）、macOS 签名/公证（Windows 自签名已在上面的演练中验过）、MSI/DMG 安装器行为（已写入 release 工作流与 `scripts/install/`，但从未实际运行）、自更新（两者都不存在）。本机用的是 MSVC 加 ASCII target 目录；CI 路径用的是在线 Cargo 加 `CARGO_TARGET_DIR=target`，而现在已知两条路都能产出二进制。