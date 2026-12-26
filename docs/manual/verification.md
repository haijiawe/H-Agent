# 验证记录与限制

> 本页保留本机与 hosted runner 上实际跑过的证据，以及这个构建明确不声称的能力。
> 返回 [手册总览](../manual.md)｜构建与发布步骤见 [参考与运维](reference.md)

**最近一次本机审计（2026-12-26）：** 基线 HEAD 是 `4451056f`，本轮改动尚未提交；Web 侧
174 个测试文件 / 1,665 条用例、typecheck、构建与 JS/CSS 包体预算均通过，Rust 源码静态扫描
3,568 个 `#[test]`。默认门禁为 21 步，另有 5 个可选步骤（`-Bench` 1 个、`-EvalGate` 1 个、
`-Browser` 3 个）；默认 `check.ps1` 21 步全绿（含 `cargo test --workspace --offline -j 1`，
190 个测试套件 / 3,641 通过 / 0 失败 / 13 ignored）。真实浏览器门禁的最近一次全跑记录为
Chrome 与 Edge 各 28 项通过（`tests/browser/check.mjs`，2026-12-26）。下文
的数字按各自日期读，不是同一天的读数；CI 的最近一次全绿仍是历史记录，不代表这个未推送的 HEAD
已被远端 CI 覆盖。

## 在本机验证过的，以及方法

下面每一条都由本机或 hosted runner 上的某条命令产出，段落里点名的那份文档写着数字与取数方式。

- 压缩在两条表面上都接了线（`h-agent chat` 每轮之前、`h-agent web` 在轮次的顶部，都沿用 Go 原版的
  200 条底线）。web 表面只折叠已经关闭的轮次，所以摘要覆盖的是用户已经看不见的历史、
  并且落在触发它的那一轮之内——待处理的提示在摘要之后被投影，和 CLI 上的顺序完全一致。
  回来的摘要是空的会被拒绝而不是追加（`crates/cli/src/web/runner.rs` 的
  `web_compaction_refuses_an_empty_summary`）：一次空的折叠会删掉历史，却不在原地记录任何东西。

- 附件正文既被**存下**也被**看懂**。POST /messages 把上传写进 `<dataDir>/blobs/`，事件里留一个引用
  （从不留字节：日志只追加，分叉会逐字复制它），而 `crates/cli/src/shared/attachments.rs` 在构造一轮时
  把一个 `image`/`audio`/`video` 引用变回 `ContentPart::Image`/`Audio`/`Video`，于是模型收到
  `data:` URI、能看见图片或听到/看到音视频。单附件解码后 ≤8 MiB（编码后 ≤11 MiB 字符），
  整条消息合计 ≤8 MiB。字节每轮都从 blob 存储重读，而不是缓存进历史，所以日志里没有 base64、
  媒体在整个会话里都可见。`read_image` 对工作区里的文件做同一件事。没有任何东西会把 `diff`
  或 `file` 变成像素——它们保持为工具可以打开的引用。

- 基准移植在 `tools/bench`，记录了三份基线：本机 settled 树上的 windows/amd64，
  以及 GitHub runner 上的 linux/amd64 与 darwin/arm64。没有记录的平台打印一行 skip，
  而不是拿别的平台的数字来比。hosted 的 Windows 数字**不是**基线，因为它的 `fsync` 比本机慢 16 倍——
  一台 runner 是另一台机器，不是同一天的另一次测量。

- 语言中立的 HTTP、事件与 WebSocket 黄金语料与 Go 判据共享，在两棵树里都跑。
  WS 抓到过三个真的 Rust 服务端缺陷（增量 seq、控制 ping 的成帧、关闭码 1000），已修。

- Linux 的遏制（bwrap 优先、Landlock 回退）在 Ubuntu CI job 上按改动触发验证：它跑
  `crates/sandbox/tests/linux.rs`，在工作区内写成功、在外被拒、在 `read-only` 下写被拒、
  按名字授权的 `extra_write` 路径可用、`allow_net = false` 时不能连到宿主监听器
  （`allow_net = true` 时 `connected`）；本机 WSL 上分别用默认 bwrap 和
  `H_AGENT_BWRAP=` 强制 Landlock 各跑过五个用例。
  macOS 的 `sandbox-exec` 受同样待遇：`sandbox macos-latest` job 在 `crates/{sandbox,exec}/**`
  或依赖解析改动时跑 `crates/sandbox/tests/macos.rs`，在真 macOS 内核上断言模式矩阵、工作区
  写范围、`read-only`、`extra_write` 与两个方向的网络。

- **2026-12-12 再次变更：Windows 默认恢复 AppContainer，12-08 的“当前只限制写”已过时。**
  AppContainer 可用时，package SID 管读写、`internetClient` 管网络、Job Object 管进程，
  读/写/网络都是真边界（`enforcement=full`）；只有 AppContainer 不可用、或配置带
  `net_allowlist` 时，才回退到 `WRITE_RESTRICTED` + Low 完整性标签，此时只限制写、
  `Support.network=false`、`enforcement=partial`，`Support.detail` 会明说没有 host 级过滤。
  当前契约以 `crates/sandbox/README.md` 和 `docs/contracts/m6-surface.md` 为准。
  下面从「在 Windows 上遏制是两个环」到 profile 服务的那几段，是 AppContainer 后端的
  实测记录，重新适用于当前默认路径；其中 `%TEMP%`、profile 成本等细节以代码为准。
- **在 Windows 上遏制是两个环，第二个环真的收窄了工具能做的事。** Job Object 给进程树、
  单进程/整作业内存与进程数封顶；AppContainer 决定子进程能碰哪些文件与网络
  （对工作区的写权限，只有当 `allow_net` 时才有 `internetClient`）。本机实测：容器里的命令能写自己的
  工作区、写同级目录被操作系统拒绝、loopback 连接被拒。代价是真的——容器里的进程可能读不到它被启动时
  所在的构建目录，而且启动时**别的什么都不许读**，于是那些依赖 home 目录的工具（git、npm、pip）
  会在原本能用的地方失败。修法是一张清单而不是一个洞：`crates/cli/src/admin/grants.rs` 授予机器上真的存在的、
  属于工具的路径的读权限（`~/.gitconfig`、`~/.cargo`、`~/.npmrc`、`%APPDATA%\npm`、`%APPDATA%\pip`、
  `~/.config`）与 `%TEMP%` 的读写，`config.json` 里的 `sandboxAccess.read` / `sandboxAccess.write`
  替换这张清单（显式空数表示「不额外授予任何东西」），而 `sandboxAccess.network: true` 是第二个开关：
  没有它，容器里的子进程根本没有 socket。本机验证方式：在容器里读 `~/.gitconfig` 成功、读它旁边一个
  未授权的文件失败（`windows_reads_are_granted_only_where_asked`），以及在容器里跑真的
  `git config --global --get user.name`——只有在授权存在之后才打印出配置里的名字。工作区之外的被授权路径
  还需要它上面每一层目录的 `FILE_TRAVERSE`，否则工具在打开任何东西之前就死在
  `failed to stat '...AppData\Local': Permission denied`——所以授权会走祖先目录，跳过盘根
  （改写 `E:\` 的 DACL 实测 160 s），并在被拒处停下。那次写入不是免费的：Windows 会重算整棵子树的继承，
  实测 `%TEMP%` 9 s、`AppData\Local` 11 s、`AppData` 20 s、用户目录根 25 s。每个目录每个身份只付一次——
  重复授权靠先问 ACL 来跳过，超过两秒的停顿会打印它在做什么。`%TEMP%` 的写 ACE 有一个刻意的例外：
  它不授给每个工作区自己的 package SID，也不是共享 capability，而是把子进程的 `TEMP`/`TMP`
  指到一个每工作区私有的 `%TEMP%\h-agent-scratch\<profile-hash>`，只授权那个小目录；否则每来一个
  新工作区都会重写整个临时目录并永久多一条 `S-1-15-2-*` ACE。本机曾在 `%TEMP%` 上积累 278 条
  这样的 ACE，单次授权从 9 s 涨到 80–100 s；共享 capability 的版本又会让所有工作区读到彼此的
  临时文件，被 `windows_reads_are_granted_only_where_asked` 当场抓住。工作区路径会在
  `%LOCALAPPDATA%\Packages` 留下一个 profile（永久，按路径键）；`h-agent doctor --prune-profiles` 删掉它们——
  这台机器上删了 106 个，之后计数读回 0。那个服务是这段故事里唯一不可靠的部分：
  在一台攒够这些 profile 的机器上，它会连续几分钟干脆拒绝**新**名字，所以已存在的 profile 靠 lookup 采纳、
  永不重建；一次抖动会重试约八秒；如果新身份仍然造不出来，遏制退回到该用户的一个共享身份——
  它仍然把命令关在授予它的目录里，但不再把两个 workspace 彼此隔开。最后这一手是**说出来**的，
  不是静默跳过的。删也撞同一堵墙：106 个删掉半小时后，同一条命令答
  `57 found, 0 removed, 57 failed`，每个名字都是 `0x80070005`，而那时新建也在失败——
  服务是整体拒绝，不是一个固执的 profile。所以 prune 只把重试预算花一次当探针，如果第一个名字被拒且一个都没删掉，
  它就停下并说「服务现在在拒绝，过几分钟再试」（3.9 s），而不是磨三分钟再报同一个数字。
  造不出包身份的主机（或没有 AppContainer 的 Windows 版本）会拿到 `filesystem=false` 的 WARN，
  并且 `read-only` 被拒绝而不是降级。这样一台主机比看上去更容易造出来：
  **一个进程以它自己镜像的完整性级别运行，当那个标签低于它的父进程时**，于是一个标了 `Low` 的目录下
  （浏览器解压出来的下载就是这个标记）的每个二进制都以 `Low` 运行，而 Low 进程写不了 profile 服务建 profile 的
  `%LOCALAPPDATA%`。症状是从那些与沙箱命令毫无关系的调用里返回 `ERROR_ACCESS_DENIED`，
  它让这个项目花了一个下午去追「非 ASCII 路径」——因为每个失败的测试都从带标签的树里跑，
  每个通过的都从 `%TEMP%` 跑。现在的拒绝会点名这个条件并打印补救办法
  （`icacls <dir> /setintegritylevel (OI)(CI)M /T /C`），而 `available()` 会把机制报成缺席，
  而不是让严格模式声称它交付不了的遏制。

- web 转录在真浏览器里量过：5,000 条消息（10,001 个事件、480,130 px 滚动高度）在挂载 27 行的状态下
  平稳 **60 fps** 滚动，加载约 650 ms，堆约 18 MB。数字、方法与这次测量暴露的三个只属于浏览器的缺陷
  在 `docs/ops/web-ui.md`。那是 Windows/amd64 上的一个无头 Edge；别的浏览器或 GPU 没有量过。

- `LICENSE` 是 PolyForm Noncommercial License 1.0.0，允许非商业使用、修改与再分发；任何商业用途必须另行取得作者授权（联系 QQ 1391358293 或 https://github.com/haijiawe ）。`Cargo.toml` 在它是私有移植期间带的 `UNLICENSED` 已经没有了；使用与再分发按 `LICENSE` 的条款执行，并随分发附带 `LICENSE` 与 `NOTICE`。

## 真正的限制

这些是这个构建的性质，不是待办清单。关掉任何一条都意味着改变这个产物所声称的东西，
所以没有一条是「悄悄修掉」的 bug。

- Rust 的 provider 通过钉死的 `webpki-roots` 包接受 `https://`，另外可以用一个可选的 `ca_file` PEM
  （见 `crates/llm/README.md`）配私有 CA。移植期间没有对示例端点发过真实请求。
  2026-11-23 补了两轮真模型任务，但走的是本机网关的 `http://127.0.0.1`（模型是真的，TLS 那一段没经过），
  所以 `https://` 加根证书这条路径仍然只对着脚本化服务器验证过。
- OpenAI 兼容、Anthropic Messages、Gemini 与 OpenAI Responses 四种线格式都在本机网关上跑过真实回合
  （含工具调用、缓存读数与首 token 时间），但四者都走明文 loopback；TLS 路径仍未对着真实厂商端点验证。

- 从本机做交叉目标 release 构建只是编译检查；见 [工具链约束](overview.md#26-工具链约束本机实测) 与 `docs/ops/release.md`。
  CI 用它声称的产物的原生 runner。

- `archcheck` 只检查层方向、README 契约、帮助文本指向的路径、以及容器目录有没有说明书。
  它不读 Rust 源码，不强制依赖预算，也不检查一个 crate 的公开 API 与它的 README 是否一致；
  那些是评审与 `Cargo.toml` 的事。

- `make check` 在作者机器上跑不了，因为没装 GNU make。它的分步命令被直接跑过，并且就是上面那些
  预期输出的来源；`check.ps1` 在 Windows 上跑同样的默认二十一步（fmt/lint/doc/links/
  doc-counts/protocol/protocol-selftest/plugin-example/quality/quality-selftest/translations/
  browser-syntax/arch/test/eval/web-audit-i18n/web-audit-light/web-typecheck/web-test/
  web-build/web-budget）。
  另有五个 opt-in 步骤：`-Bench` 的 bench-check、`-EvalGate` 的 eval-gate，以及 `-Browser`
  的 browser-edge/browser-chrome/browser-tool。浏览器门禁不在默认步骤里。CI 仍把 `web`
  的步骤放在单独的 job 里，但本地这道门与它同义。

## 关于参照文档的说明

- 冻结契约（`docs/contracts/`）是在 Go 还是参照物的时候写的，所以里面的代码样例是 Go；
  它们钉住的行为才是 Rust crate 实现的东西，证据是 `tests/conformance/cases/` 下的语料。
  `unsafe` 不是全树禁止：它集中在平台边界（`sandbox` 的 write-restricted token/job object/Landlock、
  `exec` 的进程树、`mcp` 的 stdio 进程、`cli` 的终端），约 82 处；`core`/`session`/`store` 等
  纯逻辑 crate 仍各自 `#![forbid(unsafe_code)]`。
