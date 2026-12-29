# 技术架构与详细设计文档 (TECH_SPEC): coni-pdf-to-epub-converter

## 1. 系统总体架构

采用 **UI 与核心引擎彻底解耦** 的 Workspace 双 Crate 架构，确保核心转换管线可独立进行 CLI 调试、单元测试与基准压测。

```text
+-------------------------------------------------------------------+
|                        app-nsh (Windows GUI)                      |
|  [NSH 窗口/拖拽事件]  [任务队列状态机]  [缩略图与检测标签渲染]       |
+---------------------------------+---------------------------------+
                                  | Crossbeam Channel (Command / Event)
                                  v
+-------------------------------------------------------------------+
|                     core-pipeline (纯 Rust 引擎)                   |
|                                                                   |
|  +-----------------------+      +------------------------------+  |
|  |   1. PdfiumLoader     | ---> |   2. PageClassifier (判别器)  |  |
|  |   (pdfium-render)     |      |   (文本/扫描/乱码/转曲检测)    |  |
|  +-----------------------+      +------+----------------+------+  |
|                                        |                |         |
|                         [Vector Text]  |                | [Scan]  |
|                                        v                v         |
|                        +---------------+--+   +---------+------+  |
|                        | 3A. TextExtractor|   | 3B. OcrEngine  |  |
|                        | 坐标聚类/目录/插图|   | ONNX+DirectML  |  |
|                        +---------------+--+   +---------+------+  |
|                                        |                |         |
|                                        +-------+--------+         |
|                                                v                  |
|                                 +------------------------------+  |
|                                 |   4. SemanticIR & EpubWriter |  |
|                                 |   (章节流重构 + ZIP/OPF打包)   |  |
|                                 +------------------------------+  |
+-------------------------------------------------------------------+
```

## 2. 技术栈与核心依赖选型

| 模块 | 选型 Crate / 库 | 版本/说明 | 选型理由 |
|---|---|---|---|
| GUI 框架 | nsh (Native Shell) | Windows 原生 Win32 + Direct2D | 极低内存占用、无 WebView2 体积负担、原生字体渲染 |
| PDF 底层 | pdfium-render | 动态绑定 pdfium.dll (x64) | 工业级 PDF 解析速度，同时支持精确字符 BBox 提取与高质量光栅化 |
| OCR 推理 | ort (ONNX Runtime) + PP-OCRv5/v4 模型 | 启用 directml feature | 原生支持 Windows GPU 加速，无需用户安装 CUDA，自动回退 CPU |
| 图像处理 | image + fast_image_resize | SIMD 加速缩放与灰度/二值化 | 快速生成 UI 缩略图与 OCR 输入张量 |
| 异步/并发 | tokio / rayon + crossbeam-channel | 后台线程池调度 | 防止重度 OCR 计算阻塞 NSH UI 主线程消息循环 |
| EPUB 打包 | zip + quick-xml + askama | 自定义规范 EPUB 3.0 构建器 | 完全掌控 XHTML 结构、CSS 样式表与 nav.xhtml 目录生成 |

## 3. 核心数据模型 (Semantic Intermediate Representation)

双通道（矢量解码 vs OCR 识别）最终统一收敛为中间语义结构 `BookDocument`，再由 `EpubWriter` 序列化为 EPUB：

```rust
pub enum PageRoute {
    VectorText,
    OcrScan { reason: ScanReason },
}

pub enum ScanReason {
    LowTextHighImage,   // 有效字符 < 20 且大图占比 > 50%
    BrokenUnicode,      // U+FFFD 乱码率 > 15%
    VectorOutlinedPath, // 路径对象 > 500 且无文本对象
    UserForced,         // 用户手动强制指定
}

pub struct BookDocument {
    pub metadata: BookMetadata,
    pub chapters: Vec<Chapter>,
    pub assets: Vec<ImageAsset>, // 提取的插图或扫描原图
}

pub struct Chapter {
    pub title: String,
    pub level: u8, // 1 = h1, 2 = h2, 3 = h3
    pub blocks: Vec<ContentBlock>,
}

pub enum ContentBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String, indent: bool },
    Image { asset_id: String, caption: Option<String> },
    OcrFallbackPage { asset_id: String, hidden_text: String }, // 原图对照模式
}
```

## 4. 关键算法设计

### 4.1 单页自动判别器 (PageClassifier)

对每一页 `PdfPage` 执行启发式规则链（耗时 < 2ms/页）：

1. 统计文本特征：遍历页面字符，过滤空白符，统计有效字符数 `valid_chars` 与替换字符（`\u{FFFD}` 或私用区 `\u{E000}..=\u{F8FF}`）数量 `garbled_chars`。
2. 乱码判定：若 `valid_chars > 10` 且 `garbled_chars as f32 / valid_chars as f32 > 0.15`，判定为 `BrokenUnicode` -> 路由至 OCR。
3. 图像覆盖率判定：遍历 `PdfPageObjectImage`，计算图片包围盒并集面积占页面总面积比例 `img_ratio`。若 `valid_chars < 20` 且 `img_ratio > 0.50`，判定为 `LowTextHighImage` -> 路由至 OCR。
4. 文字转曲判定：若 `valid_chars == 0` 且 `PdfPageObjectPath` 数量 > 500，判定为 `VectorOutlinedPath` -> 路由至 OCR。
5. 默认兜底：其余情况判定为 `VectorText`（若 `valid_chars == 0` 且无大图，视为空白页跳过）。

### 4.2 矢量文本排版重构 (TextExtractor)

1. 页眉页脚剔除：采样全书前 20 页顶部 8% 与底部 8% 区域内的文本行；若某行移除数字后在 >= 40% 的页面中重复出现，标记为页眉/页脚模板并在全书剔除。
2. 行聚类与段落合并：
   - 按 Y 坐标（允许 `0.3 * font_size` 误差）将字符聚合成物理行，按 X 坐标排序。
   - 计算相邻两行的垂直间距 `line_gap` 与行末 X 坐标：若 `line_gap > 1.4 * normal_line_gap`，或上一行末尾包含句末标点（。”！？.!?"）且下一行存在首行缩进（`delta_x >= 1.5 * font_size`），则切分为新段落，否则无缝拼接（中文直接拼接，英文补空格）。
3. 标题识别与目录构建：
   - 统计全书字符字号直方图，取众数为基准正文字号 `base_size`。
   - 独立成行且 `font_size >= base_size * 1.25` 的文本映射为 `Heading`，作为章节切分点。

### 4.3 离线 OCR 流水线 (OcrEngine)

1. 光栅化：调用 `page.render_with_config()` 以目标 DPI（默认 250 DPI）渲染为 RGBA 位图，转换为 RGB 张量。
2. 三阶段推理（PP-OCR）：
   - Text Detection (DBNet)：检测文本行多边形框。
   - Direction Classifier：判断文本方向（0°/180°），自动旋转纠正。
   - Text Recognition (SVTR/CRNN)：识别文本内容与置信度。
3. 双栏阅读序排序：检测文本框 X 坐标分布是否存在明显的双峰（左右分栏留白 Gap > 页面宽度 5%）；若为双栏，先排左栏（Top-to-Bottom），再排右栏（Top-to-Bottom）。

### 4.4 线程模型与 NSH 通信协议

- UI 线程（NSH Main Thread）：只负责渲染界面与派发 `UiCommand`，绝不执行任何同步文件 I/O 或 Pdfium/ONNX 调用。
- 调度线程（Coordinator Thread）：接收 `UiCommand::StartBatch`，使用 rayon 或有界工作池控制并发度（OCR 并发数默认设为 `min(CPU物理核数 / 2, 2)`，防止显存/内存溢出）。
- 进度事件（`PipelineEvent`）：
  - `PageClassified { task_id, page_idx, route }`
  - `ProgressUpdated { task_id, current_page, total_pages, stage }`
  - `TaskCompleted { task_id, output_path, warnings }`
  - `TaskFailed { task_id, error_msg }`

## 5. 目录结构与打包分发规范

```text
coni-pdf-to-epub-converter/
├── Cargo.toml                  # Workspace 定义 (resolver = "2")
├── AGENTS.md                   # AI Coding Agent 开发规范与安全红线
├── TASKS.md                    # 原子化任务执行清单
├── docs/
│   ├── PRD.md
│   └── TECH_SPEC.md
├── crates/
│   ├── core-pipeline/          # 核心转换库
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs
│   │       ├── error.rs        # thiserror 统一错误定义
│   │       ├── model.rs        # Semantic IR 与配置结构体
│   │       ├── classifier.rs   # 单页自动判别器
│   │       ├── text_extract.rs # 矢量文本坐标聚类、页眉过滤与目录推断
│   │       ├── ocr_engine.rs   # ONNX Runtime + PP-OCR 推理与阅读序重组
│   │       ├── model_mgr.rs    # OCR 模型校验与后台下载器
│   │       └── epub_writer.rs  # EPUB 3.0 规范打包与原子落盘
│   └── app-nsh/                # Windows NSH 桌面应用
│       ├── Cargo.toml
│       ├── build.rs            # Windows 资源清单 (DPI Awareness / Icon)
│       └── src/
│           ├── main.rs         # NSH 窗口初始化与事件循环
│           ├── state.rs        # UI 状态管理与跨线程 Channel 桥接
│           └── ui/
│               ├── mod.rs
│               ├── toolbar.rs  # 顶部全局配置与添加文件栏
│               ├── queue.rs    # 批量文件列表与进度条组件
│               └── preview.rs  # 单页缩略图、路由标签与模式切换面板
└── assets/
    ├── pdfium.dll              # Windows x64 Pdfium 二进制
    └── default.css             # EPUB 内置排版样式表
```