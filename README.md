<img src="assets/AppIcon_1024.png" width="96" height="96" align="right" alt="Doudive">

# Doudive

**小月点刀（@xiaoyuediandao）** · [原始仓库](https://github.com/xiaoyuediandao/Doudive) · [MIT 许可](LICENSE)

[下载最新版](https://github.com/xiaoyuediandao/Doudive/releases/latest) · [核心能力](#核心能力) · [界面预览](#运行截图与界面展示) · [多引擎与模型](#多引擎与模型支持) · [安装与上手](#安装与快速上手) · [架构与安全](#技术栈与系统架构) · [CLI 与 MCP](#cli-与-mcp-服务) · [构建与验证](#构建与验证)

原生 **macOS 14+** 实时桌面操控与视觉陪看助手。基于 **Rust + Objective-C / AppKit / ScreenCaptureKit / Accessibility** 构建，采用 **原声语音 + 实时画面单跳直连** 架构，原生支持 **火山方舟（Doubao-Seed）**、**OpenAI（GPT-6.3 Astra / Eco 接力 / Realtime）** 与 **Gemini Live** 三大引擎。

开麦直接说话或在顶部 **刘海灵动岛** 输入指令，即可完成跨应用操控、网页信息整理落表、陪看视频解说、无人值守盯屏回复、iPhone 镜像操作、透明屏幕指路与 Word 文档安全修订。所有桌面回答默认以紧凑的 **深色液态玻璃浮板** 在屏幕边缘流式呈现，自动避让视频与核心正文，默认静音不打扰。

---

## 核心能力

### 1. 原声单跳双旗舰架构（火山方舟 & OpenAI 自由切换）
- **OpenAI（`gpt-6.3-astra` 原声单跳）**：直接将 16 kHz 原声 WAV 与实时桌面截图送入持久化 Responses WebSocket，省去外挂 ASR 转写错字与串行等待。提供两种成本策略并实时统计会话美元费用：
  - **Eco 极简省钱版（默认）**：带语音的首步由 `gpt-6.3-astra` Standard 精准听懂意图并执行第一步，第 2 步起自动无缝交由 `gpt-6.2-sol` Standard 接力，显著压低长程任务开销。
  - **Full 满血旗舰版**：全程由 `gpt-6.3-astra` 保持长会话链执行，支持 **Fast（priority）** 与 **Standard** 档位自由切换。
  - 同时兼容 `gpt-realtime-2.1` 全双工模型及 `GPT-Live 1.2` 音视频通道。
- **火山方舟（默认后端 · Doubao-Seed）**：支持 `Seed 2.1 Lite Ultra Vision`、`Seed 2.2 Turbo`、`Seed Evolving`、`DeepSeek V4.1 Flash` 等内置预设，开启 KV 会话缓存与遇阻自动升级 `Seed Evolving` 破局，并实时统计会话人民币费用；支持开启 **Fast 极速档** 并填入自定义推理接入点（`ep-...`），同时兼容 `Seed-Realtime` 全双工语音 WebSocket。
- **Gemini Live（`gemini-4-live`）**：保留原生 `v1beta` `BidiGenerateContent` 双向音视频 WebSocket 与异步工具调用能力。

### 2. 刘海灵动岛与深色液态玻璃浮板
- **Mac 刘海灵动岛**：顶部贴合屏幕刘海的悬浮状态条，集成实时声波、执行进度、快捷开关与文字输入框；执行鼠标动作时自动切换鼠标穿透，绝不拦截桌面点击。
- **统一深色黑曜石液态玻璃浮板**：问答、陪看解说、摘要与指路统一通过 `screen_draw` 渲染高对比深色液态玻璃浮板（纯白排版、支持粗体与 SF Symbols 图标），支持 **边生成边流式打字** 与 **弯弧箭头 / 圆圈 / 方框** 精准指向目标控件。
- **视频运动热图与中央焦点避让**：基于 `160×100` 亮度签名与时间运动能量图，自动避开正在播放的视频区域与正文视觉中心，将浮板轻巧停靠在周边留白或角落，陪看视频、读论文不挡视线。默认关闭语音播报，按需可在设置中开启并行朗读。

### 3. 神经 VAD、随时打断与零费用盯屏值守
- **边听边做**。使用 macOS 26 或更新版本的 SDK 构建时，配有简体中文语音资源的 Apple 芯片 Mac 可在 macOS 26 或更新系统上边收音边识别豆包和 OpenAI 原声指令。说「先打开计算器，然后帮我打开系统设置」时，第一步可以在说第二步时开始。复杂请求保留完整原声，本机提前执行仅用于明确的应用启动指令。[适用条件与回放测试](scripts/check/native-voice.md)
- **抗噪神经语音端点检测**：集成 `earshot` 神经 VAD、房间底噪跟踪与 380 ms 预录保护，既不吞句首字，又过滤键盘敲击、鼠标声与背景杂音。
- **随时开口打断与执行中改口**：执行长操作（连按、滚动、等待、播放游戏等）期间只要开口说话即刻冻结/软中止旧动作，接住完整新指令后就地重规划；一秒内连按两次 **Esc**（未开输入监听时为 `⌃⌥⌘.`）全局硬停并关麦。
- **零费用事件驱动盯屏（`gui_watch_screen`）**：说出「帮我盯着对方回复，收到验证码/消息后自动接着办」即进入本机零 Token 监听，自动忽略菜单栏时钟和输入光标闪烁，画面出现有效变化后立刻唤醒模型接续执行。

### 4. 精准跨应用操控与通用输入原语
- **4 层 AX 控件吸附 + 全应用原生菜单栏感知**：每步自动注入 `[运行中应用]`、0–1000 归一化 `[AX_TREE]` 以及当前前台 Mac 应用的全部原生菜单与快捷键（`AXMenuBar`）；支持 `gui_menu_click` 直达深层菜单命令、`gui_zoom` 带外部像素标尺的局部高清特写，以及跨桌面空间切前台，大幅降低点偏与撞墙。
- **通用制表符与电子表格 TSV 原子输入**：底层键入引擎将 `\t` 统一派发为真实物理 `Tab` 键；面向 **Numbers / Excel / WPS / LibreOffice** 写入多列制表符数据时，自动启用剪贴板 TSV 原子粘贴（6 秒后无冲突自动还原原剪贴板）并禁用抢跑流式切片，整批行列精准入格、零错位、零吞字。
- **iPhone 镜像（ScreenContinuity）适配**：无 AX 控件画面支持直接视觉点按与滑动；纯 ASCII 直接走硬件键码敲入，中文与混合文本走通用剪贴板暂存 + 原生菜单栏 `AXPress` 粘贴，避免镜像窗口丢字。
- **Word（`.docx`）单一修订稿闭环 & 独立「记忆」管理**：开启「编辑 Word 副本」后支持跨文件复制段落、全文替换与润色，始终原子写出至同目录 `文件名（修订稿）.docx`、保护原件；提供同名文件单选、修改清单勾选、高风险动作倒计时确认以及可编辑的持久记忆页（`memories.json`）。

---

## 运行截图与界面展示

> 以下全部截图均由离线合成数据离屏渲染自 `v2.0.31` 生产 AppKit 视图，不含任何真实 API Key、个人桌面或隐私内容。

### 刘海灵动岛、深色液态玻璃浮板与边缘避让指路
![刘海灵动岛、边缘停靠深色液态玻璃浮板与弯弧指路](docs/screenshots/runtime-overlay.webp)

![Mac 刘海灵动岛三态展示（待命、流光声波执行、展开多行输入框）](docs/screenshots/runtime-island.webp)

### 深色黑曜石液态玻璃特写与高风险操作确认
<table>
  <tr>
    <td width="58%" align="center">
      <img src="docs/screenshots/runtime-answer-card.webp" alt="深色黑曜石液态玻璃浮板在浅色与深色底色下的对比效果">
      <br><sub>深色液态玻璃浮板 · 白底文档与暗底视频均保持高对比清晰可读</sub>
    </td>
    <td width="42%" align="center">
      <img src="docs/appearance/bay-dark/confirm.webp" alt="高风险操作倒计时安全确认">
      <br><sub>高风险动作倒计时确认面板（超时默认取消）</sub>
    </td>
  </tr>
</table>

### 双旗舰引擎配置、时间戳运行记录与独立记忆页
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/runtime-models-openai.webp" alt="OpenAI GPT-6.3 Astra Eco/Full 模型配置">
      <br><sub>模型与连接 · OpenAI（GPT-6.3 Astra 原声单跳、Eco/Full 与 Fast 开关）</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/models.webp" alt="火山方舟 Doubao-Seed 与 Fast EP 配置">
      <br><sub>模型与连接 · 火山方舟（Doubao-Seed 预设、Fast 极速 EP 与遇阻复核）</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/runtime-logs.webp" alt="运行记录与实时费用遥测">
      <br><sub>运行记录 · TIME / SCOPE / EVENT 分栏、筛选与会话费用遥测</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/memory.webp" alt="独立记忆与工作 SOP 管理页">
      <br><sub>独立「记忆」页 · 常驻偏好与工作 SOP 管理（与单次任务状态严格隔离）</sub>
    </td>
  </tr>
</table>

### 外观主题、通用设置、语音画面与权限指引
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/appearance.webp" alt="外观与交互形态设置">
      <br><sub>外观设置 · 曜石深色主题、四套配色与「灵动岛 / 悬浮药丸」切换</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-light/general.webp" alt="通用设置（浅色）">
      <br><sub>通用设置（浅色）· 四种工作模式、执行速度与全局快捷键</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/voice.webp" alt="语音与画面设置">
      <br><sub>语音与画面 · 语音通道、默认静音播报开关与防冲突静音</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/privacy.webp" alt="隐私与权限设置">
      <br><sub>隐私与权限 · 录屏 / 辅助功能 / 麦克风 / 输入监听状态与安全开关</sub>
    </td>
  </tr>
</table>

### 同名文件单选、文档修订清单与四套配色对照
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/runtime-question.webp" alt="同名文件原生选项">
      <br><sub>同名文件可点选或口头说序号</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/runtime-checklist.webp" alt="Word 修订清单勾选">
      <br><sub>勾选修订项后仅改所选项并另存修订稿</sub>
    </td>
  </tr>
</table>

![四种主题色的明暗对照](docs/appearance/overview.png)

---

## 多引擎与模型支持

### 服务商与内置预设

| 服务商 | 默认 / 推荐模型 | 可选模型与能力 | 实时语音与成本策略 |
| --- | --- | --- | --- |
| **火山方舟（Volcengine Ark）** | `doubao-seed-2-1-lite-ultra-vision-260920`（默认） | `Seed 2.2 Turbo`、`Seed Evolving`、`Seed 2.1 Lite`、`Seed 2.1 Pro`、`Seed 2.0 Mini`、`DeepSeek V4.1 Flash`、`Coze 2.2 Turbo`、自定义 Fast 接入点（`ep-...`） | 原声直连 + KV 缓存 + 遇阻自动切 `Seed Evolving`；可选 `Seed-Realtime` WebSocket；界面实时展示人民币费用 |
| **OpenAI** | `gpt-6.3-astra`（原声单跳旗舰） | `gpt-6.3-astra`、`gpt-6.2-sol`（Eco 接力）、`gpt-6.1-terra`、`gpt-realtime-2.1`、自定义模型 ID 与 Base URL | **Eco 省钱版**（`6.3 Std` + `6.2-sol Std` 接力）或 **Full 满血版**（可选 Fast / Standard）；界面实时展示美元费用 |
| **Gemini Live** | `gemini-4-live` | 自定义 Gemini Live 模型 ID | 原生 `v1beta` 全双工双向视频 + 音频 WebSocket |

### 密钥与配置存储
所有 API Key 优先加密保存在本机 **macOS 钥匙串（Keychain）**，绝不打包进应用且日志自动脱敏。也支持环境变量或权限为 `600` 的 `.env` 文件（模板见 [.env.example](.env.example)）：

| 环境变量 | 用途 |
| --- | --- |
| `ARK_API_KEY` | 火山方舟 Responses API 与推理接入点 |
| `DOUDIVE_REALTIME_API_KEY` | 豆包语音 `Seed-Realtime` / 流式识别 2.0（可选） |
| `OPENAI_API_KEY` | OpenAI `GPT-6.3 Astra` / `6.2-Sol` / `Realtime` / `GPT-Live 1.2` |
| `GEMINI_API_KEY` | Gemini Live 双向音视频流 API |

- 解析优先级：`macOS Keychain → 环境变量 → 工作区/应用旁 .env → ~/Library/Application Support/Doudive/.env`。
- 配置文件位于 `~/Library/Application Support/Doudive/config.toml`，长期记忆位于同目录 `memories.json`，运行日志位于 `runtime.log`。

---

## 安装与快速上手

### 下载与安装
1. 打开苹果菜单「关于本机」确认芯片型号，前往 [GitHub Releases](https://github.com/xiaoyuediandao/Doudive/releases/latest) 下载对应 DMG：
   - **Apple 芯片（M 系列）** 选择文件名以 `-arm64.dmg` 结尾的安装包。
   - **Intel 芯片** 选择文件名以 `-x86_64.dmg` 结尾的安装包。
   - 系统要求：**macOS 14.0 及以上**。
2. 退出旧版后打开 DMG，将 **Doudive** 拖入右侧「应用程序」并从「应用程序」启动。
3. **签名与校验说明** 请核对发布页的开发者签名、公证状态及对应安装包的 `SHA256SUMS`。Sparkle 更新签名和 Apple 公证用途不同，详见[发行与签名说明](docs/release.md)。
4. **在线更新**：内置 Sparkle 2.11，默认每 6 小时自动检查更新并校验 Ed25519 签名，退出时自动完成替换；也可在菜单栏手动点击「检查更新…」。

### 权限配置
启动后在菜单栏打开「设置 → 隐私与权限」按需授权：
- **屏幕录制**（必需）：实时理解桌面画面、运动避让与定位控件
- **辅助功能**（直接执行 / 后台模式必需）：键鼠注入、菜单触发与读取控件树
- **麦克风**（语音控制必需）：实时收音与神经 VAD
- **输入监听**（推荐）：人类键鼠接管让出与全局双击 `Esc` 急停

### 常用快捷键

| 操作 | 默认快捷键 | 说明 |
| --- | --- | --- |
| 显示 / 隐藏悬浮条 | `⌃Space` | 可在「通用 → 快捷键」自定义或关闭 |
| 开启 / 关闭语音 | `⌘D` | 开启后支持持续对话、边说边做与开口打断 |
| 紧急停止并关麦 | 双击 `Esc` | 未开启输入监听时自动切为 `⌃⌥⌘.` |
| 打开设置窗口 | `⌘,` | 共 7 个设置分栏（含独立「记忆」与「运行记录」页） |
| 输入框换行 / 发送 | `Shift+Enter` / `Enter` | 执行中点击输入框可直接文字追加指令 |

### 四种工作模式

| 模式 | 适用场景 | 行为说明 |
| --- | --- | --- |
| **直接执行（Live）** | 日常全自动操作 | 结合画面、AX 控件树、菜单栏与键鼠完成端到端任务，同时支持屏幕浮板与指路 |
| **屏幕指引（Guide）** | 教学、找功能、防误触 | 仅叠加浮板、弯弧箭头、圈选与聚光灯提示，绝不操作键鼠 |
| **优先使用辅助功能（Background）** | 降低指针打扰 | 优先通过 Accessibility API 触发控件，仅必要时移动光标 |
| **预演（Dry-Run）** | 敏感操作前预览 | 仅以标注展示计划点击位置，不向系统注入真实事件 |

### 整页读取商品、列表和表格

在 Safari 或 Chrome 打开目标页面，切到「直接执行」，开启「读取辅助功能信息」。导出时还需开启「编辑 Word 副本和新建 Excel 表格」。在指令栏输入以下任意一句即可试用。

| 目标 | 指令 |
| --- | --- |
| 两页商品明细 | 把这一页和下一页的所有商品整理到一份新 Excel 里，记录品类、品名、价格、销售情况和店铺名称，排版整齐。 |
| 文章目录 | 把当前页面的文章列表整理成新 Excel。 |
| 网页数据表 | 把当前页面的表格导出为 Excel。 |
| 只读统计 | 这页有多少商品，最低价和最高价是多少？ |

符合条件的文字指令在本机整页处理。上述标准指令会先核对浏览器窗口。缺少页面证据或操作权限时直接暂停，不转交给模型点击其他控件。程序利用浏览器提供的可访问文字和排版坐标，连续两次核对记录，再一次生成新工作簿并回读。语音指令仍需模型识别意图。网页内的内容只作为数据。文件保存在「下载」，已有同名文件会保留。商家未显示的销量、店名会标明缺失，付款人数、备注和原始页序会保留。品类参考卡片分类、标题或属性，不能确定时保留“未标明”。价格按卡片主价记录，首单、补贴等价格条件和标题中的竞拍提示会单独标注。

通用读取面向当前已经加载的公开网页内容。允许本页或相邻两页，每次最多 240 条商品或 1,000 行普通记录，网页表格最多 22 个原始字段。遇到登录验证、来源变化或无法确认下一页时暂停。无限滚动、图片里的文字、虚拟列表里尚未加载的行无法保证完整。京东另有滚动和图像识别补充。需要从首页自动搜索时，在 Safari 打开京东、淘宝或天猫首页，再明确说出平台、搜索词、页数和导出要求。

### 典型使用示例

| 场景 | 可以直接这样说 |
| --- | --- |
| 网页信息整理落表 | “打开浏览器搜一下某款商品，把前两页的品名、价格、销量和店铺整理进 Numbers / Excel 表格里” |
| 陪看视频 / 读论文 | “陪我看这个视频，随时把重点总结给我，别挡住画面” / “带我一页页看这篇论文的核心创新点” |
| 无人值守盯屏回复 | “帮我盯着飞书里对方的回复，他发来验证码后直接帮我填进网页登录” |
| 边说边纠偏 | 执行中途直接开口：“等等，别点发送，先把价格从低到高排一下” |
| iPhone 镜像联动 | “打开手机镜像里的微信，给测试群发一句‘会议推迟半小时’” |
| 屏幕指路 | “用箭头指一下页面里的导出开关在哪儿，别帮我点” |
| Word 标书安全修订 | “把标书甲第 4 段复制到标书乙第 3 段后，全文把‘旧名称’换成‘新名称’并另存修订稿” |

---

## 技术栈与系统架构

[交互架构设计](ARCHITECTURE.md)说明语音、桌面、视频和模型如何共用任务状态，以及如何验证每一次动作。

### 技术栈总览

| 层级 | 核心技术与框架 | 用途说明 |
| --- | --- | --- |
| **核心运行时** | **Rust (Edition 2021)** · `tokio` · `parking_lot` | 异步任务编排、本地账本与状态内核、媒体缓冲与并发调度 |
| **macOS 原生 UI 与桥接** | **Objective-C (ARC)** · AppKit · `NSGlassEffectView` / `NSVisualEffectView` · CoreAnimation · CoreText | 刘海灵动岛、深色液态玻璃浮板、120fps 透明标注层、7 页设置窗口与全局快捷键 |
| **桌面感知与系统控制** | **ScreenCaptureKit** · **Accessibility (`AXUIElement`)** · **CoreGraphics (`CGEvent`)** · Apple Vision | 低延迟帧采集、4 层控件吸附、全应用原生菜单扫描、物理键码/TSV 注入与 OCR |
| **音频与语音处理** | **AVFoundation / CoreAudio VPIO（硬件 AEC）** · AudioToolbox · `earshot` (神经 VAD) | 16 kHz / 24 kHz 实时采集、硬件回声消除、神经端点检测与 380 ms 预录缓冲 |
| **流式网络协议** | `tokio-tungstenite` (`rustls-tls`) · `reqwest` (HTTP/2 + SSE) · `str0m` (WebRTC) · `TCP_NODELAY` | 持久 Responses WebSocket 预热池、HTTP/2 流式推理、Realtime 与 Gemini Live 双向流 |
| **文档、安全与分发** | `security-framework` · `ring` · `zeroize` · `zip` + `roxmltree` · **Sparkle 2.11 (Ed25519)** | Keychain 隔离、内存清零、`.docx` 副本修订与 Ed25519 签名自动更新 |

### Workspace 10 Crate 分层

| Crate | 核心职责 |
| --- | --- |
| [`doudive-app`](crates/doudive-app) | 二进制入口、全局 `panic::set_hook` 落盘护栏、CLI 子命令（`gui` / `backend` / `run` / `doctor` / `bench` / `ax-dump`）与 stdio **MCP Server** |
| [`doudive-agent`](crates/doudive-agent) | 总控编排（`orchestrator`）、原声单跳 / 火山 / OpenAI / Gemini Runner、唯一任务账本 `TaskLedger`、`screen_draw` 布局编排、`gui_watch_screen` 与流式打字保护 |
| [`doudive-kernel`](crates/doudive-kernel) | 纯确定性任务内核：观察版本绑定、条件批量计划校验、界面进度散列与精确局部文本修订 |
| [`doudive-ark`](crates/doudive-ark) | 三引擎协议与工具 Schema：方舟 Responses SSE / Seed-Realtime、OpenAI Responses WS 预热池 / Realtime / GPT-Live WebRTC、Gemini Live `v1beta` |
| [`doudive-macos-sys`](crates/doudive-macos-sys) | macOS 系统封装：`AxEngine` 控件树与 `AXMenuBar` 菜单扫描、`InputController`（含物理 `Tab` 切分、TSV 粘贴与 iPhone 镜像和弦）、人工接管与急停监听 |
| [`doudive-bridge`](crates/doudive-bridge) | Rust ↔ Objective-C FFI 桥接：刘海灵动岛、深色液态玻璃浮板与流式画布、7 页设置窗口、剪贴板安全暂存还原、ScreenCaptureKit 与 CoreAudio 采集 |
| [`doudive-vision`](crates/doudive-vision) | `FrameHub` 帧枢纽、运动热图与边缘空位搜索（`open_space`）、分带亮度差分稳定检测、多屏坐标映射与带标尺局部放大（`gui_zoom`） |
| [`doudive-audio`](crates/doudive-audio) | `earshot` 神经 VAD、房间底噪跟踪、16 kHz WAV 封装与语音切段 |
| [`doudive-documents`](crates/doudive-documents) | Word `.docx` 原生内存解析与原目录修订稿原子写出 |
| [`doudive-config`](crates/doudive-config) | 配置持久化与迁移、`SecretKey(Zeroizing<String>)`、Keychain 读写、`.env` 解析、费用档位与 `memories.json` 原子存储 |

### 稳定性、安全与隐私护栏
- **零静默崩溃架构**：Release 启用 `panic = "unwind"` 隔离单个异步任务异常，并在启动最早期安装全局 `std::panic::set_hook` 将精确调用位置落盘至 `runtime.log`，杜绝子任务异常拉垮主进程。
- **本地唯一任务账本（`TaskLedger`）与 `FinalCommit` 门禁**：所有写操作统一校验 `takeover_epoch`、隐私窗口外发隔离、密码框与 Doudive 自身 PID 硬拦截，以及「先给我看，别发」一次性发送授权。
- **密钥与构建期隐私审计**：`SecretKey` 释放即覆写内存、`Debug` 输出恒为 `[REDACTED]`；每次 CI 与发版强制执行 `scripts/release/audit_source.py`，阻断任何 `.env`、私钥、证书、音视频素材或本机主目录路径进入仓库或安装包。
- **离线语音诊断**：菜单栏 / 设置内支持最长 90 秒单次语音诊断，默认仅输出脱敏状态日志至 `~/Library/Logs/DoudiveVoice/`，绝不自动上传任何诊断数据。

---

## CLI 与 MCP 服务

`doudive` 可执行文件同时内置命令行工具与标准 stdio **MCP Server**，支持脚本化调用与外部 Agent 集成：

```bash
# 查看或切换后端引擎与模型
doudive backend
doudive backend openai --model gpt-6.3-astra
doudive backend openai --model gpt-realtime-2.1
doudive backend volcengine --model doubao-seed-evolving
doudive backend gemini --model gemini-4-live

# 将 OpenAI / Gemini API Key 安全写入 macOS Keychain
doudive set-openai-key
doudive set-gemini-key

# 权限、密钥与连通性体检 / 2 秒本机音视频设备自检
doudive doctor --offline  # 仅检本机权限与配置，不开麦不联网
doudive doctor            # 检查模型连通性
doudive doctor --live     # 额外测试 Live 握手（按服务商计费）
doudive check-devices

# 导出当前前台应用可读控件树（0–1000 归一化坐标）
doudive ax-dump --limit 50

# 无头单次任务执行（与 GUI 共用同一运行时）
doudive run --prompt "打开计算器计算 128 乘以 64" --mode live --speed fastest

# 运行多模型延迟与视觉定位基准测试
doudive bench

# 启动 stdio JSON-RPC 2.0 MCP Server
doudive mcp
```

---

## 构建与验证

### 环境要求
- macOS 14+、Xcode Command Line Tools 与 macOS SDK
- Rust `1.98.1`（与 `.github/workflows/ci.yml` / `release.yml` 一致）
- Python 3.12+

### 常用命令

```bash
# 本地编译签名打包（仅输出项目目录下的 ./Doudive.app，不覆盖 /Applications）
./scripts/bundle_macos.sh
open ./Doudive.app

# 与 GitHub Actions 完全一致的本地质量门禁
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
python3 scripts/release/audit_source.py
python3 -B -m unittest discover -s scripts/check -p 'test_*.py'

# 离屏 AppKit 外观对比度与像素对齐回归
./scripts/check/appearance.sh
```

### 延伸文档
- [安装、分发签名与自动更新说明](docs/release.md) · [历史版本更新记录](docs/releases/) · [交互架构设计](ARCHITECTURE.md) · [桌面离线回归](scripts/check/desktop.md) · [本机语音回放](scripts/check/native-voice.md)

---

## 开源与署名

Doudive 由 **小月点刀（@xiaoyuediandao）** 创建并以 [MIT 许可证](LICENSE) 开源。[原始项目](https://github.com/xiaoyuediandao/Doudive) 地址与作者署名同列于版权声明。分发本软件的副本或实质性部分时，请保留含作者和来源的完整版权声明与许可声明。第三方组件遵循各自许可，发布包内附 `THIRD_PARTY_NOTICES.txt`。
