# 39 原生 UI 的显式高信任确认（ADR）

**状态：已接受（2026-12-27）。**

评审项 G07 指出：`contributes.client`（以及 DSH 客户端 bundle 生成的适配器）运行在宿主页面
realm 内，与内置界面拥有相同访问能力，却和受限 iframe 面板走同一条导入/启用路径，用户
在启用时看不到权限差异。本次保留受限面板为默认，把原生 UI 改成显式高信任操作。

## 1. 决定

- **真实导入、更新与启用都要显式确认。** CLI 增加 `--trust-native-ui`；HTTP 的
  `/api/plugins/import`、`/update`、`/enable` 接受 `trustNativeUi: true`；缺少确认时按
  `native_ui_trust_error` 拒绝（`422`），错误文本说明原生 UI 运行在宿主页面、拥有内置 UI
  权限、不在 iframe 沙箱，并提示确认方式。停用永远不需要确认。
- **先在无副作用阶段报告。** 导入计划与 `PluginImportReply` / `PluginUpdateReply` 带
  `nativeUi` 字段；`--dry-run` 不写盘、不要求确认，只报告该字段，让客户端先询问用户。
- **客户端只在用户确认后发送信任标记。** 设置页对带 `client` 的插件显示高信任徽标，
  启用时先弹 `role="alertdialog"` 确认层，说明与受限 iframe 面板的差异；取消不发请求，
  确认后才带 `trustNativeUi: true` 启用。DSH 适配器只转发操作者显式传入的
  `trustNativeUi`，不自动授予。
- **门禁化。** 控制层单测覆盖未确认拒绝、确认后启用、停用免确认；导入器单测覆盖原生
  `contributes.client` 与 DSH 生成适配器；前端单测覆盖徽标、确认层、取消、确认与失败。

## 2. 代价

现有依赖原生 UI 的脚本/适配器在未显式传 `trustNativeUi` 时会被拒绝，这是有意的
fail-closed 行为；升级说明与契约（`crates/plugin/PROTOCOL.md`、`docs/contracts/api*.md`、
`docs/contracts/cli*.md`、`docs/manual/using.md`）已同步。