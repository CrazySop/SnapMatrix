# SnapMatrix — Lightweight Office-Pipeline Screenshot Engine (Multi-Agent Engineering Contract)

## 1. Execution Strategy & Worktree Ownership (Codex-Primary Quota Sprint)
To maximize `Codex` (`codex-cli 0.178.0`) throughput ahead of the 08:00 UTC+8 quota reset while preserving strict worktree physical isolation:
- `crates/snap-types/`   : Frozen shared data contract (`OutputProfile`, `CaptureMode`, `FileNamingRule`, `WordLayoutRule`, `ExcelLayoutRule`, `CellCoord`, `ExcelStepPolicy`, `AnchorMode`, `CursorSnapshot`, `SnapError`). Owner: **Gemini Desktop (Commander)** on `main` (DO NOT MODIFY in feature worktrees).
- `crates/snap-capture/` : Win32 global hotkeys, multi-monitor mixed-DPI coordinate geometry, `DWMWA_EXTENDED_FRAME_BOUNDS` shadowless window & GDI/DXGI frame capture, 12x magnifier sampler, and 3-format clipboard (`CF_DIBV5` + `PNG` + `CF_HDROP`). Owner: **Codex (`002`)** in `.worktrees/wt-capture` (`feat/capture-core`).
- `crates/snap-office/`  : Deterministic zero-padded `{seq:04d}` file naming/sorting sink + Dual-Track Word (`1-page-N-images` fixed borderless `<w:tblLayout w:type="fixed"/>` OOXML + Win32 Live COM) & Excel (`1-sheet-K-images` auto-rollover + `Down`/`Right`/`Grid` cell stepping + `<xdr:twoCellAnchor editAs="twoCell">` OOXML + Win32 Live COM). Owner: **Codex (`003`)** in `.worktrees/wt-office` (`feat/office-engine`).
- `crates/snap-tray/`    : Profile config manager, 280x32px Live Office Cursor Pill controller, destroy-on-close Studio host lifecycle (0 MB background WebView RAM), and `snapmatrix` CLI runner. Owner: **Codex (`004`)** in `.worktrees/wt-ui` (`feat/studio-ui`), followed by **Agy + Figma MCP** visual polish.
- `tests/e2e_harness/`   : Standalone deep OOXML `.docx`/`.xlsx` structural XML auditor, aspect-ratio & cell-overlap verifier, and 500-shot adversarial filename/sort stress suite. Owner: **Codex (`005`)** baseline + **Devin CLI (`SWE-2.1 Max`)** independent adversarial gatekeeper in `.worktrees/wt-qa` (`feat/qa-swe21max`).

## 2. Non-Negotiable Technical & Licensing Rules
1. **Strict Directory Isolation**: Each ticket MUST ONLY create/modify files inside its assigned directory (`crates/snap-capture/`, `crates/snap-office/`, `crates/snap-tray/`, or `tests/e2e_harness/`). NEVER edit root `Cargo.toml` or `crates/snap-types/**`. Put crate-specific dependencies directly inside your crate's `Cargo.toml`.
2. **Ultra-Lightweight Budget**: Release binary `< 12 MB`, tray resident RAM `15–22 MB` (`0` WebView2 processes when settings window is closed), cold hotkey frame-freeze `< 15 ms`.
3. **Permissive Licenses Only**: Strictly MIT / Apache-2.0 / BSD / Zlib dependencies (`0` GPL/AGPL/LGPL crates).
4. **Deterministic Office Layout**:
   - **Word (`1页N图`)**: Borderless fixed-width `<w:tblLayout w:type="fixed"/>` grid tables, aspect-preserving `Contain` centering in EMUs (`1 mm = 36000 EMU`), optional caption row, and explicit `<w:br w:type="page"/>` hard page break strictly between pages.
   - **Excel (`1表K图 + Cell步进`)**: Enforce `max_images_per_sheet` quota `K` (auto-creating `{sheet_prefix}_{sheet_seq:02d}` on image `K+1`), exact cell stepping (`Down`, `Right`, `Grid`), companion metadata cell writes, and `<xdr:twoCellAnchor editAs="twoCell">` with inner EMU padding (`38100 EMU` = 4px).
   - **Dual-Track Lock Handling**: Probe file write-lock before writing; use pure Rust OOXML stream when unlocked, and switch cleanly to Win32 COM automation when locked/open in Word or Excel.
5. **Zero Telemetry & Zero Warnings**: Zero network requests in core crates. Every ticket MUST pass `cargo test` and `cargo clippy --all-targets -- -D warnings` before completion.
