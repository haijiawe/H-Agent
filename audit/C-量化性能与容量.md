# C · 量化性能与容量

> 落盘根：`E:\GitHub\我的项目\H-Agent\audit` ｜ 画像：`audit/00-项目画像.md`（含 R0 基线与门禁结论） ｜ 提交：`ff812105`

**结论：已审的产物读数未超过 C 卡默认阈值（首屏 JS 287,129 B gzip ≤300KB 良）；首屏瀑布未实测，SQL/容量仅静态推断，均标「未实测/需验证」，不据此下「性能没问题」的结论。**

## 范围一句话

核对前端构建产物与包体积、首屏请求瀑布、数据库/SQL 查询构造、长列表/重渲染/冷启动与容量规划；无浏览器运行态与 DB 连接的部分降级为静态分析并标注。

## 覆盖矩阵（本岗行）

| 任务域 | 覆盖状态 | 证据 / 说明 | 对应问题 |
|---|---|---|---|
| 性能（前端产物/包体积） | 完成（产物读数） / 降级（LCP/CLS/请求瀑布未实测） | `evidence/baseline-web-build.log`、`evidence/baseline-web-budget.log` | 无（未超阈值，仅记录） |
| 数据库 / SQL | 降级（静态查询构造；无 DB 连接、未 EXPLAIN） | `crates/store/src/index/store.rs:342-383` 等 | 无（静态未见无界列表） |
| 容量规划 / 负载模型 / 增长退化 | 降级（负载假设 + 推断·需压测） | 见下「容量规划」 | 无 |

## 读数与阈值对照

| 指标 | 读数 | 阈值 / 参照 | 判定 | 证据 |
|---|---|---|---|---|
| 首屏 JS（eager） | **287,129 B gzip** / 940,738 B raw（17 文件） | ≤300KB 良；300–600KB P2；>600KB P1 | **良**（未超阈值，只记录，不立问题） | `evidence/baseline-web-budget.log` |
| 总包（total） | 1,488,945 B gzip / 5,577,255 B raw（43 文件） | 项目自设 cap 1,638,400 B gzip（占用约 90.9%，余量约 149,455 B） | 通过（接近预算上限，记录） | 同上 |
| lazy chunks | 26 文件 4,636,517 B raw / 1,201,816 B gzip；含 Monaco：`editor.api-*.js` 2,539kB（gzip 653kB）、`monacoSetup-*.js` 1,074kB | 非首屏；Vite 构建告警 chunk >500kB | 记录（懒加载未压首屏；打开编辑器时下载量大） | `evidence/baseline-web-build.log`、`baseline-web-budget.log` |
| LCP | 未实测 | ≤2.5s 良 / 2.5–4s P2 / >4s P1 | 无读数（无浏览器运行态） | — |
| CLS | 未实测 | ≤0.1 良 / 0.1–0.25 P2 / >0.25 P1 | 无读数 | — |
| 首屏请求数 | 未实测 | ≤30 良 / 30–60 P2 / >60 P1 | 无读数 | — |

## 任务结果

### ① 构建产物 + 包体积（完成）

见上表；唯一构建警告为 Monaco lazy chunk >500kB（不属首屏阈值范围，只记录）。

### ② 首屏请求瀑布（未做）

- 未起真实浏览器会话抓取网络瀑布；首屏请求数 / 耗时 / 无用请求**未实测**（无浏览器截图与 HAR）。
- 静态侧只确认 `web/index.html` 通过 module script 引导 SPA 与 `/api/sessions` 等 API；不据此估算请求数。

### ③ 数据库与查询（降级：静态构造分析，无连接 / 无 EXPLAIN）

- **已核对**：会话列表查询为 keyset 分页并强制 `LIMIT`——`crates/store/src/index/store.rs:342-383`（`DEFAULT_LIMIT` / `query.limit.min(MAX_LIMIT)`，`ORDER BY updated_at DESC, id ASC LIMIT ?`，游标条件 `updated_at/id`，非 OFFSET）；未发现无 LIMIT 的全表列表。
- **静态定位但未验证**：`crates/store/src/search/mod.rs:147`（FTS 搜索）、`crates/session/src/log/sqlite.rs:71,115,125,147`（会话日志/SQLite 查询）；未抓真实 SQL，未跑 `EXPLAIN QUERY PLAN`，标「**推断·需 EXPLAIN 验证**」，不立问题。
- 无数据库连接 → 未做真实耗时 / 全表扫描验证。

### ④ 长列表 / 重渲染 / 内存泄漏 / 冷启动 + 容量规划（降级：推断·需压测验证）

| 维度 | 当前负载假设 / 观察 | 增长下的退化点（推断·需压测验证） |
|---|---|---|
| 负载模型 | 本地优先单机，单个 loopback 用户；默认 `--sandbox` 模式 + 单 Web 控制台会话；并发请求以本地 UI + 流式 SSE 为主 | 多标签页同时打开多会话 / 多子代理并行时，服务端并发流与 SQLite 写锁竞争增加（未压测） |
| 会话/日志增长 | 会话事实为只追加 JSONL（`<dataDir>/sessions/<id>.jsonl`）；索引为 SQLite FTS5（rusqlite bundled） | JSONL 无限追加 → 冷启动/重建索引与单会话读回耗时线性增长；需压测验证分页与索引维护耗时 |
| 会话列表 | keyset 分页 + LIMIT（`store.rs:342-383`），不随会话总数全量拉取 | 深分页游标效率需 EXPLAIN 验证 |
| 内存/长列表 | 前端使用 TanStack Virtual（`web/package.json`）与自研 virtualizer；未做长时间运行/大日志内存曲线测试 | 大日志渲染与长会话留存内存未实测；可能需流式裁剪/虚拟化边界验证 |
| 冷启动 | release 二进制 `--help` 可快速返回；未测 GUI 首屏与首次会话加载耗时 | 首次打开大工作区/大日志的冷启动耗时未压测 |
| 限流 | 服务端对 POST messages/retry 做每会话令牌桶 120/min（`ratelimit.rs` 注释与常量） | 令牌桶映射按会话清理（512 上限，静态注释）；长期多会话增长影响未测 |

## Top3

1. 首屏 eager JS **287,129 B gzip**（良，≤300KB），总包 gzip 1,488,945 B（约 91% 预算，余量约 146KB）。
2. 总包余量仅约 9%，且 Monaco lazy chunk 2.5MB+1.07MB；新增首屏依赖时容易突破 budget 上限（记录，不立问题）。
3. SQL 静态检查发现会话列表已有 keyset + LIMIT；但无 DB 连接与压测，搜索/日志查询与容量退化点仍是「推断·需 EXPLAIN/压测验证」。

## 不建议做 + 原因

- 不建议仅凭包体积与静态 SQL 下「性能没问题」结论：LCP/CLS/请求瀑布未实测，容量为推断。
- 不建议本次引入新性能依赖/压测框架：无人工确认且实施期边界未定。
- 不建议为 Monaco 大 chunk 立即改造：它是 lazy，未超首屏阈值；仅在打开编辑器时感知，可列入后续优化观察。

## 不适用 + 原因

- 云成本 / 账单 / 资源利用率：归 G（本地单机无云资源，G 已判不适用）。
- 移动端弱网性能：无原生移动端；Web 375 档未实测。

## 执行记录

- 引用 R0 基线 `baseline-web-build.log` / `baseline-web-budget.log`；读 `crates/store/src/index/store.rs:340-409` 查询构造；核对 `web/index.html` 入口；容量与 ④ 为静态观察并全部标注「推断·需压测/EXPLAIN 验证」。

## 剩余风险

- 真实浏览器 LCP/CLS/长任务/内存曲线未测；大日志会话可能造成渲染或读回变慢。
- SQLite FTS5 搜索在大数据量下的性能未知；源树中文路径/Windows 文件系统对大 JSONL 追加的影响未测。

## 未覆盖清单

- 首屏请求瀑布与无用请求、LCP/CLS、长列表/重渲染/内存泄漏、冷启动实测、DB EXPLAIN、压测/容量验证、多标签页并发、多子代理并行下的负载。

## 移交清单

| 发现 | 移交岗位 | 说明 |
|---|---|---|
| 性能门禁（`tools/bench` + `scripts/bench/baseline.json`）存在但本次未运行 | E / 实施期 | E 已核对存在性，未跑 |
| 大 chunk 构建告警 | 主代理记录 | 已入基线，不重复立问题 |

## 任务状态表（R12）

| 编号 | 任务项 | 状态 | 证据 / 原因 |
|---|---|---|---|
| ① | 构建产物 + 包体积 | 完成 | `evidence/baseline-web-build.log`、`evidence/baseline-web-budget.log` |
| ② | 首屏请求瀑布 | 未做 | 未起真实浏览器抓网络瀑布；无 LCP/CLS/请求数读数（超时/未实测） |
| ③ | 数据库与查询 | 降级 | 无 DB 连接 → 仅静态查询构造分析（`store.rs:342-383`），标「推断·需 EXPLAIN 验证」 |
| ④ | 长列表/重渲染/内存/冷启动 + 容量规划 | 降级 | 仅静态容量假设与退化点（推断·需压测验证），未压测未测内存 |