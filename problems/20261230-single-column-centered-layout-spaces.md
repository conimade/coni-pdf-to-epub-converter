# 问题记录：单栏居中页面单词粘连/空格丢失，并加固防误拆双栏

## 作者
- DeepSeek

## 现象
以真实 PDF（`TCP-IP Architecture, Design and Implementation in Linux.pdf`）的 IEEE Press Operating Committee / Publications 页面（第 2 页）为例，原版为单栏居中排版，转换后出现：
1. 居中短行存在被误拆为左右两栏的风险，导致阅读顺序错乱。
2. 单词间空格丢失并粘连：`formerDirector,SoftwareQualityInstitute`、`TheUniversityofTexasatAustin`、`AssociateProfessorUNCCharlotte`。
3. 跨行拼接时标点后缺空格：`15%discount`；同页不同文本碎片合并时也只对 ASCII 字母数字边界补空格。

## 根因
- `crates/core-pipeline/src/text_extract.rs` 的 `make_text_line`：内嵌斜体子集（`TimesTen-Italic`）不输出空格字形，或空格 bbox 退化为零尺寸被聚类丢弃；原逻辑仅按竖直重叠丢弃连字幽灵空格，但缺少依据视觉间距恢复单词边界的逻辑。
- `crates/layout-ir/src/xycut.rs` 的 `join_fragments`、`crates/layout-ir/src/paragraph.rs` 的 `join_paragraph_text`、`crates/core-pipeline/src/text_extract.rs` 的 `join_wrapped_text`：仅在两侧均为 ASCII 字母数字时补空格，行尾为 `%`、`,`、`)` 等标点时直接与下一行/碎片粘连。
- `find_vertical_gutter` 对单栏居中页面缺少回归保护：短行分居页面中线两侧时，理论上可能被误判为左右栏。

## 修复
- **字符层空格恢复**（`text_extract.rs`）：`make_text_line` 在相邻 ASCII 字符水平间隙超过 `max(fs * 0.12, 0.5pt)` 且中间无空格字形时补一个空格；规范空白字符，避免连续空格与幽灵空格。
- **碎片/跨行拼接规则**（三处统一）：非 CJK 边界默认补空格；句读/右括号/`%` 不与前文加空格，左括号与 `/` 后不加空格；连字符复合词（如 `well-Known`）保持紧连；中文/CJK 保持无缝拼接。
- **防误拆双栏回归测试**（`layout-ir/src/xycut.rs`）：新增居中单栏页面测试，断言短居中行不会被竖向切分为两栏，同时保留真实双栏论文的阅读顺序测试。

## 本机验证
- 真实 PDF 第 2 页 `reconstruct_pages` 输出为正确单栏顺序：
  - `former Director, Software Quality Institute`
  - `The University of Texas at Austin`
  - `James Conrad, Associate Professor UNC Charlotte`
  - `...receive a 15% discount on these titles...`
- `cargo test -p layout-ir -j 1`：30 passed。
- `cargo test -p core-pipeline -j 1`：单元测试 73 passed，黄金/性能测试 7 passed。
- 未修改 `app-nsh`；本机其测试仍受系统页面文件不足（os error 1455）影响。
