# MCP_server_for_DrawVerse

DrawVerse 绘画内核的无界面 MCP Server（stdio transport）。它把内核 crate 作为库链接，
对外暴露一组工具：创建/导入文档、图层与混合模式、笔刷加载、压感描边、选区与填充、
仿射变换、液化、撤销/重做、画布预览，以及 PNG / JPEG / WebP / ORA 导出。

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
  （`git clone https://github.com/MoHanFox/DrawVerse.git`）
- 不需要 Qt、GPU、CMake

目录布局：

```
<任意父目录>/
├── DrawVerse/                    # 上游检出（内核 + UI）
│                                 # https://github.com/MoHanFox/DrawVerse
└── MCP_server_for_DrawVerse/     # 本 crate
```

## 安装（预编译二进制）

Releases 页面提供每个平台的压缩包，解压即用：不需要 Rust 工具链、不需要检出内核、
不需要 Qt。压缩包命名为 `mcp-server-for-drawverse_<version>_<os>_<arch>.zip`
（`os` 为 `windows` / `linux` / `macos`，`arch` 为 `x64` / `arm64`），内含：

```
mcp-server-for-drawverse_0.1.0_windows_x64/
├── mcp-server-for-drawverse.exe       # 服务端本体
├── claude-desktop.example.json        # 挂载配置样例（需填绝对路径）
├── LICENSE
└── NOTICE
```

- macOS / Linux 解压后 `chmod +x mcp-server-for-drawverse`：zip 在打包时不保留 Unix 可执行位。
- macOS 从浏览器下载的二进制带 quarantine 标记，首次运行前需
  `xattr -d com.apple.quarantine mcp-server-for-drawverse`。
- 预编译产物在构建时静态链接内核 crate，因此**内核版本由该 release 决定**。
  需要跟随某个内核提交或自行修改内核时，按下一节从源码构建。

## 构建与运行

```bash
cargo build
cargo test                    # 17 个契约测试 + 4 个单元测试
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
| `--scratch-dir <DIR>` | 内核暂存命名空间（分页瓦片与溢出历史），默认系统临时目录；不在 crate 目录内 |
| `--scratch-min-free-mb <N>` | 暂存页要求的最低可用空间，默认 512 MiB |
| `--verbose` | 将协议与诊断信息写入 stderr（stdout 仅承载协议帧） |
| `--self-check` | 执行 create→brush→stroke→export 并打印 JSON 后退出 |
| `--version` / `-h` | 版本与内核 ABI / 帮助 |

### 关于 Cargo.lock

`Cargo.lock` 已提交且需保留。内核将 `serde` 固定为 `=1.0.229`，该版本在 crates.io 已被
标记 yanked；只有锁文件中记录该版本时依赖解析才能通过。删除锁文件会导致构建失败。

### CI 与发布

`.github/workflows/ci.yml` 包含三组任务：`build + test + example`（Windows / Linux / macOS）、
`fmt + clippy -D warnings`、MSRV 1.88。内核通过路径依赖引入（`../DrawVerse/core/crates/*`），
所以 CI 在 workspace 内建立同级布局：本仓库检出到 `app/`，内核检出到 `DrawVerse/`，cargo 在
`app/` 下运行。内核默认取自上游 `MoHanFox/DrawVerse`，仓库变量 `DRAWVERSE_REPOSITORY`
（形如 `owner/repo`）可改为 fork 或镜像；两者都不可用时，任务会在
“Require the kernel checkout” 步骤以明确错误退出。平台验证情况：Windows 有本地实测记录，
Linux / macOS 仅由 CI 覆盖。

`.github/workflows/release.yml` 负责出预编译产物。推送 `v<version>` 形式的 tag 时，它先在
Ubuntu 上跑一遍 `cargo test --locked`，再在三个平台构建 `--release`，打包成上一节的 zip
上传到该 tag 的 Release；tag 必须与 `Cargo.toml` 的 `version` 一致，否则任务在早期失败。
手动触发（`workflow_dispatch`）只产出 workflow artifact，不创建 Release。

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

使用预编译产物时，把 `command` 直接指向解压出的可执行文件，`--export-root` 换成任意
存在或可创建的目录（发布包内的 `claude-desktop.example.json` 即此形态）：

```json
{
  "mcpServers": {
    "drawverse": {
      "command": "<extract-dir>/mcp-server-for-drawverse_0.1.0_windows_x64/mcp-server-for-drawverse.exe",
      "args": ["--export-root", "<extract-dir>/out"]
    }
  }
}
```

- `command` 必须是可执行文件的绝对路径，且不要经 shell 包装：stdout 承载协议帧。
- 路径分隔符用 `/` 即可，Windows 同样接受。
- 修改配置后重启 Claude Desktop。连接成功后工具列表应包含 20 个工具。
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
`tools/call`、`logging/setLevel`、`exit`。协议版本协商支持 `2025-06-18`、`2025-03-26`、
`2024-11-05`。工具执行失败返回 `isError: true` 与结构化 JSON
（`code` / `message` / `field` / `retryable` / `hint` / `details`），不产生 JSON-RPC
协议错误。

## 工具

工具名与 `inputSchema` 以 `tools/list` 的返回为准，下表为签名摘要。颜色按 sRGB 输入
（`"#RRGGBB"`、`"#RRGGBBAA"` 或 `[r,g,b(,a)]`，分量 0..1），由本 crate 转换为内核的
线性预乘 RGBA32F。

| 工具 | 主要参数 | 说明 |
| --- | --- | --- |
| `create_document` | `width`, `height`, `background?`, `resolution?` | 创建内存文档。白色背景为 O(1) 路径；其它纯色背景受 4096×4096 桶填充预算限制。`resolution` 仅作元数据（内核不存 DPI）。 |
| `open_document` | `path` | 导入 png/jpeg/webp/ora 为活动文档；ORA 保留图层栈，扁平格式为单层；源文件只读。 |
| `close_document` | `document_id` | 释放文档及其瓦片、历史、scratch，返回释放量；不写盘。 |
| `add_layer` | `name?`, `blend?`, `clipped?`, `mask?`, `fill?` | 新增像素层，可同时设置混合模式（0..26）、剪贴、蒙版、填充率。 |
| `set_blend` | `layer_id`, `blend` | 修改混合模式，接受 ABI id 或名称（如 `"soft-light"`）。 |
| `load_brush` | `path` \| `preset` | 加载 `.vbr` / `.abr` 或内置预设（`round-pressure`、`round-fine`、`round-translucent`、`round-wide`），返回 `brush_id`。 |
| `stroke` | `brush_id`, `points[]`, `opacity?`, `flow?`, `color?`, `layer_id?`, `mode?` | 按压感点序列描边，单条历史命令；`points[].pressure/tilt_x/tilt_y/rotation/tangential_pressure` 输入笔刷动态。 |
| `fill` | `color`, `point` \| `selection`, `opacity?`, `tolerance?` | 按落点洪水填充，或按选区几何（矩形/椭圆/套索）整体填充。 |
| `selection_rectangle` | `x`, `y`, `width`, `height`, `antialias?`, `feather?`, `operation?` | 矩形选区。 |
| `selection_ellipse` | 同上 | 椭圆选区。 |
| `selection_lasso` | `points[[x,y],…]`（3..4096） | 套索，路径自动闭合。 |
| `selection_wand` | `x`, `y`, `tolerance?`, `sample_size?`（1/3/5/11/31/51/101）, `contiguous?`, `all_layers?` | 魔棒选区。 |
| `selection_clear` | — | 清除选区。 |
| `transform` | `matrix{a,b,c,d,e,f}`, `layer_id?`, `interpolation?` | 2×3 仿射：`x' = a·x + b·y + c`，`y' = d·x + e·y + f`，作用于图层当前四边形。 |
| `liquify` | `tool`(push/bloat/twirl/reconstruct), `center`, `displacement?`, `radius?`, `strength?`, `density?`, `speed?` | 单个液化 dab。 |
| `preview` | `document_id`, `max_width?`, `max_height?`(8..2048) | 渲染缩放后的画布快照，作为 MCP `image` 内容块返回 PNG；只读、不放大，仅用于查看，不是导出。 |
| `undo` | `document_id`, `steps?`(1..1000) | 按历史倒序回退已提交操作；历史耗尽时提前停止并返回 `exhausted: true`，不报错。 |
| `redo` | `document_id`, `steps?`(1..1000) | 按顺序重放被撤销的操作；撤销后产生新编辑会丢弃 redo 栈。 |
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
| `preview` | 点采样显示代理，上限 4096 像素/4,194,304 像素（本工具 8..2048） | 仅供查看；保真与全分辨率以 `export` 为准 |
| 文档数量 | 上限 `--max-documents`（默认 8） | 超限返回 `RESOURCE_LIMIT` 并提示 `close_document` |
| 历史 | 每文档内存态；单次 `undo`/`redo` 最多 1000 步 | 关闭文档即丢弃；`undo` 只恢复像素与选区，不恢复笔刷/液化工具状态 |
| 历史裁剪 | 内核按命令数上限裁剪最旧记录（Qt 默认 100） | 裁剪后边界记为 `truncated`，更早的操作无法回退 |
| 单帧大小 | stdin 按行读取，未设长度上限 | 需要可信客户端 |
| 画布上限 | 边长 16384，总像素 134,217,728（导出预算） | `create_document` 前置拒绝 |

## 目录结构

```
MCP_server_for_DrawVerse/
├── Cargo.toml / Cargo.lock
├── .cargo/config.toml            # target-dir 指向 crate 之外
├── LICENSE / NOTICE
├── README.md / CHANGELOG.md / CONTRIBUTING.md / SECURITY.md
├── rustfmt.toml / .editorconfig / .gitattributes / .gitignore
├── .github/                      # ci.yml / release.yml、issue 与 PR 模板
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
├── tests/tools.rs                # 契约测试
├── config/claude-desktop.json
└── docs/feasibility.md           # 前置可行性探查记录
```

## 验证记录

环境：Windows，Rust 1.100.1，内核 ABI 1.86。

```
$ cargo build
    Finished `dev` profile [unoptimized + debuginfo] target(s)

$ cargo test --locked
    test result: ok. 17 passed; 0 failed     # 契约测试 tests/tools.rs
    test result: ok. 4 passed; 0 failed      # 单元测试 src/

$ cargo run --example pipeline
    png: ../out/pipeline.png, 24046 bytes, 512x512, non_white_pixels: 30359

$ cargo run -- --version
    mcp-server-for-drawverse 0.1.0 (kernel ABI 1.86)

$ 运行期已加载模块
    loaded_modules=10, qt_modules=（空）
```

`create_document → load_brush → stroke → export` 串行产出一张 512×512、24,046 字节、
含 30,359 个非白像素的 PNG；进程运行期间未加载任何 Qt 模块。
