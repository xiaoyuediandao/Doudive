#!/bin/bash
# Synthetic cross-modal test. "say" writes AIFF files only, with no playback.
set -euo pipefail
export LC_ALL=en_US.UTF-8
root="$(cd "$(dirname "$0")/.." && pwd)"
d="$(mktemp -d "${TMPDIR:-/tmp}/doudive-bench.XXXXXXXX")"
trap 'rm -rf "$d"' EXIT
cd "$d"
for color in 蓝 红 绿; do
  say -v Tingting -r 195 -o "$color.aiff" "请点击${color}色按钮"
  afconvert -f WAVE -d LEI16@16000 -c 1 "$color.aiff" "$color.wav"
done
for i in 1 2 3; do
case "$i" in
1) cols=(0x2768ef 0x139943 0xe03935);;
2) cols=(0xe03935 0x2768ef 0x139943);;
3) cols=(0x139943 0xe03935 0x2768ef);;
esac
ffmpeg -v error -y -f lavfi -i "color=c=0xf5f8fb:s=960x600:r=2:d=1,drawbox=x=55:y=248:w=210:h=104:color=${cols[0]}:t=fill,drawbox=x=375:y=248:w=210:h=104:color=${cols[1]}:t=fill,drawbox=x=695:y=248:w=210:h=104:color=${cols[2]}:t=fill" -frames:v 1 -q:v 3 "screen$i.jpg"
done
ffmpeg -v error -y -framerate 1 -i screen%d.jpg -frames:v 3 -vcodec libx264 -preset fast -pix_fmt yuv420p -movflags +faststart example.mp4
for color in 蓝 红 绿; do
  ffmpeg -v error -y -i example.mp4 -i "$color.wav" -c:v copy -c:a aac -b:a 48k -movflags +faststart "$color.mp4"
done
cd "$root"
cargo run --locked --release -p doudive-ark --example multimodal -- "$d"
