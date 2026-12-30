# 技术架构设计文档 (TECH_SPEC) - coni-pdf-to-epub-converter V1.1

## 1. 架构演进概览

V1.1 在 **提取层（Pdfium / PaddleOCR）** 与 **构建层（EPUB Builder）** 之间插入 **Layout Reconstruction Engine（版面重构引擎）**，通过统一的 `LayoutIR` 解耦输入源差异。

```text
[Pdfium 矢量提取] ──┐
                    ├──> [统一归一化适配器] ──> PageIR (归一化坐标 0.0~1.0)
[PaddleOCR 识别]  ──┘                              │
                                                   ▼
                                   ┌───────────────────────────────┐
                                   │   Layout Reconstruction Pipe  │
                                   │ 1. 页眉/页脚统计过滤          │
                                   │ 2. 递归 XY-Cut 分栏与顺序恢复 │
                                   │ 3. 特征聚类 (字号/行高/等宽)  │
                                   │ 4. 几何规则段落合并 & 跨页拼接│
                                   │ 5. 语义块映射 (H1~H3/Code/Img)│
                                   └───────────────┬───────────────┘
                                                   ▼
                                           DocumentAST (语义树)
                                                   │
                                                   ▼
                                      [EPUB 3 XHTML + CSS 生成器]
```

请谨慎使用此类代码。

## 2. 核心数据结构设计 (crates/layout-ir)

### 2.1 归一化包围盒与原始图元

所有坐标统一转换为相对于当前页宽高的 `[0.0, 1.0]` 浮点数，消除 DPI 与页面尺寸（A4/Letter/B5）差异。

```rust
#[derive(Debug, Clone, Copy)]
pub struct NormRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

#[derive(Debug, Clone)]
pub enum RawElement {
    TextSpan(TextSpan),
    ImageRegion(ImageRegion),
}

#[derive(Debug, Clone)]
pub struct TextSpan {
    pub text: String,
    pub bbox: NormRect,
    pub font_size: f32,       // 矢量取真实 pt；OCR 取 bbox.height * page_height_pt
    pub is_bold: bool,
    pub is_monospace: bool,   // 矢量检测字体名含 Mono/Courier/Consolas；OCR 默认 false
    pub source: ExtractSource,// Vector | Ocr
}

#[derive(Debug, Clone)]
pub struct ImageRegion {
    pub bbox: NormRect,
    pub image_id: String,     // 关联提取或裁剪后的图像资源 ID
}
```

请谨慎使用此类代码。

### 2.2 语义文档树 (DocumentAST)

```rust
#[derive(Debug, Clone)]
pub enum SemanticBlock {
    Heading { level: u8, text: String, page_idx: usize }, // level: 1..=3
    Paragraph { text: String },
    CodeBlock { code: String },
    Image { image_id: String, caption: Option<String> },
    PageBreak,
}
```

请谨慎使用此类代码。

## 3. 核心算法管线详细设计

### 3.1 页眉/页脚识别与过滤 (HeaderFooterFilter)

- 候选区定义：顶部区域 `y1 <= 0.08`，底部区域 `y0 >= 0.92`。
- 双维度判定：
  1. 正则页码匹配：剥离空白与装饰符号（`-`、`—`、`/`、`第`、`页`、`Page`）后为纯数字或罗马数字，直接标记剔除。
  2. 跨页频次统计：对所有页面候选区文本做标准化（去除数字后转小写），若某文本在全书 ≥ 30% 的页面中出现且位置 y 偏移误差 < 0.015，判定为重复页眉/页脚并剔除。

### 3.2 递归 XY-Cut 分栏与阅读顺序恢复 (XyCutSorter)

- 基本原理：在当前矩形区域内，分别计算 X 轴（垂直投影）与 Y 轴（水平投影）的像素/文本框占用直方图，寻找连续空白谷底（Gap）。
- 切分优先级：
  1. 优先沿 Y 轴大空白（高度 > 2.5 * 行高）水平切分，从而将“顶部通栏大标题”与“下方双栏正文”分离。
  2. 在子区域内沿 X 轴中心区域（`0.35 <= x <= 0.65`）寻找贯穿该区域高度 ≥ 70%、宽度 ≥ 0.025 的垂直空白带（Gutter）。若存在，判定为双栏，递归执行 `sort(LeftRegion)` 后再执行 `sort(RightRegion)`。
  3. 不可再分的基本栏内，按 `y0` 升序排列；同一行内（y 重叠度 > 50%）按 `x0` 升序合并为物理行 `PhysicalLine`。

### 3.3 全书字号基准统计 (TypographyProfiler)

- 统计全书所有 `PhysicalLine` 的字号直方图（按 0.5pt 分桶，OCR 结果先做 K-Means k=3 聚类平滑抖动）。
- 众数字号（`body_font_size`）：字符总数最多的桶对应的字号。
- 标题阈值：
  - H1: `font_size >= body_font_size * 1.45`
  - H2: `font_size >= body_font_size * 1.25`
  - H3: `font_size >= body_font_size * 1.12` 且 `is_bold == true`

### 3.4 几何特征段落合并 (ParagraphMerger)

在同一栏内顺序遍历相邻两行 `prev` 和 `curr`：

1. 代码块优先捕获：若连续多行 `is_monospace == true` 或整体相对栏左边界缩进 > 0.06 且包含高频代码符号（`{`, `}`, `;`, `=>`, `::`, `fn `, `def `），聚合为 `CodeBlock`，保留相对缩进空格与硬换行。
2. 标题独立成块：字号命中 H1~H3 阈值且行数 ≤ 2 的，直接闭合前一段并输出 `Heading`。
3. 正文合并判定（同时满足以下条件则合并）：
   - 垂直间距正常：`curr.y0 - prev.y1 <= prev.height * 0.65`
   - 无新段首行缩进：`curr.x0 - column_left_x <= body_font_size_norm * 1.2`（排除中文空两格缩进）
   - 前一行未提前终止：`column_right_x - prev.x1 <= body_font_size_norm * 2.5`，或 `prev.text` 末尾不以强终止符（`。！？.!?”」`）结尾。
4. 中英文拼接规则：
   - 若 `prev.text` 以 `-` 结尾且前一个字符为 ASCII 字母，且 `curr.text` 以小写 ASCII 字母开头：移除 `-` 直接拼接（还原英文断词）。
   - 若边界两侧均为 ASCII 字母/数字：中间插入一个空格 `' '`；否则（中文/全角标点）直接拼接。
5. 跨页段落拼接：上一页最后一个 `Paragraph` 若未以强终止符结尾，且下一页第一个正文块非 `Heading` 且无首行缩进，自动跨页合并。

### 3.5 图像区域提取与防乱码机制

- 矢量 PDF：通过 Pdfium 获取页面内 `ImageObject` 与复杂矢量路径簇的 `NormRect`，若面积占比 > 0.03，导出为高压缩 JPEG/PNG 资源，并过滤落入该 `NormRect` 内部的碎片文字。
- 扫描 PDF：若接入版面检测（或基于连通域检测大图块），对 `ImageRegion` 直接从原页面渲染图中裁剪保存，不送入 OCR 文本识别，彻底消除插图内文字乱码。

## 4. EPUB 生成与 CSS 规范 (crates/epub-builder)

- 自动分章策略：遇到 H1（若全书无 H1 则降级按 H2）自动切分独立 XHTML 章节文件（`chapter_001.xhtml`），同步写入 `nav.xhtml` 与 `content.opf` spine。
- 内置精排 `style.css`：

```css
body { font-family: serif; line-height: 1.65; margin: 5%; color: #1a1a1a; }
h1, h2, h3 { font-family: sans-serif; line-height: 1.3; margin-top: 1.5em; margin-bottom: 0.6em; break-after: avoid; }
p { text-indent: 2em; margin-top: 0; margin-bottom: 0.6em; text-align: justify; }
pre { background: #f5f5f5; padding: 0.8em; border-radius: 4px; overflow-x: auto; white-space: pre-wrap; font-family: monospace; font-size: 0.9em; line-height: 1.4; text-indent: 0; }
figure { margin: 1.2em 0; text-align: center; }
figure img { max-width: 100%; height: auto; }
```

请谨慎使用此类代码。

## 5. CLI 接口变更

- 新增参数 `--layout-mode <auto|single|double|raw>`（默认 `auto`）。
- 新增调试参数 `--dump-layout-ir <path>`：可选导出中间 `PageIR` 与 `DocumentAST` 的 JSON 文件，便于定位特定 PDF 的版面识别问题。