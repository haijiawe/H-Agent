# H-Agent desktop —— 本地服务器外面那层窗口

一个 Tauri 3 alpha 窗口（显式使用 `tauri-runtime-wry`）。它把 `h-agent web` 当子进程起起来，等服务器打印出它正在服务的
那个 URL，然后在那个 URL 上开一个窗口。窗口里的一切与浏览器看到的是同一份 web
界面；它现在还多一个供 web UI 通过 IPC 打开的第二个 WebView 浏览器窗口，但仍然是
启动器，不拥有沙箱、审批或日志。

## 为什么它是「启动器」而不是「应用」

* 界面用 HTTP 加 bearer token 跟服务器说话。把这条路走在本机回环 socket 上，就是
  浏览器走的那条路——所以壳里的缺陷不可能悄悄地与浏览器里的缺陷分岔。
* 服务器拥有沙箱、审批弹窗和事件日志。一个把服务器链接进来的壳，就得被信任这三样，
  而一个窗口边框没有资格被信任任何东西。
* `h-agent` 保持为「一个二进制、哪里都能跑」。壳是额外的东西：没有桌面的机器不会
  因为它变差，`cargo test --workspace` 也永远不需要 GUI 工具包。

## 构建

```powershell
cd apps\desktop
cargo build --offline            # debug
cargo build --offline --release  # 要发布的就是这个
```

这是一个**独立的 cargo workspace**（自己的 `Cargo.toml` 里有 `[workspace]`）。
它刻意不是根 workspace 的成员：Linux 上的 `tauri` 需要 `webkit2gtk`，一旦成为成员，
每个 Linux CI job 都得装一套 GUI 工具包，只为了编一个窗口边框。壳与服务器之间的
边界是「把这个进程跑起来」，没有任何东西留给类型检查器去检查。

图标是生成出来的，不是手画的：

```powershell
& "…\python.exe" apps\desktop\icons\make-icons.py
```

它需要 Pillow，会写出 `icon.ico`（16–256 px）以及 `tauri.conf.json` 列出的三张 PNG。
只在标记改动时跑一次；产物是提交进仓库的，因为构建不该需要 Python。

## 运行

```powershell
.\apps\desktop\target\debug\h-agent-desktop.exe --model deepseek-chat
```

所有参数都会转给 `h-agent web`。壳自己加上 `--no-browser`，所以窗口就是浏览器，
Edge 不会在后面再开一个。

`H_AGENT_BIN` 用来改写启动哪个二进制。不设它时，壳先用与自己同目录的
`h-agent.exe`/`h-agent`，再退到 `PATH`。一个靠猜的壳会启动**另一个**构建，而不是
它旁边那个——这正是「修好的缺陷看起来没修」那类故障。

在这个版本里，没有模型服务器会拒绝启动；`h-agent web` 会以
`no model configured: pass --model <name> or set "model" in config.json` 退出，
壳把这句话显示在窗口里，而不是留一张白页。

## 窗口做了什么，以及顺序

1. `setup` 在主线程上 spawn `h-agent web`（很快，不等待就绪），立刻把子进程登记进
   `ServerProcess`，再起工作线程等 URL；主线程继续泵窗口消息。这样壳在启动握手期间
   退出时，退出处理已经拿得到子进程，不会留下孤儿监听者。
2. 子进程的 stdin 与 stdout 都置空；stdout 不是握手通道，不读的管道写满后会把服务器
   卡死。stderr 由专用线程持续读到 EOF：握手用 `mpsc` 把行送给等待线程；握手结束后
   receiver 被丢弃，泵线程仍继续排空管道，后面的日志不会产生背压。
3. 工作线程读到以 `h-agent web: open ` 开头的一行（交互终端），或以
   `h-agent web: open-url-file ` 开头的一行（管道接管 stderr 时，服务器把 URL 写进
   0600 文件，token 不进日志）后，回到**主线程**（经 `run_on_main_thread`）在 1440×900
   （最小 900×600）窗口里打开那个 URL。端口由服务器自己挑，那个 URL 就是它声明的
   「我在监听了」。
4. 等待失败、子进程提前退出或 URL 无法解析时，先走幂等的 `ServerProcess::stop()`
   （kill + wait）收掉子进程，再打开**打包进来的兜底页**，由 initialization script
   写出失败原因。如果退出处理已经先拿走了子进程（壳正在退出），这次失败清理直接结束，
   不再弹错误窗。

最后三条细节都是硬吃下来的：

* 错误页最初是一张 `data:text/html` URL，而 Tauri **不接受 `data:` URL**，除非编进
  `webview-data-url` 特性；失败发生在建窗那一刻，于是那张「专门用来报告问题」的页
  什么都没报，进程退出一片空白。现在用 `initialization_script`：它没有这个前置条件，
  在兜底页自己的脚本之前、每次加载都跑，所以消息不可能早于或晚于它描述的文档。
  实测：把 `H_AGENT_BIN` 指向一个不存在的路径，窗口里出现
  `H-Agent 没能启动 | could not start D:\nope\missing-h-agent.exe: 系统找不到指定的路径。 (os error 3)`。
* 从等待线程里创建窗口，页面确实会加载（用 WebView2 的调试端口读过：`#root`
  里有 7,819 字节 markup，样式表有 267 条规则，`errors` 是空的），然后只画出一片
  纯黑——因为 WebView2 的 controller 归运行事件循环的那个线程所有。
* 先开一张占位页、等服务器起来再导航过去，两次加载会重叠，最后留下一份空白文档：
  新页面是按旧文档还没设置完的视口布局的。

窗口就是 `tauri.conf.json` 里那条 CSP 覆盖的范围。它刻意很窄——
`default-src 'none'; style-src 'unsafe-inline'; img-src 'self' data:`——因为 Tauri
自己服务的唯一文档就是 `ui/` 里的兜底页。

## 子进程故障矩阵（T01）

`src/server.rs` 只依赖 std，测试用 PowerShell 假子进程搭出以下故障，不连接模型、
不使用真实凭据；`cargo test --lib --locked` 在 Windows 上运行：

| 场景 | 断言 |
| --- | --- |
| 就绪前退出（非零退出码 + stderr 诊断） | 握手返回包含 stderr 的失败原因；子进程被 `wait` 回收，PID 不再出现在 `tasklist` |
| 启动中收到退出（壳还没拿到 URL） | `ServerProcess::stop()` kill + wait；再次 stop 是 no-op；握手 channel 断开；PID 不在 `tasklist` |
| 就绪后持续 stdout/stderr 流量 | stdout 20 KB + 就绪后 800 行 stderr（约 200 KB）不阻塞假子进程；receiver 已丢弃后仍持续排空；stop 后 PID 消失 |
| 两种 URL 交接 | `open <url>` 直接读取；`open-url-file <path>` 读取文件；空 URL/缺失文件有明确错误 |

## Tauri alpha 与本地 glib 补丁

`Cargo.lock` 里 Tauri 3.0.0-alpha.7 / tauri-runtime-wry 3.0.0-alpha.7 仍是 alpha
依赖；Linux 侧的 wry/GTK 栈锁着 gtk 0.18 -> glib ^0.18，因此 `Cargo.toml` 的
`[patch.crates-io]` 把 glib 指到 `vendor/glib`（0.18.5 + VariantStrIter 修复，
对应 GHSA-wrw7-89jp-8q8g / RUSTSEC-2024-0429）。这是有期限的补丁，撤销条件：

1. `cargo tree --target x86_64-unknown-linux-gnu -i glib` 不再经由 gtk 0.18 解析到
   glib 0.18（Tauri/wry 已放开这一代）；
2. 去掉 `[patch.crates-io]` 后同一棵树自动选到 glib >= 0.20.0，且不再有
   `VariantStrIter` 漏洞告警；
3. Windows 上 `cargo check --locked` 与 `cargo test --lib --locked` 通过，Linux GTK
   环境 `cargo check --locked` 在删除 `vendor/glib` 后通过。

满足后同时删除 `[patch.crates-io]` 与 `vendor/glib/`，并更新本条记录。

## 关闭

服务器是子进程，`RunEvent::ExitRequested | RunEvent::Exit` 里调用幂等的
`ServerProcess::stop()`（kill + wait），启动失败清理和退出处理共用这一处所有权，
所以关掉窗口不会在回环端口上留下监听者，也不会重复 wait 同一个子进程。这是实测的，
不是假设：窗口关掉后，对旧端口的 `GET /api/control/capabilities.ts` 返回 `000`
（没有东西在监听），`h-agent.exe` 进程也没了。

## 这个 crate 不做什么

* 它不打包模型、token 或配置。第一次运行还是需要 `--model` 或一份 `config.json`。
* 它不替用户选要浏览的网站，也没有自己的「退出」菜单项：关主窗就是退出。当前壳没有
  第二个 WebView，也没有注册 Tauri IPC command；预览面板由 web UI 自己负责。
* 它不在这里构建安装包。`cargo build` 产出
  `target/{debug,release}/h-agent-desktop.exe`；`tauri.conf.json` 里有打包元数据，
  但这台机器上没装 `tauri` CLI，构建也不需要它。
* 它是独立的 cargo workspace，不在根 `check.ps1` 的覆盖范围内（根工作区每个 Linux
  作业不必为它安装 webkit2gtk）。CI 的 `desktop shell (windows)` 作业会在 `apps/desktop/**`
  改动时跑 `cargo fmt --check`、`cargo check --locked` 与
  `cargo test --lib --locked`（子进程生命周期矩阵）。