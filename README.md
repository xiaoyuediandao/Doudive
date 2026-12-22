<img src="assets/AppIcon_1024.png" width="96" height="96" align="right" alt="Doudive">

# Doudive

**小月点刀（@xiaoyuediandao）** · [原始仓库](https://github.com/xiaoyuediandao/Doudive) · [MIT 许可](LICENSE)

[下载最新版 DMG](https://github.com/xiaoyuediandao/Doudive/releases/latest) · [运行截图](#运行截图与界面展示) · [安装与快速上手](#安装与快速上手) · [技术栈与架构](#技术栈与系统架构) · [多引擎支持](#多引擎与模型支持) · [CLI 与 MCP](#cli-与-mcp-服务) · [构建与验证](#构建与验证)

原生 macOS 14+ 实时桌面操控助手。基于 **Rust + Objective-C / AppKit / ScreenCaptureKit / Accessibility** 构建，支持 **火山方舟（Seed-Realtime）**、**OpenAI（Realtime 全双工 / GPT-6 系列双脑）** 与 **Gemini Live** 三大实时引擎。用语音或文字直接下达指令，边说边做、全桌面应用感知、iPhone 镜像操控、屏幕透明标注与 Word 标书安全修订一体化完成。

默认静默执行——正常完成不弹多余回复、不播报合成语音；仅在明确提问、任务受阻或触发高风险安全确认时显示原生 Markdown 卡片或简短提示。

---

## 运行截图与界面展示

> 以下全部截图均通过离线合成数据离屏渲染自生产 AppKit 视图，不含任何真实 API Key、个人桌面或隐私内容。更多明暗主题对比与 60 fps 动效演示见 [外观总览](docs/appearance/README.md)。

### 悬浮条、透明屏幕标注与四套主题
![悬浮条与自动淡出屏幕标注](docs/screenshots/runtime-overlay.webp)

[![四种主题色的明暗对照](docs/appearance/overview.png)](docs/appearance/README.md)

### 原生 Markdown 回答卡与高风险安全确认
<table>
  <tr>
    <td width="55%" align="center">
      <img src="docs/screenshots/runtime-answer-card.webp" alt="原生 AppKit Markdown 回答卡">
      <br><sub>原生 AppKit Markdown 回答卡（代码胶囊、代码块、悬停暂停自动收起）</sub>
    </td>
    <td width="45%" align="center">
      <img src="docs/appearance/bay-dark/confirm.webp" alt="高风险操作倒计时安全确认">
      <br><sub>高风险动作倒计时确认面板（超时默认取消）</sub>
    </td>
  </tr>
</table>

### 三引擎模型配置与专业时间戳运行记录
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/runtime-models-openai.webp" alt="OpenAI 双脑模型配置">
      <br><sub>模型与连接 · OpenAI 双脑（GPT-6.1 Terra + Responses WS 零等待预热）</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/models.webp" alt="火山方舟默认配置">
      <br><sub>模型与连接 · 火山方舟（Seed 2.1 Lite Ultra Vision + macOS 钥匙串）</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/screenshots/runtime-logs.webp" alt="运行记录与遥测">
      <br><sub>运行记录 · 单色时间戳分栏（TIME / SCOPE / EVENT）、分类筛选与耗时遥测</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/appearance.webp" alt="外观与动效预览">
      <br><sub>外观设置 · 曜石深色主题、四套配色与实时悬浮条动效预览</sub>
    </td>
  </tr>
</table>

### 通用设置、语音画面、权限控制与教学标注
<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-light/general.webp" alt="通用设置（浅色）">
      <br><sub>通用设置（浅色）· 四种工作模式、操作速度与自定义全局快捷键</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/voice.webp" alt="语音与画面设置">
      <br><sub>语音与画面 · Seed-Realtime、双路流式识别、唤醒词与防冲突静音</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/appearance/bay-dark/privacy.webp" alt="隐私与权限设置">
      <br><sub>隐私与权限 · 录屏 / 辅助功能 / 麦克风 / 输入监听状态与安全开关</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/guide-outline.png" alt="Guide 屏幕指引模式">
      <br><sub>Guide 屏幕指引模式 · 穿透键鼠的圈选高亮与智能避障气泡提示</sub>
    </td>
  </tr>
</table>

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

## 技术栈与系统架构

### 技术栈总览

| 层级 | 核心技术与框架 | 用途说明 |
| --- | --- | --- |
| **核心语言与并发运行时** | **Rust (Edition 2021)** · `tokio` 多线程异步运行时 · `parking_lot` | 任务编排、状态内核、媒体缓冲、网络流式通信与零拷贝并发调度 |
| **macOS 原生桥接与 UI** | **Objective-C (ARC)** · AppKit · CoreAnimation (`CALayer` / `CADisplayLink`) · CoreText · Carbon HotKeys | 液态玻璃悬浮条、120fps 透明标注层、原生 Markdown 回答卡、设置窗口与全局快捷键 |
| **桌面感知与系统操控** | **ScreenCaptureKit** · **Accessibility (`AXUIElement`)** · **CoreGraphics (`CGEvent`)** · Apple Vision (`VNRecognizeTextRequest`) | 低延迟 15/30 FPS 桌面上行、0–1000 归一化控件树提取、坐标吸附、事件注入与 OCR 辅助 |
| **音频采集与语音处理** | **AVFoundation / CoreAudio VPIO（硬件 AEC）** · AudioToolbox (AAC) · `earshot` (VAD) | 16 kHz / 24 kHz 实时收音、硬件回声消除、自适应近场噪声门限与双路音频编码 |
| **网络传输与多引擎协议** | `tokio-tungstenite` (`rustls-tls`) · `reqwest` (HTTP/2 + SSE) · `TCP_NODELAY` | 全双工 WebSocket（Seed-Realtime / OpenAI Realtime / OpenAI Responses WS / Gemini Live）与 HTTP/2 流式推理 |
| **文档、安全与分发** | `security-framework` (macOS Keychain) · `ring` · `zeroize` · `zip` + `roxmltree` · **Sparkle 2.11 (Ed25519)** | 密钥本机钥匙串隔离、内存自动清零、加密恢复点、`.docx` 无损副本修订与签名 OTA 更新 |
| **CLI 与 Agent 生态** | `clap` · stdio **JSON-RPC 2.0 MCP Server** | 命令行运维、无头执行、多模型基准测试与外部 AI Agent 工具接入 |

### 系统分层与全双工数据流架构

```mermaid
flowchart TB
    subgraph UI["macOS 原生交互与采集层 (Objective-C / AppKit FFI · doudive-bridge)"]
        SC["ScreenCaptureKit 桌面采集<br/>15/30 FPS · 按需升频"]
        MIC["CoreAudio / VPIO 麦克风<br/>硬件 AEC · 16/24 kHz PCM"]
        HUD["单胶囊液态玻璃 HUD · Markdown 回答卡<br/>120fps 透明标注层 · 6 页原生设置"]
        WIN["运行中应用感知 · 跨空间激活<br/>菜单栏 AXPress · 通用剪贴板暂存"]
    end

    subgraph LOCAL["本机视觉、音频与系统操控层 (Rust Core)"]
        VIS["doudive-vision<br/>FrameHub · 亮度差分 · RTT 自适应 JPEG / 局部放大"]
        AUD["doudive-audio<br/>VAD · NearFieldGate 320ms 预录 / 950ms 拖尾"]
        SYS["doudive-macos-sys<br/>AXEngine 控件树 · CGEvent / 硬件修饰键和弦 · 全局急停监控"]
        DOC["doudive-documents<br/>Word .docx 内存解析与安全副本修订"]
    end

    subgraph CORE["编排、任务内核与安全门控层 (doudive-agent · doudive-kernel)"]
        ORCH["DoudiveRuntime & Live Runners<br/>边说边做分句注入 · 跨任务滚动记忆 (40 条 / 6000 字)"]
        KERN["doudive-kernel 状态内核<br/>快照版本绑定 · 防漂移校验 · 复读防重 · 断点恢复"]
        SAFE["安全门控 (Safety Gate)<br/>高风险倒计时确认 · 密码框硬拦截 · 人工接管即让出"]
    end

    subgraph CLOUD["多引擎实时推理层 (doudive-ark · TCP_NODELAY / rustls)"]
        ARK["火山方舟 + Seed-Realtime<br/>Seed 2.1 Lite Ultra Vision · KV 缓存 · 可选双路 ASR 2.0"]
        OAI["OpenAI 双架构<br/>GPT-Realtime 2.1 全双工 / GPT-6 + Responses WS 0-Token 预热池"]
        GEM["Gemini Live (v1beta)<br/>gemini-4-live · proactiveVideo · NON_BLOCKING 工具调用"]
    end

    subgraph INFRA["凭证、分发与外部接口 (doudive-config · doudive-app)"]
        CFG["macOS Keychain · Zeroizing SecretKey · config.toml"]
        OTA["Sparkle 2.11 Ed25519 签名 OTA · CLI & stdio MCP Server"]
    end

    SC --> VIS
    MIC --> AUD
    HUD <--> ORCH
    VIS --> ORCH
    AUD --> ORCH
    WIN <--> SYS
    ORCH <--> KERN
    ORCH <--> ARK
    ORCH <--> OAI
    ORCH <--> GEM
    KERN --> SAFE
    SAFE --> SYS
    SAFE --> DOC
    SAFE --> HUD
    CFG -. "本机隔离读取" .-> CLOUD
    INFRA -. "CLI / MCP 复用运行时" .-> CORE
```

### Workspace Crate 模块分层

整个项目采用 10 个职责解耦的 Rust Workspace Crate 组织（零循环依赖，核心逻辑与 macOS 系统调用严格隔离）：

| Crate | 核心职责 |
| --- | --- |
| [`doudive-app`](crates/doudive-app) | 二进制入口、Tokio 运行时装配、CLI 子命令（`gui` / `backend` / `run` / `doctor` / `bench` / `ax-dump`）与内置 stdio **MCP Server** |
| [`doudive-agent`](crates/doudive-agent) | 总控编排（`orchestrator`）、火山/OpenAI/Gemini 三套实时 Runner、边说边做语义分句、安全门控、连续控制、网页检索与语音诊断 |
| [`doudive-kernel`](crates/doudive-kernel) | 纯确定性任务内核：不依赖网络与模型，负责动作与观察版本绑定、条件批量计划校验、界面进度散列追踪与精确局部文本修订 |
| [`doudive-ark`](crates/doudive-ark) | 三引擎协议客户端：方舟 Responses SSE + Seed-Realtime 双工连接、OpenAI Realtime GA + Responses WebSocket 预热池、Gemini Live `v1beta`、System One 安全探针与工具 Schema |
| [`doudive-macos-sys`](crates/doudive-macos-sys) | macOS 底层系统封装：`AxEngine` 无障碍控件树提取与新鲜度校验、`InputController` 键鼠注入（含 iPhone 镜像 `FlagsChanged` 和弦）、全局急停与人工接管监听 |
| [`doudive-bridge`](crates/doudive-bridge) | Rust ↔ Objective-C FFI 桥接层：承载 AppKit 悬浮条、6 页设置窗口、曜石主题引擎、原生 Markdown 回答卡、120fps 透明标注层、ScreenCaptureKit 与 CoreAudio 采集 |
| [`doudive-vision`](crates/doudive-vision) | 内存帧枢纽（`FrameHub`）、多显示器坐标归一化映射、分带亮度差分与局部稳定检测、双线性缩放、JPEG 编码与局部高清放大（`gui_zoom`） |
| [`doudive-audio`](crates/doudive-audio) | `earshot` 语音活动检测（VAD）、房间底噪跟踪、16 kHz WAV 封装与语音停顿切分 |
| [`doudive-documents`](crates/doudive-documents) | Word `.docx` 原生内存解析（`zip` + `roxmltree`）、跨文档段落复制/全文字词替换校验与原目录修订稿安全写出 |
| [`doudive-config`](crates/doudive-config) | `Settings` 配置持久化与多版本迁移、`SecretKey(Zeroizing<String>)` 密钥封装、macOS Keychain 读写、环境变量 / `.env` 解析与加密任务断点 |

### 关键工程与隐私保护设计

1. **低延迟全双工传输**：所有 WebSocket 启用 `TCP_NODELAY` 与周期性 Ping 保活；音频队列采用有界 Drop-Oldest 环形缓冲，弱网不积压陈旧语音；OpenAI Realtime 采用单帧最新桌面 + AX 原子替换，Responses 模式通过预热连接池（`generate: false`）消除冷启动 TLS 与系统提示词预填开销。
2. **输入安全与跨端兼容管线**：文本输入按「`AXValue` / `AXSelectedTextRange` → 受控分段键入（中途焦点漂移即停）」分层执行；面对 **iPhone 镜像（`com.apple.ScreenContinuity`）** 自动切换为「通用剪贴板暂存（1.5s 后无冲突自动还原）+ 原生菜单栏 `AXPress` 触发全选/粘贴 + 硬件级 `kCGEventFlagsChanged` 修饰键和弦回退」。
3. **纵深隐私与密钥防护**：
   - **密钥绝不落明文日志、绝不进安装包**：`SecretKey` 使用 `zeroize` 在释放时覆写内存，`Debug` 输出恒为 `[REDACTED]`，界面仅显示掩码状态（`已配置 · macOS 钥匙串`）。
   - **构建期自动隐私审计**：每次 CI 与发布前强制运行 `scripts/release/audit_source.py`，扫描 Git 索引、`.env.example` 与打包后的 `.app` 字节，阻断任何 `.env`、私钥、证书、录音录像或本机绝对主目录路径泄露。
   - **默认最小留存**：仅在开麦或执行任务时发送当前帧与必要前台控件摘要；关麦且任务结束后立即释放 ScreenCaptureKit 与麦克风采集；高风险动作需人工倒计时确认，系统密码框与 Doudive 自身窗口永久硬拦截。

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

## Word 标书修订与语音诊断

### Word（`.docx`）安全副本修订
在 Microsoft Word 中打开本地 `.docx` 并保持在前台，开启「隐私与权限 → 编辑 Word 副本」后即可口头或文字要求跨文件复制段落、全文替换词句或润色正文：
- 仅在本地校验文件与段落后写入同目录的 `文件名（修订稿）.docx` 并用 Word 打开，**绝不覆写原文件或未保存内容**。
- 简单精确替换在本地直接执行；语义改写发送相关段落给模型并设置 `store: false`。提交前请务必在 Word 中核对金额、编号与版式。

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

# 离屏 AppKit 外观对比度与像素对齐回归
./scripts/check/appearance.sh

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
