# 技术架构设计文档 (TECH_SPEC) - coni-pdf-to-epub-converter V1.2

## 1. 总体架构升级：两遍扫描（Two-Pass）与矢量几何融合

V1.2 在 V1.1 统一 `LayoutIR` 基础上引入 **字符级基线重构**、**矢量路径提取** 与 **全书两遍扫描（Two-Pass）引擎**，解决单页局部统计失真与复杂版式元素缺失问题。

```text
[Pdfium 提取层]
  ├─ 单字符流 (CharBox + Unicode + FontMeta) ──> [基线聚类 & 自适应字距空格合成 + PUA/控制符清洗]
  ├─ 矢量路径 (PathObject 线段 & 填充矩形)  ──> [RuleLine / FillBox 提取]
  └─ 图像对象 (ImageObject)                  ──> [ImageRegion]
                                                      │
                                                      ▼
                                         PageIR v1.2 (归一化坐标)
                                                      │
         ┌────────────────────────────────────────────┴────────────────────────────────────────────┐
         ▼ (Pass 1: 全书只读统计建模)                                                               ▼ (Pass 2: 带先验版面重构)
┌─────────────────────────────────┐                                               ┌─────────────────────────────────────────┐
│ BookLayoutModel (全书先验模型)   │ ─────────────── 注入先验约束 ───────────────> │ 1. 矢量横线隔离 & 统计页眉/页脚过滤     │
│ - 标准版心 [x0, y0, x1, y1]     │                                               │ 2. 有线/无线表格 & Callout框 & TOC页识别│
│ - 双栏中缝先验 gutter_x (0.0~1) │                                               │ 3. 竖线硬分割 + 先验增强 XY-Cut 分栏    │
│ - 正文众数字号 & 标准缩进步长    │                                               │ 4. 边注附着 & 首字下沉合并              │
└─────────────────────────────────┘                                               │ 5. 列表/代码块(去行号)/脚注抽离/短行判定 │
                                                                                  │ 6. 词典辅助英文断词 & 跨页拼接          │
                                                                                  └────────────────────┬────────────────────┘
                                                                                                       ▼
                                                                                         DocumentAST v1.2 (富语义树)
                                                                                                       │
                                                                                  ┌────────────────────┴────────────────────┐
                                                                                  ▼                                         ▼
                                                                     [EPUB 3 XHTML + 弹窗脚注 + CSS]          [--dump-debug-pages PNG 叠加图]
```

## 2. 核心数据结构扩展 (crates/layout-ir/src/ir.rs)

### 2.1 PageIR 增强（新增矢量线条与填充框）

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineOrientation {
    Horizontal,
    Vertical,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleLine {
    pub bbox: NormRect,
    pub orientation: LineOrientation,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FillBox {
    pub bbox: NormRect,
    pub has_border: bool,
    pub is_shaded: bool, // 浅色底纹（用于 Callout 框或代码块背景识别）
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageIR {
    pub page_index: usize,
    pub width_pt: f32,
    pub height_pt: f32,
    pub elements: Vec<RawElement>,
    pub rule_lines: Vec<RuleLine>, // 新增：页面矢量分割线
    pub fill_boxes: Vec<FillBox>,  // 新增：文本框/底纹矩形
}
```

### 2.2 DocumentAST 富语义块 (SemanticBlock)

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParagraphKind {
    Prose, // 标准长散文：应用 text-indent: 2em 与 text-align: justify
    Plain, // 短行/名单/版权信息：应用 text-indent: 0 与 text-align: left
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FootnoteItem {
    pub id: String,      // 如 "fn-ch1-1"
    pub marker: String,  // 如 "1" 或 "*"
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum SemanticBlock {
    Heading { level: u8, text: String, page_idx: usize },
    Paragraph { text: String, kind: ParagraphKind },
    List { ordered: bool, items: Vec<String> },
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    CodeBlock { code: String, language: Option<String> },
    Callout { title: Option<String>, paragraphs: Vec<String> },
    MarginNote { text: String },
    TocEntry { title: String, page_label: String, target_chapter: Option<String> },
    Image { image_id: String, caption: Option<String> },
    FootnoteSection { notes: Vec<FootnoteItem> },
}
```

## 3. 核心算法详细设计

### 3.1 字符级重构与自适应字距空格合成 (crates/core-pipeline/src/text_extract.rs)

1. **单字符提取与畸形字形清洗（GlyphSanitizer）**
   - 遍历 Pdfium FPDFText 单字符序列，获取 unicode 与 NormRect。
   - 连字与控制符映射：
     - 位于行尾的 U+0002、U+001F、U+00AD 统一归一化为软连字符标记 `\u{00AD}`。
     - 前后紧邻 ASCII 字母的 TeX/Type1 偏移控制符映射：U+000B -> `"ff"`、U+000C -> `"fi"`、U+000D -> `"fl"`、U+000E -> `"ffi"`、U+000F -> `"ffl"`。
     - 过滤其余不可见控制字符（`< 0x20` 且非 `\n`/`\t`）与零宽空格 U+200B。

2. **视觉基线聚类成行**
   - 计算每个字符的中心 Y 坐标 `cy = (y0 + y1) * 0.5` 与字符高度 `ch = y1 - y0`。
   - 按 `cy` 聚类（容差 `|cy_a - cy_b| < 0.45 * min(ch_a, ch_b)`），同一聚类内按 `x0` 严格升序排列。

3. **自适应字距空格阈值（Adaptive Space Threshold）**
   - 收集当前行内所有相邻字符间距 `gap = curr.x0 - prev.x1`（排除负重叠 `gap < -0.1 * font_size`）。
   - 若存在大于 `0.15 * font_size` 的间隙样本，计算间隙分布的低谷分界点：

     ```text
     space_thresh = clamp(median_positive_gap * 1.6, 0.18 * font_size, 0.35 * font_size)
     ```

   - 当 `gap >= space_thresh` 时：插入且仅插入 1 个空格 `' '`（自动折叠两端对齐拉宽的词间距）。
   - 若 `gap >= 1.8 * font_size`（如左右两端对齐的名单姓名），记录跨度断点标记 `has_wide_gap = true` 供表格/名单检测器使用，文本层仍折叠为单空格。
   - 标点后补空格兜底：英文逗号 `,` 或分号 `;` 后紧邻 ASCII 大写字母（非数字千分位）时，自动补充一个空格。

### 3.2 矢量路径提取 (PathExtractor)

- 遍历 Pdfium 页面 `FPDF_PAGEOBJ_PATH`，计算路径包围盒 `NormRect`：
  - 水平分割线：`width >= 0.25 && height <= 0.006` -> `RuleLine::Horizontal`。
  - 垂直分割线：`height >= 0.20 && width <= 0.006` -> `RuleLine::Vertical`。
  - 底纹/边框矩形：包围盒面积 `0.02 <= area <= 0.85` 且内部包含文本元素 -> `FillBox`。

### 3.3 全书两遍扫描建模 (BookLayoutProfiler)

在 Pass 1 遍历全书 `PageIR` 构建 `BookLayoutModel`：

- **版心边界（Content Box）**：取全书所有正文元素 `x0` 的 5% 分位数与 `x1` 的 95% 分位数，得到 `[book_x0, book_x1]`。
- **双栏中缝强先验（gutter_prior）**：
  - 统计全书每页中心区域 `[0.42, 0.58]` 内检测到的中缝中心坐标 `gx` 直方图（桶宽 0.01）。
  - 若某个桶的命中页数占比 `>= 40%`，锁定 `gutter_prior = Some(peak_gx)`。Pass 2 执行 XY-Cut 时，优先在 `gutter_prior ± 0.02` 范围内验证并切分双栏，防止局部跨栏元素干扰分栏判定。

### 3.4 增强版面分割与特殊区域剥离 (crates/layout-ir/src/xycut.rs)

1. **水平线硬隔离**
   - 顶部 `y <= 0.12` 存在 `RuleLine::Horizontal` 时，线上方元素直接归入页眉候选区剔除。
   - 底部 `y >= 0.72` 存在 `RuleLine::Horizontal` 时，线下方小字号文本直接送入 `FootnoteExtractor`。

2. **竖线硬分栏与非对称边注识别**
   - 若 `0.38 <= x <= 0.62` 存在 `RuleLine::Vertical`，直接沿该竖线切分左右两栏。
   - 若 XY-Cut 切分出左右两栏宽度比 `min_w / max_w < 0.38`（如 22% 窄边栏 + 75% 主栏），将窄栏标记为 `MarginNote`，按 `y0` 坐标挂载到主栏最邻近段落之后。

3. **首字下沉（Drop Cap）合并**
   - 检测单字符（`text.chars().count() == 1`）、字号 `>= 1.8 * body_font_size` 且右侧紧邻 2~3 行正文左边界对齐的元素，将其文本拼接到右侧第一行行首，并继承正文字号。

### 3.5 结构化语义提取器 (crates/layout-ir/src/semantic.rs)

- **目录页检测（TocDetector）**：若单页内超过 35% 的行包含连续引导符（`\.{3,}`、`·{3,}`、`-{3,}`）且行尾匹配页码数字，标记整页为目录页，按行输出 `TocEntry`，禁用散文段落合并。
- **列表识别（ListDetector）**：连续多行以项目符号（`^[•●▪◆➢\-\*]\s+`）或序号（`^(\d+[\.\)、]|[a-zA-Z][\.\)])\s+`）开头，且后续折行具备悬挂缩进（`cont.x0 > bullet.x0 + 0.5 * font_size`），聚合为 `SemanticBlock::List`。
- **表格识别（TableDetector）**：
  - 优先检测由 `RuleLine` 交叉构成的封闭网格区域，将单元格内文本按行列聚合为 `SemanticBlock::Table`。
  - 其次检测连续 `>= 3` 行均存在 `>= 2` 处宽间距（`has_wide_gap`）且列左边界 `x0` 对齐误差 `< 0.01` 的区块，重构为无线表格。
- **代码块行号剥离（CodeBlockCleaner）**：
  - 识别为 `CodeBlock` 后，检查所有行首是否存在匹配的递增整数前缀（如第 `i` 行以 `start + i` 开头且后跟空格），若连续 `>= 3` 行命中，自动裁剪行号与分隔空白，保留纯净代码缩进。
- **短行/散文分类与英文断词词典校验（ParagraphMerger）**：
  - 短行判定：计算段落内非末行的平均填充率 `avg_fill = mean(line.width / column.width)`。若 `avg_fill < 0.72` 或总行数 `== 1` 且无句末终止符，标记 `ParagraphKind::Plain`（不首行缩进、不两端对齐）。
  - 英文断词无空格拼接：
    1. 行尾含软连字符 `\u{00AD}` 或 `-`（且前接 ASCII 字母），剥离后无空格拼接。
    2. 双栏窄列无连字符截断：内置轻量高频英文词表（约 3 万词缀/词根哈希集合 `HashSet<&'static str>`），当 `prev` 末词 `w1` 不在词表中、`curr` 首词 `w2` 为小写字母开头，且 `format!("{}{}", w1, w2).to_lowercase()` 命中词表时（如 `sacr` + `amento` -> `sacramento`），执行无空格直接拼接。

## 4. EPUB 3 渲染与精排 CSS 规范 (crates/core-pipeline/src/epub_writer.rs)

### 4.1 弹窗脚注生成

- 正文中的上标引用（如 `[1]` 或上标小字数字）转换为：

```html
<a epub:type="noteref" href="#fn-ch1-1" class="footnote-ref">1</a>
```

- 章节末尾集中渲染 `FootnoteSection`：

```html
<section epub:type="footnotes" class="footnotes">
  <aside epub:type="footnote" id="fn-ch1-1"><p>1. 脚注详细内容...</p></aside>
</section>
```

### 4.2 升级版 assets/default.css

```css
body { font-family: serif; line-height: 1.65; margin: 5%; color: #1a1a1a; }
h1, h2, h3 { font-family: sans-serif; line-height: 1.3; margin-top: 1.5em; margin-bottom: 0.6em; break-after: avoid; }

/* 长散文段落：首行缩进 + 两端对齐 */
p.prose { text-indent: 2em; margin-top: 0; margin-bottom: 0.6em; text-align: justify; }

/* 短行/名单/版权信息：无缩进 + 左对齐，禁止两端对齐拉宽词距 */
p.plain { text-indent: 0; margin-top: 0.2em; margin-bottom: 0.3em; text-align: left; }

ul, ol { margin: 0.6em 0 0.8em 1.5em; padding-left: 1em; }
li { margin-bottom: 0.35em; line-height: 1.55; }

table { width: 100%; border-collapse: collapse; margin: 1em 0; font-size: 0.9em; }
th, td { border: 1px solid #ccc; padding: 0.4em 0.6em; text-align: left; }

blockquote.callout { border-left: 4px solid #4a90e2; background: #f4f8fc; padding: 0.6em 1em; margin: 1em 0; }
aside.margin-note { font-size: 0.85em; color: #555; border-left: 2px solid #bbb; padding-left: 0.8em; margin: 0.6em 0; }

pre { background: #f5f5f5; padding: 0.8em; border-radius: 4px; overflow-x: auto; white-space: pre-wrap; font-family: monospace; font-size: 0.9em; line-height: 1.4; text-indent: 0; }
.footnote-ref { font-size: 0.75em; vertical-align: super; text-decoration: none; }
.footnotes { border-top: 1px solid #ccc; margin-top: 2em; padding-top: 0.8em; font-size: 0.88em; }
```

## 5. 可视化调试叠加图工具 (--dump-debug-pages <dir>)

- 当传入 `--dump-debug-pages <dir>` 时，利用 Pdfium 将每页渲染为 1200px 宽背景图，使用轻量绘图库（`image` + `imageproc`）叠加绘制：
  - 绿色矩形：最终聚类的 `PhysicalLine` 边界
  - 蓝色矩形：`ImageRegion` 与识别出的 `Table` / `Callout` 区域
  - 红色线条：提取的 `RuleLine` 与 XY-Cut 分栏切割线
  - 左上角序号标签：最终 `DocumentAST` 块输出顺序编号（`#1, #2...`）
- 输出为 `page_0001_debug.png`，实现版面识别问题的秒级可视化定位。