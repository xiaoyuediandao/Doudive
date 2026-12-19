# 火山引擎的实时电脑操作能力

2026 年 12 月 18–19 日 · 北京区 · 当前项目凭证可见范围

**先保留现有服务。** 公开资料中，原声音视频会话最接近的是 Seed-Realtime，桌面操作能力还需要方舟视觉规划、本机观察和执行器共同提供。未查到一种可直接申请的服务，能同时证明在用户的 Mac 上高速读屏、连续吸收执行中的新帧、修正待发动作、跨多个应用完成通用任务。不排除私有或试用能力。

[Skydive 的官方说明](https://openai.com/zh-Hans-CN/index/meet-skydive/)将体验归因于模型、推理和本机控制三个部分。想补齐差距，要分别验证三件事。

1. **画面能否送到。** [豆包实时音视频协议](https://docs.volcengine.com/docs/6561/2722879)规定每会话每秒最多 2 张，超额帧在网关静默丢弃。对于等间隔采样，随机变化要等 0 到约 500 毫秒才有下一帧，平均约 250 毫秒。以上仅估算采样时间。短于间隔的状态可能完全看不到。
2. **送到后能否改变判断。** 只测上传成功无法回答。我们让工具第一次调用后屏幕才显示随机新数字。[交错复测](architecture.md#如何证实实时性)中，首屏两组各 6/6，随后仅换图 0/12，把对真实图像识别的文字一同返回则为 12/12。结果限于这个提示、调用方式和时序，无法据此判断服务端内部结构。
3. **判断能否及时变成正确动作。** 同一台电脑上，已知名称的控件可以在本机出现后立即重新定位。新的规则、含糊的视觉目标、需读懂文档的改写仍依赖推理。最终衡量[用户看到结果的用时和任务是否全对](comparison.md)，另记首个正确动作，屏幕改动后的反应时间和误点次数。

在同一条实时连接上做了 [24 组配对探测](benchmarks/v2/transport/README.md)，附带一张 JPEG 后的往返增量中位数约 17 毫秒。这组数据只测链路，不包含模型处理。

## 产品筛选

以[公开文档的产品入口](https://docs.volcengine.com/docs?lang=zh)为索引，去重后计 14 类 185 个名称。重点检查人工智能与算法 33、计算 8、视频云 8 中与任务有关的产品，并跨目录查了传输、语音、智能体和推理服务。其他 136 个入口覆盖存储、数据库、容器与中间件、网络、CDN 与边缘、大数据、安全、企业应用、支持、解决方案和开发工具。数量代表入口，不能当作逐一开通或测试过的服务数。控制台内测、其他地域和专用接入点不在这个范围内。

| 能力 | 值得关注的产品 | 对本机控制的意义 |
|---|---|---|
| 原生全双工 | [SeedRealtime 研发说明](https://seed.bytedance.com/zh/blog/seedrealtime-audio-visual-full-duplex-llm-released-toward-omni-modal-natural-interaction)和[商用协议](https://docs.volcengine.com/docs/6561/2722879) | 连续音频和图像、云端判断与工具事件。当前走一条双向 WebSocket，原声每 20 毫秒一包，收到的回复音频不播放。豆包 App 的产品介绍不能替代商用限额。 |
| RTC 对话 | [实时视觉理解](https://docs.volcengine.com/docs/6348/1408245)、[StartVoiceChat](https://docs.volcengine.com/docs/6348/2123348) | 抽帧间隔可设 100–5,000 毫秒，默认 1,000。自动选帧固定为 166 毫秒。每次提问送图数 ImagesLimit 默认 2，最多 50。视觉记忆写入 PollIntervalMs 最小 1,000 毫秒。观察任务 CheckIntervalMs 另计，默认 1,000。尚无依据据此声称模型每秒作出十次新决策。 |
| 实时多模态平台 MMT | [传输](https://docs.volcengine.com/docs/6348/2838518)、[视觉](https://docs.volcengine.com/docs/6348/2838537)、[工具](https://docs.volcengine.com/docs/6348/2838523)、[自有 Agent](https://docs.volcengine.com/docs/6348/2881744) | 可传媒体、信令，并支持 MoQ。托管工具需服务端回调。自有 Agent 方案把截图和语音通过网关推给业务服务器，推理和控制仍需自建。[Seeduplex 混合编排](https://docs.volcengine.com/docs/6348/1902994)可接外挂视觉模型。 |
| 媒体与连接 | [macOS 屏幕共享](https://docs.volcengine.com/docs/6348/70144)、[WebRTC 传输网络](https://docs.volcengine.com/docs/6752/706159) | 可改善终端到服务端的媒体路径。把终端改成 WebRTC 后再转发到原接口，2 FPS 限制依然存在。加一跳还需实测队列和背压。 |
| 视觉规划 | [方舟视频](https://docs.volcengine.com/docs/82379/1895586)、[GUI Agent](https://docs.volcengine.com/docs/82379/1584296)、[Seed 2.1](https://seed.bytedance.com/zh/blog/seed2-1-officially-released-advancing-ai-productivity)、[UI‑TARS](https://seed.bytedance.com/en/public_papers/ui-tars-pioneering-automated-gui-interaction-with-native-agents) | 方舟可从已提交的视频抽帧，默认 1 FPS，可调 0.2–5。GUI 研究和截图定位能力对识别、推理有用。输入视频文件或流式返回文字和工具参数，均不能证明请求途中能追加新画面。 |
| 判定与推理速度 | [System One](https://console.volcengine.com/ark/region%3Acn-beijing/docs/system-one-api)、[低延迟档](https://docs.volcengine.com/docs/82379/2335857)、[模型单元](https://docs.volcengine.com/docs/82379/1568332) | System One 可并行回答同一状态下的多项结构化判断。低延迟档主要优化输出 token 的生成时间，可能降档。保障容量也不能改变模型接收画面的语义。 |
| 远程电脑 | [Agent Plan](https://docs.volcengine.com/docs/82379/2670601)、[自有设备](https://docs.volcengine.com/docs/6394/2596241)、[veFaaS Computer Use](https://docs.volcengine.com/docs/6662/1555151) | 公开自有设备与虚机方案列出 Linux、Windows，未找到可直接控制用户本机 macOS 窗口的对等服务。当前保留本机辅助功能和键鼠权限，不开放远程控制端口。 |
| 自建服务 | [AgentKit](https://docs.volcengine.com/docs/86681/1844823)、[自定义模型服务](https://docs.volcengine.com/docs/6893/1335038) | 有自训的连续多模态策略、可部署权重和 GPU 预算时值得评估。部署框架不会自行赋予模型执行期间理解新帧的能力。 |

## 北京区实测

通过[模型列表接口](https://docs.volcengine.com/docs/82379/2765131)读取该凭证可见的 [60 个模型版本](benchmarks/ark-capabilities.csv)。有 10 个版本未给出输入模态，空白表示未知。25 个版本标记支持图像、Responses 和函数调用，其中 24 个标记支持视频，8 个还标记支持音频。接口能力字段未列出实时双向会话。模型目录与豆包语音服务属于不同接入面。

用 25 个候选跑了[92 次合成请求](benchmarks/ark-actions.csv)，有 20 个版本至少成功一次。80 次通过，3 次 fast 未开通、3 次限流、2 次接入点或模型不可用、2 次超时、1 次输出截断、1 次未给出合格操作。试验覆盖格式和复测次数不同，合并的通过数只用于核账，不能当通用任务的成功率。没有真实点击。使用本项目相同的工具格式和流式解析器，要求首个完整工具参数为正确的坐标和独立的文字校验标记、整轮仅一次调用。音频任务还要求返回的用量里有音频 token。

**同图点击**。下表取 [实验计划](benchmarks/ark-plan.json) 的 tier132 组。蓝、绿、红三个目标轮换。记录客户端发出请求到能执行第一个正确操作的毫秒数，包含网络和工具参数生成。不同系列的并发与服务条件未严格配平，只用来筛选后续实验。

| 图像和文字输入 | 每组并发 | 正确 | 中位数 | 范围 |
|---|---:|---:|---:|---:|
| DeepSeek V4.1 Flash 261214 | 2 | 6/6 | 837 | 776–1,335 |
| Seed 2.0 Mini 260428 | 2 | 6/6 | 1,097 | 916–1,164 |
| Seed 2.1 Lite Ultra Vision 260920 | 2 | 3/3 | 998 | 923–1,274 |
| Seed 2.2 Turbo 261215 | 2 | 3/3 | 2,353 | 1,252–4,962 |
| Seed 2.2 Turbo 关闭思考 | 2 | 3/3 | 1,552 | 928–3,073 |
| Seed Evolving 关闭思考 | 2 | 3/3 | 1,334 | 1,263–1,488 |
| Seed 2.1 Turbo 260628 常规 | 1 | 6/6 | 2,999 | 2,503–3,544 |
| Seed 2.1 Turbo 260628 低延迟 | 1 | 6/6 | 1,574 | 1,403–1,699 |

同一款 2.1 Turbo 的常规和低延迟按 ABBA 顺序各测两轮，每轮 3 次，服务端均返回对应的档位。低延迟中位数减少约 48%。另一次并发摸底中，2.0 Pro 请求 fast 实际返回 default，Mini、2.0 Lite、2.1 Lite 的 fast 请求返回 ModelNotOpen。后续若遇输出生成耗时占主导，再考虑向方舟申请相关模型的低延迟权限。本版没有自动开通或默认请求该档位。

**动态画面和原声**。三个按钮每帧换位置，只有语音告诉目标颜色，文字只给出校验标记，坐标按最后一帧判定。视频和独立 WAV 输入时，Mini 和 Ultra Vision 都是 3/3，中位数同为 1,479 毫秒。内嵌音轨时分别是 1,388 和 1,597 毫秒，均为 3/3。初次摸底时 2.1 Lite、2.2 Turbo、Evolving、Coze 2.2 Turbo 也分别通过了视频加独立音频和图片加独立音频的单条测试。这支持尝试多种分段录音路径，不能推算连续视频表现。

**指令复听**。怀疑一条口令被拆开或丢了开头时，取同一段原声做独立核实。这组听写实验没有给模型按钮候选、意图提示、工具权限、截图或上下文。结果按去空白、标点和大小写差异后的全文一致性评分。下表是正确次数和所有请求的中位毫秒数，超时计错。第一、二组中新增的 Coze 与 Ultra Vision 分开补测，第三组同时比较三个候选。

| 模型 | [初测 12 条](benchmarks/voice-tune.csv) | [新口令 12 条](benchmarks/voice-holdout.csv) | [变速 18 条](benchmarks/voice-variable.csv) |
|---|---:|---:|---:|
| Seed 2.1 Lite Ultra Vision | 12 · 889 | 12 · 804 | 18 · 851 |
| Seed 2.0 Mini | 10 · 932 | 10 · 909 | 18 · 892 |
| Seed 2.2 Turbo | 12 · 1,242 | 11 · 1,285 | 14 · 1,339 |
| Seed 2.1 Lite | 11 · 1,385 | 10 · 1,804 | 未测 |
| Seed Evolving | 10 · 1,378 | 7 · 1,182 | 未测 |
| Coze 2.2 Turbo | 10 · 1,973 | 9 · 1,897 | 未测 |

默认将独立复核交给 Ultra Vision。若默认组合遇 403、404 或 429 且时间足够，才在原 2.7 秒期限内使用 Mini。转写为空或有矛盾时不换模型反复猜。显式选择的执行模型、自定义接入点、备用语音配置保持原路由。上述试验用系统语音合成器生成文件，没有外放。未涵盖真人方言、手机外放回声或多人同时说话。语音是否应该改变当前任务由本机任务状态和用户明确指令决定。

### 断句和末词复核

同样的 42 条合成语音，每条以 5 种采样偏移进入 20 毫秒分块的录音通道。[断句记录](benchmarks/voice-segmentation.csv)每种条件有 210 次重放。未收到短点击提示且空闲时，旧判停规则提前切断 57 次。任务执行中有 7 次。新版改为短点击提示 200 毫秒、普通短句 400 毫秒、长句 460 毫秒，仍在等待后半句时延长到 680 毫秒。三种条件下这批重放各有 210 次保留完整句子。只看收到的段数，不能据此推断真实环境的识别率。

再用同一语音模型比较[录音首尾的处理](benchmarks/voice-edges.csv)。每条各发两次，一次保留原录音，一次缩短首尾接近数字静音的部分，中间停顿不变。统一使用 680 毫秒判停时，全文正确数为 42 和 41。使用日常判停时为 39 和 41。两组改善方向不同。正式版保留录音边界。复听无法验证原话时，停止在最后一个已核实的步骤。

### 原声复听的体积与响应

[复听编码记录](benchmarks/voice-codec.csv)中，42 条合成录音分别按原始 WAV 和 AAC 发给同一个默认复听模型。每条录音的声音、语速、音频分块偏移相同。响应时间从发起复听请求开始计，未计入编码和后续桌面操作。

| 复听输入 | 逐字一致 | 文件大小中位数 | 编码中位数 | 复听中位数 |
| --- | ---: | ---: | ---: | ---: |
| 16 kHz WAV | 38/42 | 175,724 字节 | 0 毫秒 | 1,099 毫秒 |
| AAC | 42/42 | 33,288 字节 | 4.5 毫秒 | 852 毫秒 |

样本很小，不能据此推断压缩会提高真实说话人的准确率。默认组合对长达两秒的复听输入优先用 AAC。实时 WebSocket 上行仍为 20 毫秒一包的 PCM。只在服务没有返回有效响应时才有一次额外请求的预算。若默认复听请求在 1.35 秒还未收到响应头，备用请求与原请求共用 2.7 秒总时限，采用首先到达的有效连接。明确拒绝 AAC 输入格式时可换成原声 WAV。识别出矛盾的指令或返回空白时停止。

单独的同音词复核只用于连续点击中的不确定步骤。此时 Mini 接收原声、当前未标注的屏幕和可见按钮词表。模型看不到计划点击哪一个按钮，也没有输入权限。本机要求前后步骤与完整口令相符，当前步骤能由唯一同音且同调的可见控件解释。词表本身不能生成点击。

在 16 次[纯文字安全分类](benchmarks/safety.csv)中，四类查询与筛选均未要求确认，四类授权、安装、支付或发送均要求确认，每类重复两次。该检查没有执行这些操作。实际操作还会结合当前屏幕，无法从文字实验判断某次超时的原因。依照 [System One 接口](https://console.volcengine.com/ark/region%3Acn-beijing/docs/system-one-api) 的返回格式校验概率和分数，响应缺少必要数值时要求用户确认。

### 把口令转换为可检查的条件

只给用户口令、列名和详情按钮名称，要求模型写出一个排序列和全部筛选条件。8 条正例涉及交通、商品、租赁、办公软件和报价，4 条反例包括用户明确禁止操作、选择目标冲突、描述含糊和缺少必要信息。反例必须输出空数组。[原始结果](benchmarks/column-rules.csv)由[测试程序](../crates/doudive-ark/examples/check_ranking.rs)按结构化值严格评分。多一个单位、缺少比较符或格式无效都会扣分，筛选项顺序不影响得分。

| 方舟模型 | 条件全对 | 反例拒绝 | 12 次请求中位数 |
| --- | ---: | ---: | ---: |
| DeepSeek V4.1 Flash | 6/8 | 4/4 | 676 毫秒 |
| Seed 2.0 Mini | 3/8 | 2/4 | 610 毫秒 |
| Seed 2.1 Lite Ultra Vision | 3/8 | 3/4 | 553 毫秒 |
| Seed Evolving | 4/8 | 3/4 | 1,207 毫秒 |

这是 48 个独立的文本请求，同时最多两个，超时限 2.15 秒。Evolving 有两次超时，已纳入统计。用的是合成题面，测试期间另有实时任务，结果只用于选择条件准备模型。当前采用 Flash。提前返回的条件仍要通过原指令、页面、数值边界、排序列和唯一性检查。对不支持的组合条件，保留完整画面推理。

## 如何复测

用 `scripts/check/hearing.sh --edges --segments` 可离线复查断句，追加 `--variable` 切换到变速样本。去掉 `--segments` 会将合成语音送到默认方舟接口，额外加 `--unfinished` 可模拟等待后半句。

下列联网命令使用已有凭证。推理按服务实际用量计费。建议先选一小组，用合成数据测，避免发送真实桌面、麦克风或工作文档。

```sh
cargo run --locked -q -p doudive-ark --example catalog
cargo run --locked -q -p doudive-ark --example check_safety
CATALOG_MODELS=deepseek-v4-1-flash-261214,doubao-seed-2-0-mini-260428 FORMATS=frame REPEATS=3 scripts/bench_live.sh
MODELS=doubao-seed-2-1-lite-ultra-vision-260920,doubao-seed-2-0-mini-260428 scripts/check/hearing.sh --variable
```

测单个档位时可显式加 `BENCH_TIER=fast`，以回包的 `served` 确认档位。批量复核时，将 catalog 标准输出保存为临时目录下的 `visible-models.jsonl`，按实验计划的 batch 保存每组标准输出为同名 .log 文件。运行 `python3 scripts/check/ark_results.py 临时目录 docs/benchmarks/ark-plan.json 输出目录` 校验模型、格式、重复数、顺序和参数，只导出结构化指标。目录或权限变化会影响复测，旧实验中的不可用项没有必要反复请求。

如果后续有新的后端可试，先用[同一套合成换图实验](../scripts/check/seed_continuity.py)和桌面中途改题任务做对照。优先要求能测到新画面真正进入推理、老动作可撤销，以及变化到第一个正确点击的分布。
