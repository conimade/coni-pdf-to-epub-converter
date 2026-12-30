# coni-pdf-to-epub-converter

将 PDF 转换为 EPUB 3 的桌面工具（Windows GUI + 可脚本化命令行）。逐页智能路由：矢量文本直接解码，扫描/乱码/转曲文本走离线 OCR，封面与整页插图原样嵌入。

## 功能概览（V1.1）

- **统一 Layout IR**：提取层输出归一化坐标 `PageIR`（文本字号、粗体、等宽字体、图片区域）。
- **版面重构**：页眉/页脚统计过滤、递归 XY-Cut 分栏与阅读顺序、全书字体基准与标题识别、段落合并与跨页拼接、代码块与插图（含图注）语义映射。
- **EPUB 3 输出**：按 `Heading` 自动分章，生成 `nav.xhtml` / `toc.ncx`，内置精排样式表（段首缩进、行高、代码块、插图、深色模式）。
- **混合路由 OCR**：PaddleOCR（PP-OCRv4）离线推理，支持原图对照隐藏文本模式。
- **V1.0 兼容模式**：`--layout-mode raw` 保持旧版直出流程与输出结构。

## 使用方式

### 1. 图形界面

直接运行 `coni-pdf-to-epub.exe`，或将 PDF 文件/文件夹作为参数传入后启动：

```powershell
coni-pdf-to-epub.exe book.pdf .\pdf-folder
```

拖拽 PDF 或文件夹到窗口即可加入队列；可逐页切换「文本解码 / OCR 识别」路由。默认输出到「下载」目录。

### 2. 命令行参数

```text
coni-pdf-to-epub.exe [选项] [pdf 文件或文件夹...]
```

| 参数 | 说明 |
| --- | --- |
| `--layout-mode <auto\|single\|double\|raw>` | 版面重构模式，默认 `auto`。`auto`：自动分栏；`single`：强制单栏；`double`：双栏/多栏检测（与 auto 相同算法）；`raw`：回退 V1.0 直出流程，便于对比调试。 |
| `--dump-layout-ir <path>` | 导出中间 `PageIR` 与最终 `DocumentAST` 的 JSON 文件（含 `layout_mode`、`pages`、`ast`），用于定位版面识别问题。 |
| `--cli` | 无界面模式：同步转换所有输入 PDF 后退出（成功退出码 0，失败 1，参数错误 2）。 |
| `--smoke-test` | 启动 GUI 后短暂运行并自动关闭（冒烟测试用）。 |

示例：

```powershell
# 使用默认 auto 模式打开 GUI 并预加载文件
coni-pdf-to-epub.exe .\book.pdf

# 无界面批量转换，并导出 Layout IR 调试 JSON
coni-pdf-to-epub.exe --cli --layout-mode auto --dump-layout-ir .\debug\book-layout.json .\book.pdf

# 对比 V1.0 直出结果
coni-pdf-to-epub.exe --cli --layout-mode raw .\book.pdf
```

> 说明：`--layout-mode` 与 `--dump-layout-ir` 同样适用于 GUI 启动方式，设置会被带入队列中的每个转换任务。

### 3. 架构与开发

Workspace 由三个 crate 组成：

- `crates/layout-ir`：纯数据模型与版面算法（`NormRect`、`PageIR`、`DocumentAST`、`HeaderFooterFilter`、XY-Cut、`TypographyProfiler`、`ParagraphMerger`、语义映射）。仅依赖 `serde`，可独立测试。
- `crates/core-pipeline`：Pdfium 提取、OCR 适配、EPUB 打包与端到端管线（`ConversionConfig.layout_mode` / `dump_layout_ir`）。
- `crates/app-nsh`：Windows GUI（NSH）与命令行入口。

常用校验命令：

```powershell
cargo test -p layout-ir
cargo test -p core-pipeline
cargo test -p app-nsh
cargo test --workspace
```

格式化与静态检查：

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets
```

### 4. Layout IR 调试导出格式

`--dump-layout-ir` 输出的 JSON 拓扑：

```json
{
  "layout_mode": "auto",
  "pages": [
    {
      "page_index": 0,
      "width_pt": 595.0,
      "height_pt": 842.0,
      "elements": [
        { "TextSpan": { "text": "...", "bbox": { "x0": 0.1, "y0": 0.1, "x1": 0.5, "y1": 0.12 }, "font_size": 12.0, "is_bold": false, "is_monospace": false, "font_name": "Helvetica", "source": "Vector" } }
      ]
    }
  ],
  "ast": {
    "page_count": 1,
    "blocks": [
      { "Heading": { "level": 1, "text": "第一章", "page_idx": 0 } },
      { "Paragraph": { "text": "..." } },
      { "CodeBlock": { "code": "fn main() {\n    println!(\"hi\");\n}" } },
      { "Image": { "image_id": "img-p0-1", "caption": "图 1-1 示例" } }
    ]
  }
}
```
