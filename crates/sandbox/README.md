---
dir: crates/sandbox
layer: L1
role: containment enforcers for job objects plus AppContainer/write-restricted tokens, bwrap/Landlock, and sandbox-exec
public: [Mode, Spec, Support, Enforcer, Logger, NoopLogger, UnavailableError, new, available, windows_acl_available, appcontainer_available, prune_appcontainer_profiles, maybe_exec_helper, mode_from_str]
may_import: [haijiawe-core]
must_not: [haijiawe-exec, haijiawe-session, haijiawe-llm, haijiawe-tool, haijiawe-protocol, haijiawe-server, haijiawe-cli]
gate: make arch
---

# haijiawe-sandbox

## 做什么

`haijiawe-sandbox` 决定“这台机器能限制什么”，并安装对应的执行器。它有三种模式：
`read-only`、`workspace-write`、`full-access`。`full-access` 是一个明确声明的
空操作（`enforced=false`）；其余模式必须真的执行，做不到就拒绝，绝不静默降级。

能力矩阵按平台实现：Windows 优先用 AppContainer——package SID 管读/写，`internetClient`
能力管网络，Job Object 管进程树、进程/作业内存和进程数；没有 AppContainer 的宿主
回退到写受限令牌（`WRITE_RESTRICTED`），只限制写，读、网络和进程可见性不限制，
`Support` 必须如实区分这两条路径；Linux 走
**bwrap 优先、Landlock 回退**的 runner 链，bwrap 可用时用只读主机根 + 私有
`/dev`/PID 命名空间 + workspace 的 rw bind，bwrap 探针失败才回退到 Landlock
（必要时把 harness 自己 re-exec 成限制器）；macOS 用 `sandbox-exec` 的 Seatbelt
profile。没有实现的平台一律拒绝非 full-access。

Windows 的首选后端是 AppContainer：`CreateAppContainerProfile` 得到 package SID，
按 workspace/read set 写继承式 ACE，用 `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`
把进程放进容器；`allow_net` 才追加 `S-1-15-3-1`（`internetClient`），否则容器没有
出网 socket。`CreateProcessW` 的 attribute list 不能由 `std::process::Command`
表达，所以 `Apply` 把命令改写成 wrapper，wrapper 在 `main` 第一句回答
`maybe_exec_helper()`。profile 创建需要 profile 服务，失败时回退到旧的写受限令牌：
`CreateRestrictedToken(WRITE_RESTRICTED | DISABLE_MAX_PRIVILEGE)` 把 logon SID、
`Everyone`、workspace SID（以及 workspace-write 时的 temp SID）放进 restricting list，
再把令牌降到 Low integrity；授权是在目录 DACL 上加一条 capability SID 的写 ACE、
一条 `Everyone` 的 `FILE_DELETE_CHILD` deny ACE，再加一条 Low no-write-up 标签。
回退路径的关键取舍和 DSH 一致：**只限制写**；需要真隔离时应使用容器、microVM
或远程执行器，而不是把本地令牌说成“沙箱”。`Support.detail` 与 `enforcement()`
必须说明当前是 AppContainer（`full`）还是受限令牌（`partial`）。

Linux 照 DSH 的 runner 链：先在 PATH 或 `HAIJIWE_BWRAP` 覆盖路径上探测
`bwrap`，再用**本次 `Spec` 真正要跑的 profile** 加 `true` 做一次有界预检。
只读模式预检 `--ro-bind / / --dev /dev --unshare-pid --proc /proc --die-with-parent`；
workspace-write 还会实际带上 `--tmpfs /tmp`、workspace 与 `extra_write` 的 `--bind`，
`allow_net=false` 或 `net_allowlist` 非空时带上 `--unshare-net`。预检通过才选 bubblewrap；
二进制存在但这份 profile 起不来（例如 workspace bind 源不可用、内核拒绝网络命名空间）
时继续回退 Landlock，而不是先选中、再让第一条真实命令在 spawn 时死掉。workspace-write
的 bwrap profile 因此是：主机根只读、workspace 与显式根可写、`/tmp` 是私有 tmpfs。
Landlock 回退在两种模式下都放行 `/dev/null`（允许 `> /dev/null`），workspace-write
再放行 `/tmp`、workspace 和 `extra_write`；`extra_read` 在两条 Linux 路径上仍是空操作，
因为 bwrap 只读挂载整个根、Landlock 只处理写。Landlock 的 `Support.network`
只在 ABI >= 4 时为 true；bwrap 的 `Support.network` 为 true，`process_tree` 也为
true，因为 PID 命名空间加 `--die-with-parent` 会在 runner 退出时收掉命名空间内的
进程。`allow_net=false` 的 bwrap 命令会加 `--unshare-net`；如果内核拒绝创建网络
命名空间，实际 profile 预检就会失败并回退 Landlock（ABI 不足时 `Support.network`
为 false），不会在无约束的宿主网络里继续跑。

`net_allowlist` 非空且 bwrap 可用时，bwrap 仍然 `--unshare-net`，但额外把一个宿主机
上监听的 Unix socket bind 进命名空间；命名空间内的一个小 relay 在 `127.0.0.1` 上
提供 `HTTP_PROXY`，把 TCP 转给那个 Unix socket，宿主机侧的 CONNECT 代理再按主机名
放行。这样 UDP、直连 DNS 和“绕过代理直连同端口”都没有路由，`enforcement()` 报
`full`。只有 bwrap 探针失败、退回 Landlock 时，代理才是旧的 TCP 回环 + 端口规则，
`enforcement()` 报 `partial`，因为 UDP 和直连 DNS 仍不在 Landlock 的约束内。

## 目录

`src/lib.rs` 保留 `Mode`/`Spec`/`Support`/`Enforcer` 这些公开面和 fail-closed 装配；实现按“平台执行器、策略解析”分目录。

| 目录 | 负责什么 |
| --- | --- |
| `src/platform/` | Windows Job Object + AppContainer（无 AppContainer 时回退 write-restricted token）、Linux bwrap/Landlock runner 链、macOS Seatbelt、no-op 和不支持平台 |
| `src/policy/` | 把配置里的模式与路径解析成一个可安装的 `Spec` |

平台文件用 `cfg(target_os)` 选一个；不要在 `lib.rs` 之外按平台写 `match`，也不要把某个平台的细节泄漏到公开面。

## 公开面

- `Mode`：`ReadOnly` / `WorkspaceWrite` / `FullAccess`；`as_str()` 返回配置拼写
  `"read-only"` / `"workspace-write"` / `"full-access"`；`mode_from_str()` 只认
  这三个拼写。
- `Spec { mode, workspace, allow_net, extra_write, extra_read, wrapper, resources, net_allowlist }`：workspace 必须是绝对
  路径、存在且是目录；文件系统根被拒绝（那等于 full-access）。`allow_net` 缺省为
  `false`，唯一来源是配置里的 `sandboxAccess.network`。在 Linux/macOS 上它是真的
  开关；Windows 的 AppContainer 路径用 `internetClient` 能力实现它，回退的受限令牌
  路径不限制网络，所以此时 `Support.network` 为 `false`。`wrapper` 是“`main` 第一句调用
  `maybe_exec_helper` 的可执行文件”，默认 `None` 表示本进程（`haijiawe`
  自己）；把本 crate 当库嵌进别的宿主才需要设置它。
  `resources` 是 Linux cgroup v2 的 `memory.max` / `pids.max` / `cpu.max` 上限，
  默认 4 GiB / 512 pids / 不设 CPU；委派目录里仍有进程时先把它们下移到 leaf 子组，
  再启用 controller；连委派目录都没有权限时不会阻止文件或网络沙箱启动，原因写进
  `Support.detail`。`net_allowlist` 只在 `allow_net = true` 时合法。非空时
  bwrap 走严格路径：空网络命名空间 + 宿主机 Unix socket + 命名空间内 relay，UDP、
  直连 DNS、直连 TCP 都没有路由；Landlock 回退才使用只监听回环的 CONNECT 代理，
  按主机名（精确名或 `*.suffix`）放行，UDP 和直连 DNS 不在约束内。两条路径都在
  `Support.detail` 里写明当前是哪一种。Windows 没有按 host 的 allowlist：配置里
  `net_allowlist` 非空时不会选 AppContainer，而是退回只限制写的受限令牌，
  `Support.network=false`、`enforcement=partial`，这一点由 `Spec` 校验前的
  `install` 直接决定。
  `extra_read` 是“workspace 之外仍可读”的路径；Linux 的 bwrap 对主机根做只读挂载、
  Landlock 策略只管写，macOS 的 profile 已经 `allow file-read*`，Windows 的 AppContainer
  把它变成 read capability；回退的写受限令牌和 macOS 不限制读，所以在这两条路径上
  它是空操作。
  不存在的读路径会被跳过而不是拒绝：这份清单
  描述的是“这台机器通常有什么”，机器上没有 `~/.npmrc` 不该变成沙箱拒绝启动。
  `extra_write` 是额外的可写根。Linux 的 bwrap 逐条 `--bind`，Landlock 回退逐条
  放行；Windows 的 AppContainer 每条授权给 package SID，回退的受限令牌则授给
  workspace SID。如果其中
  包含 `%TEMP%`，回退令牌不会改写共享的 `%TEMP%` 根，而是把子进程的 `TEMP`/`TMP`
  指向一个每次运行私有的 scratch 目录（`%LOCALAPPDATA%\haijiawe-scratch\...`），
  只授权这个目录；AppContainer 用包自己的 `AC\Temp`。`%TEMP%` 在本机带有数百条从
  AppContainer profile 继承来的 `S-1-15-2-*` ACE，Low 令牌即使拿到
  `Everyone: FullControl` 也写不进去；这是它被排除在默认 scratch 根之外的原因。
  Windows 上工作区必须让当前用户拥有显式 `FullControl`：owner 的隐式权限只有
  `READ_CONTROL`/`WRITE_DAC`，不足以写 mandatory label（SACL）。`grant_write` 会在
  缺这条 ACE 时先补一条当前用户的全继承 `FILE_ALL_ACCESS`，同一次 DACL 调用里也带上
  capability 与 `Everyone` 的 `FILE_DELETE_CHILD` deny；DACL 会传播到已有子对象。
  Windows 不会在第二次 `SetNamedSecurityInfoW` 里把 Low 标签传播给已有子对象，所以
  首次授权还会用 `TreeSetNamedSecurityInfoW` 对整棵树做一次标签传播；完成后在
  `%LOCALAPPDATA%\haijiawe-sandbox-labels` 写一个带根目录创建时间的 sidecar，
  后续启动不再遍历整棵树。目录被删除重建时创建时间变化，sidecar 自动失效。
  旧 AppContainer 后端留在工作区里的 `S-1-15-2-*` 包 SID ACE 会让 Low 令牌即使拿到
  `FullControl` 也读不了文件；`grant_write` 会在授权前检测根目录 DACL 里的这种 SID，
  直接以 `Refused` 拒绝并给出清理命令，而不是让子进程报一个没有上下文的
  `Access is denied`。迁移旧工作区时先清掉这些外来 ACE（见下方「不要做」）。
- `Support { filesystem, network, process_tree, enforced, detail }`：`detail` 必须
  说清楚缺什么。`available()` 报告能力但从不声称 `enforced`；
  `windows_acl_available()` 用无副作用的创建/关闭受限令牌探测回退后端；
  `appcontainer_available()` 探测 AppContainer profile 能力，优先使用。
- `Enforcer`：`name()`、`support()`、`apply(&mut std::process::Command)`、
  `close()`，以及可选的 `abort_apply()` / `after_start(pid)`（Windows 的挂起
  启动与 adopt 需要后两者）。`denial_signatures()` / `runner_failure_signatures()`
  给出**当前后端自己的** stderr 方言（bwrap 的 `read-only file system`、Landlock 的
  `permission denied`、Seatbelt 的 `operation not permitted`、Windows 的
  `access is denied` 等），以及 runner 自身在命令启动前失败的签名（`bwrap:`、
  `sandbox: landlock helper:`、`sandbox-exec:`、`haijiawe: sandbox:`）。`shell` 工具用它们把一个非零退出
  区分为“真命令失败”“沙箱拒绝了这次文件效果”“runner 根本没把命令跑起来”，
  后者优先；未经后端签名匹配的非零退出仍然只是命令数据。
  `enforcement()` 是正式字段（`full` / `partial` / `none`），不再让宿主从
  `Support.enforced` 猜；`runner_failure_exit_codes()` 给出“runner 失败时只可能是
  哪些退出码”（Windows 包装器 `1`、Landlock helper `126`、no-op 与 full-access
  为空表示任意非零），`runner_failure_informational_lines()` 排除
  `bwrap: No permissions to create new namespace` 这类已知提示行，避免把可理解的
  降级提示误报成 runner 崩溃。两者都由 `shell` 的 `classify_sandbox_outcome`
  在匹配签名之前使用。`for_policy()` 不在这里：一次性授权由 `haijiawe-exec`
  的 `Sandbox` 重新 `new` 一个 enforcer，crate 本身不保存跨调用状态。
- `new(spec, logger) -> Result<Box<dyn Enforcer>>`：唯一安装入口。失败语义：
  非法 spec → `ErrorKind::Invalid`；本机不支持或安装后无法执行 → `ErrorKind::Refused`；
  enforcer 已关闭 → `ErrorKind::Conflict`。
- `maybe_exec_helper()`：wrapper 子进程入口（Linux 的 Landlock 回退、Linux 严格网络
  relay、Windows 写受限令牌），`main` 必须最先调用；其他平台为空操作。
- `prune_appcontainer_profiles() -> Result<PruneReport>`（Windows，历史维护）：删掉本
  工具早期版本在该用户下创建的 `haijiawe.sandbox.*` 包身份，返回
  `{found, removed, failed, stopped_early}`。新后端不再创建 profile；这个入口只用于
  清掉旧版本留下的目录。profile 服务没有枚举 API，所以索引就是
  `%LOCALAPPDATA%\Packages` 里的目录名。服务会成段时间拒绝新名字，删除撞的是同一个
  限流，所以它只给第一个名字完整重试预算作探针，失败且一个都没删成就置
  `stopped_early` 并停手。

## 依赖与边界

只依赖 `haijiawe-core` 和标准库；wrapper payload 用 workspace 的 serde/serde_json。
不得依赖 `haijiawe-exec`：`apply` 接收的是 `std::process::Command`，由 exec 调用。
不得知道会话、LLM、工具或 HTTP。本 crate 只负责“安装限制”，进程树的日常终止
仍然由 `haijiawe-exec` 负责；Windows 的 job object 与 AppContainer/受限令牌是额外限制。

## 不要做

- 不要在 `filesystem=false` 时声称文件系统被限制；`workspace-write` 的部分执行
  必须如实报告缺哪一维。
- 不要在无法执行时静默放行；拒绝比“看起来安全”的假象好。
- 不要在非 Linux 平台依赖 Landlock 或 bwrap 代码，也不要在非 Windows 平台依赖 kernel32。
- 不要把 bwrap 探针失败当成静默放行：先回退 Landlock，Landlock 也不可用时以 `Refused`
  拒绝；`Support.detail` 必须说明当前用的是哪条 runner。
- 不要在 bwrap 的 `--ro-bind / /` 之外再挂载可写的主机路径；workspace 与
  `extra_write` 的 `--bind` 是唯一的写入口，`--tmpfs /tmp` 不能被共享宿主 `/tmp` 取代。
- 不要用 `windows-sys` 等新依赖；FFI 绑定必须手写在 `extern "system"` 块内并带
  安全性注释。
- 不要在 `wrap_command` 里 `env_clear()`，也不要指望 `creation_flags` 能读回来：
  前者让 wrapper 失去 `SystemRoot`（子进程报 203），后者没有 getter，所以
  `CREATE_SUSPENDED` 必须在包装完成之后再设。
- 不要在 Windows 的 AppContainer 路径上声称网络或读取被限制，却实际回退到受限
  令牌。`WRITE_RESTRICTED` 只做写交集；读、socket、进程枚举都照常。`Support` 和
  `enforcement()` 必须按当前后端分别报告 `full` / `partial`。
- 不要把 Windows 的临时目录固定到 `%TEMP%`。`%TEMP%` 下从 AppContainer profile 继承
  的 `S-1-15-2-*` ACE 会让 Low 受限令牌写失败；私有 scratch 放在
  `%LOCALAPPDATA%` 下，并在启动子进程前改写 `TEMP`/`TMP`。
- 不要把工作区里旧 AppContainer 留下的 `S-1-15-2-*` ACE 当成普通 ACL。它们会让
  Low 令牌读/写都失败；迁移旧工作区前，先用
  `icacls <workspace> /remove:g *S-1-15-2-<package> /T /C` 清掉，再让新后端授权。
- 不要在设置 mandatory label 前假定 owner 有写 SACL 的权限。先确认/补上当前用户的
  显式 `FullControl`，否则 `SetNamedSecurityInfoW` 返回 `ERROR_ACCESS_DENIED`。
- 不要把 macOS 说成 `unverified on this host`：`sandbox macos-latest` job 每次 push
  都在真实内核上跑 `crates/sandbox/tests/macos.rs` 的五个用例（模式矩阵、workspace
  内外写、read-only、`extra_write`、网络两向）。也不要走向另一个极端说"所有 macOS
  版本都验证过"——CI 只覆盖 `macos-latest` 的 Apple Silicon 主机。
- 不要把 `ERROR_ACCESS_DENIED` 一律当权限问题去改 ACL。进程的强制完整性级别取
  “父进程级别”和“自身镜像标签”中较低的那个：镜像放在打了 `Low` 标签的目录里
  （浏览器解压的下载常见），进程就以 Low 运行，而 Low 进程**写不了 `%LOCALAPPDATA%`**，
  profile 服务因此每次拒绝，连读 Medium 对象的 DACL 都会拒。本机栽过：项目树带
  `Low` 标签，于是 `bin\haijiawe.exe` 全部失败而 `%TEMP%` 下的同一份二进制正常，还
  被误诊成“中文路径”。`integrity_rid()` 现在把这种情况写进拒绝文案并给出
  `icacls <dir> /setintegritylevel (OI)(CI)M /T /C`；`available()` 在这种进程里
  直接返回 false，不让严格模式声称它做不到的遏制。
