# Doudive 2.0 验收

[打开同机对照报告](index.html) · [开始使用](../../../README.md) · [实时控制架构](../../architecture.md) · [模型与服务](../../volcengine.md)

2026 年 12 月 19 日，在同一台 Apple M1 Max、macOS 27.2.1 上使用 Doudive 和已安装的 Skydive 26.1216.1002597。该轮测试的签名版为 **2.0.8（208）**。[程序和源码摘要](release/build.json) · [最新一轮详情](release/README.md)

**最新一轮双方均完成 4/4。** Doudive 的三行标签和六格转置用时较短，Skydive 在读图选点和连续启用展区上用时较短。纯读图的首次动作相差 2.205 秒。先前六轮的结果说明，仍有任务理解和执行稳定性差距。四项全部通过不能证明已在任意工作中追平。

**本机控制与云端的边界**　收音、读屏、传输、准备下一步和当前动作可同时进行。只有通过核对的一组操作能在本机连续完成。实时语音走[豆包实时音视频接口](https://docs.volcengine.com/docs/6561/2722879)，上游画面每秒至多 2 帧。[24 对链路测试](transport/README.md)中发图后探测的额外往返时间中位数约 17 毫秒。没有可比的同模型 WebRTC 端点，无法由此算出改协议的收益。[Skydive 公开介绍](https://openai.com/zh-Hans-CN/index/meet-skydive/)中的同一模型持续看屏与执行仍是重要差距。

## 陌生任务

每一行的题目不同。共同完成中位数仅在双方都完成的题目上计算，单位为秒，不能替代通过率。首次输入包括按键、滚动、输入、鼠标按下，误操作也会触发计时。点击版本可查看当轮原始记录。

| 版本 | 新题 | Doudive 通过 | Skydive 通过 | 共同完成 | Doudive 中位用时 | Skydive 中位用时 |
|---|---:|---:|---:|---:|---:|---:|
| [2.0.8](release/results.json) | 4 | 4 | 4 | 4 | 3.551 | 4.270 |
| [2.0.7](delivery/results.json) | 4 | 3 | 4 | 3 | 4.242 | 3.239 |
| [2.0.6](acceptance/results.json) | 6 | 3 | 5 | 3 | 5.249 | 3.256 |
| [2.0.4](adaptive/results.json) | 6 | 5 | 6 | 5 | 2.335 | 2.565 |
| [2.0.2](final/results.json) | 6 | 4 | 6 | 4 | 1.912 | 2.019 |
| [2.0.1](followup/results.json) | 6 | 3 | 6 | 3 | 1.684 | 2.252 |
| [2.0.0](results.json) | 8 | 5 | 8 | 5 | 3.072 | 4.155 |

第六轮的日期判分器将未补零的日数按字符串排序，误判了双方的正式发布页。表中列[按日期与原始操作复核](delivery/README.md)后的成绩。该轮未经更正的通过数为 2/4 和 3/4，原始文件和所有时间戳均保留。

- 每轮固定源码集合和签名程序的 SHA-256，再生成题面和参数，随机安排双方先后顺序。开发者参与出题，没有做第三方双盲。题面和判分逻辑只在测试目录。所有轮次共 40 道题，版本和题型不同，不能把跨版本合计当作当前版的通过率。
- 每题各启动一个新建的 1280 × 560 WebKit 工作台。使用相同页面、相同文字与相同回车提交方式，每边限一次，最长 60 秒。测试脚本只提交原指令并收集事件、指令栏状态和画面，没有给任何一边补点、提供坐标或正确答案。任务网页离线，模型调用联网。模拟发送没有外部收件人。
- Doudive 每题重新启动。Skydive 收起后再打开，网络抖动、会话历史和云端缓存可能不同。语音专项单独计时，仅测 Doudive。没有同音轨的 Skydive 语音数据。
- 从调用回车前开始计时。完成时间取最后一段持续满足条件的首个判分事件，先达标又改错算失败。第三轮起，另外约每 0.4 秒抽样指令栏，连续两次空闲取第一次，未可靠观测到状态切换时留空。空闲或模型文字回复不计分。
- 写作按事前列出的信息、禁用项和格式判分，可能错过同义表达，也可能漏掉语义错误。报告保留双方工作台的实景图，可结合指令和时间线核验。合成场景无法代表任意业务软件或真实人声。

## 验收记录和复现

- [2.0.8 专项与旧题回放](release/README.md) · [2.0.7 多控件与定位](delivery/README.md) · [2.0.6 操作次数](acceptance/README.md) · [2.0.4 推理与复听](adaptive/README.md) · [前三轮详情](final/README.md)
- [2.0.3 候选版](preflight203/README.md)和 [2.0.5 候选版](preflight205/README.md)记录了交付前发现的问题。回放、专项、首次新题分开统计。不同程序的结果不互相替换。
- [模型推理和无文字控件的独立对照](calibration/README.md) · [实时连接 24 对计时](transport/README.md) · [对照工具源码](../../../scripts/check/paired/)

在项目根目录运行下列命令。只读本地数据，生成静态报告，不启动桌面客户端或调用云模型。

```bash
python3 -B scripts/check/paired/seal.py docs/benchmarks/v2/release/build.json --verify
python3 -B scripts/check/paired/date_review.py
python3 -B scripts/check/paired/audit.py
python3 -B scripts/check/transport/measure.py
python3 -B scripts/check/calibration/run.py
python3 -B scripts/check/paired/report.py
```

验签需要本机签名程序，重新签名会改变摘要。对照验证重新生成每组题目，检查题面摘要、双方顺序和时间，再核算原始与复核成绩。报告只包含合成任务网页的结果图及统计，没有打包桌面录屏、语音或密钥。如需重新做桌面实测，请先阅读[构建和诊断](../../../README.md#构建和诊断)。实测会占用鼠标和前台窗口，在线模型会产生用量。
