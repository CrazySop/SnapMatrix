# Role: Chief Product Architect & Windows Desktop UX/Graphics Engineering Lead (GPT-6.3 Astra Ultra Redesign)

请完整阅读 `docs/PRODUCT_BENCHMARK_AND_AUDIT.md`、`AGENTS.md`，并审视当前代码库结构（`crates/snap-types/src/lib.rs`、`crates/snap-capture/src/`、`crates/snap-office/src/`、`crates/snap-tray/src/`）。

**本次运行的铁律（CRITICAL RULE）**：
**严禁修改任何 `.rs`、`.html`、`.js` 或 `Cargo.toml` 业务源码文件！**
用户明确要求：**“对标主流截图和录屏工具，把调查结果和现状整理好，用 Astra 6.3 Ultra 给产品彻底重新设计一下，然后再干活。”**
你在本次运行中的唯一交付物，是在仓库中撰写一份决策完备、可直接指导后续多 Worktree 编码落地的《SnapMatrix v1.0 产品、交互与原生视觉架构重设计白皮书》，保存至：
`docs/PRODUCT_REDESIGN_ASTRA63_ULTRA.md`（使用高信噪比简体中文，严禁使用任何 Emoji 表情符号）。

## 你必须在 `docs/PRODUCT_REDESIGN_ASTRA63_ULTRA.md` 中彻底解决的核心命题

### 1. 产品心智重构与定位纠偏（90% 高频基本盘 vs 10% 独家护城河）
- 深刻剖析 `v0.2.0` 为何给用户“UI 雷霆、整个产品思维很奇怪”的割裂感（把底层 Office OOXML 管道当成软件唯一门面、默认在桌面贴 `SetWindowRgn` 锯齿黑胶囊导致把自身截进图里、缺乏统一捕获入口与全屏模式切换、点击设置却跳出浏览器 `127.0.0.1` 开发者大表格）。
- 确立对标 **PixPin、Snipaste 2、Windows 11 原生截图工具、CleanShot X** 的黄金产品心智：
  - **90% 日常高频基本盘（第一公民）**：极致跟手、零打扰的 **区域框选截图、智能窗口/UI控件截图、全屏截图、屏幕贴图（Pin）、轻量级区域/窗口录屏（GIF / MP4）**。
  - **常态隐身 + 双模呼出（热键直达 + 桌面紧凑主控窗）**：后台常驻时 **100% 隐身于系统托盘（桌面零悬浮物）**；按全局热键直接进入捕获，双击桌面图标或单击托盘图标则呼出**类似 Win11 截图工具的紧凑原生主控条**（点“新建捕获”时先彻底隐藏自身并配合 `WDA_EXCLUDEFROMCAPTURE`，绝不把自己截进画面）。
  - **10% 独家杀手锏（低侵入无缝融入）**：将 **Word `1页N图` 与 Excel `1表K图`（含企业既有模板无损续写 + 微软 Office/WPS 双兼容）** 收敛为选区悬浮工具栏上的直观输出动作（`[送入 Word]` / `[送入 Excel]`）与可选开启的“连续取证模式”，不用时零存在感，要用时一键直达。

### 2. 五大核心界面与状态机的像素级交互规范（Interaction & UI Specification）
请对每一块界面给出精确的布局结构、控件清单、尺寸/DPI 比例、鼠标与键盘状态机：
1. **界面 A — 紧凑原生桌面主控窗（Main Capture Launcher，对标 Win11 Snipping Tool 主窗）**：
   - 双击桌面 `SnapMatrix.exe` 图标、左键单击系统托盘图标或按呼出热键时浮现。
   - 包含：`[ + 新建捕获 ]` 主按钮、捕获类型分段切换（`区域` / `窗口` / `全屏` / `录屏`）、延时开关（`无` / `3秒` / `5秒`）、`[ Office 连拍取证开关 ]`（仅在开启时在主窗或托盘显示当前页/格进度并支持一键换页/换表）、最近捕获历史缩略条、以及 `[ 设置 ]` 按钮。
2. **界面 B — 一体化冻结屏幕捕获层（Unified Capture Overlay，对标 PixPin + Win11 顶部栏 + Snipaste 手感）**：
   - **顶部居中模式切换胶囊（Top Mode Bar）**：只需按 **1 个主热键（默认 `F1`，兼容自定义 `Alt+A`）**，即可在屏幕顶部实时切换 `[ 区域框选 ]`、`[ 窗口/元素 ]`、`[ 全屏 ]`、`[ 录屏 MP4·GIF ]`、`[ × ]`；同时保留 `F2`（一键活动窗口去阴影直截）、`F3`（贴图）、`F4`（全屏或复现上次选区）独立快捷键。
   - **选区操纵全生命周期**：未拖拽时悬停自动识别窗口与子控件（**鼠标滚轮在“最深子控件 -> 父容器 -> 顶层窗口”间逐级切换**，单击锁定，拖拽自由框选）；锁定后支持 **8 控制点鼠标双向缩放（对应原生缩放光标）+ 框内拖拽平移 + `WASD`/方向键 1px 微调 + 两段式右键（有选区退回重选，无选区退出捕获）**。
   - **光标旁高清放大镜与取色器 HUD**：`12x` 像素网格 + 清晰矢量字体显示 `(X, Y)`、`W × H`、`RGB` / `#HEX`（`C` 键复制色值，`Shift` 切换色值格式）。
   - **选区跟随矢量图标悬浮工具栏（智能屏幕边缘防溢出翻折）**：
     - 标注组：`矩形`、`椭圆`、`箭头`、`画笔/荧光笔`、`文字输入`、`马赛克/模糊`、`递增序号气泡`、二级线宽/颜色小圆点面板、`撤销 / 重做`。
     - 动作出口组：`贴图 (Pin)`、`转入录屏`、`另存为 (Ctrl+S)`、`送入 Word/Excel`（带微缩页/格角标与下拉快捷跳格）、`取消 (Esc)`、`完成复制 (Enter / 双击)`。
3. **界面 C — 屏幕贴图窗（Pin Window，`F3`）与截后瞬态角落卡片（可选 CleanShot 风格 Post-Capture Toast）**：
   - 贴图窗支持滚轮缩放、透明度调节、鼠标穿透开关、阴影边框、双击/右键关闭。
   - 截后可选左下角 4 秒自动淡出缩略图卡片（支持直接拖入微信/飞书/Office 或点二次标注）。
4. **界面 D — 轻量级区域/窗口/全屏录屏（Screen Recorder：`MP4` + `GIF`）**：
   - 复用同一套选区框，开始录制后显示激光虚线录制框 + **设置了 `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` 的录制控制小条** `[ ● 00:12 | 暂停 | 边录边标 | 麦克风/系统音 | ■ 完成导出 ]`（物理级保证控制条自身绝不被录进视频/动图！）。
   - 给出零 FFmpeg 外部依赖的纯 Windows 原生编码方案：**Windows Media Foundation (`IMFSinkWriter` H.264 MP4 硬件加速编码 + WASAPI 环回音频)** 与 **纯 Rust 高质量调色板量化 GIF 编码器**，将安装包继续严格压在 **`< 2.5 MB`** 量级。
5. **界面 E — 原生桌面设置窗口（彻底取代跳转外部浏览器的 `Rule Studio` 网页）**：
   - 左侧导航分栏：`常规与启动` / `快捷键与动作` / `截图与标注` / `贴图与录屏` / `Word & Excel 自动排版`（在原生界面内直接可视化呈现 A4 `R×C` 网格预览与 Excel `B2` 步进矩阵示意图，读写同一份 `config.json`）。

### 3. 原生高清渲染技术栈设计（彻底消灭 `SetWindowRgn` 狗牙锯齿与像素块字体）
- 明确指定采用 Windows 10/11 系统自带的 **`Direct2D` (`ID2D1Factory` / `ID2D1DCRenderTarget` / `ID2D1HwndRenderTarget`) + `DirectWrite` (`IDWriteFactory` ClearType/灰度抗锯齿排版) + `UpdateLayeredWindow` (32-bit Premultiplied ARGB 逐像素透明阴影) + Win11 DWM 原生圆角 (`DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND`)**。
- 定义完整的视觉 Design Tokens（浅色/深色双主题色板、圆角半径、1px 物理像素内描边、阴影参数、`Segoe UI Variable` / `Microsoft YaHei UI` 字阶、纯代码矢量几何图标路径方案），确保不引入任何 WebView2 常驻内存、不增加二进制体积，同时达到 PixPin / Fluent 原生级细腻观感。

### 4. 模块演进架构与分阶段研发施工图（Work Packages）
- 给出清晰的 Crate 职责划分（如何在保留 `snap-types`、`snap-capture` 跨 DPI 采集、`snap-office` 双轨引擎及现有 126 项核心测试 100% 不退化的前提下，组织新的 Direct2D UI 层、贴图模块与 Media Foundation / GIF 录屏模块）。
- 拆解为边界清晰、可按优先级分步验收的施工工单（`Phase 1` 核心三大截图 + Direct2D 遮罩工具栏 + 紧凑主控窗 -> `Phase 2` 原生设置窗 + Office 工具栏无缝融合 -> `Phase 3` 屏幕贴图 Pin -> `Phase 4` MP4/GIF 轻量录屏），明确每阶段的验收标准。

完成后请检查确认未改动任何 Rust 业务源码文件，仅新增 `docs/PRODUCT_REDESIGN_ASTRA63_ULTRA.md`。
