# 可行性探查报告（先行证据）

探查对象：`core/`（Rust 内核）+ `ui/`（Qt/QML 外壳）。下文路径均相对仓库根目录。
探查结论：**两个卡点均成立**，因此按用户要求继续完成了业务实现；下文给出每条判断的源码证据、复现命令与实测产物。

> 判定标准（用户原始要求）
> 1. 是否存在**无 Qt** 的 headless `init → 建会话 → 提交命令 → 获取结果/导出` 链路；
> 2. `stroke` 是否接受**压感点坐标序列**并支持**程序化批量执行**，而非仅接收实时输入事件。

---

## 1. 无 Qt 的 headless 链路

**结论：成立。** 内核把"文档"做成了纯 Rust 的可变对象，绘制命令是 `&mut Document` 的方法调用，
不存在 UI 会话、事件循环、渲染窗口或设备句柄的强绑定。Qt 只存在于 `ui/`，内核 crate 的
`Cargo.toml` 里没有任何 Qt 依赖。

### 1.1 内核自我声明

`core/crates/paint-core/src/lib.rs:1`

```rust
//! UI-independent document model. All mutation requires exclusive access.
//! Pixels are linear premultiplied RGBA32F; display conversion is external.
```

`core/crates/paint-ffi/src/lib.rs:2`

```rust
//! All synchronous exports are worker-thread-only; no Qt or plugin runtime dependencies.
```

另有两处注释把"不碰 Qt"写成了硬约束：
`paint-core/src/history/history_storage.rs:1`（"never touches Qt"）、
`paint-io/src/brushes/settings/brush_smoothing.rs:1`（"No Qt or serialization in the kernel"）。

### 1.2 init：创建文档不需要会话对象

| 能力 | 位置 |
| --- | --- |
| `Document::new(width, height)` | `paint-core/src/document/mod.rs:738` |
| `Document::with_storage(w, h, options, storage)` | `paint-core/src/document/mod.rs:750` |
| `Document::with_options` → 默认 `ScratchSpace::system()` | `paint-core/src/document/mod.rs:742` |

`with_storage` 内部只构造 `PagePool`、`Vec<Layer>`、`History`，并返回 `Ok(Self { .. })`；
没有任何 `QApplication`/`QGuiApplication`/`QQuickWindow` 之类的初始化。
（`grep -rn "QApplication\|QGuiApplication\|QQmlApplicationEngine" DrawVerse/core` 无命中。）

### 1.3 提交命令：直接方法调用，无消息泵

| 命令 | 位置 |
| --- | --- |
| `add_layer` / `set_layer_appearance` / `set_layer_clipping` / `add_mask` | `paint-core/src/document/mod.rs:1103`、`:1201`、`document/groups.rs:348`、`document/groups.rs:628` |
| `begin_brush_stroke` / `stroke_to` / `end_stroke` | `document/mod.rs:1334`、`:1512`、`:1905` |
| `bucket_fill` | `document/tools/bucket.rs:62` |
| `select_wand` | `document/tools/wand.rs:29` |
| `begin_transform_layers` / `update_transform` / `commit_transform` | `document/transform.rs:563`、`:735`、`:1221` |
| `begin_liquify` / `liquify_dab` / `commit_liquify` | `document/tools/liquify.rs:206`、`:566`、`:270` |
| `snapshot()` | `document/mod.rs:945` |

这些方法全部是同步 `Result<_, paint_core::Error>`，可在任意线程/无窗口进程中调用。
`paint-ffi` 里确有 actor/"session"封装（`paint-ffi/src/engine/session.rs`），但那是**C ABI 的可选包装**，
Rust 侧并不需要它——本桥接器直接依赖 Rust crate，因此连那层 actor 都跳过了。

### 1.4 导出：`paint-io` 原子落盘

`paint-io/src/lib.rs:185`

```rust
pub fn save(
    path: &Path,
    snapshot: &DocumentSnapshot,
    active: u64,
    options: ExportOptions,
    token: &CancellationToken,
) -> Result<()>
```

内部流程：`tempfile::Builder::new().prefix(".drawverse-").tempfile_in(parent)` → 编码 →
`flush` → `sync_all` → `temporary.persist(path)`（注释原文："Persist is the commit point."）。
支持的容器由 `Format` 枚举给出（`paint-io/src/lib.rs:58`）：`Png / Jpeg / WebP / OpenRaster`——
正好对应要求的 png/jpeg/webp/ora，本桥接器未自造格式枚举。

### 1.5 运行期实证：进程内没有任何 Qt 模块

自检产物生成时抓取常驻进程的已加载模块：

```
loaded_modules=10
qt_modules=
mcp-server-for-drawverse.exe  bcryptprimitives.dll  kernel32.dll  KERNELBASE.dll
ntdll.dll  RPCRT4.dll  tsbx.dll  ucrtbase.dll  USERENV.dll  WS2_32.dll
```

10 个模块，`qt_modules` 为空。依赖图同样干净：

```
$ cargo tree --depth 1
mcp-server-for-drawverse v0.1.0
├── paint-core / paint-ffi / paint-io / paint-ops / paint-render / paint-storage / paint-task
├── serde v1.0.229
└── serde_json v1.0.154
[dev-dependencies] image v0.25.8, tempfile v3.27.0

$ cargo tree | grep -iE "qt|qml|wgpu|ash|vk"   # 无命中
```

并且 `paint-ffi` 以 `default-features = false` 引入，`gpu` feature 关闭，因此 `wgpu` 完全不在图中，
运行时不会初始化任何图形后端。

---

## 2. 压感点序列 + 程序化批量执行

**结论：成立。**

### 2.1 输入点自带完整压感通道

`paint-core/src/brushes/model/brush.rs:24`

```rust
pub struct InputPoint {
    pub x: f64,
    pub y: f64,
    pub pressure: f32,
    pub tilt_x: f32,
    pub tilt_y: f32,
    pub rotation: f32,
    pub tangential_pressure: f32,
    pub buttons: u32,
    pub capabilities: u32,
    pub tool: Tool,
    pub timestamp_ns: u64,
}
```

`InputPoint::new(x, y, pressure)` 只需三个参数即可构造；`validate()` 只检查有限性与范围
（`|x|,|y| <= 2e6`，pressure 0..1，tilt ±90，rotation ±360，tangential ±1），**不要求**时间戳来自真实设备。
坐标注释明确写着 "document pixel coordinates, independent of device DPI"。

### 2.2 批量下发的确切形态

```rust
doc.begin_brush_stroke(definition, first_point)?;   // 首点同时作为 stroke 起点
for p in rest { doc.stroke_to(p)?; }                // 逐点推进，内部做插值/间距/动态
let changed: bool = doc.end_stroke()?;              // 一次性提交为一条历史命令
```

- 时间戳只用于速度动态与喷枪间隔；`stroke_to` 不做单调性校验（只有 `airbrush_tick` 要求单调，
  本桥接器用固定的 8 ms/样本合成，天然单调）。
- 失败语义：`begin_*` 失败会 `restore_stroke`，`stroke_to` 失败后调用 `cancel_stroke` 可整体回滚，
  所以"一批点"是原子命令，不会留下半条笔迹。
- 湿笔刷走 `begin_configured_wet_brush_stroke(def, first, None)` + `end_wet_ink_stroke()`；
  双重湿笔刷走 `begin_configured_dual_wet_brush_stroke(...)`。两条路径本桥接器都已接。

### 2.3 实测产物

`cargo run --example pipeline`（512×512，4 个不同压感点 + 椭圆选区填充 + 仿射变换 + liquify）：

```json
{
  "png_bytes": 24046,
  "png_size": [512, 512],
  "non_white_pixels": 30359,
  "stroke_changed": true,
  "kernel_abi": "1.86"
}
```

导出图可见明显的压感渐细笔迹（起笔/收笔 taper），说明压感确实进入了笔刷程序，
而不是被当成恒定压力的折线。

---

## 3. 探查中发现的能力边界（不阻塞，但必须如实标注）

| # | 现象 | 证据 | 桥接器处理 |
| --- | --- | --- | --- |
| 1 | 内核只有**一个 per-dab alpha**（`Brush.opacity`），没有独立的 flow/累积通道 | `brushes/model/brush.rs:154` `pub struct Brush { radius, opacity, spacing, color, background_color, mode }` | `flow` 与 `opacity` 相乘后写入同一个通道，并在返回 `warnings` 里明说"无独立 flow" |
| 2 | 内核不存 DPI，导出器也不写 DPI | `grep -rn "dpi\|resolution" paint-core/src paint-io/src` 无命中 | `resolution` 作为桥接器元数据保存并回显，`persisted:false` |
| 3 | 非白色纯色底走 `bucket_fill`，受全局扫描预算限制 | `document/tools/bucket.rs:5` `MAX_FILL_PIXELS = 4096 * 4096` | 超过 4096×4096 时拒绝并提示改用白色底；白色底走 O(1) 的 `initialize_white_background` |
| 4 | `PassThrough`(27) 仅允许组节点 | `contracts/ffi/abi.md:492` 稳定 ID 表 + `document/mod.rs:1201` 校验 | `add_layer`/`set_blend` 接受 0..26，27 返回 `UNSUPPORTED` 并说明原因 |
| 5 | ABR 一个文件常含多个预设，且可能"partial" | `paint-io/src/abr/abr_import.rs:32` `is_partial()`、`:169` `presets()` | 仅绑定第 1 个，`warnings` 里报数量与 partial 状态 |
| 6 | 克隆/合并等高级图层动作存在，但本批次工具未暴露 | `document/layer_actions.rs` | 不在本次契约内，未封装 |

**这些都不是"需要作者补的胶水"**：它们是内核的既有设计边界，桥接器已用显式 `warnings` /
错误码表达，不做伪造。若后续需要真正的独立 flow 通道或 DPI 持久化，那属于内核改动，
按用户要求**不得**由本 crate 私自修改。

---

## 4. 复现命令

```bash
# 依赖解析与编译
cargo build

# 端到端：create_document → load_brush → stroke → export，并解码校验像素
cargo run --example pipeline

# 参数校验 / 错误码 / 沙箱 / 四种格式落盘
cargo test

# 不接 MCP 客户端的一次性自检（输出 JSON）
cargo run -- --self-check

# 依赖图中是否混入 Qt / GPU
cargo tree | grep -iE "qt|qml|wgpu"
```

## 5. 结论

| 卡点 | 结论 | 处理 |
| --- | --- | --- |
| 1. 无 Qt headless 链路 | ✅ 成立 | 继续实现，直接依赖 Rust crate（连 C ABI 的 actor 层都不需要） |
| 2. 压感点序列 + 批量执行 | ✅ 成立 | 继续实现，`stroke` 接受 1..=100000 个压感点，一次一条历史命令 |

因此**不需要作者补充任何最小胶水代码**，业务实现按契约完成，见 `README.md` 与 `src/tools/`。
