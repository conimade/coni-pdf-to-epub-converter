# 预览面板全量生成缩略图导致大 PDF 启动与转换期间内存过高

## 报告
  - 当前写报告者：AI Agent（DeepSeek）

## 问题
- **环境**：Windows 10.0.26300，786 页、110MB 的 TCP-IP PDF，Release 版桌面程序
- **复现步骤**：
  1. 打开大型 PDF，预览面板开始显示页面列表。
  2. 用户不滚动滚动条，后台仍为全部 786 页生成并加载缩略图。
  3. 转换期间 UI 每次刷新都会重建全部页面行。
- **预期结果**：仅对当前视口内可见的页面按需生成/渲染缩略图；用户滚动到新位置时再流式加载。
- **实际结果**：预览阶段一次性生成全部 786 张缩略图并渲染全部页面行，基线内存约 150MB 且转换期间持续膨胀；此前曾因每次更新深拷贝全部缩略图像素导致 OOM 崩溃。

## 原因
- **根本原因**：`InspectDone` 后立即启动后台线程遍历全部页面生成缩略图；预览面板使用普通 `scroll().children(rows)` 一次性构建全部页面行，未做列表虚拟化与视口懒加载。
- **代码定位**：
  - `crates/app-nsh/src/app.rs`：`spawn_thumbnail_worker` 全量遍历页面。
  - `crates/app-nsh/src/ui/preview.rs`：`scroll().children(rows)` 全量渲染。
- **现象验证**：修复前打开 786 页 PDF 后 12 秒内存即明显升高，预览阶段产生大量后台渲染任务；使用虚拟列表 + 视口回调后基线私有内存降至约 37MB。

## 修复
- **修改方案**：
  1. 预览列表改用 NSH 虚拟列表 `list(count, row)`，只创建视口附近的页面行，行内容通过 `dynamic` 按页响应状态更新。
  2. 移除全量缩略图后台线程；通过虚拟列表 `on_viewable_items_change` 回调获取当前可见页范围，按页去重后仅对可见页启动后台渲染，滚动到新页面时再按需加载。
  3. 缩略图请求状态使用 `Arc<Mutex<HashSet<usize>>>`，请求时不再触发 UI 重新渲染。
- **修改内容**：
  - `crates/app-nsh/src/ui/preview.rs`：`page_row` 行级响应式更新；`list` + `on_viewable_items_change` 懒加载。
  - `crates/app-nsh/src/state.rs`：`PreviewState` 增加 `requested` 集合。
  - `crates/app-nsh/src/app.rs`：删除 `spawn_thumbnail_worker`，新增按视口范围请求的 `request_thumbnails`。
- **边界处理**：切换选中文件会重置请求状态，旧任务的 `ThumbDone` 仍按 `task_id` 丢弃；已加载缩略图保留在内存中，来回滚动无需重新渲染；单页渲染失败不会阻塞其他页。

## 验证
- **自动化测试**：`cargo test -p app-nsh` 8 项通过；`cargo test -p core-pipeline` 57 项通过。
- **构建验证**：`cargo build --release -p app-nsh` 成功。
- **手动验证**：
  1. 打开 786 页 PDF 不滚动时，仅加载首屏可见缩略图，私有内存约 37MB（此前约 123MB）。
  2. 点击“开始转换”完整生成 EPUB，内存峰值约 268MB，转换结束后回落至约 47MB，进程全程未崩溃。
