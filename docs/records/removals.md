# 删除与改名台账

这份文件存在的理由很具体：**这个仓库的 git 历史里一个删除提交都没有**
（`git log --diff-filter=D` 命中 0），因为被删掉的东西本来就不在这个仓库里。
所以「某个文件是被删了，还是从没存在过」这个问题，代码和 `git log` 都答不了。

答案在这里。每一条都写日期、删了什么、为什么、东西去哪了、原始记录在哪。

---

## 2026-11-17：删掉 Go 实现（`forge-go`）

| 项 | 内容 |
| --- | --- |
| 删了什么 | 整套 Go 实现，约 4.37 GB（含它自己的 `.git`），30,917 行生产代码 + 36,941 行测试 |
| 为什么 | 用户要求换 Rust 技术栈；继续维护两棵树会让每一个行为有两个实现、两套测试、两个真相 |
| 替代品 | 本树（Rust），crate 划分与 Go 的包划分一一对应，见 [08-rust-port.md](../decisions/08-rust-port.md) |
| 判据去哪了 | 七份冻结契约留在 `docs/contracts/`；语言中立的语料留在 `tests/`（事件用例、HTTP 用例、WS 用例、fixture、golden）。**这就是为什么删掉实现不等于丢掉规范**：测试比的是字节，不是源码 |
| 原始记录 | 不在了。Go 树的历史没有随删除迁移过来，本仓库的第一个提交是 Rust 树的基线 |
| 留下的痕迹 | 一些注释和契约里的 `forge-go/...`、`internal/...`、`cmd/forge` 路径指向那棵已不存在的树。这是刻意的：它们标注的是「这条规则的来源」，不是「去这里找文件」。`scripts/checks/check-links.cjs` 要求这些路径**在同一行**带上「已退役的 Go 树」之类限定词，否则报错 |

> 影响：`docs/01` 到 `docs/07` 这七个编号**从来没有进入过本仓库**。`ls docs` 从
> `08-rust-port.md` 开始不是漏文件。编号刻意不压缩，因为 crate README、契约和提交
> 信息里已经有指向 08 以后编号的引用，重排会让它们全部指错。

---

## 2026-11-21：删掉 TypeScript 改名分支（`forge/`）

| 项 | 内容 |
| --- | --- |
| 删了什么 | `forge/`——一个把上游 DeepSeek Harness `0.2.2-rc.2` 改名换皮的分支（`@forge-ai/forge-root` 1.0.0，pnpm workspace，自带 `apps/`、`packages/`、`python/`、`native/`），约 3,033 MB、33,665 个文件 |
| 为什么 | 它是重写前的起点，不是重写的一部分。留着它，`AGENTS.md` 的「判据是契约与语料」就会被「反正原版代码还在隔壁」稀释 |
| 替代品 | 本树。上游源码仍在仓库之外（`D:\reference\deepseek-harness-master`，只作参照，不作判据） |
| 判据不变 | 契约与语料。上游代码**不是**判据：本树移植的是 Go 树，不是 DSH |
| 原始记录 | 不在了 |

---

## 改名（不是删除，但同样会让旧路径失效）

| 何时 | 从 | 到 | 波及 |
| --- | --- | --- | --- |
| 2026-11-21 | `forge` | `h` | 24 个 crate 名、`h_*` 模块、`H_*` 环境变量、`~/.h`、WebSocket 子协议 `h.v1`、协议头 `X-H-Protocol`、`bin/` 下的 `h.exe`、仓库名 `agent/forge-rs` → `agent/h` |
| 同期 | 旧名 `docs/dsh-vs-forge.md`（已改名为右列） | [dsh-vs-agent.md](../comparisons/dsh-vs-agent.md) | 4 处引用 |
| 2026-12-15 | `h` | `jw` | 26 个 crate 名（`jw-core`…`jw-kernel`）、`jw_*` 模块路径、60 个 `JW_*` 环境变量、`~/.jw`、WS 子协议 `jw.v1`、协议头 `X-JW-Protocol`、`bin/` 下的 `jw.exe`、AppContainer profile 前缀 `jw.sandbox.*`、`localStorage` 的 `jw.*` 键、OpenTelemetry 的 `jw.turn`/`jw.cost.*` 属性名 |
| 2026-12-16 | `jw` | `wen` | 26 个 crate 名（`wen-core`…`wen-kernel`）、`wen_*` 模块路径、60 个 `WEN_*` 环境变量、`~/.wen`、WS 子协议 `wen.v1`、协议头 `X-WEN-Protocol`、`bin/` 下的 `wen.exe`、AppContainer profile 前缀 `wen.sandbox.*`、`localStorage` 的 `wen.*` 键、OpenTelemetry 的 `wen.turn`/`wen.cost.*` 属性名、`web/package-lock.json` 的 `h-web` 一并归位为 `wen-web` |
| 2026-12-16（同日） | `wen` | `agent`（大写 `AGENT`） | 26 个 crate 名（`agent-core`…`agent-kernel`）、`agent_*` 模块路径、`AGENT_*` 环境变量、`~/.agent`、WS 子协议 `agent.v1`、协议头 `X-AGENT-Protocol`、`bin/` 下的 `agent.exe`、AppContainer profile 前缀 `agent.sandbox.*`、`localStorage` 的 `agent.*` 键、OpenTelemetry 的 `agent.turn`/`agent.cost.*` 属性名、`web/package-lock.json` 的 `agent-web`（当时一并加入的底层名字锁定已在下一条移除） |
| 2026-12-17 | `agent`（大写 `AGENT`） | `H-Agent`（机器名 `h-agent`） | 26 个 crate 名（`h-agent-core`…`h-agent-kernel`）、`h_agent_*` 模块路径、CLI 与 `bin/` 下的 `h-agent`/`h-agent.exe`、helper 二进制 `h-agent-exec-helper`/`h-agent-plugin-native`/`h-agent-sandbox-helper`、`web/package-lock.json` 的 `h-agent-web`、根目录 `agent-evolution` → `H-Agent` 及 README/文档/仓库链接；刻意保留 `AGENT_*` 环境变量、`~/.agent`、`X-AGENT-Protocol`、`agent.v1`、cookie `agent_token`、`agent.sandbox.*`、`agent.*` localStorage/OpenTelemetry 键与 DPAPI 魔数 `AGENT_EVOLUTION-DPAPI-1`；`tests/conformance/cases/**` 只读语料未改 |

## 2026-12-16：移除底层名字锁定

| 项 | 内容 |
| --- | --- |
| 删了什么 | 已删除 core/src 与 core/tests 下的 `identity.rs`（约 45 行与 197 行），以及 `main.rs` 里的二进制名拒绝启动检查 |
| 为什么 | 用户决定不再锁底层名字，允许自由改名与二改；名字保护交给许可证与协议约定 |
| 替代 | `HOME_ENV` / `HOME_DIR` / `WS_SUBPROTOCOL` 与 `NAME` 的用点各自回到本地字面量；二进制改回什么名字都能启动 |
| 原始记录 | 本表上一条（`wen` → `agent`）与提交 `eb8a5ba`、`d4c2e64` |

改名时**刻意保留**了四处旧名，因为改掉会让它们指向不存在的东西：

- 契约与注释里的 `forge-go/...`、`cmd/forge`——它们是已删 Go 树里的真实路径，是规则的出处。
- market 测试语料里那个夹具 tarball 的内部字符串——它是二进制，摘要被钉死在索引里（`fc52df77…`），改内容等于换语料。
- 凭据文件头 `AGENT_EVOLUTION-DPAPI-1`——它是 Windows DPAPI 加密块的魔数，改了旧机器上已存在的 token 文件就解不开。四次改名都没动它，`crates/cli/src/auth/oauth/mod.rs` 的常量旁有注释。

---

## 清理掉的工作产物（不算项目历史，但有人会问「那个目录呢」）

| 何时 | 删了什么 | 为什么 |
| --- | --- | --- |
| 2026-11-21 | `D:\魔改版Agent框架` 空壳目录 | 树搬走后只剩个名字；它曾经让 `icacls` 的完整性标签拖慢一切，机制见 [contracts/m6-surface.md](../contracts/m6-surface.md) |
| 2026-11-21 | `D:\h\target`（4.94 GB）、`D:\forge-rs-target`（1.33 GB） | 构建缓存，可重建。外部 target 目录是中文路径时代的绕行产物，现在路径是 ASCII，不再需要 `CARGO_TARGET_DIR` |
| 多次 | `%TEMP%` 下的冒烟目录、临时截图、探针工程 | 每次真机验证后清掉，脚本留在 `D:\reference`（不入仓库） |

---

## 刻意没做的东西（不是删除，是决定）

这些在 [09-platform-tier.md](../decisions/09-platform-tier.md) §6 和 [13-handover.md](13-handover.md)
里有完整理由与代价，这里只列名字，免得有人以为是漏了：

插件市场生态（只做协议与安装，不做商店）、桌面安装包、浏览器内终端多路复用、
Office 渲染（只做技能 + 外部程序）、纯 Rust 的 docx/xlsx 写入器、ACP/远程服务、
图片生成模型、把会话历史导出成别的格式。

---

## 怎么维护这份文件

删除或改名之后**手动加一条**。没有工具能替你生成：被删的东西已经不在树上，
任何「扫一遍仓库」的脚本都看不见它——这正是这份文件存在的全部原因。

一条合格的记录要能回答四个问题：**删了什么、为什么、现在用什么、原始记录在哪。**
如果第四项是「不在了」，就明写不在了；写「见 git 历史」而历史里没有，比空着更坏。