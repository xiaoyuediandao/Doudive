# Doudive 的安装与更新

[小月点刀（@xiaoyuediandao）](https://github.com/xiaoyuediandao) · [原始仓库](https://github.com/xiaoyuediandao/Doudive) · [MIT](../LICENSE)

## 在另一台 Mac 上验证

<img src="screenshots/install.png" width="660" alt="安装盘中左侧为 Doudive，右侧为应用程序快捷目录">

在「关于本机」确认芯片。从[最新版本](https://github.com/xiaoyuediandao/Doudive/releases/latest)下载对应的安装包和 `SHA256SUMS` 到同一目录。Apple 芯片（M 系列）选 `-arm64.dmg`，Intel 选 `-x86_64.dmg`。在该目录运行对应的校验命令。

```bash
# Apple 芯片
grep -- '-arm64[.]dmg$' SHA256SUMS | shasum -a 256 -c -
# Intel
grep -- '-x86_64[.]dmg$' SHA256SUMS | shasum -a 256 -c -
```

1. 退出正在运行的旧版，打开磁盘映像，将左侧 Doudive 拖到右侧应用程序文件夹，弹出磁盘映像。
2. 从「应用程序」启动，在「关于 Doudive」核对版本、署名和来源。仅当你信任来源并核对下载内容后，按 [Apple 的说明](https://support.apple.com/zh-cn/102445) 处理首次打开提示。
3. 在「模型与连接」选择服务提供商，保存对应密钥并测试连接。使用 OpenAI 时，可以选择 GPT-6.1 Terra 执行，按需启用 GPT-Live 1.2 语音或连续屏幕。连续屏幕会在开麦期间向 OpenAI 发送当前显示器画面，Live 与执行模型分别计费。按需授予录屏、辅助功能和麦克风权限。先用「打开计算器」验证文字指令。启用输入监听后，连续按两次 Esc 可中止操作和收音。
4. 在菜单中点击「检查更新…」。若已是最新版，应用会显示对应提示。关闭「自动更新」后仍可手动检查。

两个安装包均支持 macOS 14 及以上版本。从 2.0.12 开始，主程序、Sparkle 和更新辅助程序仅包含所选架构。在「关于 Doudive」可核对版本和架构。每台 Mac 的钥匙串、偏好设置和隐私授权相互独立。开发版和 2.0.8 及更早版本需要手动安装一次带更新功能的版本。不要在只读磁盘映像内运行更新。

<img src="screenshots/about.png" width="284" alt="关于 Doudive 显示署名、原始仓库和许可">

## 信任与更新

- [Sparkle](https://sparkle-project.org/documentation/) 每 6 小时检查一次[公开更新清单](https://github.com/xiaoyuediandao/Doudive/releases/latest/download/appcast.xml)。正常情况下会在后台下载，应用退出时安装。系统授权、网络错误或更新策略可能要求手动操作。
- 从 2.0.9 开始的发布包内置 Sparkle 2.11。自 2.0.12 起，同一份签名清单按顺序提供两个相同构建号的更新。第一项带有 [Apple 芯片硬件要求](https://sparkle-project.org/documentation/publishing/)，第二项供 Intel 使用。更新器先过滤不兼容的条目，再取相同版本中首个匹配项。发布时自动校验顺序、架构、下载地址和签名。
- 应用内置[更新公钥](../scripts/release/sparkle.pub)，要求清单签名和应用标识匹配，并在解包前校验安装包的 Ed25519 签名。[相关设置](https://sparkle-project.org/documentation/customization/)由发布脚本写入。GitHub 获取下载请求所需的网络信息，应用关闭了可选的系统分析上报。
- SHA-256 可检查文件是否完整。首次分发的开发者身份与公证状态请查阅各版本发布页。部分历史预览版使用临时签名。首次改用稳定签名时，macOS 可能要求重新授权。Sparkle 签名保护已安装应用的更新路径，不能替代 Apple 公证。
- 更新不需要 GitHub 登录或模型密钥。自动更新不迁移私人密钥。普通源码构建 `./scripts/bundle_macos.sh` 不启用官方更新源。

## 开发与验收

需要 macOS、完整的 Xcode、Rust 与 rustup、Python 3.12。以下命令在仓库根目录运行。构建脚本只读指定文件，输出写入 `target/distribution` 和 `dist`。

发布 Apple 芯片版需要 macOS 26 或更新的 SDK。若 GitHub 构建机的默认 SDK 过旧，发布脚本会仅为当前构建选择 Xcode 26.3，并检查 arm64 可执行文件是否链接了本机增量语音识别接口。SDK 或接口缺失时会在打包前停止。使用较旧 SDK 的本机开发构建和 Intel 版保留整句原声路径。

```bash
scripts/release/prepare.sh
scripts/release/build.sh
scripts/release/package.sh
target/distribution/venv/bin/python scripts/release/verify_image.py
target/distribution/venv/bin/python scripts/release/probe_update.py
```

最后一条命令在已登录的桌面上启动一个临时应用，用随机测试密钥和仅监听本机的服务完成一次真实的后台更新，只提供本机架构的下载，检查同版本的选择顺序，再退出并重启检查版本。验证脚本只在当前芯片上运行对应的可执行文件，其他架构使用静态检查。测试不会替换 Doudive，也不需要模型权限。

若已核对旧版来源，运行下面的命令可以在临时目录中测试真实的 GitHub 升级路径。请使用最新标签的构建环境。测试从指定的旧版复制一份应用，通过其内置的更新地址和公钥下载正式发布的 DMG，退出测试进程后核对新版本、签名和文件内容。它不会启动旧版的桌面助手。

```bash
target/distribution/venv/bin/python scripts/release/probe_update.py --public-copy /Volumes/Doudive/Doudive.app
```

默认单元测试不改动登录钥匙串。开发机可额外运行 `cargo test --locked -p doudive-config isolated_keychain_round_trip -- --ignored`，用随机服务名写入、读取、更新和清理一条临时测试凭证。

## 维护者发布流程

确认 `release` 环境已有下文列出的同团队 Developer ID Application 和公证凭据，再推送发布标签。本机 Apple Development 签名仅用于本机试用。

1. 在 `Cargo.toml` 和 `assets/Info.plist` 同步新的三段式版本号，递增 `CFBundleVersion`，同步自有包的 `Cargo.lock` 版本。需要发布说明时，将内容写入 `docs/releases/X.Y.Z.md`。提交到 `main`，检查 [CI](../.github/workflows/ci.yml) 结果。
2. 为该提交创建与版本完全一致的 `vX.Y.Z` 标签并推送。发布仅接受主分支历史上的提交和递增的构建号。不要重用已发布的标签。
3. [发布工作流](../.github/workflows/release.yml) 会重新跑测试，分别构建 Apple 芯片版和 Intel 版，生成两个磁盘映像，验证挂载和复制结果，签署更新清单与安装包并运行篡改测试。资产上传到草稿后才会公开并设为最新版本。更新地址保持不变。
4. 从公开页面重新下载两个 DMG、`appcast.xml` 与 `SHA256SUMS` 到同一目录，在对应标签的源码下运行 `python3 scripts/release/ota.py verify --dir 下载目录`。该命令只需要公钥。首次公开发布后，还应在下一次更新时检查旧版安装和重启流程。

GitHub 的 `release` 环境应只允许 `v*` 标签部署。存入的 `SPARKLE_PRIVATE_KEY` 是专用签名密钥，公钥必须与仓库和安装包中的公钥相符。备份必须离线妥善保存。不要将模型密钥、证书文件或签名私钥写入项目、提交记录、构建日志或发布资产。分支和外部贡献只做只读检查。独立分发的派生项目应使用自己的更新地址、应用标识与密钥，并保留上游版权和来源。

正式分发需要 [Developer ID 签名](https://developer.apple.com/help/account/certificates/create-developer-id-certificates/)和 [Apple 公证](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)，请在同一环境配置以下 GitHub Secrets。

| 名称 | 内容 |
| --- | --- |
| `DEVELOPER_ID_P12_BASE64` | 包含 Developer ID Application 证书及其私钥的加密 P12，按 Base64 编码 |
| `DEVELOPER_ID_PASSWORD` | P12 密码 |
| `APPLE_P8_BASE64` | App Store Connect 团队 API 的 P8 文件，按 Base64 编码 |
| `APPLE_KEY_ID` 与 `APPLE_ISSUER_ID` | 对应的密钥和签发者标识 |

正式版流水线固定启用 `REQUIRE_NOTARIZATION=true`。缺少凭据时停止打包，发布脚本也会独立检查公证结果。使用与已发布版本相同团队的签名身份。两个安装包通过公证并附加票据后，再对最终字节生成 Sparkle 签名。本机开发测试可运行 `scripts/bundle_macos.sh`，沿用钥匙串里的 Apple Development 身份，不会发布更新。
