# grok-mermaid-2bdd1d6 (vendored third-party crates)

Pure-Rust Mermaid layout and SVG generation stack vendored from `../grok-build` at commit `2bdd1d6a6369de0e8c68132ea4539e9abd9e14a8` (`third_party/`). All 4 crates are library-only (`publish = false`) and have no filesystem, environment, or network I/O.

| Crate | Version | Upstream Source | License | Unsafe / Local Patches |
| --- | --- | --- | --- | --- |
| `mermaid-to-svg` | `0.1.0` | `https://github.com/warpdotdev/mermaid-to-svg` (rev `40cecf2be376e47e15053eadbfb782a531777420`) | `MIT` (`mermaid-to-svg/LICENSE`, plus notices in `mermaid-to-svg/THIRD_PARTY_NOTICES`) | No `unsafe`. Drops CLI binary, snapshot/fixture tests, and dev-deps; keeps font-free text wrapping and 13 documented layout/parser patches (see `mermaid-to-svg/Cargo.toml`). |
| `dagre_rust` | `0.0.5` | `warpdotdev/mermaid-to-svg` `crates/dagre_rust/` (base `https://crates.io/crates/dagre_rust/0.0.5`, repo `https://github.com/r3alst/dagre-rust`) | `Apache-2.0` (`dagre_rust/LICENCE`) | No `unsafe` (`static mut UNIQUE_STARTER` in `src/layout/util.rs` replaced with `AtomicUsize`). `cargo fmt` applied; sibling deps repointed to `../`. |
| `graphlib_rust` | `0.0.2` | `https://crates.io/crates/graphlib_rust/0.0.2` (repo `https://github.com/r3alst/graphlib-rust`) | `Apache-2.0` (`graphlib_rust/LICENCE`) | No `unsafe`. `cargo fmt` applied; `ordered_hashmap` repointed to `../ordered_hashmap`. |
| `ordered_hashmap` | `0.0.3` | `https://crates.io/crates/ordered_hashmap/0.0.3` (repo `https://github.com/r3alst/ordered-hashmap`) | `Apache-2.0` (`ordered_hashmap/LICENCE`) | **Retains 2 `unsafe` blocks** in `src/lib.rs` (`iter_mut`/`values_mut` raw-pointer re-borrow across disjoint fields; see `ordered_hashmap/Cargo.toml`). Upstream `tests/` omitted; `cargo fmt` applied. |

## Integration notes in Praxis

- SVG rasterization is NOT bundled inside `mermaid-to-svg`; Praxis rasterizes self-contained SVG via `resvg = 0.51` (`features = ["text", "system-fonts", "memmap-fonts"]`) in `src/tui/vector_diagram.rs`, with external image/file/network href resolution disabled and CJK system font selection cached once.
- `mermaid-to-svg` omits `bar` series in `xychart-beta`; Praxis routes those diagrams (along with `vega-lite`) through `src/tui/chart_svg.rs`.
- Re-audit `ordered_hashmap`'s `unsafe` blocks and every patch header in `mermaid-to-svg/Cargo.toml`, `dagre_rust/Cargo.toml`, and `graphlib_rust/Cargo.toml` on any upgrade.
