# MCP_server_for_DrawVerse

DrawVerse 绘画内核的无界面 MCP Server（stdio transport）。它把内核 crate 作为库链接，
对外暴露一组工具：创建/导入文档、图层编辑与混合模式、笔刷加载、压感描边、选区与填充、
仿射变换、液化、撤销/重做、画布预览、参考图分析与描摹，以及 PNG / JPEG / WebP / ORA 导出。

- 独立 crate，与 `DrawVerse/` 检出目录同级，不修改内核与 UI 源码。
- 不依赖 Qt：不链接 Qt，不创建 QML 引擎，不初始化图形后端。`paint-ffi` 以
  `default-features = false` 引入（`gpu` 关闭），文档执行器固定为 `paint_ops::Cpu`。
- 所有文档修改都通过内核公开的 `paint_core::Document` API；本 crate 负责参数校验、
  枚举映射与文件落盘。

上游项目：[MoHanFox/DrawVerse](https://github.com/MoHanFox/DrawVerse)（内核 + Qt/QML 界面，
CC BY-NC-SA 4.0）。本仓库只提供桥接层，构建前需要该仓库的同级检出，见「环境要求」。

前置可行性的源码级证据见 [`docs/feasibility.md`](docs/feasibility.md)。

## 状态

实验版本。当前实现的范围与限制：

1. 文档只存在于进程内存中。分页瓦片与溢出历史写入 `paint_storage::ScratchSpace` 的
   运行目录（默认系统临时目录，`--scratch-dir` 可改，进程退出即清理）；该目录是暂存，
   不是自动保存。撤销/重做、图层状态与变换会话同样只在内存。
2. `close_document` 仅释放内存，不写盘。
3. 进程终止（被杀、断电、内核 panic）会丢失所有未导出的内容，无恢复机制。
4. `export` 是唯一的持久化操作：在目标目录内写临时文件，`fsync`，再原子 `rename`；
   写完后重新打开文件校验容器签名。瞬时 IO 错误（Windows 文件占用、共享冲突等）
   按 `max_attempts`（1..5，默认 3）退避重试，硬错误不重试。
5. 适用场景为本地使用与学习研究；不适用于无人值守流程中重要作品的保存。

## 许可

本 crate 与 DrawVerse 均采用 CC BY-NC-SA 4.0（Attribution-NonCommercial-ShareAlike 4.0
International）。完整许可文本见 [`LICENSE`](LICENSE)，上游署名与第三方组件见
[`NOTICE`](NOTICE)。

- 本 crate 是独立进程：它以库的形式调用内核 crate，不包含也不分发 DrawVerse 源码，
  仅提供自身的桥接层（MCP 协议、参数校验、工具编排）。
- 分发内核代码本身，或分发包含/改编内核源码的衍生代码（内联内核源码、修改内核后分发等），
  适用 ShareAlike 条款：分发物须以相同许可授权并保留署名。
- NonCommercial 条款适用于本 crate 与内核：不得用于主要目的或指向商业利益的用途。

以上为许可条款说明，不构成法律意见。

## 环境要求

- Rust ≥ 1.88（内核自身声明 1.85，但其 ORA 写出依赖 `zip 9.0.5`，最低要求 1.88）
- 同级目录存在 DrawVerse 检出：`../DrawVerse/core/crates/*`
  （`git clone https://github.com/MoHanFox/DrawVerse.git`；`install.py` 可代劳）
- 不需要 Qt、GPU、CMake

目录布局：

```
<任意父目录>/
├── DrawVerse/                    # 上游检出（内核 + UI）
│                                 # https://github.com/MoHanFox/DrawVerse
└── MCP_server_for_DrawVerse/     # 本 crate
```

## 快速开始（install.py）

仓库根的 `install.py` 只用标准库，把「检查工具链 → 同级检出内核 → 构建 → 验证 → 输出客户端配置」
串成一条命令：

```bash
python install.py                    # 构建 release，打印客户端配置 JSON
python install.py --write-config     # 同时把配置合并进 Claude Desktop 配置文件
python install.py --debug            # 改用 debug 构建
python install.py --no-build         # 复用已有产物，只做定位与验证
```

需要 Python ≥ 3.8 与 cargo。`../DrawVerse` 不存在时脚本会 `git clone --depth 1` 上游内核
（`--no-clone` 改为直接报错，`--kernel-repo <url>` 可换成 fork）。

- 构建产物仍落在 `../.cache/mcp-server-for-drawverse-target/`，脚本不在 crate 目录内写任何文件。
- 写配置是合并而非覆盖：只增改 `mcpServers.drawverse`，文件里其余键保留；写入前在同目录生成
  `<文件名>.bak-<时间戳>` 备份；文件不是合法 JSON 时报错退出，原文件保持不变。
- 结束前会实跑一次刚构建的二进制 `--version`，输出形如
  `mcp-server-for-drawverse 0.1.0 (kernel ABI 1.86)`。

## 构建与运行

```bash
cargo build
cargo test                    # 28 个工具契约测试 + 5 个协议测试 + 7 个单元测试
cargo run --example pipeline  # 端到端：create → brush → stroke → export，并解码校验像素
cargo run -- --self-check     # 不接客户端的一次性自检（含 preview），输出 JSON
cargo run --                  # 启动 stdio MCP Server，等待 JSON-RPC
```

构建与运行产物位于 crate 目录之外（`.cargo/config.toml` 将 `target-dir` 指向
`../.cache/mcp-server-for-drawverse-target`）：可执行文件在
`../.cache/mcp-server-for-drawverse-target/debug/mcp-server-for-drawverse`（Windows 为 `.exe`），
`examples/pipeline.rs` 的输出在 `../out/`。

命令行选项：

| 选项 | 说明 |
| --- | --- |
| `--export-root <DIR>` | 所有导出路径必须位于该目录内；`..` 逃逸会被拒绝；目录不存在时自动创建 |
| `--max-points <N>` | 单次 `stroke` 的最大点数，默认 100000 |
| `--max-documents <N>` | 同时打开的文档上限，默认 8；超限返回 `RESOURCE_LIMIT` 并提示 `close_document` |
| `--max-history-commands <N>` | 每个文档保留的撤销命令数上限，1..=1000000，默认 100（内核默认）；`create_document` 的 `max_history_commands` 可按文档覆盖；字节上限固定 64 MiB |
| `--max-frame-bytes <N>` | 单条 stdin JSON-RPC 帧的字节上限，默认 67108864（64 MiB），最小 256；超限帧被整帧丢弃并回复 `-32600`，连接继续可用 |
| `--scratch-dir <DIR>` | 内核暂存命名空间（分页瓦片与溢出历史），默认系统临时目录；不在 crate 目录内 |
| `--scratch-min-free-mb <N>` | 暂存页要求的最低可用空间，默认 512 MiB |
| `--verbose` | 将协议与诊断信息写入 stderr（stdout 仅承载协议帧） |
| `--self-check` | 执行 create→brush→stroke→export 并打印 JSON 后退出 |
| `--version` / `-h` | 版本与内核 ABI / 帮助 |

### 关于 Cargo.lock

`Cargo.lock` 已提交且需保留。内核将 `serde` 固定为 `=1.0.229`，该版本在 crates.io 已被
标记 yanked；只有锁文件中记录该版本时依赖解析才能通过。删除锁文件会导致构建失败。

### CI

`.github/workflows/ci.yml` 包含三组任务：`build + test + example`（Windows / Linux / macOS）、
`fmt + clippy -D warnings`、MSRV 1.88。内核通过路径依赖引入（`../DrawVerse/core/crates/*`），
所以 CI 在 workspace 内建立同级布局：本仓库检出到 `app/`，内核检出到 `DrawVerse/`，cargo 在
`app/` 下运行。内核默认取自上游 `MoHanFox/DrawVerse`，仓库变量 `DRAWVERSE_REPOSITORY`
（形如 `owner/repo`）可改为 fork 或镜像；两者都不可用时，任务会在
“Require the kernel checkout” 步骤以明确错误退出。lint 任务同时校验 `install.py` 的语法与
`--help`，Linux 测试任务额外运行 `install.py --no-build` 验证其能定位构建产物。平台验证情况：
Windows 有本地实测记录，Linux / macOS 仅由 CI 覆盖。

`DRAWVERSE_REPOSITORY` 是仓库变量，位置在：仓库页面 → **Settings** → **Secrets and variables**
→ **Actions** → **Variables** 标签页 → **New repository variable**，Name 填
`DRAWVERSE_REPOSITORY`，Value 填 `owner/repo`。它是可选的：不填时工作流回退到上游
`MoHanFox/DrawVerse`。注意它属于 Variables 而非 Secrets——该值会在日志中可见，用于公开仓库
名没有泄露风险。

## 挂载到 MCP 客户端

### Claude Desktop

配置文件位置：

- Windows：`%APPDATA%\Claude\claude_desktop_config.json`
- macOS：`~/Library/Application Support/Claude/claude_desktop_config.json`

将 [`config/claude-desktop.json`](config/claude-desktop.json) 合并到上述文件，
并把 `<parent-dir>` 替换为父目录的绝对路径，即同时包含 `DrawVerse/` 与本仓库的目录
（构建产物固定生成在 `<parent-dir>/.cache/` 与 `<parent-dir>/out/`）：

```json
{
  "mcpServers": {
    "drawverse": {
      "command": "<parent-dir>/.cache/mcp-server-for-drawverse-target/debug/mcp-server-for-drawverse.exe",
      "args": ["--export-root", "<parent-dir>/out"]
    }
  }
}
```

若要用优化构建，执行 `cargo build --release` 后把上例路径中的 `debug` 换成 `release`；
`--export-root` 可换成任意已存在或可创建的目录。

- `command` 必须是可执行文件的绝对路径，且不要经 shell 包装：stdout 承载协议帧。
- 路径分隔符用 `/` 即可，Windows 同样接受。
- 修改配置后重启 Claude Desktop。连接成功后工具列表应包含 31 个工具。
- 排障时添加 `--verbose`，诊断输出走 stderr，不影响协议。

### 其他 stdio MCP 客户端

任何支持 stdio transport（newline-delimited JSON-RPC 2.0）的客户端可直接启动本进程：

```json
{
  "mcpServers": {
    "drawverse": {
      "transport": "stdio",
      "command": "<parent-dir>/.cache/mcp-server-for-drawverse-target/debug/mcp-server-for-drawverse",
      "args": ["--export-root", "<parent-dir>/out"]
    }
  }
}
```

实现的协议方法：`initialize`、`notifications/initialized`、`ping`、`tools/list`、
`tools/call`、`logging/setLevel`、`exit`。收到 `exit` 通知后进程立即以退出码 0 结束，
不依赖客户端关闭 stdin。协议版本协商支持 `2025-06-18`、`2025-03-26`、
`2024-11-05`。工具执行失败返回 `isError: true` 与结构化 JSON
（`code` / `message` / `field` / `retryable` / `hint` / `details`），不产生 JSON-RPC
协议错误。

## 工具

工具名与 `inputSchema` 以 `tools/list` 的返回为准，下表为签名摘要。颜色按 sRGB 输入
（`"#RRGGBB"`、`"#RRGGBBAA"` 或 `[r,g,b(,a)]`，分量 0..1），由本 crate 转换为内核的
线性预乘 RGBA32F。

| 工具 | 主要参数 | 说明 |
| --- | --- | --- |
| `create_document` | `width`, `height`, `background?`, `resolution?`, `max_history_commands?` | 创建内存文档。白色背景为 O(1) 路径；其它纯色背景受 4096×4096 桶填充预算限制。`resolution` 仅作元数据（内核不存 DPI）。`max_history_commands`（1..=1000000）覆盖本服务默认的命令历史上限，响应回显生效值。 |
| `open_document` | `path` | 导入 png/jpeg/webp/ora 为活动文档；ORA 保留图层栈，扁平格式为单层；源文件只读。 |
| `close_document` | `document_id` | 释放文档及其瓦片、历史、scratch，返回释放量；不写盘。 |
| `add_layer` | `name?`, `blend?`, `clipped?`, `mask?`, `fill?` | 新增像素层，可同时设置混合模式（0..26）、剪贴、蒙版、填充率。 |
| `set_blend` | `layer_id`, `blend` | 修改混合模式，接受 ABI id 或名称（如 `"soft-light"`）。 |
| `remove_layer` | `layer_id`, `keep_group_children?` | 删除图层及其蒙版/子树（内核 `remove_layers`），单条历史命令；对组传 `keep_group_children: true` 只删组容器并把子节点提升到父级。删除到 0 层时 `warnings` 提示需先 `add_layer`。 |
| `duplicate_layer` | `layer_id` | 复制图层（含蒙版与组子树）到源层正上方并设为活动层，返回新 `layer_id`、同名摘要；副本名由内核生成（`<原名> 副本`）。 |
| `reorder_layer` | `layer_id`, `position`, `target_layer_id?` | 调整栈内位置（内核 `drop_layers`）：`above` / `below` / `into`（目标须为组）/ `top`（根栈顶，不允许 target）。不改像素与活动层。 |
| `set_layer` | `layer_id`, `name?`, `visible?`, `opacity?` | 至少传一项；改名走 `rename_layer`，可见性与不透明度走 `set_layer_properties`（先属性后改名，锁定图层失败时不留下半改状态）。 |
| `merge_down` | `layer_id` | 栅格层与同组正下方图层合并，或把组展平为单层（内核 `merge_layers`）；新层沿用上层名称并成为活动层。下方无同级图层时返回 `INVALID_ARGUMENT`。 |
| `add_mask` | `layer_id` | 为图层创建空蒙版（内核 `add_mask`），返回 `mask_layer_id` 并把新蒙版设为活动层；空蒙版不隐藏任何像素。已有蒙版、目标是蒙版或图层不存在时拒绝。单条历史命令。 |
| `set_mask_linked` | `mask_layer_id`, `linked` | 绑定或解绑蒙版与属主图层（内核 `set_mask_linked`）；`mask_layer_id` 必须是蒙版 id，否则 `INVALID_ARGUMENT`。 |
| `load_brush` | `path` \| `preset` | 加载 `.vbr` / `.abr` 或内置预设（`round-pressure`、`round-fine`、`round-translucent`、`round-wide`），返回 `brush_id`。 |
| `stroke` | `brush_id`, `points[]`, `opacity?`, `size?`, `spacing?`, `flow?`, `color?`, `layer_id?`, `mode?` | 按压感点序列描边，单条历史命令；`points[].pressure/tilt_x/tilt_y/rotation/tangential_pressure` 输入笔刷动态。`size`（笔尖直径像素，1..=2000）与 `spacing`（直径比例，0.01..=0.5）仅对本次调用生效，不改已加载笔刷；响应 `brush` 字段回显生效的 `diameter_px` 与 `spacing`。`layer_id` 传蒙版 id（或活动层本身是蒙版）时绘制蒙版：深色隐藏、白色或未绘区域显示。 |
| `fill` | `color`, `point` \| `selection`, `opacity?`, `tolerance?` | 按落点洪水填充，或按选区几何（矩形/椭圆/套索）整体填充。 |
| `selection_rectangle` | `x`, `y`, `width`, `height`, `antialias?`, `feather?`, `operation?` | 矩形选区。 |
| `selection_ellipse` | 同上 | 椭圆选区。 |
| `selection_lasso` | `points[[x,y],…]`（3..4096） | 套索，路径自动闭合。 |
| `selection_wand` | `x`, `y`, `tolerance?`, `sample_size?`（1/3/5/11/31/51/101）, `contiguous?`, `all_layers?` | 魔棒选区。 |
| `selection_clear` | — | 清除选区。 |
| `transform` | `matrix{a,b,c,d,e,f}`, `layer_id?`, `interpolation?` | 2×3 仿射：`x' = a·x + b·y + c`，`y' = d·x + e·y + f`，作用于图层当前四边形。 |
| `liquify` | `tool`(push/bloat/twirl/reconstruct), `center`, `displacement?`, `radius?`, `strength?`, `density?`, `speed?` | 单个液化 dab。 |
| `preview` | `document_id`, `max_width?`, `max_height?`(8..2048), `crop?`, `grid?` | 渲染缩放后的画布快照，作为 MCP `image` 内容块返回 PNG；只读、不放大，仅用于查看，不是导出。`crop`（`x/y/width/height`，文档像素，须在画布内）只渲染子矩形并按其尺寸定代理（小矩形即原生分辨率放大查看）；`grid`（步长，文档像素，1..=16384）叠加 1 px 品红坐标线，并在响应 `grid` 字段列出这些坐标（仅覆盖层，不进入文档与 `non_transparent_pixels`；最多 512 条线，超限报 `INVALID_ARGUMENT`）。 |
| `layer_preview` | `layer_id`, `max_width?`, `max_height?`(8..2048), `crop?`, `grid?` | 单独渲染一个图层的原始内容（普通混合、fill=1、无剪贴）：透明背景上只有该图层自身像素；蒙版渲染为不透明灰度缩略图（深 = 隐藏）；组仍合成其子树。返回 `layer_kind`（raster/mask/group/image）与同 `preview` 的代理字段；`crop` / `grid` 语义与 `preview` 相同。 |
| `analyze_reference` | `path`, `max_colors?`(2..32), `resolution?`(32..1024) | 只读分析本地图片（png/jpeg/webp/ora）：中位切分量化得到色板（hex、rgb、占比），返回原图与采样尺寸，以及主边 16 格、左上角原点的色板索引矩阵。 |
| `trace_reference` | `document_id`, `path`, `style?`(flat/strokes), `layer_id?`, `resolution?`(32..1024), `colors?`, `min_area?`, `simplify?`, `max_regions?`, `brush?`, `stroke_count?`, `max_size?` | 按参考图绘制目标文档的栅格图层。`flat`：量化到 `colors` 色后对每个连通域提取外轮廓并用多边形选区填充（外层先画、孔洞后补），`min_area` 过滤小区域，`simplify` 为 Douglas-Peucker 容差，`max_regions` 限制块数；`strokes`：沿局部边缘方向分大/中/小三批（20%/30%/50%）落笔，`stroke_count`（3..=3000，默认 800）、`brush` 预设与 `max_size` 控制笔触。参考图拉伸到文档宽高比、铺白底、按 `resolution` 采样；完成后恢复文档选区。 |
| `undo` | `document_id`, `steps?`(1..1000) | 按历史倒序回退已提交操作；历史耗尽时提前停止并返回 `exhausted: true`，不报错。 |
| `redo` | `document_id`, `steps?`(1..1000) | 按顺序重放被撤销的操作；撤销后产生新编辑会丢弃 redo 栈。 |
| `select_history` | `document_id`, `depth` | 一步跳到任意保留的历史位置（内核 `select_history`）：`depth` 从最旧保留状态起算，`0` 为最旧、当前 `history.undo` 为现在、更大值向前重做；上限 `undo + redo`。返回 `changed`、`previous_depth`、`depth`、`moved` 与 `actions`（顺序同逐步 undo/redo）。 |
| `export` | `format`(png/jpeg/webp/ora), `path`, `quality?`, `background?`, `max_attempts?` | 唯一持久化操作：原子写、容器签名校验、瞬时错误重试。 |
| `document_info` | `document_id` | 只读状态：尺寸、图层栈、混合模式、选区、历史深度、内核 ABI、文档计数。 |

混合模式取值来自 `contracts/ffi/abi.md` 的稳定 ID 表（0 Normal … 26 Luminosity；
27 PassThrough 仅适用于组节点），本 crate 未新增取值。导出格式取自 `paint_io::Format`。

### 调用顺序示例

```jsonc
// 1
{"name":"create_document","arguments":{"width":512,"height":512,"background":"#FFFFFFFF"}}
// → {"document_id":"doc-1", ...}
// 2
{"name":"add_layer","arguments":{"document_id":"doc-1","name":"ink","blend":"multiply"}}
// 3
{"name":"load_brush","arguments":{"preset":"round-pressure"}}
// → {"brush_id":"brush-1", ...}
// 4
{"name":"stroke","arguments":{"document_id":"doc-1","brush_id":"brush-1","layer_id":2,
  "color":"#0F172AFF",
  "points":[{"x":64,"y":448,"pressure":0.1},{"x":250,"y":380,"pressure":0.95},
            {"x":448,"y":96,"pressure":0.2}]}}
// 5
{"name":"export","arguments":{"document_id":"doc-1","format":"png","path":"../out/demo.png"}}
// 6
{"name":"close_document","arguments":{"document_id":"doc-1"}}
```

在 `export` 之前可用 `preview` 查看当前画面：返回的 `content` 含一个 `text` 摘要与一个
`image` 块（`mimeType: image/png`），摘要里给出代理尺寸、`lod` 与不透明像素数。

`undo` / `redo` 可在任意步骤之后调用，返回值中的 `actions[].kind` 是生成头
`ui/include/paint_api.h` 的 `PAINT_HISTORY_*` 编号（例如 1 = 画笔、10 = 图层混合模式、
17 = 蒙版），`actions[].action` 是同一编号的可读名。

在已有文件上继续工作时，把第 1 步替换为 `open_document`，其余步骤相同。

### 参考图分析与描摹

让客户端模型把一张参考图变成画布内容，有两条路：

1. **程序化描摹**：`trace_reference` 直接按参考图绘制目标文档的栅格图层。
   `style: "flat"` 输出色块轮廓（适合扁平插画、图标、剪影；参数 `colors` 控制色数、
   `min_area` 过滤噪点、`max_regions` 控制块数）；`style: "strokes"` 输出分层笔触
   （适合照片式构图，参数 `stroke_count`、`brush`、`max_size`）。两条路都会把参考图
   拉伸到目标文档的宽高比并铺白底，完成后恢复文档选区。
2. **模型主导的手绘**：`analyze_reference` 给出色板与 16 格索引矩阵，`preview` 的
   `crop` / `grid` 让模型局部放大并读出坐标，再用 `stroke` / `fill` / 选区工具自己下笔。

```jsonc
{"name":"create_document","arguments":{"width":512,"height":512}}
{"name":"analyze_reference","arguments":{"path":"ref.png","max_colors":6}}
{"name":"trace_reference","arguments":{"document_id":"doc-1","path":"ref.png",
  "style":"strokes","stroke_count":1000,"brush":"round-pressure"}}
{"name":"preview","arguments":{"document_id":"doc-1","max_width":512}}
{"name":"export","arguments":{"document_id":"doc-1","format":"png","path":"../out/traced.png"}}
```

`trace_reference` 的 `flat` 只保留连通色块的外轮廓，不保留纹理细节；`strokes` 是风格化
笔触，不是像素级临摹；两者都不能还原参考图的透明通道（统一压白底）。`strokes` 每笔一条
历史命令，笔数多时先通过 `create_document.max_history_commands` 或
`--max-history-commands` 提高历史上限，避免最旧记录被裁剪。

### 长任务的取消与进度

工具在独立执行线程上运行，协议线程同时可以应答 `ping`、`tools/list` 和取消通知。
两点需要客户端配合：

- **取消**：发送 `notifications/cancelled`，`params.requestId` 与 `tools/call` 的 `id` 相同。
  工具在安全点返回 `{"code":"CANCELLED"}`（作为该请求的 `isError: true` 结果），
  `stroke` 会把已绘制的部分回滚，`export` 在提交点前取消则不会产生文件。
- **进度**：请求的 `params._meta.progressToken` 会原样出现在
  `notifications/progress` 的 `params.progressToken` 中；同一请求的进度通知节流 100 ms。

```jsonc
// 请求
{"jsonrpc":"2.0","id":5,"method":"tools/call",
 "params":{"name":"stroke","arguments":{"document_id":"doc-1","brush_id":"brush-1","points":[…]},
           "_meta":{"progressToken":"stroke-1"}}}
// 通知（服务端 → 客户端）
{"jsonrpc":"2.0","method":"notifications/progress",
 "params":{"progressToken":"stroke-1","progress":192,"total":600,"message":"stroke samples"}}
// 取消（客户端 → 服务端）
{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":5}}
```

## 已知边界

| 项 | 边界 | 行为 |
| --- | --- | --- |
| `flow` | 内核只有一个 per-dab alpha 通道（`Brush.opacity`），无独立 flow 参数 | `flow` 与 `opacity` 相乘后写入该通道，返回值的 `warnings` 中说明 |
| `resolution` | 内核不存 DPI，导出器不写 DPI | 作为元数据保存并回显，`persisted: false` |
| 纯色背景 | `bucket_fill` 非连续扫描上限 16,777,216 像素 | 超过 4096×4096 返回 `RESOURCE_LIMIT` |
| `PassThrough`(27) | 仅适用于组节点；本 crate 未提供建组工具 | `add_layer` / `set_blend` 返回 `UNSUPPORTED` |
| ABR | 单文件可含多个预设，且可能为 partial | 仅绑定第 1 个；`warnings` 报告预设数量与 partial 状态 |
| 并发 | 工具在独立执行线程上串行运行；协议线程保持响应 | 工具执行期间 `ping` / `tools/list` 仍即时应答，后续 `tools/call` 排队 |
| 取消 | 协作式，只在工具的安全点生效 | `notifications/cancelled` 后：`stroke` 回滚未提交笔划；`export` 在提交点前取消则不落盘；`bucket_fill`、`liquify`、`transform`、选区等单次内核调用不可中断 |
| 进度 | 需请求带 `_meta.progressToken` | 发出 `notifications/progress`，同一请求节流 100 ms；`stroke` 每 64 个采样点、`undo`/`redo` 每步、`export` 三个阶段、`preview` 开始与完成 |
| `preview` / `layer_preview` | 点采样显示代理，上限 4096 像素/4,194,304 像素（本工具 8..2048 像素）；`crop` 限定子矩形，`grid` 仅叠加坐标线 | 仅供查看；保真与全分辨率以 `export` 为准；`layer_preview` 只发布单层原始内容（普通混合、fill=1、无剪贴），蒙版为不透明灰度缩略图 |
| `trace_reference` | `flat` 画的是连通色块轮廓多边形（每块一条选区命令 + 一条填充命令，`max_regions` 默认 256、上限 1024）；`strokes` 画的是按网格采样的分层笔触（每笔一条画笔命令） | 参考图被拉伸到目标宽高比，不保留透明（透明压白底）；`flat` 只描外轮廓、不描内部纹理，`strokes` 为风格化笔触而非精确还原；只作用于指定（或活动）栅格图层，完成后恢复选区，不生成矢量文件；每次运行都会新增历史命令，`strokes` 建议先用 `create_document.max_history_commands` 提高上限 |
| 文档数量 | 上限 `--max-documents`（默认 8） | 超限返回 `RESOURCE_LIMIT` 并提示 `close_document` |
| 历史 | 每文档内存态；单次 `undo`/`redo` 最多 1000 步 | 关闭文档即丢弃；`undo` 只恢复像素与选区，不恢复笔刷/液化工具状态 |
| 历史裁剪 | 命令数上限默认 100，可用 `--max-history-commands` 或 `create_document.max_history_commands` 调整（1..=1000000）；字节上限固定 64 MiB（内核 `DocumentOptions` 默认） | 超过任一上限时按最旧优先裁剪，裁剪后边界记为 `truncated`，更早的操作无法回退；`document_info.history` 报告 `max_commands` / `max_bytes` / `disk_bytes` |
| 历史跳转 | `select_history.depth` 以最旧保留状态为 0、当前为 `history.undo`、上界 `undo + redo` | 与逐步 undo/redo 结果一致，只发布最终状态；当前深度为无操作（`changed: false`，不增 revision）；越界返回 `INVALID_ARGUMENT`（field `depth`） |
| `size` / `spacing` | 本工具以笔尖直径（像素）与直径比例表述；内核 `Brush` 存的是半径与半径比例 | `size / 2` 写入 `Brush.radius`，`spacing × 2` 写入 `Brush.spacing` 并夹到内核允许的 0.02..=1.0；仅作用于当次 `stroke` |
| 图层删除 | 内核允许删到 0 层 | 正常返回并在 `warnings` 提示；随后 `add_layer` 即可恢复 |
| 图层组 | 本 crate 不提供建组工具；组只来自 `open_document` 导入的含组 ORA | `reorder_layer` 的 `into`、`remove_layer` 的 `keep_group_children`、`merge_down` 的组展平均对组生效；`add_layer` 跟随活动层所在父级（活动层为组或组内子层时新层落入该组） |
| 蒙版 | 新建蒙版为空，不隐藏任何像素；`stroke` 作用在蒙版上时深色隐藏、白色或未绘区域显示 | `add_mask` 后活动层变为新蒙版（不传 `layer_id` 的 `stroke` 会绘制蒙版）；要回到绘制像素层，`stroke` 传像素层 id 或 `add_layer`；删除属主时蒙版随之删除 |
| 单帧大小 | 单帧上限 `--max-frame-bytes`（默认 64 MiB，最小 256 字节） | 超限的整帧边读边丢、不缓存，回复 `-32600` 后继续读下一帧；非 UTF-8 帧回复 `-32700`，同样不退出 |
| 画布上限 | 边长 16384，总像素 134,217,728（导出预算） | `create_document` 前置拒绝 |

## 目录结构

```
MCP_server_for_DrawVerse/
├── Cargo.toml / Cargo.lock
├── .cargo/config.toml            # target-dir 指向 crate 之外
├── LICENSE / NOTICE
├── README.md / CHANGELOG.md / CONTRIBUTING.md / SECURITY.md
├── rustfmt.toml / .editorconfig / .gitattributes / .gitignore
├── .github/                      # CI 工作流、issue 与 PR 模板
├── src/
│   ├── main.rs                   # CLI 与 --self-check
│   ├── mcp.rs                    # stdio JSON-RPC / MCP 协议
│   ├── bridge.rs                 # 工具注册与分发
│   ├── documents.rs              # 文档注册表与容量上限
│   ├── brushes.rs                # VBR / ABR / 预设加载
│   ├── blend.rs                  # 混合模式 ID 映射
│   ├── color.rs                  # sRGB → 线性预乘
│   ├── json.rs                   # 参数读取与校验
│   ├── error.rs                  # 错误码与可重试判定
│   └── tools/                    # 每个工具一个模块（schema + handler）
├── examples/pipeline.rs          # 端到端示例
├── tests/tools.rs                # 工具契约测试
├── tests/protocol.rs             # stdio 协议测试（真实二进制）
├── install.py                    # 一键构建与客户端配置（仅标准库）
├── config/claude-desktop.json
└── docs/feasibility.md           # 前置可行性探查记录
```

## 验证记录

环境：Windows，Rust 1.100.1，内核 ABI 1.86。

```
$ cargo build
    Finished `dev` profile [unoptimized + debuginfo] target(s)

$ cargo test --locked
    test result: ok. 7 passed; 0 failed      # 单元测试 src/
    test result: ok. 5 passed; 0 failed      # 协议测试 tests/protocol.rs
    test result: ok. 28 passed; 0 failed     # 工具契约测试 tests/tools.rs

$ cargo run --example pipeline
    {"ok": true, "png": "../out\\pipeline.png", "png_bytes": 24046, "png_size": [512, 512],
     "non_white_pixels": 30359, "kernel_abi": "1.86", ...}

$ cargo run -- --version
    mcp-server-for-drawverse 0.1.0 (kernel ABI 1.86)

$ 运行期已加载模块
    loaded_modules=10, qt_modules=（空）
```

`create_document → load_brush → stroke → export` 串行产出一张 512×512、24,046 字节、
含 30,359 个非白像素的 PNG；进程运行期间未加载任何 Qt 模块。
