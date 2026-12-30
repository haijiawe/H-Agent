# 插件市场发布

`.github/workflows/market.yml` 是手工触发的发布流水线（`workflow_dispatch`），把一组 bundle 目录打包、生成索引并用混合 Ed25519 + ML-DSA-65 密钥签名。

## 前置

- 仓库 Secrets 配置 `MARKET_SIGNING_KEY_JSON`：内容为 `h-agent market keygen <id> --expires YYYY-MM-DD --out <dir>` 生成的 `signing-key.json` 全文；缺失时流水线直接失败，不会产出未签名索引。
- bundle 目录：每个目录含 `plugin.json`、`SKILL.md` 或 `WORKBENCH.md`；流水线递归发现，命中后不再向下钻取。
- 输入 `base_url`：产物托管后的公开 URL 前缀；`index.json` 里的 tarball 地址是 `<base_url>/<name>-<version>.tar.gz`。

## 流程

1. 用 secret 写临时私钥文件（目录 0700、文件 0600），构建 `h-agent` CLI。
2. 执行 `h-agent market publish <bundles_root> --out <output_dir> --base-url <base_url> --key <key> --json`：
   - 拒绝覆盖已存在的 `<output_dir>/index.json`；
   - 逐个 bundle 打包并合并索引；
   - 为索引内每个 bundle 写入并自验签混合签名。
3. `always()` 删除临时私钥，上传 `market-dist` artifact。
4. 勾选 `deploy_pages` 时，用 GitHub Pages 官方 actions 部署同一份产物；需要仓库 Pages 的 Source 设为 GitHub Actions，并让 `base_url` 指向 Pages 地址。

## 边界

- 未勾选 `deploy_pages` 时只上传 artifact，不自动托管。
- 过期/吊销公钥由操作者更新下游安装端的 `trusted-keys.json`；发布端不推送密钥环更新。
- 签名密钥只存在 GitHub Secrets 与运行时临时目录，不进入 artifact 或日志。
