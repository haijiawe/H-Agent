---
dir: crates/exec
layer: L1
role: process spawn, stdio capture, timeout, process-tree kill, sandbox hook, liveness probe, desktop capture/input
public: [Command, Result, Runner, Pipe, Sandbox, DEFAULT_MAX_OUTPUT_BYTES, ENV_INHERIT, decode_console_bytes, decode_console_text, PtyOptions, PtySession, PtyStatus, computer, process_alive]
may_import: [h-agent-core]
must_not: [h-agent-sandbox, h-agent-session, h-agent-llm, h-agent-tool, h-agent-protocol, h-agent-server, h-agent-cli]
gate: make arch
---

# h-agent-exec

## 做什么

`h-agent-exec` 只做一件事：把一条命令变成一个可观察、可终止的进程树。它负责
启动子进程、把 stdin 送进去、按上限收集 stdout/stderr、在超时或取消时杀掉整棵
进程树，并把结果（退出码、输出、耗时、是否截断）作为数据返回。

非零退出码不是错误：`exit 3` 会得到 `exit_code = 3` 和 `Ok(Result)`。只有启动
失败、超时、取消、非法参数和 sandbox 拒绝才返回 `Error`。

## 目录

`src/lib.rs` 保留 `Command`、`Result`、`Runner`、`Pipe`、`Sandbox` 这些公开面；实现按“进程执行、桌面控制”分目录。

| 目录 | 负责什么 |
| --- | --- |
| `src/process/` | 子进程启动、stdin、受限输出捕获、编码、环境、进程树/进程组、PTY 和跨平台实现 |
| `src/desktop/` | 桌面截图、窗口枚举/聚焦和键鼠输入 |

`cmdline.rs`、`pty.rs`、`tree.rs` 用 `#[path]` 选择同目录的 `*_windows.rs` / `*_unix.rs` / `*_unsupported.rs`，平台文件必须和选择器留在 `process/` 同一层。

## 公开面

- `Command { path, args, dir, env, stdin, timeout, max_output_bytes, cmd_line, sandbox }`
  与链式构造器。`max_output_bytes` 默认 `DEFAULT_MAX_OUTPUT_BYTES`（1 MiB，按
  stdout/stderr 各算一份）。
- `Result { exit_code, stdout, stderr, duration, truncated }`。`truncated` 在任
  一流超过上限时为真；超出部分被丢弃，但管道仍被持续读空，避免子进程因短写而死锁。
- `Runner` trait 与 `Pipe`：`Pipe::run(command)`；`Pipe::run_with_cancel(command, &AtomicBool)`
  接受外部取消令牌。取消在退出码之前判定。
- `Sandbox` trait：`name()`、`apply(&mut std::process::Command)`，以及可选的
  `abort_apply()`（`apply` 成功后 `spawn` 失败时恰好调用一次）和
  `after_start(pid)`（进程已启动、尚未等待时调用）。exec 不知道任何具体沙箱实现。
- `process_alive(pid)`：只回答“这个 pid 现在能不能查到活进程”。Windows 用
  `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetExitCodeProcess`，Unix 用
  `kill(pid, 0)`（`EPERM` 也算活着）。pid 会被系统复用，所以它不能证明进程仍是当初
  写 manifest 的那个，也不能拿它代替退出状态或回收子进程。
- `ENV_INHERIT`：显式环境里出现这个哨兵值时，以父进程环境为底，再叠加显式项。
- `decode_console_bytes(bytes)` / `decode_console_text(bytes)`：把一个已经结束的
  流从控制台代码页解成 UTF-8。纯 ASCII 与合法 UTF-8 原样通过；只有不可能为 UTF-8
  的字节才交给代码页解码。Windows 上候选页来自控制台输出页、ANSI 页和 OEM 页，
  双字节页先于单字节页；其它平台退回 lossy UTF-8。`shell` 用它把 GBK 输出写进
  UTF-8 transcript。
- `cmd_line`：Windows 原样命令行。非 Windows 上带非空 `cmd_line` 返回
  `ErrorKind::Refused`，绝不静默忽略；`cmd_line` 与 `args` 同时非空返回
  `ErrorKind::Invalid`。
- `PTY` 在 Windows 上由 `pty_windows.rs` 用真实 ConPTY 实现：`CreatePipe` 两对、
  `CreatePseudoConsole`、带 `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` 的
  `STARTUPINFOEXW`、`CreateProcessW`、`ResizePseudoConsole`、`ClosePseudoConsole`、
  `TerminateProcess`。一个 reader 线程把合并输出交给 `Observer`。Unix 上
  `PtySession::start` 返回 `ErrorKind::Refused`（typed unsupported），不会用管道
  假装终端。`UpdateProcThreadAttribute` 的属性值必须直接是 `pseudo as *const c_void`，
  不能是 `&pseudo`；`inputReadSide`/`outputWriteSide` 必须在 `CreateProcessW` 返回后
  才关闭；子进程用 `STARTF_USESTDHANDLES` + 三个 null 标准句柄 + `bInheritHandles=FALSE`，
  否则输出会打到父进程控制台。
- `computer` 在 Windows 上直接链接 `user32`/`gdi32`：按显示器 `BitBlt` 抓成 32 位 BMP
  （`GetDIBits`，负高度即自上而下），鼠标用 `SetCursorPos` + `mouse_event`，键盘用
  `keybd_event` 与 `SendInput` 的 `KEYEVENTF_UNICODE`（`INPUT` 按 64 位 `MOUSEINPUT`
  对齐到 40 字节）。首次调用把进程设为 per-monitor DPI aware；坐标因此是物理像素。
  `monitors` 用 `EnumDisplayMonitors`/`GetMonitorInfoW` 枚举每块显示器的索引、主屏标记与
  虚拟桌面矩形（可含负原点，按 x/y 排序后重新编号）；`capture_monitor`/`capture_monitor_bytes`
  可选主屏或指定索引抓取。`windows` 用 `EnumWindows`/`GetWindowRect` 列出可见顶层窗口，
  `focus` 用 `AttachThreadInput` + `SetForegroundWindow` 尝试切前台，并以 `GetForegroundWindow`
  复核是否真的成功（Windows 可以拒绝）。Unix 上每个入口返回 `Err`，不会假装有桌面。
  按窗口截图已实现（`PrintWindow`）。`display_event_state()` 首次调用会在进程内启动一个
  隐藏顶层窗口线程，接收 `WM_DISPLAYCHANGE` 广播并通过 `RegisterDeviceNotificationW`
  订阅 `GUID_DEVINTERFACE_MONITOR` 的到达/移除通知，返回单调递增的事件序号与监听是否就绪；
  不做截图压缩。

## 依赖与边界

只依赖 `h-agent-core`（错误类型）、标准库，以及 Windows 上的 `windows-sys`（控制台代码页
查询、`MultiByteToWideChar`，以及 ConPTY 需要的进程/管道/IO/安全特征）。`computer` 不需要
新 crate，直接声明 `user32`/`gdi32` 的外部函数。不得依赖
`h-agent-sandbox`：沙箱通过 `Sandbox` trait 注入，exec 不需要知道 job object、Landlock 或
Seatbelt 的存在。不得知道会话、LLM、工具策略或 HTTP。进程树终止由本 crate 自己负责（Windows
Job Object，Unix 进程组），沙箱的 job object 是额外一层，不是替代品。

## 不要做

- 不要把非零退出码当错误；调用方需要读到它。
- 不要在输出超过上限时停止读管道或短写：子进程会阻塞在写上，整个 run 卡死。
- 不要在 `apply()` 失败后调用 `abort_apply()`；只有 `apply()` 成功且 `spawn()`
  失败才调用一次。
- 不要在 `Drop`/`close` 时杀掉已经成功结束的运行留下的后台进程；只终止本次
  run 自己的进程树。
- 不要在库代码里对 I/O 使用 `unwrap()`/`expect()`，也不要引入 async 运行时或新依赖。
