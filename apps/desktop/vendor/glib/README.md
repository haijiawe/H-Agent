# glib 0.18.5 (vendored, locally patched)

This is the crates.io `glib` 0.18.5 source, vendored only for `apps/desktop`
because Tauri's GTK 0.18 stack (verified through Tauri 3 alpha) requires `glib ^0.18` while the fix for
GHSA-wrw7-89jp-8q8g / RUSTSEC-2024-0429 (`VariantStrIter::impl_get` undefined
behavior) was released in `glib` 0.20.0.

Local change: `src/variant_iter.rs` takes a mutable pointer and passes
`&mut p` to `g_variant_get_child`, matching upstream gtk-rs-core PR #1343
(merge commit `05dff0ee696f9bcd8617cd48c4b812d046d440cb`).

Remove this directory and the `[patch.crates-io]` entry in
`apps/desktop/Cargo.toml` once the desktop stack can use `glib >= 0.20`.

Original crate license: MIT (see `LICENSE` and `COPYRIGHT`).
Upstream: https://github.com/gtk-rs/gtk-rs-core