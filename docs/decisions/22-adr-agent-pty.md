# ADR-0008 —— PTY 是 exec 的会话原语，只在能约束的平台上出现

- **状态：** 2026-11-29 **已接受**。Windows ConPTY 实现、真实 `powershell.exe` 会话与工具层交互测试已完成；2026-12-19 补齐 Unix POSIX PTY（`openpty`/`posix_openpt` + `fork` + `execvp`），仍只在 `full-access` 注册。

> **2026-12-08 注：** Windows 受限后端已从 AppContainer 换成 `WRITE_RESTRICTED` 受限令牌 + Low IL。本文中 AppContainer 的措辞是作出决定时的背景；结论（PTY 只在 `full-access` 注册）不变。
- **决策人：** 用户：在 P1 计划获批后要求补齐 agent 动作面，明确不抄 DSH 的包运行时/UI/实验层。
- **关联：** [ADR-0002](08-rust-port.md) 的 crate 边界；[15 工作台](15-workbenches.md) 的工具收窄；[21 其他 agent](../comparisons/21-other-agents.md) 的 P1 清单。

## 1. 决定

PTY 是 `h-agent-exec` 的会话原语，不是 `shell` 的另一种参数：

- `crates/exec/src/process/pty.rs` 定义 `PtyOptions`、`PtySession`、`PtyStatus`；
- Windows 由 `crates/exec/src/process/pty_windows.rs` 使用真实 ConPTY：`CreatePipe` 两对、`CreatePseudoConsole`、带 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 的 `STARTUPINFOEXW`、`CreateProcessW`、`ResizePseudoConsole`、`ClosePseudoConsole`、`TerminateProcess`；
- Unix 由 `crates/exec/src/process/pty_unix.rs` 使用 POSIX PTY：Linux 走 `posix_openpt`/`grantpt`/`unlockpt`/`ptsname_r`（不依赖 libutil），macOS/BSD 走 `openpty`；`fork` 后子进程 `setsid` + `TIOCSCTTY` + `dup2` + `execvp`，父进程持有 master fd；
- 一个 reader 线程把合并输出交给 `Observer`；Windows `status` 用 `WaitForSingleObject(process, 0)`，Unix 用 `waitpid(WNOHANG)`；`kill` 先 terminate 再 close，Unix 对子进程组发 `SIGTERM`，2 秒不退再 `SIGKILL`；
- `crates/tool/src/builtin/runtime/pty.rs` 在其上提供 `start`/`read`/`write`/`resize`/`kill`/`status`/`list`；
- 输出写到 `<workspace>/.h-agent/pty/<id>.log`，8 MiB 封顶，`read` 按字节偏移分页；最多 4 个会话，启动前清理已退出记录；
- 工具只在 `Options.pty` 为真时注册。CLI 只在 `cfg!(any(windows, unix)) && sandbox == "full-access" && remote_fs.is_none() && remote.is_none()` 置真；
- `read-only`/`workspace-write` 的策略显式 `DENY`，`full-access` 走兜底 `allow`；`parallel_safe=false`，没有 deadline。

不在 Windows/Unix 上的平台仍返回 `ErrorKind::Refused` 的 typed unsupported，工具不注册；调用方不会拿到一个用管道模拟的假终端。

## 2. 为什么是 PTY，而不是给 shell 加一个 interactive 参数

管道和终端在语义上不同：管道没有列宽，没有 `isatty`，不能把 Ctrl-C 变成信号，也不能让 REPL 相信自己在和人说话。用管道模拟 PTY 会让模型看到一个永远不换行、永远不刷新提示符的“终端”，然后把“没输出”误判成“命令卡住”。

把它放在 `h-agent-exec` 而不是 `h-agent-tool`，是因为进程、句柄和进程树归 L1 所有；工具层只负责会话表、工作区日志与策略。`h-agent-tool` 已经依赖 `h-agent-exec`，不需要新 crate，也不需要把 ConPTY 的 FFI 泄漏到 L2。

## 3. 为什么只在 `full-access` 注册

Windows 的 `workspace-write` 边界是 AppContainer + job object。AppContainer 必须在 `CreateProcessW` **之前**注入到进程令牌，而 ConPTY 的 `CreateProcessW` 需要 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 属性；现有 `Sandbox::apply(&mut std::process::Command)` 只能改一个已经构造好的 `Command`，装不进这条自定义启动路径。

可选的做法只有两个：

1. 给 `h-agent-exec` 再造一条“带沙箱的 ConPTY”启动路径，把 AppContainer 的 SID、capability、job object 全部在 `CreateProcessW` 前安装好；
2. 先不注册，等第 1 条真的做出来。

选 2。Unix 侧的 `fork`/`execvp` 伪终端同样无法被现有 Unix 沙箱包裹，因此沿用同一条规则：只在 `full-access` 注册。一个未受约束却自称受约束的终端，比一个缺席的终端更糟：模型会拿它跑 `npm install`，而操作者以为沙箱还在。`read-only`/`workspace-write` 的显式 `DENY` 还挡住手写工作台包把它放回来。

## 4. 安全边界

- 命令仍先过 `dangerous()`，与 `shell` 共用同一份危险命令拦截；PTY 不是绕过它的第二条路。
- `dir` 必须 resolve 到 workspace 内；PTY 不提供 `cd` 出工作区的入口。
- 日志在 workspace 的 `.h-agent/pty/` 下，和 job 日志一样按保留-截断写；`read` 不接受负偏移或越界窗口。
- `MAX_SESSIONS = 4`，超过返回 `pty_too_many`；`prune_finished` 只清理已退出记录，不杀活进程。
- `write` 默认 `submit=true`，追加 `\r`；`text` 上限 64 KiB，避免一次写入把整个日志窗口挤爆。
- `kill` 与 `Drop` 都会 terminate 并 close；PTY 会话不跨 harness 进程恢复，重启后 `status` 对旧 id 返回 `pty_not_found`。

## 5. 已知缺口

- **受限 PTY 没有实现。** 见 §3；这不是配置开关能补的，需要一条新的带沙箱启动路径。Unix 侧已接线（`openpty` + `fork`/`execvp`，`TIOCSCTTY`/`TIOCSWINSZ`，进程组信号），同样只给 `full-access`。
- **没有真实 AppContainer + ConPTY 验收。** 当前只在 `full-access` 跑过真实 PowerShell 交互（start → write → read 命中 → resize → status → kill）；Unix 的真实 PTY 测试也放在 `--ignored` 的真实运行测试里。
- **没有跨平台 CI 覆盖。** Windows 与 Unix 的真实运行测试都是 `--ignored`；默认 CI 只跑编译与单测。
