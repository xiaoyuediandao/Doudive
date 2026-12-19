#!/usr/bin/env bash
# Publish only a complete draft, never replace a previously public package.
set -euo pipefail
cd "$(dirname "$0")/../.."
version=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' assets/Info.plist)
build=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleVersion' assets/Info.plist)
tag="v$version"
[[ "$GITHUB_REF_NAME" == "$tag" && "$GITHUB_REF_TYPE" == tag ]] || exit 1
[[ "$tag" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
git merge-base --is-ancestor "$GITHUB_SHA" origin/main
previous=$(gh release list --exclude-drafts --exclude-pre-releases --limit 1 --json tagName --jq '.[0].tagName // empty')
if [[ -n "$previous" ]]; then
    [[ "$previous" =~ ^v[0-9]+\.[0-9]+\.[0-9]+$ ]] || exit 1
    prior_build=$(git show "refs/tags/$previous:assets/Info.plist" | plutil -extract CFBundleVersion raw -o - -)
    if [[ "$build" -le "$prior_build" ]]; then
        echo "CFBundleVersion must increase from $prior_build" >&2
        exit 1
    fi
fi
if [[ "$NOTARIZED" == true ]]; then
    status="已使用 Apple Developer ID 签名并通过 Apple 公证。"
else
    status="本次为跨机测试包，使用临时签名，尚未通过 Apple 公证。请先核对来源和校验值。如系统提示无法验证开发者，请参阅 [Apple 官方说明](https://support.apple.com/zh-cn/102445)。"
fi
dmg="Doudive-$version-universal.dmg"
notes="target/distribution/notes.md"
changes=""
if [[ -f "docs/releases/$version.md" ]]; then
    changes=$(cat "docs/releases/$version.md")
fi
digest=$(shasum -a 256 "dist/$dmg" | awk '{print $1}')
cat >"$notes" <<EOF
[Doudive $version · 下载通用安装包](https://github.com/$GITHUB_REPOSITORY/releases/download/$tag/$dmg)

适用于 macOS 14 及以上版本，支持 Apple 芯片和 Intel。

$changes

### 安装

1. 退出旧版，打开 DMG，把 Doudive 拖到右侧「应用程序」。
2. 启动应用，配置自己的火山方舟与 Seed-Realtime 密钥，按需授予系统权限。
3. 打开菜单栏图标即可检查更新。自动更新默认开启，下载完成后会在退出时安装。

$status

更新清单与安装包均由 Sparkle Ed25519 签名。DMG 的 SHA-256 为

    $digest

[小月点刀（@xiaoyuediandao）](https://github.com/xiaoyuediandao) · [原始项目](https://github.com/$GITHUB_REPOSITORY) · [MIT](https://github.com/$GITHUB_REPOSITORY/blob/$tag/LICENSE)
EOF
gh release create "$tag" --draft --verify-tag --title "Doudive $version" --notes-file "$notes" \
    "dist/$dmg" dist/appcast.xml dist/SHA256SUMS
gh release edit "$tag" --draft=false --latest
