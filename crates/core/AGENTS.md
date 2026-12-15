# core/src 的放置规则

`core` 是 L0 词汇层。`src/lib.rs` 只保留模块清单、公开 re-export 和 crate 文档；实现按三个域放置。

- `contract/`：事件信封（`event`）和 id 规则（`ids`）。只放“所有 crate 必须同意其字节形状”的东西。
- `encoding/`：规范 JSON（`json`）和 base64 形状（`codec`）。这里不读文件、不看时钟。
- `primitives/`：SHA-256（`digest`）、错误词汇（`error`）、UTF-8/时钟（`text`）。跨域但不拥有业务语义的底层函数放这里。

旧的平面模块名由 `lib.rs` 重导出，外部调用方仍可用 `haijiawe_core::event` 等路径；不要把重导出删掉，除非同一次提交里改完所有调用方。
