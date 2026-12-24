# 渲染引擎、视觉特效与 UI 体系

Rift 的视觉输出层采用**“双路径共享核心”**架构：默认启用基于 `wgpu` 的三层 GPU 管线（实例化终端文本层 + 差分上传 CPU UI 层 + 全屏 WGSL 合成/特效层），同时保留零 GPU 依赖的 `softbuffer` CPU 回退路径供无显卡环境、配置强制指定或无头截图使用。两条路径共享同一套每行单元格属性解析（`cells.rs`）、基于 `FxHasher` 的行哈希脏区跟踪与垂直滚动复用（`renderer/mod.rs`）、8 级懒加载字体回退与 `rustybuzz` 连字整形（`font.rs` / `shape.rs`），以及在 gamma 空间对齐的透明混合协议（`KEY = 0xFF00_0000`），从而保证在 CPU 与 GPU 之间获得舍入误差内一致的像素输出。在此之上，Warp 风格命令块（`blocks_ui/`）、基于主题自动满足 WCAG 对比度的设计系统（`ui/kit/`）、严格 5 层分级的覆盖层与弹窗栈（`ui/` + `app/overlays.rs`）以及无头营销截图器（`screenshot/`）全部复用这套渲染基础设施。

![Rift 双路径渲染引擎架构](./rift-rendering.png)

> 交互版：[rift-rendering.html](./rift-rendering.html)（Cocoon-AI 风格，浏览器打开可导出 PNG / PDF）。

---

## 模块地图

| 文件 | 职责 | 行数 (约) |
|---|---|---:|
| [src/renderer/mod.rs](../../src/renderer/mod.rs) | `Renderer` 主体、CPU `softbuffer` 后备缓冲、`FxHasher` 行哈希脏区与垂直滚动复用、`TileCache`、6 阶段 `Profiler`、标签栏与分屏装饰绘制 | 3,588 |
| [src/renderer/font.rs](../../src/renderer/font.rs) | `FontManager`、8 级系统字体回退发现与异步预热、Latin-1 cmap 修正、`TwoGenCache`、程序化几何图元、合成粗斜体、装饰线度量 | 1,915 |
| [src/renderer/gpu.rs](../../src/renderer/gpu.rs) | `SharedGpuDevice`、`GpuCore`、`GpuPipeline`、`OffscreenGpu`、三层 `wgpu` 渲染管线、UI 层行差分上传、`TEXT_WGSL` / `BLIT_WGSL` / `FX_WGSL` | 1,841 |
| [src/renderer/gpu_tests.rs](../../src/renderer/gpu_tests.rs) | GPU 管线、离屏渲染与 CPU/GPU 像素一致性测试 | 971 |
| [src/renderer/gpu_text.rs](../../src/renderer/gpu_text.rs) | `GpuText`、`Inst`（28 B）、`RowSlot` 槽位分配与滚动搬移、单行 4 Pass 实例化构建、Kitty 图像透明键清理 | 801 |
| [src/renderer/shape.rs](../../src/renderer/shape.rs) | `Shaper`（`rustybuzz` 编程连字与上下文替代）、GSUB/GPOS 62 位字母数字惰性探测、运行缓存（16,384 项）与 `UnicodeBuffer` 复用 | 532 |
| [src/renderer/atlas.rs](../../src/renderer/atlas.rs) | `Atlas` CPU 侧记账、`Bitmap::crop_mask`、Best-Fit 货架（Shelf）装箱、整页 LRU 淘汰与 `Upload` 队列 | 457 |
| [src/renderer/cells.rs](../../src/renderer/cells.rs) | `Cd`、`RowScratch`、`HlRect`、CPU/GPU 共享每行单元格属性解析与连字 Run 分组 | 343 |
| [src/effects/mod.rs](../../src/effects/mod.rs) | `ShaderPipeline`、6 种 `EffectKind`、CPU 整数快速实现（CRT/Amber/Hologram）、与 WGSL 比特一致的 `glitch_burst` 动画调度 | 445 |
| [src/blocks_ui/view.rs](../../src/blocks_ui/view.rs) | 命令块折叠视图 `FoldedView` / `ViewRow`、自底向上 `build_view`、跨折叠滚动换算、悬浮工具栏几何 | 701 |
| [src/blocks_ui/mod.rs](../../src/blocks_ui/mod.rs) | `BlocksUi` 状态、共享几何命中测试 `hit_test`、防误拦截裸输入的状态决策 `SelectedKeyDecision` | 650 |
| [src/blocks_ui/draw.rs](../../src/blocks_ui/draw.rs) | 命令块纯输出缓冲叠加绘制（左侧槽条、脉冲运行态、状态 Chip、选中提示条、悬浮工具栏） | 375 |
| [src/ui/kit/widgets.rs](../../src/ui/kit/widgets.rs) | `Ctx` 全部标准组件（`panel`、`kbd_chip`、`list`、`text_input`、`button`、`badge`、`table`、`spinner_toast` 等） | 998 |
| [src/ui/kit/draw.rs](../../src/ui/kit/draw.rs) | 抗锯齿圆角矩形 SDF（`rr_sdf`）、软阴影、全屏暗幕（`backdrop`）、基于单元格宽度的文本截断与 `blend_px` | 375 |
| [src/ui/kit/tokens.rs](../../src/ui/kit/tokens.rs) | `Tokens` 与 `Tone`，从主题动态派生表面层级与满足 WCAG 对比度（7.0 / 4.5 / 3.6）的语义配色 | 306 |
| [src/ui/kit/layout.rs](../../src/ui/kit/layout.rs) | 纯几何布局 `Rect`、`centered`、`bottom_sheet`、`side_panel` | 140 |
| [src/ui/kit/gallery.rs](../../src/ui/kit/gallery.rs) | 内置 UI Kit 全组件视觉 QA 展示页（另附 `qa_overlays.rs` 114 行测试与 `kit/mod.rs` 63 行） | 305 |
| [src/ui/preferences.rs](../../src/ui/preferences.rs) | 偏好设置面板（`Look`/`Term`/`Keys` 等分区、`RefCell<PrefsLayout>` 渲染即更新命中框、实时回写配置） | 847 |
| [src/ui/confirm.rs](../../src/ui/confirm.rs) | 队列化 `ConfirmModal`、12 种 `ConfirmAction`、400 ms `ENTER_GUARD` 防误触保护 | 837 |
| [src/ui/tabbar.rs](../../src/ui/tabbar.rs) | 滚动感知标签栏布局（`MIN_TAB_COLS = 12`）、MCP 指示器预留、关闭热区、拖拽重排索引映射、内联重命名 | 783 |
| [src/ui/menubar.rs](../../src/ui/menubar.rs) | 原生 OS 菜单栏（`muda`）、快捷键动态对齐与跨线程 `wake()` 通知 | 638 |
| [src/ui/context_menu.rs](../../src/ui/context_menu.rs) | 窗格右键菜单与标签右键菜单渲染与命中测试 | 576 |
| [src/ui/scrollbar.rs](../../src/ui/scrollbar.rs) | HiDPI 覆盖滚动条纯几何（`MIN_THUMB = 24`）与 1200 ms 延迟 / 300 ms 淡出自动隐藏状态机 | 538 |
| [src/ui/toast.rs](../../src/ui/toast.rs) | 顶层 Toast 管理器（`DEFAULT_TOAST_TTL = 2400ms`、高优先级 `Warning`/`Danger` 不被低优先级覆盖） | 443 |
| [src/ui/primitives.rs](../../src/ui/primitives.rs) | 底层像素原语、`UI_TRANSPARENT = 0xFF00_0000` 与 `blend_ui` 透明通道累积混合 | 274 |
| [src/ui/welcome.rs](../../src/ui/welcome.rs) / [splash.rs](../../src/ui/splash.rs) / [observer_summary.rs](../../src/ui/observer_summary.rs) | 欢迎引导页（284 行）、1.2 s 启动动画（169 行）、AI Observer 摘要弹窗（183 行） | 636 |
| [src/screenshot/](../../src/screenshot/mod.rs) | 无头产品截图器：`Stage` 与 26 个场景（[scenes.rs](../../src/screenshot/scenes.rs) 1,354 行）、macOS 窗框合成（[frame.rs](../../src/screenshot/frame.rs) 323 行）、零依赖 PNG 编码（[png.rs](../../src/screenshot/png.rs) 133 行）等 9 个文件 | 2,737 |

---

## 1. 双路径渲染总览与帧生命周期

Rift 在窗口初始化阶段（[lifecycle.rs](../../src/app/lifecycle.rs) `attach_window` → `init_gpu`）优先尝试初始化 `wgpu`：只有当用户通过 `renderer = "cpu"` / `RIFT_RENDERER=cpu` 显式禁用、编译未开启 `gpu` 特性或适配器创建失败时，才会分配 `softbuffer::Context` 与 `softbuffer::Surface`。这意味着在默认的 GPU 模式下，进程**完全不分配任何 softbuffer 后备表面**，而是维护一块可复用的堆向量 `WindowState::ui_buf: Vec<u32>` 作为 CPU UI 层画布。

```mermaid
flowchart LR
    subgraph Input["终端与界面状态"]
        Term["Terminal 可见行<br/>(经 blocks_ui::view 折叠 / secret_mask 脱敏)"]
        Overlays["Chrome 与覆盖层<br/>(TabBar · Split · BlocksUI · Chat · HUD · Modals)"]
    end

    subgraph Shared["双路径共享前端 (renderer/)"]
        Damage["行哈希脏区跟踪 + 滚动检测<br/>(FxHasher · detect_scroll_shift)"]
        Cells["cells.rs<br/>每行单元格属性解析 (Cd) + 连字分组"]
        Font["font.rs + shape.rs<br/>fontdue 光栅化 · 8 级回退 · rustybuzz 整形"]
        Atlas["atlas.rs<br/>R8Unorm 货架字形图集"]
    end

    subgraph GPU["GPU 优先路径 (wgpu, 零 softbuffer)"]
        Fast{"终极快路径?<br/>!special_mode && ui_valid<br/>&& !dyn_ui && !ui_dirty"}
        GInst["Pass 1: 终端层<br/>gpu_text.rs RowSlot 增量上传<br/>TEXT_WGSL 实例化绘制 → term_tex"]
        GUI["Pass 2: UI 层<br/>diff_rows 脏矩形上传 → ui_tex<br/>(0xFF00_0000 = 透明)"]
        GComp["Pass 3: 全屏合成/特效<br/>BLIT_WGSL 或 FX_WGSL (6 种特效)"]
    end

    subgraph CPU["CPU 回退路径 (softbuffer)"]
        CBack["Renderer::back 持久后备缓冲<br/>(TileCache 预混合块 + copy_within 滚动)"]
        CCopy["copy_frame → softbuffer 临时缓冲<br/>叠加瞬态 Chrome 与全部 Overlays"]
        CFx["ShaderPipeline::apply<br/>(CRT / Amber / Hologram)"]
    end

    Term --> Damage --> Cells --> Font
    Font --> Atlas --> GInst
    Font --> CBack

    Overlays --> Fast
    Fast -- "是 (0 字节 UI 上传)" --> GInst
    Fast -- "否" --> GUI
    GInst --> GComp
    GUI --> GComp
    GComp --> Present[["OS 窗口呈现 (present)"]]

    Overlays --> CCopy
    CBack --> CCopy --> CFx --> Present
```

### 1.1 完整帧时序（`redraw` → `present`）

每一次 winit `RedrawRequested` 都进入 [lifecycle.rs](../../src/app/lifecycle.rs) 的 `redraw()`。为了避免单窗格高吞吐输出撕裂，同时又不让全屏 TUI 应用的同步输出冻结用户弹窗，入口处设有 **DEC 2026 Synchronized Output** 守卫：仅当活动标签只有 1 个 Pane、该 Pane 处于 `sync_pending()` 且 `ui_bypasses_sync_hold()` 为 `false`（无启动动画、无弹窗、无侧栏/浏览器/IME 预编辑/拖拽）时才暂缓本帧。

随后 GPU 路径会判断能否走**零 UI 上传快路径**（`render_terminal_only`）：只要不在特殊全屏模式（Splash / Tutorial / TimeWarp）、GPU 已持有同尺寸的 keyed UI 纹理（`ui_valid_for(w, h)`）、本帧无动态 UI 元素（`!has_dynamic_ui` 且上一帧 `!ui_had_extras`）且 `renderer.ui_dirty()` 为 `false`，就只重建脏行的 `RowSlot` 实例，**零字节复制 `self.back`、零字节扫描 `ui_buf`、零字节上传 `ui_tex`**，直接复用 GPU 上现有的 UI 纹理（标签栏 + 空白透明区域）合成呈现。

```mermaid
sequenceDiagram
    participant W as winit EventLoop
    participant L as app/lifecycle.rs
    participant R as Renderer (mod.rs)
    participant GT as GpuText (gpu_text.rs)
    participant GP as GpuPipeline (gpu.rs)
    participant SB as softbuffer Surface

    W->>L: RedrawRequested → redraw(app)
    alt 单 Pane 且 DEC 2026 sync_pending 且无 UI 绕过
        L-->>W: 置 redraw_pending = true 并直接返回
    end
    L->>L: 计算 content_area / blayout / split_ui / selection / gpu_highlights
    alt GPU 路径 (gpu_pipeline.is_some)
        L->>L: 检查 fast_path (ui_valid && !dyn_ui && !ui_had_extras && !ui_dirty)
        alt 命中终端独占快路径
            L->>R: render_terminal_only(wm, content_area, ...)
            R->>GT: 仅重建脏行 RowSlot (零 UI buffer 拷贝)
            R-->>L: need_ui == false
            L->>GP: render_scene_status(Some(gpu), None, keyed=true, ...)
            GP->>GP: upload_atlas + sync_instances + terminal_pass + composite_pass
            GP-->>L: PresentOutcome (Presented / Reconfigured / Unavailable)
        else 需要重绘 UI 层 (或快路径返回 need_ui == true)
            L->>L: paint_frame_into_buffer(ui_buf)
            L->>R: render_tabbed_with_cmd(wm, ..., ui_buf)
            R->>GT: 脏行重建 + key_band (若有或刚清除 Kitty 图像)
            R->>R: copy_frame(ui_buf, back) + 瞬态 Chrome (滚动条/分屏线/暗化)
            L->>L: 依次绘制 blocks_ui → review → agents → IME → HUD → Chat → Overlays → Toasts → Modals
            alt FrameKind::Opaque (Splash/Tutorial/TimeWarp)
                L->>GP: render_frame_status(ui_buf, keyed=false)
            else FrameKind::Normal
                L->>GP: render_scene_status(Some(gpu), Some(ui_buf), keyed=true)
            end
        end
        alt PresentOutcome::Reconfigured (Outdated/Lost)
            L->>R: mark_ui_dirty() 并立即 request_redraw()
        else PresentOutcome::Unavailable (Timeout/Occluded)
            L->>R: mark_ui_dirty() + note_unavailable(250ms 退避, 不空转 CPU)
        else PresentOutcome::Presented
            L->>L: clear_unavailable_backoff() + finish_frame()
        end
    else CPU 回退路径 (softbuffer)
        L->>SB: surface.resize() & buffer_mut()
        L->>L: paint_frame_into_buffer(buffer, gpu_text=false)
        L->>R: render_tabbed_with_cmd (内部含 ShaderPipeline::apply) + 后续叠加层
        L->>SB: buffer.present()
        L->>L: finish_frame()
    end
```

### 1.2 GPU 初始化、硬件上限适配与三态 Surface 容错

多窗口场景下，[gpu.rs](../../src/renderer/gpu.rs) 通过进程级单例 `SHARED_GPU: OnceLock<Mutex<Option<Arc<SharedGpuDevice>>>>` 共享同一个 `wgpu::Instance`、`Adapter`、`Device`、`Queue` 以及预编译的 `text_pipeline`、`blit_shader`、`fx_shader` 和按表面格式缓存的 `comp_pipelines`。新建 OS 窗口只需为该窗口创建新的 `wgpu::Surface` 与 `GpuCore`，无需重新枚举显卡或重编译 WGSL 着色器。

更重要的是跨平台硬件兼容性与运行时容错：
- **硬件纹理上限协商与钳制**：请求 `Device` 时通过 `Limits::default().using_resolution(adapter.limits())` 继承显卡真实 `max_texture_dimension_2d`（而非锁死 WebGPU 默认 8192），并在 `surface.configure`、`GpuCore::resize` 与 `OffscreenGpu::render` 入口统一经 `clamp_texture_dims(w, h, max_texture_dim)` 钳制，彻底杜绝 5K/8K 超宽屏与高倍率缩放触发 `wgpu` 校验崩溃。
- `device.on_uncaptured_error` 显式覆盖了 wgpu 默认的 panic 行为，改为 `log::error!` 记录日志，防止显示器热插拔或驱动瞬时重置导致整个终端崩溃。
- **三态 `PresentOutcome` 防空转**：`GpuPipeline::render_scene_status` / `render_frame_status` 将 `surface.get_current_texture()` 精确区分为三种结果：
  - `PresentOutcome::Presented`：正常呈现，清除不可用退避计时；
  - `PresentOutcome::Reconfigured`（`Outdated` / `Lost`）：重配 `surface` 后返回，调用方置 `mark_ui_dirty()` 并立即 `request_redraw()`，消除瞬态重配掉帧与幽灵弹窗；
  - `PresentOutcome::Unavailable`（`Timeout` / `Occluded`）：跳过本帧，调用方保持 `mark_ui_dirty()` + `needs_render = true`，但调用 `sched.note_unavailable(now)` 启动 **250 ms** 退避（配合 `WindowEvent::Occluded`），绝不因连续 `request_redraw()` 把单核 CPU 烧至 100%。

```mermaid
stateDiagram-v2
    [*] --> ResolveMode : attach_window / init_gpu
    state "解析 RendererMode (RIFT_RENDERER 或 config)" as ResolveMode
    state "CPU 渲染模式 (softbuffer)" as CpuMode
    state "GPU 正常呈现 (Presented)" as GpuReady
    state "重配 Surface (Reconfigured)" as Reconfig
    state "立即重绘恢复 (mark_ui_dirty + request_redraw)" as RetryNow
    state "退避等待 250ms (Unavailable / Occluded)" as Backoff

    ResolveMode --> CpuMode : mode == Cpu 或未编译 gpu 特性
    ResolveMode --> GpuReady : GpuPipeline.new 成功 (enable_gpu_text=true)
    ResolveMode --> CpuMode : GpuPipeline.new 失败 (降级回退)

    GpuReady --> GpuReady : Success -> render() + present()
    GpuReady --> Reconfig : Suboptimal (先 present 再 configure)
    Reconfig --> GpuReady : configure 完成

    GpuReady --> RetryNow : Outdated / Lost (configure -> Reconfigured)
    RetryNow --> GpuReady : 下一帧重绘并上传干净 UI

    GpuReady --> Backoff : Timeout / Occluded (-> Unavailable)
    Backoff --> GpuReady : 曝光恢复或 250ms 退避到期
```

### 1.3 内置 6 阶段帧性能剖析器（`Profiler`）

设置环境变量 `RIFT_PROFILE=1` 时，`Renderer::new` 会激活 [renderer/mod.rs](../../src/renderer/mod.rs) 中的 `Profiler`。它统计 6 个互不重叠的阶段（`Phase` 枚举与 `PHASE_NAMES`）：
1. `Phase::Pty` (`"pty"`): 事件循环解析 PTY 字节耗时；
2. `Phase::Render` (`"render_tabbed"`): 行哈希检测、CPU 渲染或 GPU 实例构建耗时；
3. `Phase::Overlays` (`"overlays"`): `blocks_ui` 之后全部叠加层绘制耗时；
4. `Phase::Present` (`"present"`): GPU 提交/呈现或 softbuffer `present()` 耗时；
5. `Phase::GpuInst` (`"gpu_inst"`): 图集纹理上传 + 实例 staging 组装耗时；
6. `Phase::GpuUi` (`"gpu_ui"`): UI 层按行 diff + 格式转换 + 脏矩形上传耗时。

每满 `PROFILE_REPORT_FRAMES = 120` 帧，向 stderr 打印各阶段均值、峰值与样本计数后归零，零外部依赖即可定位渲染瓶颈。

---

## 2. 单元格解析、行哈希脏区跟踪与垂直滚动复用

终端模拟器在日常使用中最常见的负载是**单行打字**和**连续滚屏**。Rift 在 [renderer/mod.rs](../../src/renderer/mod.rs) 和 [renderer/cells.rs](../../src/renderer/cells.rs) 中构建了一套极轻量的增量更新机制，让静止行成本趋近于零、滚屏只需搬移旧像素或旧 GPU 实例。

### 2.1 共享的每行单元格解析（`cells.rs`）

`Renderer::resolve_row_cells_into` 将终端一行的 `&[Cell]` 解析为扁平的 `Cd`（Cell Data）数组，完全复用挂在 `Renderer::scratch: RowScratch` 上的 6 个 `Vec` 缓冲区（`cds`、`covered`、`shaped`、`brk`、`text`、`url_ranges`，GPU 模式外加 `cursor_quads`），确保稳态滚屏与打字期间**每行零堆分配**。解析过程统一处理：
- **Kitty 图形占位**：当 `images_visible`（未回滚且未折叠）且单元命中 `terminal.image_store.get_cell(row, col)` 时，标记 `skip = true`；若传入了 `blit` 目标（CPU 路径或 GPU UI 层的 `self.back`），直接把对应图像切片 blit 到缓冲。
- **颜色与修饰语义**：依次应用 `resolve_fg`（支持 `bold_is_bright` 与 OSC 4 `pal_over` 调色板覆盖）、`reverse()` 交换前背景、`dim()` 亮度感知混色（`mix_rgb(fg, bg, 0.45)`，保证亮暗主题下均清晰）、选区背景覆盖（并通过 `theme.selection_text(fg, sel_bg)` 保证选区文字可读性，窗口失焦时混入 `UNFOCUSED_SELECTION_FADE = 0.5`）。
- **光标形态**：失焦窗口一律降级为 `hollow_cursor`（空心方框），聚焦时按 `CursorStyle::{Block, Bar, Underline}` 区分；Block 光标反色其上字符为 `theme.bg`，且光标宽度按 `UnicodeWidthChar::width()` 自动适配宽字符（1 或 2 格）。

### 2.2 三级签名与行哈希脏区决策

[renderer/mod.rs](../../src/renderer/mod.rs) 使用手写的 64 位乘法旋转哈希 `FxHasher`（种子常量 `FX_SEED = 0x517c_c1b7_2722_0a95`，`mix(h, v) = (h.rotate_left(5) ^ v).wrapping_mul(FX_SEED)`）计算三个层级的帧签名（`compute_frame_sigs`）：
1. **`frame_sig`**：窗口宽高、缓冲长度、单元格 `cw`/`ch`、`cmd_held`、DPI `effective_scale`、主题全部颜色（fg/bg/cursor/16 色板）、`content_area` 与所有分屏的 `(idx, rect, is_active)`。任一项变化即触发 `full = true` 全量重绘。
2. **`tab_sig`**：叠加标签数量、各标签标题字节与激活态、`chrome.tab_sig()`、悬浮项 `tab_bar_hover`、`tab_scroll`、`tab_bar_pad`。仅在 `full || tsig != self.tab_sig` 时才重绘顶部标签栏。
3. **`chrome_sig`**：叠加分屏缩放态、悬停/拖拽边界索引、所有窗格的回滚偏移 `[offset/total]`、叠加滚动条位置与透明度。用于通知 GPU 快路径 `render_terminal_only`：“终端文字之外的瞬态 Chrome 变了，必须回退到 UI 层重绘”。

在单个窗格内部，`render_pane_core` 为每一可见行计算两个哈希：
- **`base_h`（纯内容哈希）**：顺序混合 `cells.len()`、`screen_sig`（`reverse_screen | palette_gen << 1`）、每个单元的字符/属性/颜色/`extra_id`/悬浮链接匹配、选区范围与 `sel_bg`、光标列/样式/焦点态、Kitty 图像指针与尺寸、GPU 搜索高亮 `hl_row_hash(row)`。
- **`h`（位置敏感哈希）**：在首行或末行（`row == 0 || row + 1 == nrows`）额外混入 `0xed9e + row.min(1)`，因为边缘行可能承载窗格边界像素。

**为什么拆成 `base_h` 与 `h` 两个哈希？** 因为垂直滚屏时，一行内容会从第 `r + k` 行移动到第 `r` 行（甚至移入或移出首末边缘行）；比较 `old_base` 与 `new_base` 就能精准识别整块平移的行，从而激活**垂直滚动复用（Scroll-Shift Reuse）**！

```mermaid
flowchart TD
    Start(["render_pane_core 开始"]) --> View["获取 VisibleRows<br/>(折叠态 Vec / 实时零拷贝 Slice / 脱敏 Cow)"]
    View --> Sig{"use_cache?<br/>(key != NO_CACHE && !full_frame)"}
    Sig -- 否 --> AllDirty["全部行标记 dirty = true"]
    Sig -- 是 --> HashLoop["逐行计算 base_h 与边缘加盐 h<br/>比对 old_hashes[row] 生成初始 dirty[]"]
    HashLoop --> CheckScroll{"无 Kitty 图像 且<br/>old_base.len == nrows >= 4<br/>且存在脏行?"}
    CheckScroll -- 否 --> Dispatch
    CheckScroll -- 是 --> Detect["detect_scroll_shift(old_base, new_base)<br/>枚举 k ∈ 1..=(nrows/2).min(16)<br/>分别统计上滚 +k 与下滚 -k 匹配行数"]
    Detect --> Found{"找到匹配 >= 2 行<br/>且 shifted_clean > unshifted_clean?"}
    Found -- 否 --> Dispatch
    Found -- 是 --> PathChoice{"gpu_paint?"}
    PathChoice -- "是 (GPU 路径)" --> GShift["GpuText::shift_pane_rows()<br/>std::mem::take 搬移 RowSlot.inst<br/>原地更新 pos[1] += dy_px<br/>调用 atlas.touch_page() 续期 LRU"]
    PathChoice -- "否 (CPU 路径)" --> CShift["back.copy_within()<br/>逐扫描行在 self.back 内直接块拷贝"]
    GShift --> UpdateDirty["dirty[r] = !keep_mask[r]<br/>仅余新滚入的 k 行需要重建"]
    CShift --> UpdateDirty
    AllDirty --> Dispatch
    UpdateDirty --> Dispatch{"渲染路径分发"}
    Dispatch -- "GPU" --> GPaint["gpu_paint_pane()<br/>仅重建 dirty[r] 的 RowSlot"]
    Dispatch -- "CPU" --> CPaint["render_row()<br/>仅重绘 dirty[r] 到 self.back"]
    GPaint --> SaveHash["保存 new_hashes / new_base"]
    CPaint --> SaveHash
```

### 2.3 CPU 路径的预混合瓦片缓存（`TileCache`）

在 CPU 路径 `render_row` 中，普通单宽非光标单元格走**快路径瓦片缓存**（`TileCache`，容量 `TILE_CACHE_CAP = 4096`，双代近似 LRU）：
- 键为 `TileKey = (char, fg_px, bg_px, deco_and_ul_and_style_bits)`。
- 首次命中缺失时，`build_tile` 将 `fontdue` 的 8-bit 覆盖率位图与前背景色做整数混合（`coverage >= 250` 直接取纯前景色，与 `TEXT_WGSL` 的 `250.0 / 255.0` 阈值严格一致），并在同一瓦片上绘制装饰线，生成一块紧致的 `Box<[u32]>`（大小 `cw * ch`）。
- 后续出现相同字符和配色的单元格只需 `blit_tile` 按行 `copy_from_slice`，省去每像素 alpha 混合开销。
- 当 `cur` 达到半容量（2048 项）时，直接 `self.old = std::mem::take(&mut self.cur)` 轮换并丢弃最老的一代，分摊复杂度 $O(1)$ 且无链表指针开销。

---

## 3. 字体回退链、rustybuzz 连字整形与字形图集

终端既要渲染高密度 ASCII 代码，也要无缝呈现 Nerd Font 图标、CJK 全角汉字、Box-Drawing 制表符、Powerline 三角箭头、组合变音符以及编程连字（`->`, `!==`, `===`）。Rift 通过 `font.rs` + `shape.rs` + `atlas.rs` 三级协作处理这套需求。

### 3.1 8 级字体回退、异步预热与关键修复（`font.rs`）

启动阶段 `main.rs` 会第一时间调用 `font::prewarm_fallbacks()`，在名为 `font-fallback-scan` 的后台线程中扫描系统字体目录（macOS：`/System/Library/Fonts`、`/Library/Fonts`、`~/Library/Fonts`；Linux：`/usr/share/fonts`、`~/.local/share/fonts`、`~/.fonts`；Windows：`%WINDIR%\Fonts` 等，递归深度上限 4），仅凭文件名做纯函数分级（`fallback_rank`，不打开不解析任何文件），结果缓存在全局 `OnceLock`（`cached_system_fallbacks`）中供多窗口和字号缩放复用：

| 优先级 Tier | 常量名 | 代表字体与规则 | 数量上限 |
|---:|---|---|---|
| 0 | `TIER_SYMBOLS_NERD` | `SymbolsNerdFontMono`（sub=0）优先于非 Mono（sub=1） | 最多保留 2 个 |
| 1 | `TIER_NERD` | 含 `nerd`/`NF` 且排除 Bold/Italic/Propo 等变体 | 最多保留 2 个 |
| 2 | `TIER_CJK_MAC` | `PingFang.ttc` → `Hiragino Sans GB.ttc` → `AppleSDGothicNeo` → `STHeiti` | 不限 |
| 3 | `TIER_CJK_LINUX` | `NotoSansCJK`（Regular/`.ttc` 优先）、`wqy`、`msyh`/`meiryo`/`DroidSansFallback` | 不限 |
| 4 | `TIER_EMOJI_MONO` | `NotoEmoji`、`Symbola`（显式跳过 `ColorEmoji` 位图字体） | 不限 |
| 5 | `TIER_APPLE_SYMBOLS` | `Apple Symbols.ttf`、`seguisym.ttf` | 不限 |
| 6 | `TIER_MENLO` | `Menlo.ttc` | 不限 |
| 7 | `TIER_DEJAVU` | `DejaVuSans.ttf`、`consola.ttf`、`CascadiaMono.ttf` | 不限 |

**五个关键工程细节**：
1. **懒解析 + 行高自动对齐**：每个 `Fallback` 初始处于 `Slot::Unloaded`，仅当主字体及前面回退均查无字形（`glyph(c) == 0`）时才读盘解析，并按 `font_size * primary_line_height / lh`（限幅 `0.25x..1.5x`）自动缩放，保证中英混排时基线与行高一致。
2. **`.ttc` 集合权重挑选**：`regular_collection_index` 遍历 `.ttc`/`.otc` 内所有子面，优先选择非斜体、非粗体且 `weight == 400` 的面，避免系统 CJK 集合索引 0 常为 `UltraLight` 导致发虚。
3. **Latin-1 Mac Roman cmap 修正**：`fontdue 0.9` 会合并所有 cmap 子表，导致带 Mac Roman 表的字体（如 Menlo）把 `U+0080..=U+00FF` 映射到错误字形（如 `·` 变成 `∑`）。`GFont` 在加载时额外用 `ttf_parser` 解析标准 Unicode 子表并缓存 128 项 `latin1: [u16; 128]` 表，规避该 Bug。
4. **程序化几何图元**：对于 Box-Drawing（`U+2500..=U+257F`）、Block Elements（`U+2580..=U+259F`）与 Powerline 符号，`geometric_glyph` 直接按整数像素几何绘制覆盖率掩码，彻底消除分数步进导致的 1 px 拼缝；同时 `synth_ok` 禁止对制表符/盲文/Powerline 做合成加粗或斜切。
5. **真实样式面优先 + 合成兜底**：`find_face` 在同 `.ttc` 或同目录查找 `-Bold` / `-Italic` / `-BoldItalic`；若缺失则对掩码执行 `embolden`（右移 `1..=3` px 做 alpha 并集）或 `shear`（以 `baseline - 0.3*h` 为枢轴，按 `OBLIQUE_SLANT = 0.2126` 即 $\tan 12^\circ$ 做亚像素线性插值斜切）。所有光栅化结果存入三张独立的 `TwoGenCache`（`NARROW_CACHE_CAP = 4096`、`WIDE_CACHE_CAP = 2048`、`MARK_CACHE_CAP = 1024`），CPU 连字另设 `gid_cache`（`GID_CACHE_CAP = 2048`）。

### 3.2 窄范围编程连字整形与惰性剪枝（`shape.rs`）

在等宽终端网格上对整行无差别跑 HarfBuzz 成本高昂。`cells.rs` 的 `find_ligatures_into` 与 `shape.rs` 的 `Shaper` 做了四层精准剪枝：
1. **字体特征门控（`Shaper::supports`）**：检查字体 GSUB 表是否包含 `liga` / `clig` / `calt` / `rlig`；Menlo、DejaVu 等无连字字体直接 $O(1)$ 返回，连 Run 都不构造。
2. **严格 Run 切分**：仅收集连续单宽、非光标、非隐藏、无组合附加字符（`extra_id == 0`）、属于主字体（通过 `ascii_has: [Option<u128>; 4]` 位图快查）、具有完全相同 `RunKey = (style, text_rgb, bg_rgb, fill, deco_bits, ul_rgb, url)` 且不跨越搜索高亮边界 `brk[]` 的字符序列。光标所在格自动打断连字，编辑时自然还原原始字符。
3. **62 位字母数字惰性探测（`alnum_is_inert` + `alnum_layout_coverage_mask`）**：终端里绝大多数 Run 是纯英文单词或数字（如变量名、路径）。`probe_alnum` 先静态扫描 GSUB/GPOS 所有输入覆盖表（Coverage）生成 62 位位掩码（`a-zA-Z0-9`，故意排除 `_` 因为 `__` 常有连字），只对出现在覆盖表里的字母数字探测三联与二联组合，并存入进程级 `OnceLock<Mutex<HashMap<(ptr, index), bool>>>`。对 JetBrains Mono 这类字母数字惰性字体，所有纯单词 Run 零次调用 `rustybuzz::shape`。
4. **缓存与缓冲复用**：通过 `FxBuild` + FNV-1a `run_hash` 缓存最多 `CACHE_CAP = 16_384` 个 `Arc<ShapedRun>`；缓存未命中时通过 `GlyphBuffer::clear()` 回收并复用 `rustybuzz::UnicodeBuffer`，并仅保留与普通单字 cmap 映射或偏移不同的 `ShGlyph`（连字或上下文替代），其余字符继续走普通单字快路径。

### 3.3 字形图集装箱与整页 LRU 淘汰（`atlas.rs`）

GPU 文本路径需要把光栅化掩码打包进 `texture_2d_array`（默认单页 `2048 × 2048`、`max_pages = 4` 的 `R8Unorm` 灰度图集，另预留 `1024 × 1024 × 1` 的 `Rgba8Unorm` 彩色图集）。`Atlas` 纯 CPU 记账、不依赖 `wgpu`：
- **紧致裁剪与超页字形防御**：`Bitmap::crop_mask` 剔除四周全 0 像素，仅把最小墨水包围盒（ink box）与偏移 `(off_x, off_y)` 写入图集；`rasterize_gid` 限制像素尺寸 `<= 2048.0`，且 `GpuText` 在调用 `Atlas::insert` 前先校验 `Atlas::fits_page(w, h)`——任何超出单页物理尺寸的极端字形直接降级为空白（绝不误置 `starved = true` 触发无限清空重建循环）。
- **Best-Fit 货架（Shelf）分配**：在最新页到最旧页中寻找能容纳 `(w, h)` 的最矮货架；若最矮货架高度浪费过大（`s.h > h + h / 2 + 1`）且页底还有空间，则新开一条刚好高 `h` 的货架。
- **整页 LRU 回收与当帧保护**：当所有页均满且 `pages.len() == max_pages` 时，`evict_lru_page` 仅在 `p.last_used < self.frame` 的页中选择 `last_used` 最小者整页清空并置 `evicted = true`——**绝不淘汰本帧已被引用过的页**。若本帧工作集大到所有页均已被使用（`insert` 返回 `None`），`GpuText` 会置 `starved = true`。
- **同步重绘防闪烁与无短路标志排空**：每帧结束前，`render_tabbed_with_cmd` 检查 `g.take_stale()`（采用按位或 `evicted | c_evicted | starved | grow` 无短路一次性排空全部四个陈旧标志，防止残留标志误触发下一帧多余重建）。一旦触发，**在提交 GPU 之前当场执行一次同步全量重建**（若因 `starved` 则在 `begin_rebuild` 中先清空图集；`grow_cap` 仅在 `cap_per_col < 16` 尚未触顶时置位，将每列实例配额步进 `+2` 直至硬上限 `16`），从而彻底杜绝缺字闪烁与触顶后的空转重绘。

```mermaid
flowchart TD
    Req(["请求字形 GlyphKey<br/>(Char / Mark / Gid / Deco / LinkDots)"]) --> LigCheck{"启用 ligatures 且<br/>Shaper::supports?"}
    LigCheck -- 是 --> RunBuild["按 RunKey / 光标 / 高亮边界切分 Run"]
    RunBuild --> Alnum{"纯 alnum 且<br/>alnum_is_inert?"}
    Alnum -- 是 --> PlainPath["走普通单字符路径 (GlyphKey::Char)"]
    Alnum -- 否 --> ShapeCache{"Shaper 缓存命中?<br/>(CAP = 16,384)"}
    ShapeCache -- 命中 --> EmitGid["非普通簇产出 GlyphKey::Gid"]
    ShapeCache -- 未命中 --> Buzz["rustybuzz::shape (复用 UnicodeBuffer)<br/>仅提取非 plain 簇"] --> EmitGid
    LigCheck -- 否 --> PlainPath

    PlainPath --> AtlasHit{"Atlas::get(key) 命中?"}
    EmitGid --> AtlasHit
    AtlasHit -- 命中 --> Touch["刷新 page.last_used = frame<br/>返回 AtlasEntry"]
    AtlasHit -- 未命中 --> Raster["FontManager 光栅化"]

    subgraph RasterFlow["FontManager 回退链"]
        R1{"几何图元?<br/>(Box/Block/Powerline)"} -- 是 --> Geo["geometric_glyph() 像素精确绘制"]
        R1 -- 否 --> R2{"主字体 glyph(c) != 0?"}
        R2 -- 是 --> Styled["face_for(style) 真实粗斜体或合成 embolden/shear"]
        R2 -- 否 --> FB["遍历 8 级 Fallback (Unloaded → Loaded)<br/>按主字体行高缩放"]
        FB -- 均无 --> Box["placeholder_box (Emoji/宽字) 或空白"]
    end

    Raster --> R1
    Geo & Styled & FB & Box --> Crop["Bitmap::crop_mask 裁剪墨水框<br/>并校验 Atlas::fits_page(w, h)"]
    Crop --> Pack{"Page::alloc Best-Fit Shelf"}
    Pack -- 成功 --> PushUp["写入 pending: Vec Upload<br/>插入 map 并返回 AtlasEntry"]
    Pack -- 页满 --> NewPage{"pages.len < max_pages?"}
    NewPage -- 是 --> AddPage["追加新 Page 并分配"] --> PushUp
    NewPage -- 否 --> Evict{"存在 last_used < frame 的页?"}
    Evict -- 是 --> DoEvict["evict_lru_page() 整页清空<br/>置 evicted = true (触发同步重建)"] --> PushUp
    Evict -- 否 --> Starved["返回 None, 置 starved = true<br/>触发 begin_rebuild 清空图集重绘"]
```

---

## 4. wgpu 三层 GPU 管线与 UI 层透明通道设计

[gpu.rs](../../src/renderer/gpu.rs) 与 [gpu_text.rs](../../src/renderer/gpu_text.rs) 将整个终端窗口拆解为**终端文本层**、**CPU UI 层**和**全屏合成/特效层**三个清晰边界。这样设计的核心权衡在于：终端主体是高刷新率、规则网格化的海量字形，适合 GPU 实例化；而 30+ 开发者工具弹窗、Markdown 聊天侧栏、命令块工具栏、右键菜单与偏好设置面板是低频变化、布局复杂的 2D 矢量/文字界面，保留在 CPU `ui/kit` 中渲染并做按行差分上传，既免去了为所有工具重写两套渲染器的维护灾难，又能让高吞吐滚屏帧完全绕过 CPU UI 层。

### 4.1 三阶段 GPU 管线与跨后端 Gamma 空间像素对齐

```mermaid
flowchart LR
    subgraph Pass1["Pass 1: 终端层 (仅 term_dirty 时运行)"]
        direction TB
        UpAtlas["upload_atlas()<br/>仅 write_texture 新增字形矩形<br/>→ glyph_atlas (R8Unorm 2048²×4)"]
        SyncInst["sync_instances()<br/>脏 RowSlot 拼装进 stage_buf<br/>单次 write_buffer + 逐行 copy_buffer_to_buffer"]
        DrawInst["TEXT_WGSL 实例化绘制<br/>按 pane_scissors 逐窗格 set_scissor_rect<br/>+ tail 实例 (底部余量条)"]
        UpAtlas --> DrawInst
        SyncInst --> DrawInst
    end

    subgraph Pass2["Pass 2: UI 层 (ui = Some 时运行)"]
        direction TB
        Diff["diff_rows(ui, ui_prev)<br/>整片 SIMD memcmp 快路径<br/>+ 32-u32 分块扫描 + 脏矩形合并"]
        Conv["convert_row()<br/>0xTTRRGGBB → RGBA8 (a = 255 - TT)"]
        UpUI["write_texture 脏矩形<br/>→ ui_tex (Rgba8Unorm)"]
        Diff --> Conv --> UpUI
    end

    TermTex[("term_tex<br/>Rgba8Unorm (view_formats: &[])")]
    UiTex[("ui_tex<br/>Rgba8Unorm (view_formats: &[])")]

    DrawInst --> TermTex
    UpUI --> UiTex

    subgraph Pass3["Pass 3: 全屏合成 / 特效 (每帧 1 次 3 顶点全屏三角形)"]
        direction TB
        Uni["FxUniforms (64 B)<br/>time · intensity · effect · target_is_srgb<br/>resolution · opacity · alpha_mode · bg · accent"]
        SelPipe{"active_effect?"}
        Blit["BLIT_WGSL<br/>mix(t.rgb, u.rgb, u.a)<br/>按 target_is_srgb 决定 srgb_to_linear"]
        Fx["FX_WGSL<br/>先 gamma 混合再 srgb_to_linear<br/>→ switch 1..6 线性特效 → 按需编码"]
        Uni --> SelPipe
        SelPipe -- None --> Blit
        SelPipe -- Some --> Fx
    end

    TermTex --> Pass3
    UiTex --> Pass3
    Pass3 --> Swap[["Swapchain / Offscreen Target<br/>(PreMultiplied / PostMultiplied / Opaque)"]]
```

**关键色彩空间、跨后端兼容与性能设计**：
- **为何直接将 `term_tex` 与 `ui_tex` 声明为 `Rgba8Unorm`（`view_formats: &[]`）？** CPU 渲染器是在 gamma 编码的 sRGB 字节上直接做整数线性插值（`blend`）。若 GPU 在线性空间混合字形覆盖率，细笔画抗锯齿观感会与 CPU 路径产生肉眼可见的粗细偏差；而且在 Linux OpenGL/GLES 后端（`DownlevelFlags::VIEW_FORMATS == false`）上，无法在 `Rgba8UnormSrgb` 纹理上重解释 `Rgba8Unorm` 视图（会触发 `wgpu` 校验错误导致黑屏）。直接以 `TERM_RENDER_FORMAT = Rgba8Unorm`（`view_formats: &[]`）创建两张中间纹理，既实现了 Metal / Vulkan / OpenGL 全后端原生零重解释兼容，又让字形混合与图层叠加全部在 gamma 空间与 CPU 100% 像素级对齐，仅在最终输出到 sRGB Swapchain（或进入 `FX_WGSL` 物理特效）时才做精确的 `srgb_to_linear` / `linear_to_srgb` 转换。
- **单次 Staging Buffer 批量上传**：`sync_instances` 不对每个脏行单独调用 `queue.write_buffer`（驱动开销大），而是把所有脏槽位的 `Inst`（28 B/个，旧尾部用全 0 退化四边形清零）紧凑拼进 CPU `staging` 字节缓冲，执行**唯一一次** `queue.write_buffer(stage_buf, 0, &self.staging)`，再在 `CommandEncoder` 里录制若干 `copy_buffer_to_buffer` 到主顶点缓冲 `inst_buf` 的各槽位偏移。
- **每窗格硬件 Scissor 裁剪**：`TEXT_WGSL` 渲染时按 `GpuText::pane_scissors()` 逐窗格调用 `pass.set_scissor_rect(sx, sy, sw, sh)` 后再 `pass.draw(0..6, start..end)`，确保宽 CJK 字符或跨格连字的溢出墨水绝不会越界污染相邻分屏。
- **单行 4 Pass 实例化顺序**（[gpu_text.rs](../../src/renderer/gpu_text.rs) `gpu_build_row`）：① 整行底色 + 水平合并的连续同色单元格背景 + 选区尾部 + 光标形状；② 普通字形 + 整形连字 + 组合变音符（`KIND_MASK`，`TEXT_WGSL` 用 `textureLoad` 1:1 采样，绝不插值糊字）；③ 下划线/删除线/上划线与 OSC 8 / URL 虚线；④ 搜索匹配半透明高亮（CPU 与 GPU 双路径共用 `Renderer::set_highlights` + `hl_row_hash`）。

### 4.2 GPU 核心资源类图

```mermaid
classDiagram
    class SharedGpuDevice {
        +instance: Instance
        +adapter: Adapter
        +device: Device
        +queue: Queue
        +adapter_name: String
        +text_pipeline: RenderPipeline
        +blit_shader: ShaderModule
        +fx_shader: ShaderModule
        +comp_pipelines: Mutex~HashMap~
        +acquire_for_window()
        +acquire_offscreen()
        +comp_pipelines()
    }
    class GpuPipeline {
        -core: GpuCore
        -surface: Surface
        -surface_config: SurfaceConfiguration
        -supported_alpha_modes: Vec
        +last: FrameStats
        +ui_valid_for()
        +render_frame()
        +render_scene_opt()
    }
    class OffscreenGpu {
        -core: GpuCore
        -target: Option
        +adapter_name: String
        +frame_opt()
        +read_pixels()
        +render()
    }
    class GpuCore {
        +text_pipeline: RenderPipeline
        +blit_pipeline: RenderPipeline
        +fx_pipeline: RenderPipeline
        +atlas_tex: Option~Texture~
        +color_tex: Option~Texture~
        +inst_buf: Option~Buffer~
        +stage_buf: Option~Buffer~
        +term_tex: Option~Texture~
        +ui_tex: Option~Texture~
        +ui_prev: Vec~u32~
        +ui_valid: bool
        +ui_keyed: bool
        +resize()
        +upload_atlas()
        +sync_instances()
        +sync_ui()
        +render()
    }
    class GpuText {
        +atlas: Atlas
        +color_atlas: Atlas
        +slots: Vec~RowSlot~
        +cap: usize
        +tail: Vec~Inst~
        +layout_gen: u64
        +starved: bool
        +layout()
        +shift_pane_rows()
        +take_stale()
        +begin_rebuild()
    }
    class Atlas {
        +page_w: u32
        +page_h: u32
        +max_pages: usize
        +evictions: u64
        +begin_frame()
        +get_or_insert_with()
        +touch_page()
        +take_uploads()
        +take_evicted()
    }
    class RowSlot {
        +inst: Vec~Inst~
        +gpu_len: u32
        +dirty: bool
    }
    class Inst {
        +pos: f32x2
        +size: f32x2
        +uv: u32
        +color: u32
        +kind: u32
    }

    SharedGpuDevice "1" <-- "*" GpuPipeline : 共享 Device 与 Pipeline
    SharedGpuDevice "1" <-- "*" OffscreenGpu : 离屏复用
    GpuPipeline *-- GpuCore
    OffscreenGpu *-- GpuCore
    GpuCore ..> GpuText : 同步图集与实例
    GpuText *-- "2" Atlas : R8 + RGBA
    GpuText *-- "*" RowSlot : 每可见行 1 槽
    RowSlot *-- "*" Inst : 28 B 实例四元组
```

### 4.3 UI 层透明通道（`KEY = 0xFF00_0000`）与脏矩形上传

所有历史 CPU 绘制代码（标签栏、工具面板、文字渲染、边框）默认写入 `0x00RRGGBB`（高字节为 `0x00`）。为了无需改造海量绘制代码就能让它们自然叠在 GPU 终端层之上，Rift 在 [gpu_text.rs](../../src/renderer/gpu_text.rs) 和 [primitives.rs](../../src/ui/primitives.rs) 中定义了**“高字节 = 透明度（Transparency）”**的反向编码约定：
- `0x00RRGGBB`：完全不透明（`alpha = 255 - 0 = 255`），所有既有绘制代码自动遮挡终端；
- `0xFF00_0000 | bg`（`KEY` / `UI_TRANSPARENT`）：完全透明（`alpha = 255 - 255 = 0`），GPU 终端层直接透出；
- `0xTTRRGGBB`（`0x01 <= TT <= 0xFE`）：半透明直通色（straight alpha = `255 - TT`）。半透明叠加（如模态暗幕 `backdrop`、失焦窗格暗化 `dim_unfocused_panes`、命令块淡色底纹、抗锯齿圆角边缘与文字边缘）统一调用 `ui::blend_ui(dst, color, a)`，通过标准 Porter-Duff `over` 方程在直通 alpha 上精确累积透明度。

```mermaid
flowchart TD
    Init["全量重建时:<br/>Renderer::back 在窗格区域填充 KEY | bg<br/>(0xFF_RRGGBB = 全透明)"] --> Kitty{"窗格存在或刚清空<br/>Kitty 图像?"}
    Kitty -- 是 --> KeyBand["gpu_paint_pane 对脏行调用 key_band()<br/>重填 KEY | bg, 随后 blit 图像像素 (0x00RRGGBB)"]
    Kitty -- 否 --> CopyBack
    KeyBand --> CopyBack["copy_frame(ui_buf, back)<br/>再绘制 Chrome / BlocksUI / Overlays"]

    CopyBack --> BlendChoice{"绘制操作类型?"}
    BlendChoice -- "不透明填充 (fill_rect)" --> OpaquePx["写入 0x00RRGGBB<br/>(TT = 0 → alpha = 255)"]
    BlendChoice -- "半透明混合 (backdrop / shadow / tint / glyph)" --> BlendUI["ui::blend_ui(dst, c, a)<br/>若 dst>>24 == 0: 经典不透明混合<br/>否则直通 alpha 累积, 写回 (255 - out_a) << 24"]
    OpaquePx & BlendUI --> SyncUI["GpuCore::sync_ui(ui_buf, keyed=true)"]

    SyncUI --> FullCheck{"!ui_valid 或尺寸/keyed 变更?"}
    FullCheck -- 是 --> FullRect["脏矩形 = 全屏 (0, w, 0, h)<br/>刷新整份 ui_prev"]
    FullCheck -- 否 --> WholeCmp{"ui == ui_prev?<br/>(整片 SIMD memcmp 快路径)"}
    WholeCmp -- 相同 --> ZeroUp(["跳过上传 (0 字节)"])
    WholeCmp -- 不同 --> RowDiff["逐行 row_diff():<br/>32-u32 分块找首尾变更列 [x0, x1)"]
    RowDiff --> Merge["合并脏矩形:<br/>纵向间隔 <= 3 行则合并为同一矩形"]
    Merge --> Frag{"矩形数 > 12?"}
    Frag -- 是 --> BBox["合并为单个外接包围盒<br/>减少 write_texture 调用次数"]
    Frag -- 否 --> KeepRects["保持独立脏矩形列表"]
    FullRect & BBox & KeepRects --> Convert["逐脏矩形 convert_row():<br/>按 keyed 设 a = 0xFF - (px >> 24)<br/>重排为小端 RGBA8 字节并同步更新 ui_prev"]
    Convert --> TexWrite["queue.write_texture() 仅上传脏矩形到 ui_tex"]
```

---

## 5. 视觉特效系统（6 种特效与 CPU / GPU 路由）

[effects/mod.rs](../../src/effects/mod.rs) 定义了 6 种统一编号（`EffectKind` `#[repr(u32)]`，编号 `1..=6` 同时充当快捷键 `Ctrl+Shift+<n>` 与 WGSL `Params.effect` 分发 ID）的视觉风格，默认强度 `DEFAULT_INTENSITY = 0.6`：

| ID | `EffectKind` | 配置名 | 动画 | CPU 回退 | GPU WGSL (`FX_WGSL`) 算法要点 |
|---:|---|---|:---:|:---:|---|
| 1 | `Crt` | `crt` | 静 | 支持 | 桶形曲率弯曲 + 水平色差（CA）+ 正弦扫描线 + 暗角（Vignette）；CPU 版采用整数扫描线 + 按 `(width, intensity_bits)` 记忆化的 `vx` 暗角查找表 |
| 2 | `Glitch` | `glitch` | 突发 | 仅 GPU | 以 `GLITCH_SLOT_SECS = 0.2` s 为时间槽，按 `hash_u32(slot) % 100 < 12`（12% 占空比）触发水平切片错位 + RGB 分离 + 强调色闪光 |
| 3 | `Neon` | `neon` | 静 | 仅 GPU | 3 环 × 8 方向共 24 次采样，对高于阈值 `0.35` 的亮文本做线性辉光叠加 |
| 4 | `Matrix` | `matrix` | 持续 | 仅 GPU | 在 `11×20` 像素伪字符格上生成下落雨滴，并用 `distance(base, lin3(P.bg))` 计算 `bgness` 掩码，**只在接近背景处绘制雨滴，确保前景文字永远清晰居上** |
| 5 | `Amber` | `amber` | 静 | 支持 | 将亮度（`luma`）映射到单色琥珀磷光 `(1.0, 0.45, 0.0)` 并按 `0.35 + 0.65 * k` 混回原色 |
| 6 | `Hologram` | `hologram` | 持续 | 支持 | 青色着色 `(0.05, 0.85, 1.0)` + 周期 `1/0.22 ≈ 4.55 s` 高斯扫描波（带微弱水平扭曲）+ 24 Hz 随机微闪 |

```mermaid
flowchart TD
    Cfg["配置 / 快捷键选择 EffectKind<br/>(intensity 限幅 0.0..=1.0)"] --> State["ShaderPipeline 状态"]
    State --> CheckGpu{"gpu_active == true?"}

    CheckGpu -- "是 (wgpu 管线激活)" --> CpuNoop["Renderer 内 ShaderPipeline::apply()<br/>直接 no-op (不碰 CPU 缓冲, 保护脏区)"]
    CpuNoop --> GpuPass["GpuCore::render() 选用 fx_pipeline<br/>注入 FxUniforms (64 B) 执行 FX_WGSL<br/>支持全部 6 种特效"]

    CheckGpu -- "否 (CPU softbuffer 模式)" --> CpuCap{"kind.cpu_capable()?<br/>(Crt / Amber / Hologram)"}
    CpuCap -- 是 --> RunCpu["在 copy_frame 后的瞬态输出缓冲<br/>原地执行整数特效<br/>(self.back 保持未着色!)"]
    CpuCap -- 否 --> SkipWarn["Glitch / Neon / Matrix 跳过<br/>仅首次 log::info 提示需 --features gpu"]

    State --> Anim{"事件循环调度:<br/>ShaderPipeline::animating(time)?"}
    Anim --> SupCheck{"supports(kind)?"}
    SupCheck -- 否 --> Idle["不持续重绘 (0 轮询)"]
    SupCheck -- 是 --> KindAnim{"EffectKind 类型"}
    KindAnim -- "Crt / Neon / Amber" --> Idle
    KindAnim -- "Matrix / Hologram" --> Fps60["持续 60 FPS 重绘"]
    KindAnim -- "Glitch" --> Burst{"glitch_burst(t) || glitch_burst(t - 0.1)?<br/>(与 WGSL hash_u 比特一致)"}
    Burst -- "突发窗口内 (~12%)" --> Fps60
    Burst -- "静默槽内" --> Idle
```

**两个巧妙的架构设计**：
1. **特效绝不污染 `self.back`**：无论 GPU 还是 CPU 路径，特效都作用于最终呈现前的瞬态输出，持久化后备缓冲 `self.back` 始终保存未着色像素，保证开启 CRT/Amber/Hologram 后行哈希脏区跟踪依然 100% 有效。
2. **CPU/GPU 共享比特级确定性哈希**：`effects::hash_u32` 与 `FX_WGSL` 中的 `hash_u` 使用完全相同的乘法常量（`0x7feb352d`、`0x846ca68b`），并有单元测试 `glitch_schedule_matches_cpu_constants` 锁死一致性；事件循环据此在 Glitch 静默期间（约 88% 时间）彻底停帧省电，只在突发窗口（及其后 0.1 s 恢复帧）才唤醒重绘。

---

## 6. Warp 风格命令块 UI（`blocks_ui/`）

基于 Shell Integration（OSC 133 `A/B/C/D`）记录的 `terminal.blocks`，[blocks_ui/](../../src/blocks_ui/mod.rs) 提供了左侧状态槽条、命令头耗时/退出码 Chip、失败红底纹、折叠/展开长输出、选中块与悬浮快捷工具栏。

其架构最核心的解耦原则是**“视图折叠进模型，视觉装饰走叠加层”**：
- **折叠视图与视觉滚动条映射（[view.rs](../../src/blocks_ui/view.rs)）**：当存在已结束且处于 `collapsed` 状态的命令块时，`folded_view(terminal)` 调用纯函数 `build_view(total, rows, scroll_offset, &folds)`，从当前视口底端 `total - scroll_offset` **自底向上**回溯构造 `Vec<ViewRow>`——遇到被折叠块的输出区间 `start..=end`，将其原子性地压缩为单行 `ViewRow::Folded { block, start, hidden }`（渲染为斜体淡色占位符 `▸ N lines hidden`），并在视口顶部多拉入若干更早的历史行填满窗格。**因为底部锚点不动，折叠历史块绝不会导致正在输入的实时光标跳动。** 同时，覆盖滚动条与鼠标拖拽/轨道翻页统一走 `visual_total_rows`、`raw_to_visual_offset` 与 `visual_to_raw_offset` 视觉行换算，避免折叠上万行输出后滑块高度失真或拖动跳变。
- **纯输出缓冲叠加层（[draw.rs](../../src/blocks_ui/draw.rs)）**：所有槽条、分隔线、Tint 淡底、Chip 与悬浮工具栏都在 `render_tabbed_with_cmd` 之后画在瞬态输出缓冲上，绝不写入 `self.back`。对于左边缘窗格，`gutter_room` 将 3 px（随 DPI 缩放）槽条居中画在窗口左内边距里；对于右侧分屏窗格，`gutter_room` 返回 `0` 使槽条紧贴 `rect.x`，彻底避开分屏拖拽热区（`divider_hit_tolerance`），确保右侧分屏槽条可点击。
- **HiDPI 单一几何真源与防劫持键盘决策（[mod.rs](../../src/blocks_ui/mod.rs)）**：绘制、鼠标悬停、点击命中测试、选区与搜索全部共用 `pane_geom` / `pane_view` / `spans_of` / `toolbar_layout_scaled`（按 `effective_scale` 留足右侧 HiDPI 覆盖滚动条避让宽度）。对于选中块，`decide_selected_key` 严格规定只有带主修饰键的组合（如 macOS `Cmd+Enter` 重跑、`Cmd+C` 复制输出、`Cmd+Shift+C` 复制命令）或 `Esc` 才会被消费；任何裸打字键（字母、回车、空格、退格）都会返回 `SelectedKeyDecision::DeselectAndPass`，立即取消块选中并把按键透传给 Shell，杜绝误触重跑命令的危险。

```mermaid
flowchart LR
    subgraph Model["Terminal 数据源"]
        Grid["scrollback ++ grid"]
        OSC["terminal.blocks<br/>(OSC 133 CommandBlock 列表)"]
    end

    subgraph View["纯函数视图层 (blocks_ui/view.rs)"]
        Folds["folds_of()<br/>提取已结束且 collapsed 的互不相交区间"]
        Build["build_view() 自底向上回溯<br/>产出 Vec ViewRow (Line | Folded)"]
        Spans["spans_of()<br/>连续视图行按 block 聚合为 Span"]
        TB["toolbar_layout_scaled()<br/>计算 5 按钮像素热区并避让 HiDPI 滚动条<br/>(CopyCmd/CopyOutput/AskAi/Rerun/Collapse)"]
        Folds --> Build --> Spans --> TB
    end

    subgraph RenderPath["渲染管线消费"]
        Core["Renderer::render_pane_core<br/>通过 folded_view() 拿占位行与真实行"]
        Draw["blocks_ui::draw::draw()<br/>在瞬态输出缓冲叠加绘制:<br/>1. 失败/选中/悬停 Tint + 分隔线<br/>2. 左侧槽条 (运行中 125ms 脉冲)<br/>3. 右侧耗时/退出码 Chip<br/>4. 选中提示条 / 悬浮工具栏"]
    end

    subgraph InputPath["交互与命中测试 (blocks_ui/mod.rs)"]
        Hit["hit_test()<br/>检查非模态 + 非鼠标捕获模式<br/>共享 span_at_y() 与 toolbar.button_at()"]
        Key["on_key() → decide_selected_key()<br/>修饰键触发动作 / 裸输入立即 DeselectAndPass"]
    end

    Grid --> Build
    OSC --> Folds
    Build --> Core
    Spans --> Draw
    TB --> Draw
    Spans --> Hit
    TB --> Hit
    Core --> Draw
```

---

## 7. 窗口区域布局、UI 体系与覆盖层 Z-Order

### 7.1 窗口几何区域划分

整个 OS 窗口的像素区域由 [src/app/mod.rs](../../src/app/mod.rs) 的 `chrome_area_for(w, h)` 与 `content_area_for(w, h)` 作为**唯一真源**统一划分，渲染、鼠标命中测试、选区、IME 定位以及无头截图全部遵循同一套切分公式：
- **顶部标签栏**：高度 `tab_bar_height() = cell_height + round(16 * scale_factor)`。宽度超过 `MIN_TAB_COLS = 12` 单元格阈值时，[tabbar.rs](../../src/ui/tabbar.rs) 的 `layout_scrolled_with_reserve`（由 `tabs::mcp_reserve_px` 统一供给渲染、点击命中、横向滚动与双击重命名）自动在右侧为 MCP 连接指示胶囊预留空间，在左右溢出端按需显示 `‹` / `›` 滚动箭头，且不留死空白。
- **底部 HUD 仪表盘**：开启时占用 `hud_h = cell_height * 3 + 20`。
- **左侧 Mission Control Dock**：`agents::runtime::dock_w(app, w)`（内嵌浏览器开启时自动让位隐藏）。
- **右侧停靠区**：最右侧可停靠 AI Chat 侧栏（`chat.dock_w(w)`），其左侧可并列内嵌浏览器（`BrowserLayout` 占据剩余区域右半，左侧 `terminal_w` 归终端）。
- **中心终端内容区**：`chrome_area` 经 `Padding::from_logical(window_padding_x, window_padding_y, balance, scale_factor).apply(...)` 收缩并可选居中对齐单元格整数倍后得到 `content_area`，再由 `WindowManager::pane_layouts(content_area)` 递归切分 `PaneNode` 二叉树并扣减分屏分割线 `BORDER`。

```mermaid
flowchart TD
    Win["OS 窗口物理像素 (w × h)"] --> Top["顶部: TabBar (y: 0..tbh)<br/>左溢出 ‹ | 均分标签 + 悬停关闭 × | 右溢出 › | + 按钮 | 右侧 MCP 胶囊"]
    Win --> Mid["中部主体 (y: tbh .. h - hud_h)"]
    Win --> Bot["底部 (可选): HUD 仪表盘<br/>高度 = cell_height × 3 + 20"]

    Mid --> LeftDock["左侧 (可选): Agents Mission Control Dock<br/>宽度 = dock_w (浏览器打开时隐藏)"]
    Mid --> Center["中心: chrome_area → Padding → content_area"]
    Mid --> RightBrowser["右侧 (可选): 内嵌浏览器 Chrome + 原生 WebView"]
    Mid --> RightChat["最右 (可选): AI Chat 停靠侧栏 (chat.dock_w)"]

    Center --> Splits["PaneNode 分屏二叉树<br/>含分屏分割线 (BORDER) · 失焦窗格 28% 暗化<br/>· 窗格内叠加滚动条 · 左/内侧命令块槽条"]
```

### 7.2 统一设计系统（`ui/kit/`）与独立组件（`ui/`）

为了彻底消除 30+ 弹窗配色割裂与亮/暗主题可读性问题，[src/ui/kit/](../../src/ui/kit/mod.rs) 构建了纯 Rust 零外部依赖的 UI Kit：
- **主题派生与 WCAG 对比度强制保证（[tokens.rs](../../src/ui/kit/tokens.rs)）**：`Tokens::new` / `Tokens::with_scale` 根据背景相对亮度 `luminance(theme.bg) < 0.4` 判定暗/亮模式，自动生成 4 级表面色（`bg` / `field` / `surface` / `surface_alt` / `elevated`）。所有前景文字经 `ensure_contrast(fg, surface, 7.0)` 迭代推向纯白/纯黑直至满足 WCAG AAA（7.0）；次级文字满足 3.6；强调色（取 `theme.cursor`，若色度 `chroma < 24` 则回退至色板蓝/青）满足 3.2；语义色 `danger`/`warning`/`success` 满足 AA（4.5）。
- **抗锯齿 SDF 与透明兼容绘制（[draw.rs](../../src/ui/kit/draw.rs) & [primitives.rs](../../src/ui/primitives.rs)）**：`fill_rrect_ex`、`stroke_rrect` 和 `shadow` 均基于精确圆角矩形有符号距离场 `rr_sdf`，阴影绘制自动跳过面板核心区避免无用计算；所有半透明像素（包括 `tabbar::draw_text` 与 `ui::dim_backdrop`）统一经 `ui::blend_ui`（内部钳制 `alpha <= 255`）处理，100% 兼容 GPU UI 层的 `KEY` 透明通道。
- **典型核心 UI 模块**：
  - **Toast 管理器（[toast.rs](../../src/ui/toast.rs)）**：`DEFAULT_TOAST_TTL = 2400ms`，按 `ToastSeverity` 优先级（`Info(0) < Success(1) < Warning(2) < Danger(3)`）防覆盖——高危安全警告在未过期前不会被普通 Info/Success 冲掉，低优先级消息暂存在 `pending` 槽，前一条过期后自动顶上，且 `tick()` 返回精确的 `next_deadline` 供事件循环零轮询休眠。
  - **队列确认弹窗（[confirm.rs](../../src/ui/confirm.rs)）**：封装 `VecDeque<ConfirmRequest>` 覆盖 12 种关键审批（AI 云端同意、多行粘贴防护、SSH 主机密钥信任、MCP 命令执行审批、Git 回滚、关闭活跃窗口/标签/窗格等），同动作（如连按 `Cmd+Q` 或重复关窗请求）自动去重避免队列叠罗汉，且内置 **`ENTER_GUARD = 400ms`** 防护：弹窗刚出现 400 ms 内忽略 `Enter` 与数字快捷键，避免用户正在终端敲回车时误同意危险操作。
  - **偏好设置面板（[preferences.rs](../../src/ui/preferences.rs)）**：渲染时将计算出的标签页与行按钮几何缓存进 `RefCell<PrefsLayout>`，使鼠标悬停/点击命中与渲染像素绝对一致；打开时通过 `sync_from_config` 与实时配置、快捷键表和当前渲染器名同步。
  - **原生菜单栏（[menubar.rs](../../src/ui/menubar.rs)）**：基于 `muda` 构建平台原生菜单，并在 `set_gpu_effects(bool)` 时动态置灰 CPU 模式下不可用的特效菜单项；菜单点击回调经 `mpsc` 通道发送并调用 `wake::wake()` 唤醒主循环。

### 7.3 覆盖层绘制 Z-Order 与输入拦截分层

渲染顺序（[lifecycle.rs](../../src/app/lifecycle.rs) `paint_frame_into_buffer`）与输入拦截顺序（[overlays.rs](../../src/app/overlays.rs) `OverlayLayer`）严格对齐（`FullOverlay` 通过 `overlays::active_modal(app)` 单路派发确保同一帧最多绘制一个主覆盖层，越晚绘制视觉越靠前，输入拦截越优先）：

```mermaid
flowchart TB
    L6["Layer 6 (最顶层 · 严格阻塞模态)<br/>ConfirmModal > ExecPreview<br/>(不可点暗幕关闭 · 阻塞菜单栏 · 位于 Toast 之上)"]
    L5["Layer 5 (顶层反馈层)<br/>blocks_ui.toasts (ToastManager 底部居中提示)<br/>始终位于全部工具面板与菜单之上, 永不被遮挡"]
    L4["Layer 4 (瞬态浮层 · TransientPopover)<br/>TabContextMenu · ContextMenu · TabRename 内联框<br/>异步进度 Spinner Toast · 拖拽文件 Drop Overlay"]
    L3["Layer 3 (互斥全覆盖面板 · active_modal 单路绘制 + SshDialog/WebViewDialog)<br/>History · UiGallery · ObserverSummary · Welcome · TutorialPicker<br/>CommandPalette · WebViewDialog · SshDialog · Preferences<br/>Teaching · ErrorNotif · Regex · Port · SysInfo · PolicyLog · MCP<br/>Workflow · Review · ProcTree · NetMon · Docker · Heatmap · CI/CD · Git · Files · Compare · Search"]
    L2["Layer 2 (停靠区与交互浮条)<br/>Browser Chrome · AI Chat Sidebar · Autocomplete Popup · 底部 HUD<br/>Inline AI (Cmd+K Popover / Fix Bar / NL Ghost) · 终端 IME 预编辑条"]
    L1["Layer 1 (窗格级语义叠加层)<br/>Agents Mission Control (Dock / 标签徽章 / 琥珀等待边框)<br/>Change Review 窗格右下摘要 Chip · blocks_ui (槽条 / Chip / 悬浮工具栏)"]
    L0["Layer 0 (基础渲染层)<br/>render_tabbed_with_cmd: 终端内容 + TabBar + 回滚胶囊 [offset/total]<br/>+ 失焦窗格暗化 (28%) + 分屏分割线 + 覆盖滚动条 + CPU 特效"]

    L6 --> L5 --> L4 --> L3 --> L2 --> L1 --> L0
```

> **设计要点**：`ToastManager` 被刻意安排在 Layer 5（所有普通面板/右键菜单之上，但严格位于 `ConfirmModal` / `ExecPreview` 之下）。如此一来，在偏好设置里保存配置或复制文本时，Toast 反馈清晰可见；而当高危确认弹窗弹出时，Toast 不会干扰模态按钮。

---

## 8. 无头截图管线（`screenshot/`）

执行 `rift --screenshot <scene|all> --out <dir> [--width 1600] [--height 1000] [--theme rift-neon] [--font-size 24]` 时，[src/screenshot/](../../src/screenshot/mod.rs) 无需任何 OS 窗口、无需启动真实 Shell、无需录屏权限即可生成 26 个产品宣传与回归测试场景的高清 PNG（CLI 入口对 `--font-size`、`--width`、`--height` 均做有限性与下界校验，`Stage::new` 自动匹配 `2.0` Retina 缩放因子）。

它的核心价值在于**“不伪造 UI，直接复用真实代码路径”**：
- `Stage`（[scenes.rs](../../src/screenshot/scenes.rs)）镜像了 `App` 在 `redraw` 时读取的所有真实结构体（`WindowManager`、`Renderer`、`BlocksUi`、`InlineAi`、`ChatUi`、`AgentRegistry`、`Preferences`、`CommandPalette`、`ExecPreview`、`Hud`、`ToastManager` 等）。
- 每个场景脚本用 [shell.rs](../../src/screenshot/shell.rs) 构造带 ANSI SGR 与 OSC 133 序列的字节流，喂给真实的 `Pane::scripted` VT 解析器。
- `Stage::render()` 按照与 `app::lifecycle::redraw` 完全一致的图层顺序依次调用 `render_tabbed_with_cmd`、`blocks_ui::draw`、各停靠栏、面板、Toast 与弹窗，输出 `0x00RRGGBB` 应用帧缓冲。
- 对于带视觉特效的场景（如 `effects-crt`），`Stage::render_final()` 在启用 `gpu` 特性时优先调用 `gpu::render_offscreen`（基于 `OffscreenGpu` 的真实 `FX_WGSL` 着色器 + `read_pixels()` 回读）；若 CI 环境无可用 GPU 适配器，则自动降级回 CPU `ShaderPipeline::apply`。
- 最后，[frame.rs](../../src/screenshot/frame.rs) 用 `FrameGeom` 为应用缓冲套上仅截图专用的装饰（主题色径向渐变 + 抖动防色带背景、SDF 软阴影、macOS 圆角标题栏与红黄绿三色交通灯、`PropFont` 系统无衬线标题文字并按合成粗体精确居中），并由手写的零依赖 [png.rs](../../src/screenshot/png.rs)（RGBA8 + 每行 Sub 滤波器 + `flate2` zlib 压缩）写出最终 PNG 文件。

```mermaid
flowchart LR
    CLI(["rift --screenshot scene --out dir"]) --> Parse["parse() 参数校验<br/>默认 1600×1000 · rift-neon · 24px"]
    Parse --> StageInit["Stage::new(aw, ah, font, font_px * spec.font_mul)<br/>Pane::scripted + 真实 VT 解析器喂入脚本"]
    StageInit --> RenderApp["Stage::render()<br/>复用真实渲染路径:<br/>render_tabbed_with_cmd → blocks_ui → inline_ai<br/>→ HUD → Agents → Chat → Browser → Overlays → Toast → ExecPreview"]
    RenderApp --> FxCheck{"有激活特效且<br/>编译含 gpu 特性?"}
    FxCheck -- 是 --> OffGpu["gpu::render_offscreen()<br/>OffscreenGpu 跑真实 FX_WGSL → read_pixels()"]
    OffGpu -- "无显卡报错" --> CpuFx["降级: shader.set_gpu_active(false)<br/>重跑 Stage::render() 走 CPU 特效"]
    FxCheck -- 否 --> Compose
    OffGpu -- 成功 --> Compose
    CpuFx --> Compose["frame::compose()<br/>主题渐变背景(含 dither) + SDF 软阴影<br/>+ macOS 圆角窗框/交通灯/PropFont 标题"]
    Compose --> Png["png::encode_rgba()<br/>8-bit RGBA + Per-row Sub Filter + flate2"]
    Png --> Disk[("输出 dir/scene.png")]
```

---

## 9. 关键不变量与易错点

1. **禁止向 `Renderer::back` 写入任何瞬态视觉元素**：回滚胶囊 `[offset/total]`、分屏失焦暗化（`dim_unfocused_panes`）、分屏边框、覆盖滚动条、命令块装饰（`blocks_ui::draw`）以及 CPU 特效都**只能画在 `copy_frame` 之后的瞬态输出缓冲上**。若误画进 `self.back`，失焦暗化会逐帧叠加变黑，且 GPU 路径在回滚归零或关闭覆盖层后会产生永久幽灵残留。
2. **所有读取目标像素做半透明混合的 UI 代码必须走 `ui::blend_ui`**：在 GPU 模式下，终端区域的 UI 缓冲像素携带 `KEY = 0xFF00_0000`。若新代码（包括 `dim_backdrop` 或文字抗锯齿）直接对 `buffer[idx]` 做不透明混合而忽略 `dst >> 24 != 0`，会把透明像素误当成不透明黑色混合，导致 GPU 终端文字被一块不透明黑框彻底遮死。
3. **修改 `ui_buf` 状态必须与 `has_dynamic_ui`、`chrome_sig` 和 `ui_dirty` 同步**：若新增一个画在 `ui_buf` 上的动态元素（例如角落徽章或动画条）却忘记把它加入 `lifecycle.rs::has_dynamic_ui`（或 `compute_frame_sigs` 的 `chrome_sig`），GPU 终端独占快路径 `render_terminal_only` 会跳过 UI 渲染与上传，导致该元素冻结或无法消失。
4. **GPU Surface 非 `Presented` 时必须区分 `Reconfigured` 与 `Unavailable`**：`Outdated`/`Lost`（`Reconfigured`）恢复 `mark_ui_dirty()` 并立即 `request_redraw()`；`Timeout`/`Occluded`（`Unavailable`）恢复 `mark_ui_dirty()` 并调用 `sched.note_unavailable()` 退避 250 ms，既防幽灵弹窗又防遮挡态 100% CPU 空转。
5. **`FX_WGSL` / `TEXT_WGSL` 结构体布局必须与 Rust `#[repr(C)]` 字节级精确对齐**：`Inst` 固定 28 字节、`FxUniforms`（`Params`）固定 64 字节（且由 `gpu.rs` 单元测试用 `naga` 静态校验）。修改任意字段顺序或类型未同步更新 WGSL 会导致静默花屏或 wgpu 校验错误。
6. **GPU 与 CPU 必须保持跨后端 Gamma 空间混合一致**：`term_tex` 与 `ui_tex` 必须直接声明为 `Rgba8Unorm`（`view_formats: &[]`，兼容无视图重解释能力的 Linux OpenGL/GLES 后端），且 `TEXT_WGSL` 字形覆盖率阈值（`250.0 / 255.0`）须与 CPU `build_tile`（`>= 250`）一致。
7. **图集页在当帧内永不可淘汰，且溢出必须有界同步重建**：`Atlas::evict_lru_page` 严格过滤 `p.last_used < self.frame`，滚屏复用行实例时（`shift_pane_rows`）必须同步调用 `atlas.touch_page()` 续期；超出单页尺寸的字形必须由 `Atlas::fits_page` 拦截；`take_stale` 必须用无短路按位或排空全部标志。
8. **命令块几何与滚动条必须严格使用视图坐标系**：一旦有折叠块，终端屏幕行与绝对行号不再是线性平移。选区、搜索高亮、链接悬停、点击命中以及覆盖滚动条（`visual_total_rows` / `raw_to_visual_offset` / `visual_to_raw_offset`）都必须经 `blocks_ui::view` 映射，禁止直接用裸 `scroll_offset`。
9. **Kitty 图像清除或上滚回滚必须同步触发整窗格 `key_band` 清理**：因为 Kitty 图像像素被 blit 到 GPU 的 CPU UI 层中（`0x00RRGGBB`），一旦当前帧图像不可见（删除图片或用户上滚进入回滚历史 `scroll_offset > 0`），只要 `had_gpu_images` 上一帧为 `true`，就必须对整块窗格全部可见行执行 `key_band` 重新填回 `KEY | bg`，彻底杜绝回滚时旧图片悬浮在历史文本上的残影。
10. **模态确认必须保留去重与 `ENTER_GUARD` 防误触**：通过 `ConfirmModal` 弹出的任何危险操作确认自动享有同类去重与 400 ms `Enter`/数字键保护；不要绕过 `ConfirmModal` 自写无延迟回车确认弹窗。

---

## 10. 扩展指南

### 10.1 如何新增一种视觉特效

1. **注册枚举与元数据**（[src/effects/mod.rs](../../src/effects/mod.rs)）：
   - 在 `EffectKind` 增加新变体并赋予连续整数 ID（如 `Vapor = 7`），加入 `EffectKind::ALL`。
   - 更新 `name()`、`label()`、`from_name()`、`cpu_capable()`（决定是否提供 CPU 版本）与 `animated()`（决定是否驱动 60 FPS 帧循环；若有间歇突发节奏，参考 `Glitch` 在 `ShaderPipeline::animating()` 中添加与 WGSL 一致的调度函数）。
2. **编写 GPU WGSL 着色器**（[src/renderer/gpu.rs](../../src/renderer/gpu.rs)）：
   - 在 `FX_WGSL` 中新增 `fn fx_vapor(uv: vec2<f32>, k: f32) -> vec3<f32>`；所有场景采样必须调用 `tex(uv)`（内部使用 `textureSampleLevel` 避免非一致控制流下的纹理导数错误），在**线性色彩空间**计算特效后返回线性 `vec3<f32>`。
   - 在 `FX_WGSL::fs_main` 的 `switch P.effect` 增加 `case 7u:` 分支（单元测试 `every_effect_id_has_a_shader_case` 与 `fx_shader_parses_and_validates` 会自动校验覆盖与 WGSL 合法性）。
3. **（可选）编写 CPU 回退实现**（[src/effects/mod.rs](../../src/effects/mod.rs)）：
   - 在 `ShaderPipeline::apply` 的 `match kind` 中增加分支；注意保持输出像素高字节为 `0x00`（不污染透明位），尽量使用定点数整数运算并按需缓存按行/按列查找表。
4. **接入菜单栏、配置与命令面板**：
   - 在 [src/ui/menubar.rs](../../src/ui/menubar.rs) 增加 `MenuAction` 与菜单项并注册进 `fx_items`（确保无 GPU 时自动置灰）；在快捷键/命令面板中绑定对应动作即可生效。

### 10.2 如何新增一个 UI Kit 覆盖层 / 模态面板

1. **使用 `ui/kit` 编写独立渲染组件**（推荐放于 `src/ui/` 或 `src/tools/`）：
   - 遵循标准模板：
     ```rust
     let tk = crate::ui::kit::Tokens::new(theme, font.cell_width, font.cell_height);
     let mut cx = crate::ui::kit::Ctx::new(buffer, width, height, font, &tk);
     cx.backdrop(tk.backdrop);
     let rect = cx.centered(65, 760, 70);
     let body = cx.panel(rect, &PanelSpec::new("My Overlay").sub("subtitle").hints(&[("↑↓", "select"), ("Enter", "apply")]));
     ```
   - 严禁硬编码 RGB 颜色；统一使用 `tk.surface` / `tk.text` / `tk.accent` / `Tone::*`，并自动获得亮/暗主题 WCAG 对比度与 GPU 透明通道兼容。若需鼠标命中测试，参考 `Preferences` 将本次 `render` 算出的 `Rect` 存入布局缓存。
2. **注册到统一覆盖层栈**（[src/app/overlays.rs](../../src/app/overlays.rs)）：
   - 在 `OverlayId` 添加新变体，并在 `OverlayId::layer()` 归类到 `BlockingModal`、`FullOverlay` 或 `TransientPopover`。
   - 接入 `active_modal` / `any_modal_open` / `close_active_modals` 以及键盘、鼠标、滚轮拦截分发函数；若包含文本输入框，需同时在 `lifecycle.rs::paint_frame_into_buffer` 中将可见态加入 `ime_owned_by_ui` 并调用 `super::ime::set_cursor_area` / `render_preedit_clipped` 定位系统输入法候选框。
3. **接入帧渲染与 GPU 脏区守卫**（[src/app/lifecycle.rs](../../src/app/lifecycle.rs)）：
   - 在 `paint_frame_into_buffer` 对应 Z-Order 层级调用新组件的 `render()`（普通面板放在 Toast 之前；严格阻塞确认框放在 Toast 之后）。
   - 若它不是通过 `any_modal_open` 覆盖的常驻/浮动 UI，务必同时将其可见条件加入 `has_dynamic_ui()` 与 `ui_bypasses_sync_hold()`，防止被 GPU 零上传快路径或 DEC 2026 同步锁跳过。
4. **（可选）注册无头截图场景**（[src/screenshot/scenes.rs](../../src/screenshot/scenes.rs)）：
   - 在 `Stage` 挂入组件状态，于 `Stage::render()` 同 Z-Order 处绘制，并在 `NAMES` / `spec()` 中添加场景构建函数，即可通过 `rift --screenshot <name> --out /tmp/shots` 脱离窗口直接预览和做视觉回归。
