<img src="assets/AppIcon_1024.png" width="96" height="96" align="right" alt="Doudive">

# Doudive

**小月点刀（@xiaoyuediandao）** · [原始仓库](https://github.com/xiaoyuediandao/Doudive) · [MIT 许可](LICENSE)

[下载最新版 DMG](https://github.com/xiaoyuediandao/Doudive/releases/latest) · [安装与快速上手](#安装与快速上手) · [多引擎架构](#多引擎与模型支持) · [明暗外观对照](docs/appearance/README.md) · [CLI 与 MCP](#cli-与-mcp-服务) · [构建与验证](#构建与验证)

原生 macOS 14+ 实时桌面操控助手。基于 Rust + AppKit / ScreenCaptureKit / Accessibility 构建，支持 **火山方舟（Seed-Realtime）**、**OpenAI（Realtime 全双工 / GPT-6 系列双脑）** 与 **Gemini Live** 三大实时引擎。用语音或文字直接下达指令，边说边做、全桌面应用感知、iPhone 镜像操控、屏幕透明标注与 Word 标书安全修订一体化完成。

默认静默执行——正常完成不弹多余回复、不播报合成语音；仅在明确提问、任务受阻或触发高风险安全确认时显示原生 Markdown 卡片或简短提示。

---

## 核心特性

### 1. 三引擎实时架构（自由切换）
- **火山方舟（默认）**：`doubao-seed-2-1-lite-ultra-vision-260920` 响应式视频帧流 + KV 前缀缓存默认开启 + `Seed-Realtime` 全双工直连 WebSocket，可选双路流式识别 2.0 与 `Seed Evolving` 遇阻复核。
- **OpenAI 全双工一体 & 双脑旗舰**：
  - **全双工一体（`gpt-realtime-2.1` / `gpt-realtime-2.1-mini`）**：原生 Realtime GA WebSocket、`TCP_NODELAY`、单帧最新桌面 + AX 控件原子替换、RTT 自适应画质压缩、随时开口打断。
  - **双脑旗舰（`gpt-6.1-terra` / `gpt-6.2-sol` / `gpt-6.3-astra` / `gpt-5.4` 等）**：`gpt-live-transcribe` 流式听觉 + **OpenAI Responses WebSocket 持久连接池**（`generate: false` 零 Token 预热，热切零等待），GPT-6 快速模式默认 `reasoning.effort = "none"`，强制工具调用（`tool_choice: "required"`）与跨任务滚动记忆。支持自定义 `Base URL` 与自定义模型 ID。
- **Gemini Live（`gemini-4-live`）**：原生 `v1beta` `BidiGenerateContent` 双向视频流 WebSocket，支持 `proactiveVideo`、上下文滑动压缩、断线恢复与 `NON_BLOCKING` 异步工具调用。

### 2. 「边说边做」全双工语音与近场降噪
- **硬件回声消除（VPIO）+ 双重近场门限**：服务端 `near_field` 降噪结合本地自适应 `NearFieldGate`（320ms 预录 + 950ms 拖尾保护），过滤环境杂音、电视视频声与旁人闲聊；智能断句避免“嗯，”“帮我，”等短碎片误触发。
- **模型优先意图接管**：执行过程中继续说话不会盲目中断当前任务，每个语义分句会实时注入执行循环，由模型直接决定补充要求、纠正目标、切换任务或立即停止。
- **预连接音频缓冲**：按下开麦后立刻开口说话也不会丢字（最长缓存 4 秒预连接音频）。
- **紧急制动**：一秒内连按两次 **Esc**（未开启输入监听时自动切换为 **⌃⌥⌘.**）瞬间中止操作并关闭麦克风。

### 3. 全桌面应用感知与 iPhone 镜像操控
- **跨空间应用感知**：每步自动注入前台/后台/其他桌面空间的 `[运行中应用]` 与 0–1000 归一化 `[AX_TREE]`，支持中英文应用名智能唤醒与切换；点击非前台窗口时自动先行激活，避免游戏或画布类应用吞掉第一击。
- **快照绑定防漂移**：工具调用绑定模型推理时看到的画面与 AX 快照，支持控件中心吸附与标题二次核验；画面变化后自动丢弃过时的鼠标点击并重新规划；看不清细节时自动调用 `gui_zoom` 局部高清放大。
- **iPhone 镜像（ScreenContinuity）深度适配**：无 AX 控件的镜像画面支持直接视觉点按、拖拽滑动；输入文本时通过通用剪贴板暂存（1.5 秒同步后自动还原原剪贴板）并优先经原生菜单栏 `AXPress` 触发「全选 / 粘贴」，回退采用硬件级修饰键和弦（`kCGEventFlagsChanged` + 左修饰位掩码），彻底避免镜像窗口漏打裸字母。

### 4. 全新原生界面、Markdown 回答卡与自动淡出标注
- **曜石深色主题与四套配色**：默认**海湾蓝**（深色采用高对比度曜石底色，浅色保持纯净 macOS 质感），另有**极光青**、**星云紫**、**日落橙**，支持跟随系统、固定浅色或固定深色。
- **极简单胶囊悬浮条**：顶部液态玻璃悬浮条搭配下方独立发光六瓣标志，集成 16 柱实时声波与 Dock 往返飞行动效（遵循系统「减少动态效果」）；执行输入时自动进入鼠标穿透（`PillPassThrough`）。
- **原生 AppKit Markdown 回答卡**：零 HTML 解析，原生渲染标题、有序/无序悬挂缩进列表、行内代码胶囊、代码块、粗体与高亮链接，支持一键复制、鼠标悬停暂停倒计时自动隐藏与「查看上次回答」。
- **自动淡出透明屏幕标注**：Live 与 Guide 模式均支持画圈、方框、箭头、聚光灯与气泡批注，全程键鼠穿透，并在 10 秒后平滑淡出清理，绝不残留遮挡。
- **专业单色时间戳运行记录**：设置内按 `TIME / SCOPE / EVENT` 分栏展示，支持「全部 / 指令 / 执行 / 异常」筛选、最近一次请求耗时遥测与一键复制日志。

---

## 安装与快速上手

### 安装安装包
1. 点击苹果菜单「关于本机」确认芯片型号，前往 [GitHub Releases](https://github.com/xiaoyuediandao/Doudive/releases/latest) 下载对应安装包：
   - **Apple 芯片（M 系列）**：`Doudive-<版本>-arm64.dmg`
   - **Intel 芯片**：`Doudive-<版本>-x86_64.dmg`
   - 均支持 **macOS 14 及以上版本**。
2. 退出旧版后打开 DMG，将 **Doudive** 拖入右侧 **应用程序** 并从「应用程序」启动。
3. **首次打开**：如发布页注明为临时签名预览包，先核对来源与 `SHA256SUMS`，再按 [Apple 官方指引](https://support.apple.com/zh-cn/102445) 在「系统设置 → 隐私与安全性」中选择「仍要打开」。
4. **自动更新**：内置 Sparkle 2.11，默认每 6 小时检查更新，校验 Ed25519 签名清单与安装包并按芯片匹配下载，退出时自动安装。可通过菜单栏手动「检查更新…」或关闭自动更新。详见[安装、发布与签名说明](docs/release.md)。

### 权限与密钥配置
1. 启动 `Doudive.app`，在菜单栏打开「设置 → 隐私与权限」，按需授予：
   - **屏幕录制**（必需）：实时理解桌面画面与定位控件
   - **辅助功能**（直接执行/后台模式必需）：点击、输入与读取控件树
   - **麦克风**（语音控制必需）：接收实时语音指令
   - **输入监听**（可选）：键鼠接管让出与全局双击 `Esc` 急停
2. 打开「设置 → 模型与连接」，选择 **火山方舟**、**OpenAI** 或 **Gemini Live**，填入对应 API Key 并保存（加密存入本机 macOS 钥匙串），点击右上角 **测试连接** 验证连通性。
   - 使用火山方舟实时语音时，另需在「设置 → 语音与画面 → 豆包语音 API Key」保存 `Seed-Realtime` 密钥并开启「优先使用 Seed-Realtime」。
   - 使用 OpenAI 时，单个 `OPENAI_API_KEY` 即可同时驱动 Realtime 语音与 GPT-6 系列视觉执行，无需额外语音密钥。

### 基本操作与快捷键

| 操作 | 默认快捷键 | 说明 |
| --- | --- | --- |
| 显示 / 隐藏悬浮条 | `⌃Space` | 可在「通用 → 快捷键」更换或关闭 |
| 开启 / 关闭语音 | `⌘D` | 开启后可持续对话、边说边做；可更换或关闭 |
| 立即停止任务并关麦 | 双击 `Esc` | 未启用输入监听时为 `⌃⌥⌘.` |
| 打开设置 | `⌘,` | 在应用内打开设置窗口 |
| 文字指令换行 / 提交 | `Shift+Enter` / `Enter` | 执行中点回输入框可直接补充指令 |

### 四种工作模式

| 模式 | 适用场景 | 行为说明 |
| --- | --- | --- |
| **直接执行（Live）** | 日常全自动操作 | 结合画面、AX 控件树与键鼠直接完成多步任务，同时支持屏幕标注 |
| **屏幕指引（Guide）** | 教学、找入口、防误触 | 仅在屏幕叠加圈选、箭头、聚光灯与文字提示，绝不接管键鼠 |
| **优先使用辅助功能（Background）** | 降低指针打扰 | 优先通过 Accessibility API 操作控件，仅必要时移动系统光标 |
| **预演（Dry-Run）** | 重要数据操作前验证 | 以虚线框和标注展示计划操作位置，不向系统注入真实键鼠事件 |

### 常见用法示例

| 场景 | 可以这样说 / 输入 |
| --- | --- |
| 跨应用切换 | “打开日历看看明天上午有什么安排，顺便切回备忘录记一下” |
| 网页检索与整理 | “用 Safari 打开火山引擎官网看看最近发布了什么新模型，在下载目录整理成一份 Markdown” |
| 边说边补充 / 纠偏 | 执行途中直接说：“补充一下，按价格从低到高排，先不要下单” 或 “换个任务，打开终端” |
| iPhone 镜像操控 | “点开 iPhone 镜像里的微信，给测试群发一条‘会议改到三点’” |
| 屏幕指路 | “帮我用箭头指一下页面里的导出按钮，别点” |
| 表格按条件优选 | “在预算 600 元内选出评分最高的组合并点预览，停在预览页” |
| Word 标书修订 | “把标书甲第 4 段复制到标书乙第 3 段后，全文把‘旧名称’换成‘新名称’并润色措辞” |
| 精准改字与拖拽 | “把备注框里‘周二下午’改成‘周三上午’，再把左侧卡片拖到待审核区” |

---

## 多引擎与模型支持

### 服务商与内置预设

| 服务提供商 | 默认模型 | 可选内置模型 | 实时语音通道 |
| --- | --- | --- | --- |
| **火山方舟（Volcengine Ark）** | `doubao-seed-2-1-lite-ultra-vision-260920` | Seed 2.2 Turbo、DeepSeek V4.1 Flash、Seed 2.0 Mini、Seed Evolving、Seed 2.1 Lite、Seed 2.1 Pro、Coze 2.2 Turbo、自定义接入点 (`ep-...`) | `Seed-Realtime` WebSocket（可选双路流式识别 2.0；断线自动回退方舟音频/视频） |
| **OpenAI** | `gpt-realtime-2.1` | `gpt-realtime-2.1-mini`、`gpt-6.1-terra`、`gpt-6.1-sol`、`gpt-6.2-sol`、`gpt-6.3-astra`、`gpt-5.4`、自定义模型 ID & Base URL | Realtime 全双工一体 / `gpt-live-transcribe` 流式听觉 + Responses WS 持久连接池 |
| **Gemini Live** | `gemini-4-live` | 自定义 Gemini Live 模型 ID | Gemini Live `v1beta` 原生双向视频 + 音频 WebSocket |

### 凭证与配置存储
所有密钥优先存入 **macOS 钥匙串（Keychain）**，绝不打包进应用，日志自动脱敏。也可以通过环境变量或在应用旁 / 工作区 / `~/Library/Application Support/Doudive/` 创建权限为 `600` 的 `.env` 文件（模板见 [.env.example](.env.example)）：

| 变量名 | 用途 |
| --- | --- |
| `ARK_API_KEY` | 火山方舟 Responses 与 System One |
| `DOUDIVE_REALTIME_API_KEY` | 豆包语音 Seed-Realtime / 流式识别 2.0 |
| `OPENAI_API_KEY` | OpenAI Realtime 全双工、流式转写与 GPT-6 系列 Responses API |
| `GEMINI_API_KEY` | Gemini Live 全双工视频流 API |

- 解析优先级：`macOS Keychain → 环境变量 → 工作区/应用旁 .env → ~/Library/Application Support/Doudive/.env`。
- 应用配置文件位于 `~/Library/Application Support/Doudive/config.toml`；外观配色与全局快捷键保存在系统偏好设置中。

---

## 界面、外观与高级能力

![输入指令与悬浮条](docs/appearance/bay-light/command.webp)

[![四种主题色的明暗对照](docs/appearance/overview.png)](docs/appearance/README.md)

[明暗配色与动效总览](docs/appearance/README.md) · [通用设置](docs/appearance/bay-light/general.webp) · [模型与连接](docs/appearance/bay-dark/models.webp) · [语音与画面](docs/appearance/bay-light/voice.webp) · [隐私与权限](docs/appearance/bay-light/privacy.webp) · [屏幕指引](docs/appearance/bay-light/guide.webp)

### Word（`.docx`）安全副本修订
在 Microsoft Word 中打开本地 `.docx` 并保持在前台，开启「隐私与权限 → 编辑 Word 副本」后即可口头或文字要求跨文件复制段落、全文替换词句或润色正文：
- 仅在本地校验文件与段落后写入同目录的 `文件名（修订稿）.docx` 并用 Word 打开，**绝不覆写原文件或未保存内容**。
- 简单精确替换在本地直接执行；语义改写发送相关段落给模型并设置 `store: false`。提交前请务必在 Word 中核对金额、编号与版式。

### 安全边界与隐私说明
- **本地高风险拦截**：识别提交、发送、支付、删除等高风险动作时弹出倒计时确认面板，超时默认取消；可在设置中额外开启方舟 System One 安全复核。
- **密码框硬保护**：系统标记为安全输入（Secure Text Field）的密码框与 Doudive 自身窗口始终硬拦截，绝不注入文本。
- **人工接管即让出**：检测到你移动鼠标、打字、滚动或切换窗口时立即让出控制权。
- **数据流向透明**：仅在执行任务或开启语音时发送当前画面、受限的前台控件摘要与语音流；关麦且任务结束后立即释放采集。请勿在敏感隐私窗口前开启语音。

### 语音诊断工具
遇到麦克风电平、断句或连接排查需求时，可在「设置 → 运行记录 → 语音诊断…」或菜单栏开启单次诊断（最长 90 秒）：
- 默认逐秒写入脱敏状态日志 `~/Library/Logs/DoudiveVoice/Doudive-voice-*.jsonl`（不含设备名、密钥、画面或指令原文）。
- 仅当手动勾选「仅本次附上原始资料」时，结束才提示另存 `Doudive-Private-*.zip`（含双路 16 kHz WAV、降频无声屏录与转写文本）；应用绝不自动上传任何诊断文件。

---

## CLI 与 MCP 服务

`doudive` 可执行文件同时内置完整的命令行工具与本地 **MCP（Model Context Protocol）** 服务，方便自动化脚本、评测与其他 AI Agent 集成：

```bash
# 查看或切换实时引擎与模型
doudive backend
doudive backend openai --model gpt-6.1-terra
doudive backend openai --model gpt-realtime-2.1
doudive backend gemini --model gemini-4-live
doudive backend volcengine

# 将 OpenAI / Gemini API Key 安全写入 macOS Keychain
doudive set-openai-key
doudive set-gemini-key

# 诊断系统权限、密钥来源与云端连通性 / 2 秒本机音视频设备自检
doudive doctor
doudive check-devices

# 导出当前前台应用的可读无障碍控件树（0–1000 坐标）
doudive ax-dump --limit 50

# 无头单次任务执行（与 GUI 共用同一套运行时）
doudive run --prompt "打开计算器计算 128 乘以 64" --mode live --speed fastest

# 运行多模型延迟与视觉定位基准测试
doudive bench

# 启动 stdio JSON-RPC 2.0 MCP Server（暴露 doudive_observe_ax / doudive_click / doudive_screenshot_stats）
doudive mcp
```

---

## 构建与验证

### 环境要求
- macOS 14+、Xcode 命令行工具与 macOS SDK
- Rust（推荐 `1.98.1`，参见 `.github/workflows/ci.yml`）
- Python 3.12+

### 本地构建与测试
本地打包脚本 `./scripts/bundle_macos.sh` 会自动检查并复用匹配的签名身份（或通过 `DOUDIVE_SIGN_IDENTITY` 指定证书指纹），仅生成项目目录下的 `Doudive.app`，不会覆盖 `/Applications` 中的已安装副本。

```bash
# 构建并运行本地应用包
./scripts/bundle_macos.sh
open ./Doudive.app

# 代码格式、全量测试与 Clippy 严格检查
cargo fmt --all -- --check
cargo test --workspace --locked --all-features --all-targets
cargo clippy --workspace --locked --all-features --all-targets -- -D warnings

# 源码安全审计、离线单测与基准校验
python3 scripts/release/audit_source.py
python3 -B -m unittest discover -s scripts/check -p 'test_*.py'
python3 -B scripts/check/benchmark_summary.py --check
python3 -B scripts/check/paired/audit.py
```

通过已签名应用包运行 `doctor` / `check-devices`（确保使用应用自身权限而非终端权限）：

```bash
logdir="$(mktemp -d)"
for mode in doctor check-devices; do
  touch "$logdir/$mode.log"
  open -g -n -W --stdout "$logdir/$mode.log" ./Doudive.app --args "$mode"
  cat "$logdir/$mode.log"
done
```

### 延伸文档
- [架构设计与接口边界](docs/architecture.md) · [连续控制设计](docs/continuous-control.md) · [公开资料查阅范围](docs/public-reports.md)
- [2.0 同机对照交互报告](docs/benchmarks/v2/index.html) · [验收说明](docs/benchmarks/v2/README.md) · [真实链路测试](docs/benchmarks/v2/transport/README.md) · [双路语音测试](docs/benchmarks/v2/voice-streaming/README.md)
- [验证记录](docs/verification.md) · [真实窗口回归](docs/regression.md) · [连续执行测试清单](docs/continuity-checks.md) · [分发签名与自动更新](docs/release.md)

---

## 开源与署名

Doudive 由 **小月点刀（@xiaoyuediandao）** 创建并以 [MIT 许可证](LICENSE) 发布。[原始项目](https://github.com/xiaoyuediandao/Doudive) 地址与作者署名同列于版权声明。分发本软件的副本或实质性部分时，请保留含作者和来源的完整版权声明与许可声明。第三方组件遵循各自的许可，发布包内附 `THIRD_PARTY_NOTICES.txt`。
