# SnapMatrix (`v0.3.0`)

轻量级 Windows 原生截图、屏幕贴图与 Office（Word `1页N图` / Excel `1表K图`）双轨自动排版桌面工具。

## 1. 目录结构

- `crates/snap-types/`：共享类型与契约定义（捕获模式、文件命名规则、Word/Excel 布局规则、游标快照）。
- `crates/snap-capture/`：多显示器混合 DPI 物理坐标几何、`FrozenDesktop` 桌面冻结快照、Z 序 HWND 与 MTA UI Automation 子控件层级识别（滚轮切换父子容器）、8 控制点选区状态机、100 步矢量标注栈与离屏合成器、`12x` 放大镜取色器、安全剪贴板读写（`PNG` / `CF_DIBV5` / `CF_HDROP`）。
- `crates/snap-office/`：`{proj}_{seq:04d}.png` 零填充确定性文件命名、显式逻辑槽位规划（`PlacementPlan`、`SkipOneSlot`、`ForceNextPageOrSheet`、`v3` 空槽持久化清单）、Excel 模板真实行列尺寸 `<a:fillRect>` 等比居中与公式占用冲突预检、纯 Rust 离线 OOXML + Microsoft Office / WPS（`Kwps` / `Ket`）在线 COM 幂等双轨路由器。
- `crates/snap-tray/`：Direct2D + DirectWrite + 32-bit Premultiplied ARGB（`UpdateLayeredWindow`）纯原生视觉引擎、全自有窗口 `WDA_EXCLUDEFROMCAPTURE` + `DwmFlush` 撤场防入镜、紧凑主控窗 A（`640x188` DIP）、一体化捕获覆盖层 B、屏幕贴图与 4 秒 OLE 拖放卡片 C、原生分栏设置窗 E（`1020x680` DIP，内置实时 Word A4 / Excel 步进网格预览）、单文件原生 GUI 安装器（`snapmatrix-setup`）与 `20.5 KiB` 纯原生转发器（`snapmatrix-studio`）。
- `tests/e2e_harness/`：独立 OOXML 结构与关系审计器、500 张对抗性文件名排序压测与跨模块端到端验收套件。
- `docs/`：
  - `PRODUCT_BENCHMARK_AND_AUDIT.md`：主流截图与录屏工具对标及 `v0.2.0` 审计报告。
  - `PRODUCT_REDESIGN_ASTRA63_ULTRA.md`：GPT-6.3 Astra Ultra 完整产品、交互与原生视觉架构白皮书。
- `dist/windows-x64/`：静态 CRT（`+crt-static`）、纯 Windows GUI 子系统（`PE_SUBSYSTEM = 2`，零黑框）安装包与绿色便携包产物。

## 2. 默认全局快捷键

| 动作 | 默认快捷键 | 说明 |
|---|---|---|
| 区域 / 智能元素截图 | `Ctrl + Alt + A` | 冻结画面，悬停识别窗口/控件（滚轮切换层级），支持 8 控制点缩放、方向键 `1 px` 微调、矢量标注 |
| 当前活动窗口无阴影截图 | `Ctrl + Alt + W` | 直接截取当前外部活动窗口无阴影边界并复制 |
| 屏幕贴图（Pin） | `Ctrl + Alt + T` | 将剪贴板图片贴到桌面置顶对照（截图选区内可按 `Ctrl + T` 直接转贴图） |
| 当前显示器全屏截图 | `Ctrl + Alt + F` | 直接截取光标所在屏幕并复制 |
| 呼出紧凑主控窗 | `Ctrl + Alt + S` | 也可双击桌面图标或左键单击系统托盘图标呼出 |
| 恢复点击穿透贴图 | `Ctrl + Alt + P` | 也可在托盘右键菜单“贴图管理 -> 恢复全部可操作”一键恢复 |

可在“设置 -> 快捷键与动作”中点击任意行录制自定义快捷键。

## 3. 本地构建、测试与打包命令

```powershell
# 1. 运行主工作区全部单元与集成测试（154 项）及 Clippy 静态检查
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings

# 2. 运行独立 E2E 与 500 张压测套件（24 项）
cargo test --manifest-path tests/e2e_harness/Cargo.toml
cargo clippy --manifest-path tests/e2e_harness/Cargo.toml --all-targets -- -D warnings

# 3. 构建静态 CRT 纯 GUI Release 二进制与单文件安装包
$env:RUSTFLAGS = "-C target-feature=+crt-static"
cargo build --release --target-dir target/static-release -p snap-tray --bins
Remove-Item Env:RUSTFLAGS

Copy-Item target/static-release/release/snapmatrix.exe dist/windows-x64/SnapMatrix.exe -Force
Copy-Item target/static-release/release/snapmatrix-studio.exe dist/windows-x64/SnapMatrix-Studio.exe -Force
.\target\static-release\release\snapmatrix-setup.exe --pack-installer `
  --main-exe dist/windows-x64/SnapMatrix.exe `
  --studio-exe dist/windows-x64/SnapMatrix-Studio.exe `
  --out dist/windows-x64/SnapMatrix-Setup-x64.exe
```
