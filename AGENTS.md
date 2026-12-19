# SnapMatrix — Lightweight Office-Pipeline Screenshot Engine (Multi-Agent Engineering Contract)

## 1. Worktree & Crate Ownership (Strict Physical Isolation)
- `crates/snap-types/`   : Frozen shared data contract (`OutputProfile`, `CaptureMode`, `FileNamingRule`, `WordLayoutRule`, `ExcelLayoutRule`, `CellCoord`, `ExcelStepPolicy`, `AnchorMode`, `SnapError`). Owner: **Gemini Desktop (Commander)** on `main`.
- `crates/snap-capture/` : Win32 global hotkeys, DXGI Desktop Duplication zero-copy multi-DPI frame freeze, `DWMWA_EXTENDED_FRAME_BOUNDS` shadowless window bounds, `UIAutomation` sub-control snapping, Direct2D HUD, and 3-format clipboard (`CF_DIBV5` + `PNG` + `CF_HDROP`). Owner: **Agy (`claude-opus-5-5-high`, auto-failover `gemini-4-neon-high`)** in `.worktrees/wt-capture` (`feat/capture-core`).
- `crates/snap-office/`  : Deterministic zero-padded `{seq:04d}` file naming/sorting sink + Dual-Track Word (`1-page-N-images` fixed borderless `<w:tblLayout w:type="fixed"/>` OOXML + Win32 Live COM) & Excel (`1-sheet-K-images` auto-rollover + `Down`/`Right`/`Grid` cell stepping + `<xdr:twoCellAnchor editAs="twoCell">` OOXML + Win32 Live COM). Owner: **Codex (`codex-cli 0.178.0`)** in `.worktrees/wt-office` (`feat/office-engine`).
- `crates/snap-tray/` & `apps/studio/` : System tray host, 280x32px Live Office Cursor Pill, and on-demand Swiss-grid Rule Matrix Studio (destroys WebView2 child process on settings window close so background tray RAM stays 15–22 MB). Owner: **Agy (`claude-sonnet-5-5-high`) + Figma MCP** in `.worktrees/wt-ui` (`feat/studio-ui`).
- `tests/e2e_harness/`   : Adversarial OOXML `.docx`/`.xlsx` structural XML inspector, mixed-DPI negative-coordinate geometry suite, file-lock COM fallback simulator, and 500-shot lexicographical concurrency stress harness. Owner: **Devin CLI (`SWE-2.1 Max`)** in `.worktrees/wt-qa` (`feat/qa-swe21max`).

## 2. Non-Negotiable Technical & Licensing Rules
1. **Ultra-Lightweight Budget**: Release binary `< 12 MB`, tray resident RAM `15–22 MB` (`0` WebView2 processes when settings window is closed), cold hotkey frame-freeze `< 15 ms`.
2. **Permissive Licenses Only**: Strictly MIT / Apache-2.0 / BSD / Zlib dependencies (`0` GPL/AGPL/LGPL crates).
3. **Deterministic Office Layout**:
   - **Word (`1页N图`)**: Never dump raw floating paragraph images; always construct borderless fixed-width `<w:tblLayout w:type="fixed"/>` grid tables, fit screenshots via aspect-preserving `Contain` centering, render optional caption row, and emit an explicit `<w:br w:type="page"/>` hard page break after every `rows * cols` images.
   - **Excel (`1表K图 + Cell步进`)**: Enforce `max_images_per_sheet` quota `K` (auto-creating `{sheet_prefix}_{sheet_seq:02d}` on image `K+1`), exact cell stepping (`Down`, `Right`, `Grid`), companion metadata cell writes, and `<xdr:twoCellAnchor editAs="twoCell">` with inner EMU padding (`38100 EMU` = 4px).
   - **Dual-Track Lock Handling**: Probe file write-lock / Windows Running Object Table (ROT) before writing; use pure Rust OOXML stream when unlocked, and switch cleanly to Win32 `IDispatch` COM when open in Word/Excel.
4. **Zero Telemetry & Zero Warnings**: Zero network requests in core crates. Every ticket MUST pass `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` before completion.
