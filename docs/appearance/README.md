# Doudive 外观

在「设置 → 外观」选 **海湾蓝**、**松石青** 或 **暮光紫**，每种配色都支持跟随系统、浅色和深色。设置会自动保存在这台 Mac 上。悬浮条预览只展示外观，不会开启语音或操作桌面。

![悬浮条和任务标签的明暗对照](overview.png)

## 查看各页

下载仓库后用浏览器打开 [index.html](index.html)，可以切换六个设置页、悬浮条状态、屏幕指引和确认弹窗。点击图片可放大，按左右方向键切换，按 Esc 返回。下表可直接在 GitHub 里查看。

| 主题色 | 浅色 | 深色 |
| --- | --- | --- |
| 海湾蓝 | [外观](bay-light/appearance.webp) · [通用](bay-light/general.webp) · [任务标签](bay-light/task-label.webp) · [指引](bay-light/guide.webp) | [外观](bay-dark/appearance.webp) · [通用](bay-dark/general.webp) · [任务标签](bay-dark/task-label.webp) · [指引](bay-dark/guide.webp) |
| 松石青 | [外观](jade-light/appearance.webp) · [通用](jade-light/general.webp) · [任务标签](jade-light/task-label.webp) · [指引](jade-light/guide.webp) | [外观](jade-dark/appearance.webp) · [通用](jade-dark/general.webp) · [任务标签](jade-dark/task-label.webp) · [指引](jade-dark/guide.webp) |
| 暮光紫 | [外观](dusk-light/appearance.webp) · [通用](dusk-light/general.webp) · [任务标签](dusk-light/task-label.webp) · [指引](dusk-light/guide.webp) | [外观](dusk-dark/appearance.webp) · [通用](dusk-dark/general.webp) · [任务标签](dusk-dark/task-label.webp) · [指引](dusk-dark/guide.webp) |

## 配色与对齐约定

- 当前选择、输入焦点、语音波形和指引使用同一主题色。绿色表示已就绪，琥珀色表示待处理，红色用于移除确认。每个状态保留文字、图形或控件位置提示。
- 菜单栏使用单色模板，系统负责适配菜单栏底色。设置页和任务标签共享 Doudive 六瓣指针的轮廓，访达与程序坞保留应用原图标。
- 单行文字和图标共用垂直中线。标题带说明时以两行整体居中。输入内容和表单标签靠左，操作按钮和快捷键键帽内的文字居中。
- 旧版默认的标注颜色会自动适配外观。手动设置过的 `overlay_theme` 配色仍有效。把 `bg_hex`、`text_hex` 和 `accent_hex` 设为 `"auto"` 可恢复跟随应用。

## 在 macOS 上复测

运行 `./scripts/check/appearance.sh` 可离屏渲染 AppKit 控件，检查六种组合的文字对比度、图标与文字中线、模式切换、偏好恢复和已有标注的换色。PNG 输出到 `target/appearance/`。加 `--export` 可用 `cwebp` 更新此目录的无损 WebP 文件。

配色值在 [doudive_theme.m](../../crates/doudive-bridge/objc/doudive_theme.m)。示例使用虚构的任务和权限状态，不采集桌面或麦克风，不访问云端。历史测试对应的截图仍保留在 [screenshots](../screenshots/)。
