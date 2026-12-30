# 桌面交互离线回归

在项目根目录运行。需要 macOS、Xcode 命令行工具、Python 3、Rust 和已缓存的 Cargo 依赖。脚本会构建测试程序，离屏 AppKit 检查程序放在本轮专用的临时目录。无需覆盖、启动或授权日常使用的应用。

```bash
python3 -B scripts/check/desktop_regressions.py --rounds 10
```

默认在 `target/desktop-check-日期时间` 创建新目录，也可用 `--out` 指向空目录。每轮在同一套已编译的测试程序上依次执行。脚本在缺失必测场景、同轮编号重复、轮次之间场景集合不一致、证据不全或期望不符时返回失败。遇到失败时保留对应的 `logs` 和已经写出的记录。排查后用另一个空目录重跑。

- `index.html` 内嵌数据、卡片和箭头示例，离线打开即可按场景、终态、轮次查看输入、初始状态、轨迹和结果。
- `trials.jsonl` 每行一次检查，`run` 从 1 开始，`id` 为场景编号。`suite` 区分 Rust 调度、输入控制、图像识别和 AppKit。`elapsed_us` 为测试计时范围内的微秒数。
- `summary.csv` 按编号统计，使用最近秩分位数。每个场景 10 次时 P95 就是最大值。符合预期包含预期内的阻断、超时和取消。`unexpected_dispatches` 只统计当前接收器可见的非预期动作或请求。`recoveries` 可指重新计划、下一任务重新过闸或已确认的模拟答复，不等同于真实桌面故障恢复率。
- `previews` 保存最后一轮原生绘制图。`before` 和 `validation` 属于特定调查的附加记录，重跑主脚本不会伪造旧基线。

## 分层检查

```bash
cargo test --offline --locked --workspace -- --test-threads=5
cargo test --offline --locked -p doudive-agent --lib controls_stress_ordered_work_and_stop_never_wait_for_a_late_response -- --nocapture --test-threads=1
cargo test --offline --locked -p doudive-agent --lib audio_fifo_is_owned_before_startup_and_released_without_a_timer -- --test-threads=1
bash scripts/check/appearance.sh --cards
bash scripts/check/appearance.sh --markers
bash scripts/check/appearance.sh --editor
bash scripts/check/appearance.sh --consent
```

每次压力检查产生一行 `LOCAL_SAMPLES`，包含 30 次循环。`ready_us` 从文字提交计到收件通道就绪。`stop_us` 从停止事件发出计到返回并核实停止标志。`terminal_us` 还包括读取两条队列和取消状态。`late_write_ok` 记录测试服务是否成功向回环连接写入旧提议，不能证明客户端收到或处理了它。`elapsed_us` 包含一次循环的提交、回环握手、停止和检查。计时均不涵盖真实鼠标松开和菜单栏重绘。

主脚本为像素回放单独生成合成 BGRA 侧栏，覆盖浅色、暗色放大下移、英文。两个指定的回放测试只读这个临时目录。识别框的四条边分别与独立测量的文字像素比较，容差小于 8 像素。渲染检查使用实际原生视图验证颜色、留白和鼠标穿透。它不验证跨进程窗口层级或真实显示器上的可见性。

## 重跑控制压力和语音统计

脚本按完整测试名运行，构建一次并复用产物。第一条命令只跑停止和队列所有权。第二条命令额外启用本机合成语音。输出必须是新目录，保留全部原始日志，测试失败时不覆盖上次结果。

```bash
python3 -B scripts/check/desktop_controls.py --rounds 10 --out target/controls-only
python3 -B scripts/check/desktop_controls.py --rounds 10 --local-voice-rounds 10 --out target/controls-with-speech
```

- 每轮有 30 次启动、取消和迟到提议，再单测一次旧任务清理与后继任务队列所有权。`controls.csv` 保留逐次数据，`control-summary.csv` 的 `all` 用每次原始值计算分位数。
- 每轮语音运行四个测试，覆盖八个样本。`voice.csv` 保留输入、相对时间和实际派发记录，`voice-summary.csv` 只统计发生了首次模拟派发或冻结的相对时间，否定样本的时间为空。以每 10 毫秒 RMS 大于 0.011 的最后一帧结束点为零，负数表示整句结束前。相同合成音频的重复次数不能代表不同说话人。
- `--markers` 通过两个私有通知中心注入空间、显示参数变化，分别检查已挂载和已排队的标注。淡出检查直接触发与超时相同的回调，等待原生动画结束。手动切换桌面空间、重配物理屏幕和真实 12 秒定时器精度未涵盖。

## 单独运行本机语音样本

已安装系统普通话识别模型和 Tingting 合成语音时，可定向运行下列四个测试。使用本机生成的音频，动作由测试接收器记录。不要去掉测试名过滤条件，工作区另有依赖真实服务、个人环境或付费接口的忽略测试。

```bash
DOUDIVE_TEST_LOCAL_VOICE=1 cargo test --offline --locked -p doudive-agent --lib -- \
  --ignored --nocapture --test-threads=1 \
  ::device_native_audio_first_action ::device_before_handshake_then_live_ack \
  ::device_sequential_before_speech_end ::device_speech_freezes_and_vetoes_an_active_send
```

## 单独检查系统自动保存和恢复副本

```bash
python3 -B scripts/check/document_autosave.py --rounds 10 --out target/autosave-check
```

脚本只编译一次命令行测试程序。每次创建独立的空白临时主目录，确认 Foundation 使用该目录，构造一个无窗口的 NSDocument 子类及空白文件。程序明确调用 `autosaveWithImplicitCancellability`，限定写入目标、操作类型和次数。分别测试原位自动保存和独立恢复文件，重新打开比对内容，并在子进程退出后逐字节复查。只清理本次临时目录。`elapsed_us` 从编辑计到重开核对，`cycle_us` 还包括子进程启动和清理。未测系统计时器、TextEdit 的偏好、崩溃恢复或文稿版本归档。此检查与 `--editor` 的离屏输入和 RTF 模拟往返分开统计。

## 测量边界

测试替换了用户桌面、网络提供方和动作接收端。成功的安全检查有时只走到授权判定。AppKit 用真实离屏控件、私有剪贴板和临时文稿。本机回环超时涵盖本地调度和等待。各组计时口径不同，不应相加或当作在线任务延迟。实际 TCC 拒绝、TextEdit 定时自动保存、物理接管、空间切换、跨进程焦点和模型服务时延需要另外在隔离账户验证。
