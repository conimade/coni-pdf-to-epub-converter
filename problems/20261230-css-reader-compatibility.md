# 问题记录：默认 EPUB 样式使用 Flexbox 导致部分移动端阅读器目录错位/溢出

## 作者
- AI Coding Agent（DeepSeek V4.1 Flash），T-607 修复。

## 现象
- **环境**：Windows，`coni-pdf-to-epub-converter` V1.2，导出 EPUB 的 `assets/default.css`。
- **操作步骤**：将生成的 EPUB 在微信读书 / Kindle 等较旧或不同内核的阅读器中打开目录、代码块、表格与图片页面。
- **预期结果**：目录标题与页码左右对齐，正文/标题/代码/图片在窄屏下不溢出且保留安全边距。
- **实际结果**：`.toc-entry` 依赖 `display: flex` + `justify-content: space-between`，部分阅读器不支持或实现异常导致页码错位；窄屏下缺少统一的断词与最大宽度约束。

## 根因
- **核心原因**：默认样式使用了阅读器兼容性较差的 Flexbox；`pre`/`table`/图片缺少统一的 `max-width`、`overflow-wrap` 与窄屏边距规则。
- **代码定位**：`assets/default.css` 的 `.toc-entry`、`table`、`pre`、图片规则。

## 修复
- **修改方案**：将 `.toc-entry` 改为 `display: table` + `.toc-title`/`.toc-page` 单元格左右对齐；全局补充 `overflow-wrap`/`word-break`、`max-width: 100%`；代码块允许自动换行并限制宽度；表格固定布局并允许单元格断词；增加 `@media (max-width: 480px)` 窄屏安全边距与紧凑字号。
- **代码变更**：仅修改 `assets/default.css`，并在布局桥接测试中增加无 Flexbox、TOC 表格布局及响应式约束断言。
- **边界处理**：全页图片章节保持无外边距铺满；深色模式规则保留。

## 本机验证
- **自动化测试**：`cargo test -j 1 --workspace` 通过，测试校验生成的 `styles/style.css` 不含 `display: flex`。
- **手动验证场景**：CSS 为纯标准属性，已核查目录、代码块、表格、图片在窄屏规则下均受 `max-width: 100%` 与断词保护（实际阅读器视觉验证需在设备端进行）。
