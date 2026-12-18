# 32 `/healthz` 匿名只回存活信息（ADR）

**状态：已接受（2026-12-19）。**

审计项 F-02 指出：`GET /healthz` 免鉴权，却同时返回构建版本与进程运行时长，未认证的本机/同机
进程也能读到这些信息。存活探测只需要知道进程还活着；版本号与 uptime 属于控制面信息。

## 1. 决定

- `/healthz` 仍然不要求认证、不要求 `X-H-Agent-Protocol`、不触碰磁盘、100 ms 内回答；
  未认证请求只返回 `{"status":"ok","protocol":1}`。
- 携带有效 token（与 `/api/*` 相同的 `Authorization: Bearer <token>` 或 `h_agent_token`
  cookie）时，响应额外包含 `version` 与 `uptimeMs`：
  `{"status":"ok","protocol":1,"version":"0.2.1","uptimeMs":123456}`。
- Web 端读取版本（左栏版本号与设置页「关于」）时在请求里带 token；没有 token 时保持
  「—」或「读不到」，不编造版本。
- 守护进程、监督进程只检查状态码与 `status`/`protocol`，行为不变。

## 2. 影响面与兼容性

- `crates/server/src/http/server/runtime.rs` 的 `handle_health` 按 `authorize` 结果分两种
  响应；`authorize` 只读内存中的 token，不触碰磁盘。
- `tests/conformance/cases/http/healthz_200_without_auth.json` 断言匿名响应只有
  `status`/`protocol`；`crates/server/tests/transport_seam.rs` 与 e2e 覆盖带 token 时仍返回
  完整字段。
- `docs/contracts/api.md` 与 `docs/contracts/api.zh.md` §4.1 同步更新。匿名响应少了两个
  字段属于收紧暴露面；没有认证能力的监督者不受影响，需要版本号的客户端本来就必须持有
  token。
- 回滚点：`git checkout <本改动前的提交> -- crates/server/src/http/server/runtime.rs
  web/src/api/control/health.ts web/src/App.tsx web/src/components/settings/SettingsPage.tsx
  tests/conformance/cases/http/healthz_200_without_auth.json docs/contracts/api.md
  docs/contracts/api.zh.md`。