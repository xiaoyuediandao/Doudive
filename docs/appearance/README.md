# Doudive 外观

「设置 → 外观」默认选中 **海湾蓝**。极光青、星云紫和日落橙也都支持跟随系统、浅色和深色。切换主题会保存在本机，旧版的蓝色偏好仍对应海湾蓝。点「播放动效」可以试看片段，不会开麦、请求权限或操作桌面。

![悬浮条和任务标签的明暗对照](overview.png)

## 查看各页

下载仓库后用浏览器打开 [index.html](index.html)，可以切换六个设置页、悬浮条状态、权限引导、屏幕指引和确认弹窗。点「播放动效」可观看 [海湾蓝的原生演示](motion.webm)，也可以从播放框下方直接跳转到箭头归位或权限引导。在「屏幕指引」里可以切换箭头、单行提示和多行提示。选「悬浮条 → 任务标签」能单看任务标志和文字。点击图片放大，再点「显示中线」查看各行的位置。按左右方向键切换，按 Esc 返回。下表可直接在 GitHub 里查看。

| 主题色 | 浅色 | 深色 |
| --- | --- | --- |
| 海湾蓝 | [外观](bay-light/appearance.webp) · [通用](bay-light/general.webp) · [任务标签](bay-light/task-label.webp) · [指引](bay-light/guide.webp) | [外观](bay-dark/appearance.webp) · [通用](bay-dark/general.webp) · [任务标签](bay-dark/task-label.webp) · [指引](bay-dark/guide.webp) |
| 极光青 | [外观](jade-light/appearance.webp) · [通用](jade-light/general.webp) · [任务标签](jade-light/task-label.webp) · [指引](jade-light/guide.webp) | [外观](jade-dark/appearance.webp) · [通用](jade-dark/general.webp) · [任务标签](jade-dark/task-label.webp) · [指引](jade-dark/guide.webp) |
| 星云紫 | [外观](dusk-light/appearance.webp) · [通用](dusk-light/general.webp) · [任务标签](dusk-light/task-label.webp) · [指引](dusk-light/guide.webp) | [外观](dusk-dark/appearance.webp) · [通用](dusk-dark/general.webp) · [任务标签](dusk-dark/task-label.webp) · [指引](dusk-dark/guide.webp) |
| 日落橙 | [外观](sunset-light/appearance.webp) · [通用](sunset-light/general.webp) · [任务标签](sunset-light/task-label.webp) · [指引](sunset-light/guide.webp) | [外观](sunset-dark/appearance.webp) · [通用](sunset-dark/general.webp) · [任务标签](sunset-dark/task-label.webp) · [指引](sunset-dark/guide.webp) |

## 箭头、边光与权限

- 悬浮条获得输入焦点、收音或执行任务时，箭头离开 Dock，停在悬浮条下方。收音时波形和边光响应输入音量。编辑和任务都结束后，或悬浮条隐藏时，箭头归位。
- 仅在已有辅助功能授权时读取本应用的 Dock 位置。Dock 隐藏、在其他显示器上或位置暂时不可用时，箭头在相应的屏幕边缘淡入淡出，图标同步变化。动画不移动系统鼠标，也不会为定位弹出授权请求。
- 首次启动时若缺少录屏或辅助功能权限，应用会显示引导。点击按钮后才请求权限或打开系统设置。若列表中没有 Doudive，可从引导中拖入应用图标。麦克风可跳过。可随时从「设置 → 隐私与权限 → 权限引导」再次进入。
- 在 macOS「辅助功能 → 显示」开启「减少动态效果」后，箭头直接切换位置，光效静止，权限页保留图文提示。

## 配色与对齐约定

- 海湾蓝保留原来的界面背景和选中色，取用飞书 2026 主题的深蓝 `#1456F0`、天蓝 `#3EC3F7`、冰蓝 `#CEEAFE` 和高亮蓝 `#80A3FF`。深色模式调整小字和波形的亮度以保证对比度。绿色状态点表示已就绪，琥珀色表示待处理，红色用于移除确认。
- 菜单栏使用单色模板，系统负责适配菜单栏底色。设置页、任务标签、程序坞和引导页共用六瓣图标。访达保留原版蓝色应用图标，程序坞在运行时显示当前主题。
- 单行文字和图标共用垂直中线。标题和说明上下成组居中，提示气泡按整段可见字形的上下边界居中。多行指令左侧保留输入区，右侧麦克风和停止按钮与整段文字共用中线。输入内容和表单标签靠左，操作按钮和快捷键键帽内的文字居中。
- 旧版默认的标注颜色会自动适配外观。手动设置过的 `overlay_theme` 配色仍有效。把 `bg_hex`、`text_hex` 和 `accent_hex` 设为 `"auto"` 可恢复跟随应用。

## 在 macOS 上复测

运行 `./scripts/check/appearance.sh` 可离屏渲染 AppKit 控件，检查八种组合的文字对比度、模式切换、偏好恢复和已有标注的换色。脚本会在 1× 和 2× 下分别测量任务标签、悬浮条、导航、权限行、主题选择器、快捷键、提示气泡和确认窗的可见像素。任务标签中文字和标志的中线相差不得超过 0.5 点。气泡测试覆盖单行、自动折行、手动换行和中英混排，整段文字与气泡中线的偏差不得超过 0.5 点。其他抽样控件与行中线的偏差不得超过 1 点。

测试也会检查焦点切换、起飞前取消、途中反向、归位清理、屏幕边缘回退，以及授权状态改变和撤销。另有 [白底悬浮条样例](white-panel.png)，检查会在 1× 和 2× 下分别取 24 个位置，确认边光移动时透明窗口的外轮廓保持不变。使用离屏面板和模拟回调，不会申请真实权限。

- 2× PNG 输出到 `target/appearance/`。加 `--export` 用 `cwebp` 更新无损 WebP 和对照图。
- 加 `--frames` 输出关键帧。加 `--motion` 使用 FFmpeg 生成 60 fps 的 MP4 和本页使用的 WebM。视频使用模拟桌面、音量和授权回执。
- 加 `--icon` 在 `target/appearance/` 输出动态 Dock 图标的静态样张，保留仓库原始应用图标。

配色值在 [doudive_theme.m](../../crates/doudive-bridge/objc/doudive_theme.m)。示例使用虚构的任务和权限状态，不采集桌面或麦克风，不访问云端。历史测试对应的截图仍保留在 [screenshots](../screenshots/)。
