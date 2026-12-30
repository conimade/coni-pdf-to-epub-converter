# 问题记录：真实 PDF 转换后正文大面积丢失、页眉/连字残留导致排版错乱

## 作者
- DeepSeek

## 现象
以真实 786 页 PDF（`TCP-IP Architecture, Design and Implementation in Linux.pdf`）第 xxviii 页 ACKNOWLEDGMENTS 为例，原版为单栏两端对齐的 4 个自然段 + 右上角签名，转换后：
1. 正文绝大部分行消失，只剩每段末行（如 `of inspiration in my life.`），页面内容严重缺失。
2. 页眉 `ACKNOWLEDGMENTS`、页码 `xxviii`（罗马数字）进入正文。
3. 文本出现控制字符与断词错误：`oppor\u{2}tunity`、`selfl essly`、`fi nish`、`co - authoring`、`brother - in - law`。

## 根因
- **正文丢失（主因）**：`crates/layout-ir/src/xycut.rs` 的 `find_vertical_gutter` 被页眉/页脚/签名误触发，把覆盖中线的正文行划入 `spanners`；随后 spanner 校验失败进入回退分支，但 `for s in spanners` 已消费 `spanners`，回退只恢复了 `left/right/top/bottom`，所有 `spanners` 被直接丢弃。
- **页眉残留**：`HeaderFooterFilter` 仅按全局 30% 频次过滤模板并识别页码，章节级页眉（如 `ACKNOWLEDGMENTS`，仅 1–2 页出现，且字号 7.5pt 小于正文 10pt）无法被过滤；罗马数字校验 `is_roman_numeral` 的重复次数实现对 `xxviii`/`xliv` 等多位数字误判为 false。
- **文本脏数据**：
  - 该 PDF 的行尾连字符字形映射为控制字符 `U+0002`，被原样写入正文，导致 `oppor\u{2}tunity` 无法正确拼接。
  - `fi`/`fl` 连字在 Pdfium 中产生重叠空格（空格 bbox 完全落入连字 bbox 内），被拼成 `fi nish` / `selfl essly`。
  - 排版引擎在连字符两侧使用空格间距，抽取为 `co - authoring`。

## 修复
- `crates/layout-ir/src/xycut.rs`：spanner 校验改为遍历引用，回退时恢复 `left + right + 全部 spanners`，任何 Gutter 误判都不再丢行。
- `crates/layout-ir/src/header_footer.rs`：
  - 重写罗马数字校验为经典位值语法（支持 `xxviii`、`xliv` 等）；
  - 统计正文字号众数，顶部页眉带内显著小字号（≤ 正文 88%）的单行直接视为章节级页眉过滤（保留正文同字号的唯一边注）。
- `crates/core-pipeline/src/text_extract.rs`：
  - 提取时把 `U+0002` 归一化为 `-`，丢弃其他控制字符；
  - 文本行拼装时跳过 bbox 明显重叠在前一字符内的连字幽灵空格。
- `crates/layout-ir/src/paragraph.rs` / `semantic.rs`：新增 `normalize_prose_text`，将字母间的 `x - y` 规范为 `x-y`，并应用到标题与段落。

## 本机验证
- 真实 PDF 第 xxviii 页 `reconstruct_pages` 输出 4 段完整正文、`M. A. V.` 签名；`ACKNOWLEDGMENTS` 与 `xxviii` 均被过滤，`opportunity`/`difficulty`/`finish`/`selflessly`/`co-authoring`/`brother-in-law` 全部正确。
- `cargo test -p layout-ir -j 1`：28 passed（新增罗马数字、正文规范化、单栏页眉+签名不丢行回归）。
- `cargo test -p core-pipeline -j 1`：71 passed + 7 黄金样本 passed。
- `cargo test -p app-nsh -j 1`：本机因系统页面文件不足（os error 1455）无法重新编译 NSH 依赖；本次未修改 `app-nsh`，此前版本测试通过。
