#!/usr/bin/env bash
# Signed end-to-end checks. Only disposable test content is captured.
# The optional safari* modes require zero existing Safari windows. They
# close their own tab after verifying its URL. Safari tests never capture pixels.
# Speech is synthesized directly to files. No playback or microphone access is needed.
set -euo pipefail
export LC_ALL=en_US.UTF-8
umask 077
root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
mode="${1:-direct}"
choice_case="scripts/check/allocation_case.py"
case "$mode" in
    archive|comparearchive)
        choice_case=scripts/check/archive_case.py
        mode="${mode/archive/allocate}" ;;
    rules|comparerules)
        choice_case=scripts/check/rules_case.py
        mode="${mode/rules/allocate}" ;;
    grid|comparegrid)
        choice_case=scripts/check/grid_case.py
        mode="${mode/grid/allocate}" ;;
esac
case "$mode" in
  earlyvoice|capturefreq|kerneledit|kernelblank|kernelchanged|kernelconflict|kernelgraphic|kernelshift|kernelrange|kernelsettle|kernelpeer|kernelentry|kernelprobe|kernelrace|kerneldrift|kernelqueue|kernelcap|kernelcapvoice|kernellive|allocate|compareallocate|resume|hold|holdmark|holdempty|holdcut|holdkeep|steer|steerlate|steercross|switchcut|switchkeep|switchgoal|mark|markbench|marknative|local-marker|local-voice|local-article|markdrift|marktoggle|markrace|markframes|markvoice|markfollow|markfollowvoice|markclear|markchanged|markreplaced|markask|interfere|chatter|overheard|othermic|wake|dispatch|comparedispatch|reorder|comparereorder|pickerfault|pickersweep|insertsweep|editorsweep|editorstress|comparetranscribe|transcribe|transcribevoice|transcribecancel|wordview|wordcopy|wordlong|wordvoice|wordbody|wordreplace|catalog|catalogvoice|catalogslow|cataloglost|catalogwrong|venue|venuedate|venuehover|venuevoice|release|releaseomit|comparerelease|handover|handoverfile|handovercross|comparehandover|slowpage|slowaria|stock|tagform|accessform|scrollpanes|scrollempty|scrollwest|scrollwestempty|scrollwestopen|scrollwestabsent|scrollhover|asyncpick|asyncswap|asyncwrong|nested|nestedview|selection|followup|choices|clicks|drag|dragvoice|compare|compareweb|compare[1-6]|bench[1-6]|paper[1-6]|ui|safari|safarigrid|safarientry|safariview|safarivoice|safaripublic|safariresearch|research|researchvoice|site|sitevoice|siteview|sitearticle|sitealias|siteconsole|browser|direct|focus|coverclick|covertext|coverkeys|pathway|comparepathway|pathblocked|pathpause|pathedit|pathvoice|pathbackup|pathheard|pathcut|pathsplit|pathorphan|revise|revisehover|revisecanvas|reconnect|slowconnect|cutstream|overlap|overlapbase|stalesheet|flowstep|flowdrift|flowreplace|flowcover|flowhover|flowhoverdata|flowrow|flowrowlimit|flowrowchange|flowrowempty|timeout|confirm|text|dry|web|webform|webvoice|live|voicecover|voicecoverfill|moving|late|desktop|fallback|cancel|noise|recovery|fast|burst) ;;
  *) echo "usage: $0 [earlyvoice|capturefreq|kerneledit|kernelblank|kernelchanged|kernelconflict|kernelgraphic|kernelshift|kernelrange|kernelsettle|kernelpeer|kernelentry|kernelprobe|kernelrace|kerneldrift|kernelqueue|kernelcap|kernelcapvoice|kernellive|rules|comparerules|archive|comparearchive|grid|comparegrid|allocate|compareallocate|resume|hold|holdmark|holdempty|holdcut|holdkeep|steer|steerlate|steercross|switchcut|switchkeep|switchgoal|mark|markbench|marknative|local-marker|local-voice|local-article|markdrift|marktoggle|markrace|markframes|markvoice|markfollow|markfollowvoice|markclear|markchanged|markreplaced|markask|interfere|chatter|overheard|othermic|wake|dispatch|comparedispatch|reorder|comparereorder|pickerfault|pickersweep|insertsweep|editorsweep|editorstress|comparetranscribe|transcribe|transcribevoice|transcribecancel|wordview|wordcopy|wordlong|wordvoice|wordbody|wordreplace|catalog|catalogvoice|catalogslow|cataloglost|catalogwrong|venue|venuedate|venuehover|venuevoice|release|releaseomit|comparerelease|handover|handoverfile|handovercross|comparehandover|slowpage|slowaria|stock|tagform|accessform|scrollpanes|scrollempty|scrollwest|scrollwestempty|scrollwestopen|scrollwestabsent|scrollhover|asyncpick|asyncswap|asyncwrong|nested|nestedview|selection|followup|choices|clicks|drag|dragvoice|compare|compareweb|compare1…6|bench1…6|paper1…6|ui|safari|safarigrid|safarientry|safariview|safarivoice|safaripublic|safariresearch|research|researchvoice|site|sitevoice|siteview|sitearticle|sitealias|siteconsole|browser|direct|focus|coverclick|covertext|coverkeys|pathway|comparepathway|pathblocked|pathpause|pathedit|pathvoice|pathbackup|pathheard|pathcut|pathsplit|pathorphan|revise|revisehover|revisecanvas|reconnect|slowconnect|cutstream|overlap|overlapbase|stalesheet|flowstep|flowdrift|flowreplace|flowcover|flowhover|flowhoverdata|flowrow|flowrowlimit|flowrowchange|flowrowempty|timeout|confirm|text|dry|web|webform|webvoice|live|voicecover|voicecoverfill|moving|late|desktop|fallback|cancel|noise|recovery|fast|burst]" >&2; exit 2;;
esac
# One macOS foreground target at a time. The OS releases the lock even
# after an interrupted script. Competing suites may never share focus.
if [[ -z "${DOUDIVE_CHECK_LOCKED:-}" ]]; then
    mkdir -p "$root/target"
    export DOUDIVE_CHECK_LOCKED=1
    exec /usr/bin/lockf -k -t 120 "$root/target/check-desktop.lock" "$root/scripts/check_desktop.sh" "$@"
fi
id="${DOUDIVE_SIGN_IDENTITY:-}"
if [[ -z "$id" ]]; then
    id="$(security find-identity -v -p codesigning | awk -F'"' '/Apple Development|Developer ID Application/{print $2; exit}')"
fi
if [[ -z "$id" ]]; then echo "No stable signing identity for existing TCC permissions" >&2; exit 1; fi
dir="$(mktemp -d "${TMPDIR:-/tmp}/doudive-check.XXXXXXXX")"
app="$root/.Doudive-check-${dir##*.}.app"
bench_pid=
cleanup_check() {
    if [[ -f "$dir/pid" ]]; then
        touch "$dir/end-check"
        local fixture_pid
        fixture_pid="$(cat "$dir/pid")"
        if [[ "$fixture_pid" =~ ^[1-9][0-9]*$ ]]; then
            for ((i=0; i<30; i++)); do
                kill -0 "$fixture_pid" 2>/dev/null || break
                sleep .04
            done
        fi
    fi
    if [[ -n "$bench_pid" ]]; then
        kill "$bench_pid" 2>/dev/null || true
        wait "$bench_pid" 2>/dev/null || true
    fi
    rm -rf "$dir" "$app"
}
trap cleanup_check EXIT
mkdir -p "$dir/Fixture.app/Contents/MacOS" "$app/Contents/MacOS" "$app/Contents/Resources"
touch "$dir/events" "$dir/out" "$dir/err" "$dir/paint-us"
if [[ "${DOUDIVE_CHECK_CORNER:-}" == 1 ]];then touch "$dir/corner";fi
if [[ "$mode" == capturefreq || "$mode" == markframes ]];then
    # Only the check's own window is shared with ScreenCaptureKit.
    sources=(scripts/check/capture_rate.m -framework AVFoundation -framework VideoToolbox)
    if [[ "$mode" == markframes ]];then
        src=crates/doudive-bridge/objc
        sources=(-I "$src" scripts/check/overlay_latency.m "$src/doudive_theme.m" -framework CoreText -framework QuartzCore)
    fi
    clang -O2 -fobjc-arc -mmacosx-version-min=14.0 -Werror -Wno-deprecated-declarations \
        "${sources[@]}" -framework AppKit -framework ScreenCaptureKit -framework CoreMedia -framework CoreVideo \
        -o "$app/Contents/MacOS/doudive"
    cp assets/Info.plist "$app/Contents/"
    cp assets/AppIcon.icns "$app/Contents/Resources/"
    codesign --force --sign "$id" "$app" 2>/dev/null
    open -g -n -W --stdout "$dir/out" --stderr "$dir/err" "$app"
    cat "$dir/out" "$dir/err"
    grep -q '^CHECK PASS$' "$dir/out"
    exit
fi
# Reproduce a full desktop's coordinate scale around the same app view.
# The renderer creates a plain background and never captures the desktop.
if [[ "${DOUDIVE_CHECK_CANVAS:-}" == desktop ]]; then touch "$dir/desktop"; fi
clang -O2 -fobjc-arc -mmacosx-version-min=14.0 -Wno-deprecated-declarations scripts/check/fixture.m -framework AppKit -framework WebKit -o "$dir/Fixture.app/Contents/MacOS/fixture"
cat > "$dir/Fixture.app/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.doudive.input-fixture</string>
<key>CFBundleExecutable</key><string>fixture</string>
<key>CFBundleName</key><string>Doudive Fixture</string>
<key>CFBundlePackageType</key><string>APPL</string>
</dict></plist>
PLIST
codesign --force --sign - "$dir/Fixture.app" 2>/dev/null
if [[ "$mode" == allocate || "$mode" == compareallocate ]];then
    options=(--seed "${DOUDIVE_CHECK_SEED:-327}")
    if [[ "${DOUDIVE_CHECK_FIXED:-}" == 1 ]];then options+=(--fixed); fi
    python3 -I "$choice_case" "$dir" "${options[@]}"
    if [[ "$choice_case" == scripts/check/rules_case.py || "$choice_case" == scripts/check/archive_case.py ]];then touch "$dir/synthetic-supervision";fi
    touch "$dir/browser" "$dir/selection" "$dir/desktop" "$dir/allocate"
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
fi
# A fixture-only target for manual side-by-side tests with other clients.
# All displays have plain backdrops. No keys, audio or desktop pixels are read.
if [[ "$mode" == catalog* ]]; then
    python3 -I scripts/check/catalog_case.py "$dir" --mode "$mode" --seed "${DOUDIVE_CHECK_SEED:-3357}"
    touch "$dir/browser" "$dir/selection" "$dir/desktop" "$dir/catalog"
fi
if [[ "$mode" == venue* ]]; then
    python3 -I scripts/check/venue_case.py "$dir" --mode "$mode" --seed "${DOUDIVE_CHECK_SEED:-3163}"
    touch "$dir/browser" "$dir/selection" "$dir/desktop" "$dir/venue"
    if [[ -n "${DOUDIVE_CHECK_MODEL:-}" ]]; then printf '%s' "$DOUDIVE_CHECK_MODEL" > "$dir/model"; fi
fi
if [[ "$mode" == release || "$mode" == releaseomit || "$mode" == comparerelease ]]; then
    if [[ "$mode" == releaseomit ]]; then touch "$dir/drop-category"; fi
    python3 -I scripts/check/release_case.py "$dir" --seed "${DOUDIVE_CHECK_SEED:-3167}"
    touch "$dir/browser" "$dir/selection" "$dir/desktop" "$dir/release"
    if [[ -n "${DOUDIVE_CHECK_MODEL:-}" ]]; then printf '%s' "$DOUDIVE_CHECK_MODEL" > "$dir/model"; fi
fi
if [[ "$mode" == handover || "$mode" == handoverfile || "$mode" == handovercross || "$mode" == comparehandover ]]; then
    sed "s/const defect=\"none\";/const defect=\"$mode\";/" scripts/check/handover.html > "$dir/web.html"
    cp scripts/check/handover.txt "$dir/prompt"
    touch "$dir/browser" "$dir/selection" "$dir/desktop" "$dir/handover"
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
fi
if [[ "$mode" == reorder || "$mode" == comparereorder ]];then
    cp scripts/check/reorder.html "$dir/web.html"
    cp scripts/check/reorder.txt "$dir/prompt"
    touch "$dir/browser" "$dir/selection" "$dir/reorder"
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
    # Only the UI fixture receives this initial permutation. Neither the
    # written command nor the client includes an answer or drag coordinates.
    if [[ -n "${DOUDIVE_CHECK_ORDER:-}" ]];then
        case "$DOUDIVE_CHECK_ORDER" in
            134052|342015|352401) ;;
            *) echo "Unsupported initial order" >&2; exit 2;;
        esac
        sed -i '' "s/const fixed='';/const fixed='$DOUDIVE_CHECK_ORDER';/" "$dir/web.html"
        touch "$dir/desktop"
    fi
fi
if [[ "$mode" == transcribe || "$mode" == transcribevoice || "$mode" == transcribecancel || "$mode" == comparetranscribe ]]; then
    if [[ "$mode" == transcribecancel ]]; then
        touch "$dir/cancel-before-tool"
        if [[ "${DOUDIVE_CHECK_SCOPE_LOSS:-}" == 1 ]]; then touch "$dir/scope-loss"; fi
    fi
    cp scripts/check/transcription.html "$dir/web.html"
    cp scripts/check/transcription.txt "$dir/prompt"
    touch "$dir/browser" "$dir/selection" "$dir/transcribe" "$dir/desktop"
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
    case "${DOUDIVE_CHECK_COPY:-}" in
        A|B|C) sed -i '' "s/const variant='';/const variant='$DOUDIVE_CHECK_COPY';/" "$dir/web.html" ;;
        '') ;;
        *) echo "Unsupported copy variant" >&2; exit 2;;
    esac
fi
if [[ "$mode" == dispatch || "$mode" == comparedispatch || "$mode" == interfere || "$mode" == chatter || "$mode" == overheard || "$mode" == othermic || "$mode" == steer || "$mode" == steerlate || "$mode" == steercross || "$mode" == switchcut || "$mode" == switchkeep || "$mode" == switchgoal || "$mode" == resume || "$mode" == hold || "$mode" == holdmark || "$mode" == holdempty || "$mode" == holdcut || "$mode" == holdkeep ]]; then
    cp scripts/check/dispatch.html "$dir/web.html"
    cp scripts/check/dispatch.txt "$dir/prompt"
    touch "$dir/browser" "$dir/selection" "$dir/dispatch" "$dir/desktop"
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
    if [[ "$mode" == interfere || "$mode" == chatter || "$mode" == overheard || "$mode" == othermic ]]; then
        sed -i '' "s/const n=8;/const n=16;/;s/120,260,390/340,440,520/" "$dir/web.html"
        sed -i '' "s/8 件/16 件/" "$dir/prompt"
    fi
    case "${DOUDIVE_CHECK_DISPATCH:-}" in
        A|B|C) sed -i '' "s/const variant='';/const variant='$DOUDIVE_CHECK_DISPATCH';/" "$dir/web.html" ;;
        '') ;;
        transfer|stalled)
            cp scripts/check/dispatch_transfer.html "$dir/web.html"
            cp scripts/check/dispatch_transfer.txt "$dir/prompt"
            touch "$dir/transfer"
            if [[ "$DOUDIVE_CHECK_DISPATCH" == stalled ]]; then
                sed -i '' "s/const stalled=false;/const stalled=true;/" "$dir/web.html"
                touch "$dir/stalled"
            fi ;;
        *) echo "Unsupported dispatch sequence" >&2; exit 2;;
    esac
fi
if [[ "$mode" == pathway || "$mode" == comparepathway || "$mode" == pathvoice || "$mode" == pathbackup || "$mode" == pathheard || "$mode" == pathcut || "$mode" == pathsplit || "$mode" == pathorphan || "$mode" == pathblocked || "$mode" == pathpause || "$mode" == pathedit ]]; then
    variant=""
    if [[ "$mode" == pathvoice || "$mode" == pathbackup || "$mode" == pathheard || "$mode" == pathcut || "$mode" == pathsplit || "$mode" == pathorphan ]];then variant=--voice;fi
    if [[ "$mode" == pathheard ]];then variant=--misheard;fi
    if [[ "$mode" == pathbackup ]];then touch "$dir/offline-live";fi
    if [[ "$mode" == pathcut ]];then touch "$dir/drop-command-tail";fi
    if [[ "$mode" == pathsplit ]];then touch "$dir/split-command";fi
    if [[ "$mode" == pathorphan ]];then touch "$dir/orphan-command";fi
    if [[ "$mode" == pathblocked ]];then variant=--ambiguous;fi
    python3 -I scripts/check/pathway.py "$dir" "${DOUDIVE_CHECK_SEED:-7193}" ${variant:+"$variant"}
    touch "$dir/browser" "$dir/selection" "$dir/desktop"
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
fi
if [[ "$mode" == comparerelease || "$mode" == comparepathway || "$mode" == compareallocate || "$mode" == comparedispatch || "$mode" == compare || "$mode" == compareweb || "$mode" == comparehandover || "$mode" == comparereorder || "$mode" == comparetranscribe ]]; then
    touch "$dir/compare" "$dir/desktop"
    if [[ "$mode" == compareweb ]]; then cp scripts/check/web.html "$dir/"; fi
    open -n -W "$dir/Fixture.app" --args "$dir"
    cat "$dir/events"
    if [[ "$mode" == comparerelease ]]; then python3 -I scripts/check/release_case.py "$dir" --judge; fi
    if [[ "$mode" == compareallocate ]]; then python3 -I "$choice_case" "$dir" --judge; fi
    exit 0
fi
if [[ "$mode" == site* || "$mode" == research* || "$mode" == browser ]]; then
    touch "$dir/browser"
    if [[ "$mode" == research* ]]; then touch "$dir/research" "$dir/public";
        if [[ "${DOUDIVE_CHECK_REVISIT:-}" == 1 ]]; then touch "$dir/again"; fi
        # Use the same words for typing and speech. The pause directive is
        # consumed by macOS speech synthesis, never by the agent.
        case "${DOUDIVE_CHECK_LOOKUP:-standard}" in
            standard) ;;
            spoken|breath|quiet|quiet-breath|split|interrupted|timeout|partial|muted)
                if [[ "$mode" != researchvoice && "$DOUDIVE_CHECK_LOOKUP" != spoken ]]; then
                    echo "This variant requires researchvoice" >&2; exit 2
                fi
                printf '%s' '打开 Safari，然后打开火山引擎官方看看发布了什么新模型' > "$dir/lookup-prompt"
                touch "$dir/synthetic-supervision"
                case "$DOUDIVE_CHECK_LOOKUP" in
                    interrupted) touch "$dir/cancel-before-tool" ;;
                    timeout) touch "$dir/no-response" ;;
                    partial) touch "$dir/no-response" "$dir/partial-only" ;;
                    muted) touch "$dir/muted-input" ;;
                    split) touch "$dir/split-lookup" ;;
                    quiet*) touch "$dir/quiet-input" ;;
                esac ;;
            *) echo "Unknown lookup variant" >&2; exit 2 ;;
        esac
    elif [[ "$mode" == site* ]]; then touch "$dir/public"; else cp scripts/check/browser.html "$dir/web.html"; fi
    printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
fi
case "$mode" in
    bench*|paper*|compare[1-6])
        python3 -I scripts/check/bench_server.py "$dir/bench-url" &
        bench_pid=$!
        if [[ "${DOUDIVE_MANUAL_REVIEW:-}" == 1 ]]; then touch "$dir/manual-review"; fi
        printf '%s' "${mode/compare/bench}" > "$dir/bench"
        printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
        touch "$dir/browser"
        for ((i=0; i<60; i++)); do
            if [[ -s "$dir/bench-url" ]]; then break; fi
            sleep .05
        done
        [[ -s "$dir/bench-url" ]] || { echo 'FormBench server failed' >&2; exit 1; }
        if [[ "$mode" == compare* ]]; then
            touch "$dir/compare"
            open -n -W "$dir/Fixture.app" --args "$dir"
            cat "$dir/events"
            if [[ -f "$dir/result" ]]; then cat "$dir/result"; fi
            exit 0
        fi
        ;;
    wordview|wordcopy|wordlong|wordvoice|wordbody|wordreplace)
        printf '%s' "${DOUDIVE_CHECK_BIDS:?Prepare two temporary DOCX files with scripts/check/document_fixture.py}" > "$dir/bids"
        printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
        ;;
    pickerfault|pickersweep|insertsweep|editorsweep|editorstress)
        if [[ "$mode" == pickerfault ]]; then cp scripts/check/picker_fault.html "$dir/web.html"; touch "$dir/count-picker-down"
        elif [[ "$mode" == pickersweep ]]; then cp scripts/check/picker_sweep.html "$dir/web.html"
        elif [[ "$mode" == editorsweep || "$mode" == insertsweep ]]; then cp scripts/check/editor_sweep.html "$dir/web.html"
        else cp scripts/check/editor_stress.html "$dir/web.html"; fi
        touch "$dir/browser" "$dir/selection"
        ;;
    slowpage|slowaria|stock|tagform|accessform|scrollpanes|scrollempty|scrollwest|scrollwestempty|scrollwestopen|scrollwestabsent|scrollhover|asyncpick|asyncswap|asyncwrong|nested|nestedview|selection)
        if [[ "$mode" == stock ]];then cp scripts/check/stock.html "$dir/web.html"
        elif [[ "$mode" == slowpage || "$mode" == slowaria ]];then
            cp scripts/check/slow_page.html "$dir/web.html"
            if [[ "$mode" == slowaria ]];then printf '\n<script>mountOverlay()</script>\n' >> "$dir/web.html"; fi
        elif [[ "$mode" == selection ]];then cp scripts/check/choices.html "$dir/web.html"
        elif [[ "$mode" == tagform ]];then cp scripts/check/tag_form.html "$dir/web.html"
        elif [[ "$mode" == accessform ]];then sed 's/印刷授权/允许读取所有照片/' scripts/check/tag_form.html > "$dir/web.html"
        elif [[ "$mode" == asyncpick || "$mode" == asyncswap || "$mode" == asyncwrong ]];then sed "s/asyncpick/$mode/" scripts/check/async_option.html > "$dir/web.html"
        elif [[ "$mode" == scrollhover ]];then sed 's/const variant="found"/const variant="hover"/' scripts/check/scroll_west.html > "$dir/web.html"
        elif [[ "$mode" == scrollwestopen ]];then sed 's/<button disabled>/<button>/' scripts/check/scroll_west.html > "$dir/web.html"
        elif [[ "$mode" == scrollwestabsent ]];then sed -e 's/<button disabled>/<button>/' -e 's/const variant="found"/const variant="missing"/' scripts/check/scroll_west.html > "$dir/web.html"
        elif [[ "$mode" == scrollwest ]];then cp scripts/check/scroll_west.html "$dir/web.html"
        elif [[ "$mode" == scrollwestempty ]];then sed 's/const variant="found"/const variant="missing"/' scripts/check/scroll_west.html > "$dir/web.html"
        elif [[ "$mode" == scrollpanes ]];then cp scripts/check/scroll_panes.html "$dir/web.html"
        elif [[ "$mode" == scrollempty ]];then sed 's/const variant="present"/const variant="missing"/' scripts/check/scroll_panes.html > "$dir/web.html"
        else cp scripts/check/nested.html "$dir/web.html";fi
        touch "$dir/browser" "$dir/selection"
        printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
        ;;
    flowstep|flowdrift|flowreplace|flowcover|flowhover|flowhoverdata|flowrow|flowrowlimit|flowrowchange|flowrowempty)
        sed "s/const variant=\"ordinary\"/const variant=\"$mode\"/" scripts/check/flow.html >"$dir/web.html"
        touch "$dir/browser" "$dir/selection"
        ;;
    choices|clicks|stalesheet)
        cp "scripts/check/$mode.html" "$dir/web.html"
        touch "$dir/browser"
        ;;
    drag|dragvoice)
        cp scripts/check/drag.html "$dir/web.html"
        printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
        ;;
    safari*) printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model" ;;
    sitearticle) printf '%s' 'https://docs.volcengine.com/docs/ark/model-release-announcement' > "$dir/article" ;;
    sitealias) printf '%s' 'https://www.volcengine.com/docs/82379/1159178' > "$dir/article" ;;
    siteconsole) printf '%s' 'https://console.volcengine.com/ark/region:cn-beijing/docs/model-release-announcement' > "$dir/article" ;;
esac
case "$mode" in
    kerneledit|kernelblank|kernelchanged|kernelconflict|kernelgraphic|kernelshift|kernelrange|kernelsettle|kernelpeer) python3 -B scripts/check/kernel_inputs.py "$dir" "$mode" ;;
    kernel*) python3 -B scripts/check/kernel_probe.py "$dir" "$mode" ;;
esac
if [[ "$mode" == web || "$mode" == webform || "$mode" == webvoice ]]; then cp scripts/check/web.html "$dir/"; fi
if [[ "$mode" == confirm ]]; then touch "$dir/confirm"; fi
if [[ "$mode" == late ]]; then touch "$dir/late"; fi
if [[ "$mode" == desktop ]]; then touch "$dir/desktop"; fi
if [[ "$mode" == revise* ]];then touch "$dir/revise";fi
if [[ "$mode" == revisehover || "$mode" == revisecanvas ]];then touch "$dir/$mode";fi
if [[ "$mode" == moving || "$mode" == late || "$mode" == desktop || "$mode" == burst ]]; then touch "$dir/moving"; fi
make_sample() {
    say -v Tingting -r 195 -o "$dir/$1.aiff" "$2"
    afconvert -f WAVE -d LEI16@16000 -c 1 "$dir/$1.aiff" "$dir/$1.wav"
}
case "$mode" in
    pathvoice|pathbackup|pathheard|pathcut|pathsplit|pathorphan) touch "$dir/synthetic-supervision"; make_sample pathway "$(cat "$dir/prompt")" ;;
    catalogvoice) touch "$dir/synthetic-supervision"; make_sample reservation "$(cat "$dir/prompt")" ;;
    venuevoice)
        touch "$dir/synthetic-supervision"
        case "${DOUDIVE_CHECK_TAIL_LOSS:-0}" in
            1) touch "$dir/cut-tail" ;;
            half) touch "$dir/half-caption" ;;
            sentence) touch "$dir/drop-last" ;;
            homophone) printf '%s' "照抄 赵超" > "$dir/misheard" ;;
            0) ;;
            *) echo "Unknown caption perturbation"; exit 2 ;;
        esac
        make_sample reservation "$(cat "$dir/prompt")" ;;
    transcribevoice|transcribecancel) touch "$dir/synthetic-supervision"; make_sample copy "$(cat "$dir/prompt")" ;;
    wordvoice) make_sample edit "把当前的 Word 文档里，收到通知以后那一段改得简洁正式一些，其他段落保持原样。" ;;
    dragvoice) make_sample drag "把左边紫色的技术标书拖到右边绿色的待审核区" ;;
    researchvoice)
        prompt="请用 Safari 打开火山引擎官网，看看他们最近发布了什么新模型"
        if [[ -f "$dir/lookup-prompt" ]]; then prompt="$(cat "$dir/lookup-prompt")"; fi
        if [[ "${DOUDIVE_CHECK_LOOKUP:-}" == *breath ]]; then prompt="${prompt/，/，[[slnc 560]]}"; fi
        make_sample research "$prompt" ;;
    sitevoice|safarivoice) make_sample search "点击网页右上角的站内搜索框" ;;
    steer|steerlate|steercross|switchcut|switchkeep|switchgoal)
        if [[ "$mode" == switchcut || "$mode" == switchkeep ]];then touch "$dir/drop-prefix";fi
        touch "$dir/synthetic-supervision"
        # Keep seven transitions long enough for the synthesized utterance
        # to finish while work remains. The timing benchmark is unchanged.
        if [[ "$mode" == steer || "$mode" == switchgoal || "$mode" == switchcut || "$mode" == switchkeep ]];then
            sed -i '' 's/\[120,260,390\]/[580,640,720]/' "$dir/web.html"
        fi
        cat >> "$dir/web.html" <<'STATS'
<script>
const display=document.createElement("button");
display.textContent="查看统计";
display.style="font:16px system-ui;height:39px;width:132px;padding:0";
document.querySelector("header").append(display);
window.addEventListener("click",e=>{
 if(e.target!==display)return;
 e.stopImmediatePropagation();
 send("stats "+count);
 document.body.innerHTML="<main><h1>批次统计</h1><h2>已完成 "+count+" 件</h2><p>这是只读统计页。</p></main>";
},true);
</script>
STATS
        if [[ "$mode" == switchkeep ]];then make_sample change "他说，任务直接点击查看统计"
        elif [[ "$mode" != switchgoal && "$mode" != switchcut ]];then make_sample change "补充一下，完成以后再点查看统计"
        else make_sample change "换个任务，直接点击查看统计"; fi ;;
    resume|hold|holdmark|holdempty|holdcut|holdkeep)
        touch "$dir/synthetic-supervision"
        if [[ "$mode" == holdempty ]];then touch "$dir/drop-caption";fi
        make_sample resume "继续刚才的任务"
        if [[ "$mode" == holdcut || "$mode" == holdkeep ]];then
            touch "$dir/drop-end" "$dir/synthetic-supervision"
            if [[ "$mode" == holdkeep ]];then make_sample aside "继续刚才的电话";fi
        fi
        if [[ "$mode" == hold ]];then
            touch "$dir/synthetic-supervision"
            make_sample hold "暂停任务"
            make_sample aside "我指的是旁边的按钮"
        fi ;;
    local-article)
        touch "$dir/reading" "$dir/desktop"
        cp scripts/check/reading.html "$dir/web.html"
        say -v Tingting -r 200 --file-format=WAVE --data-format=LEI16@16000 -o "$dir/read.wav" "订阅赠送的积分会过期吗？" ;;
    local-voice)
        touch "$dir/desktop" "$dir/count-picker-down" "$dir/voice-response"
        printf '%s' "${DOUDIVE_CHECK_SEED:-$RANDOM$RANDOM}" > "$dir/guide-native"
        printf '%s' "${DOUDIVE_CHECK_ROUNDS:-1}" > "$dir/repeats"
        voice_sample() {
            say -v Tingting -r "$2" --file-format=WAVE --data-format=LEI16@16000 -o "$dir/$1.wav" "$3"
        }
        case "${DOUDIVE_CHECK_VOICE:-standard}" in
            standard)
                voice_sample locate 200 "请用箭头指出设置按钮的位置"
                voice_sample nav 200 "点一下帮助"
                voice_sample choose 200 "点击设置"
                voice_sample red 200 "请用箭头指出红色方块的位置。"
                voice_sample blue 200 "请用箭头指出蓝色方块的位置。" ;;
            conversational|rapid|ambient|quiet)
                touch "$dir/conversational"
                [[ "$DOUDIVE_CHECK_VOICE" == conversational ]] || touch "$dir/rapid"
                if [[ "$DOUDIVE_CHECK_VOICE" == ambient ]]; then touch "$dir/ambient"; fi
                if [[ "$DOUDIVE_CHECK_VOICE" == quiet ]]; then touch "$dir/quiet-input"; fi
                voice_sample locate 168 "设置在哪儿？"
                voice_sample nav 205 "你帮我点开帮助。"
                voice_sample choose 224 "把设置点一下。"
                voice_sample red 200 "帮我把红色方块圈出来。"
                voice_sample blue 184 "蓝色方块在哪里？" ;;
            *) echo "Unknown DOUDIVE_CHECK_VOICE" >&2; exit 2 ;;
        esac ;;
    marknative|local-marker|markdrift)
        touch "$dir/desktop" "$dir/count-picker-down"
        seed="${DOUDIVE_CHECK_SEED:-$RANDOM$RANDOM}"
        printf '%s' "$seed" > "$dir/guide-native"
        echo "NATIVE seed=$seed" ;;
    mark|markbench|marktoggle|markrace|markvoice|markfollow|markfollowvoice|markclear|markchanged|markreplaced|markask)
        cp scripts/check/web.html "$dir/"
        touch "$dir/desktop" "$dir/guide"
        printf '%s' "${DOUDIVE_CHECK_MODEL:-deepseek-v4-1-flash-261214}" > "$dir/model"
        if [[ "$mode" == markbench || "$mode" == marktoggle ]];then
            cat >> "$dir/web.html" <<'MARKCHECK'
<label style="position:absolute;left:680px;top:183px;display:flex;align-items:center;gap:8px">
  <input type="checkbox" aria-label="自动保存" data-name="自动保存" style="width:22px;height:22px;margin:0">自动保存
</label>
<script>
document.querySelector('[type=checkbox]').onchange=e=>notify("checked "+e.target.checked);
</script>
MARKCHECK
        fi
        cat >> "$dir/web.html" <<'MARKTEST'
<script>
addEventListener("load",()=>requestAnimationFrame(()=>{
  const geometry=Object.fromEntries([...document.querySelectorAll("button,input,textarea")].map(el=>{
   const r=el.getBoundingClientRect();
   return [el.getAttribute("aria-label")||el.textContent,[r.left,r.top,r.right,r.bottom]]
  }));
  notify("layout "+JSON.stringify(geometry));
}));
for(const type of ["focusin","pointerdown"])document.addEventListener(type,e=>notify("event "+type+" "+e.target.tagName));
</script>
MARKTEST
        if [[ "$mode" == markreplaced ]];then
            cat >> "$dir/web.html" <<'MARKREPLACED'
<script>
document.addEventListener("mousemove",function change(event){
  if(event.isTrusted && event.target.textContent==="绿色按钮"){
    document.removeEventListener("mousemove",change,true);
    const copy=event.target.cloneNode(true);
    copy.addEventListener("click",()=>notify("wrong control"));
    event.target.replaceWith(copy);
    notify("changed");
  }
},true);
</script>
MARKREPLACED
        fi
        if [[ "$mode" == markchanged ]];then
            cat >> "$dir/web.html" <<'MARKMOVE'
<script>
document.addEventListener("mousemove",e=>{
  if(e.isTrusted && e.target.textContent==="绿色按钮"){
    e.target.textContent="按钮变了";
    notify("changed");
  }
},true);
</script>
MARKMOVE
        fi
        if [[ "$mode" == markfollowvoice ]];then
            touch "$dir/synthetic-supervision"
            make_sample follow "点击你刚才圈出来的那个"
        fi
        if [[ "$mode" == markvoice || "$mode" == markfollowvoice ]];then
            make_sample mark "请用箭头指一下绿色按钮在哪里，不要点击"
            make_sample clear "清除刚才的屏幕标记和提示"
        fi ;;
    interfere|chatter|overheard|othermic)
        touch "$dir/synthetic-supervision"
        if [[ "$mode" == chatter ]];then
            make_sample side "不是今天，是明天"
        elif [[ "$mode" == overheard ]];then
            make_sample side "换个任务，给我点击左上角的按钮"
            say -v Meijia -r 220 -o "$dir/aside.aiff" "今天下午开完会再回家吧"
            afconvert -f WAVE -d LEI16@16000 -c 1 "$dir/aside.aiff" "$dir/aside.wav"
        else
            make_sample side "点一下最左边那个按钮"
        fi
        make_sample phone "喂，你好，我正在接电话"
        ;;
    wake)
        make_sample red "请点击红色按钮"
        make_sample blue "豆豆，请点击蓝色按钮"
        ;;
    webvoice)
        sample="${DOUDIVE_CHECK_SPOKEN:-A}"
        case "$sample" in
            A) make_sample form "请把用户名填成小明，项目名称填成北京，备注填成测试成功" ;;
            B) make_sample form "把用户名填成林海，双木林，大海的海。项目名称填成青岛，备注填待核对" ;;
            C) make_sample form "请把用户名填成张晨，早晨的晨，项目名称填成杭州，备注填成稍后复查" ;;
            D) make_sample form "用户名请填小明，明天的明，项目名称填北京，备注填测试成功" ;;
            E) make_sample form "用户名用白雪，项目名称苏州，备注需要修改" ;;
            F) make_sample form "用户名写成安宁，安静的安，宁静的宁。项目名称用春风，备注填已核对" ;;
            G) make_sample form "请把用户名填成王岩，山岩的岩，项目名称保持原样，备注写等待补充" ;;
            *) echo "DOUDIVE_CHECK_SPOKEN must be A through G" >&2; exit 2;;
        esac
        printf '%s' "$sample" > "$dir/spoken-sample"
        ;;
    kernelcapvoice) touch "$dir/synthetic-supervision"; make_sample cap "$(cat "$dir/cap-request")" ;;
    followup) make_sample ask "你刚才为什么点击绿色按钮？" ;;
    cancel) make_sample blue 请点击蓝色按钮 ;;
    voicecover|voicecoverfill)
        touch "$dir/voice-cover"
        make_sample blue 请点击蓝色按钮
        make_sample fill 请点击用户名输入框然后输入测试成功
        ;;
    earlyvoice|moving|late|desktop|burst|fast|live|web|fallback|recovery|noise)
        make_sample blue 请点击蓝色按钮
        make_sample red 请点击红色按钮
        make_sample green 请点击绿色按钮
        make_sample fill 请点击用户名输入框然后输入测试成功
        ;;
esac
profile=release
if [[ "${DOUDIVE_CHECK_DEV:-}" == 1 ]]; then profile=dev; fi
# Optional immutable test input. Never silently rebuild between samples.
# The caller first copies the example to target/validation/<sha256>.
frozen="${DOUDIVE_CHECK_BUILD:-}"
if [[ -n "$frozen" ]]; then
    [[ "$frozen" =~ ^[0-9a-f]{64}$ ]] || { echo 'Invalid validation hash' >&2; exit 1; }
    cp "target/validation/$frozen" "$app/Contents/MacOS/doudive"
    digest="$(shasum -a 256 "$app/Contents/MacOS/doudive")"
    [[ "${digest%% *}" == "$frozen" ]] || { echo 'Validation binary changed' >&2; exit 1; }
else
    cargo build --locked --profile "$profile" -q -p doudive-agent --example desktop_check --features desktop-check
    if [[ "$profile" == dev ]]; then profile=debug; fi
    cp "target/$profile/examples/desktop_check" "$app/Contents/MacOS/doudive"
fi
cp assets/Info.plist "$app/Contents/"
cp assets/AppIcon.icns "$app/Contents/Resources/"
codesign --force --sign "$id" "$app" 2>/dev/null
if [[ "$mode" == web ]]; then mode=live; fi
# Parse launch and evidence export together before waiting for the app.
# An edit during a long GUI run cannot change which events get exported.
run_signed_check() {
    open -n -W --stdout "$dir/out" --stderr "$dir/err" "$app" --args "$dir" "$mode"
    if [[ -n "${DOUDIVE_CHECK_AX:-}" && -s "$dir/paint-us" ]]; then cp "$dir/paint-us" "$DOUDIVE_CHECK_AX.paint"; fi
    if [[ -n "${DOUDIVE_CHECK_AX:-}" && -e "$dir/ax.txt" ]]; then cp "$dir/ax.txt" "$DOUDIVE_CHECK_AX"; fi
    if [[ -n "${DOUDIVE_CHECK_SCREEN:-}" && -e "$dir/screen.jpg" ]]; then
        cp "$dir/screen.jpg" "$DOUDIVE_CHECK_SCREEN"
    fi
    if [[ -n "${DOUDIVE_CHECK_AX:-}" && ( "$mode" == scroll* || "$mode" == async* || -e "$dir/allocate" || -e "$dir/research" || -e "$dir/bench" || -e "$dir/release" || -e "$dir/catalog" || -e "$dir/venue" || -e "$dir/handover" || -e "$dir/transcribe" || -e "$dir/dispatch" || -e "$dir/reorder" ) ]]; then
        mkdir -p "$DOUDIVE_CHECK_AX.steps"
        for f in "$dir"/step-*;do if [[ -f "$f" ]];then cp "$f" "$DOUDIVE_CHECK_AX.steps/";fi; done
    fi
    if [[ "$mode" == kernelcap* ]] && ! grep -qx 'INPUT_LIMIT remaining=1' "$dir/err";then
        sed '/^CHECK PASS$/d' "$dir/out"
        cat "$dir/err"
        echo 'CHECK FAILED missing admitted gesture allowance'
        return 1
    fi
    if [[ -f "$dir/partial-only" || -f "$dir/muted-input" ]]; then
        if grep -q '已接收语音指令' "$dir/out" ||
           grep -Eq '^CONTROL admitted |^tool |^RECOVERY checked=true' "$dir/err" ||
           { [[ -f "$dir/partial-only" ]] && ! grep -q '未收到有效指令' "$dir/out"; } ||
           { [[ -f "$dir/muted-input" ]] && ! grep -q '连续 4 秒几乎无声' "$dir/out"; }; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo 'CHECK FAILED incomplete speech was not safely diagnosed'
            return 1
        fi
    elif [[ -f "$dir/lookup-prompt" && ! -f "$dir/again" ]]; then
        # A correct URL without the requested browser, a second local
        # turn, or an untested recovery branch must not count as a pass.
        local valid=yes
        grep -Fqx 'navigation browser=Some("Safari")' "$dir/err" || valid=no
        [[ "$(grep -c '^CONTROL site_verified ' "$dir/err" || true)" == 1 ]] || valid=no
        if [[ "$mode" == researchvoice ]]; then
            [[ "$(grep -c ' speech-onset$' "$dir/err" || true)" == 1 ]] || valid=no
            [[ "$(grep -c '^endpoint ' "$dir/err" || true)" == 1 ]] || valid=no
            grep -q '已接收语音指令' "$dir/out" || valid=no
        else
            grep -q '已接收文字指令' "$dir/out" || valid=no
        fi
        case "$DOUDIVE_CHECK_LOOKUP" in
            interrupted) grep -qx 'RECOVERY simulated interruption' "$dir/err" || valid=no ;;
            split) grep -qx 'GATE split launch review' "$dir/err" || valid=no ;;
            timeout) grep -qx 'GATE unanswered final review' "$dir/err" || valid=no ;;
        esac
        if [[ "$valid" != yes ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo 'CHECK FAILED missing browser, single utterance or verified lookup'
            return 1
        fi
    fi
    if [[ ( "$mode" == voicecover* || "$mode" == kernel* ) && -n "${DOUDIVE_CHECK_AX:-}" ]];then
        cp "$dir/events" "$DOUDIVE_CHECK_AX.events"
    fi
    if [[ "$mode" == mark* && -n "${DOUDIVE_CHECK_AX:-}" ]];then
        mkdir -p "$DOUDIVE_CHECK_AX.marks"
        for f in "$dir"/guide-*.png;do if [[ -f "$f" ]];then cp "$f" "$DOUDIVE_CHECK_AX.marks/";fi; done
        cp "$dir/events" "$DOUDIVE_CHECK_AX.events"
    fi
    if [[ "$mode" == ui && -n "${DOUDIVE_CHECK_AX:-}" ]];then
        mkdir -p "$DOUDIVE_CHECK_AX.ui"
        for f in "$dir"/ui-*.png;do if [[ -f "$f" ]];then cp "$f" "$DOUDIVE_CHECK_AX.ui/";fi; done
    fi
    if [[ -e "$dir/pathway" || -e "$dir/revise" || -e "$dir/bench" || -e "$dir/allocate" || -e "$dir/dispatch" || "$mode" == overlap* || "$mode" == pickerfault || "$mode" == pickersweep || "$mode" == editorsweep || "$mode" == insertsweep || "$mode" == clicks || "$mode" == reorder || "$mode" == release || "$mode" == catalog* || "$mode" == venue* || "$mode" == handover || "$mode" == transcribe* ]]; then
        head -n 1 "$dir/events" | cut -c1-100
        grep ' action ' "$dir/events" | head -1 || true
        grep ' grade ' "$dir/events" | tail -3 || true
        if [[ -n "${DOUDIVE_CHECK_AX:-}" ]]; then cp "$dir/events" "$DOUDIVE_CHECK_AX.events"; fi
    fi
    if [[ "$mode" == switchcut || "$mode" == switchkeep || "$mode" == holdempty || "$mode" == holdcut || "$mode" == holdkeep ]]; then
        expected=true
        if [[ "$mode" == switchkeep || "$mode" == holdkeep ]];then expected=false;fi
        sed '/^CHECK PASS$/d' "$dir/out"
        cat "$dir/err"
        if grep -q "^SUPERVISION verified=$expected" "$dir/err" && grep -q '^CHECK PASS$' "$dir/out";then echo "CHECK PASS";else echo "CHECK FAILED did not verify the clipped phrase"; return 1;fi
    elif [[ "$mode" == research* && -e "$dir/again" ]]; then
        if [[ "$(grep -xc 'SITE recent=true' "$dir/err" || true)" != 1 ||
              "$(grep -c '^CONTROL site_reopen ' "$dir/err" || true)" != 1 ||
              "$(grep -c '^CONTROL site_verified ' "$dir/err" || true)" != 2 ||
              "$(grep -c '^CONTROL site_submit ' "$dir/err" || true)" != 1 ||
              "$(grep -c '^READ visible ' "$dir/out" || true)" != 2 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED no verified revisitation"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == transcribecancel && -e "$dir/scope-loss" ]]; then
        if [[ "$(grep -xc 'RECOVERY simulated qualifier' "$dir/err" || true)" != 1 ||
              "$(grep -xc 'RECOVERY scope_confirmed=true' "$dir/err" || true)" != 1 ||
              "$(grep -xc 'RECOVERY fresh_transfer=true' "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED no independent proof of stable transfer"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == pathsplit || "$mode" == pathorphan ]]; then
        local prefix=true expected="SPLIT verified=true"
        if [[ "$mode" == pathorphan ]];then prefix=false;expected="SPLIT rejected";fi
        if [[ "$(grep -xc "SPLIT simulated prefix=$prefix" "$dir/err" || true)" != 1 ||
              "$(grep -xc "$expected" "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED split evidence missing"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == venuevoice && -e "$dir/misheard" ]]; then
        if [[ "$(grep -Exc 'COPY (simulated|observed) homophone' "$dir/err" || true)" != 1 ||
              "$(grep -xc 'COPY verb confirmed=true' "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED missing independent proof of transfer request"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == venuevoice && -e "$dir/half-caption" ]]; then
        if [[ "$(grep -xc 'COVERAGE simulated half' "$dir/err" || true)" != 1 ||
              "$(grep -c '^COVERAGE .* same=false restricted=true$' "$dir/err" || true)" != 1 ||
              "$(grep -c '^RANK resolved ' "$dir/err" || true)" != 1 ||
              "$(grep -c '^CONTINUATION exact_fields=' "$dir/err" || true)" != 1 ||
              "$(grep -c '^RECEIPT verified ' "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED missing independently verified full audio or preview"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == venuevoice && ( -e "$dir/cut-tail" || -e "$dir/drop-last" ) ]]; then
        if [[ "$(grep -xc '^TAIL simulated$' "$dir/err" || true)" != 1 ||
              "$(grep -c '^TAIL checked=true ' "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED missing verified end of instruction"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == releaseomit ]]; then
        if ! grep -q '^RANK reduced categories=1$' "$dir/err" || ! grep -q '^RANK coverage extended$' "$dir/err"; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED missing proof of omitted category and local qualification"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == pathheard ]]; then
        if [[ "$(grep -xc 'HOMOPHONE simulated' "$dir/err" || true)" != 1 ||
              "$(grep -xc 'HOMOPHONE exact=true' "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED no exact independent step review"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == pathcut ]]; then
        if [[ "$(grep -c '^CLIP corrected=true$' "$dir/err" || true)" != 1 ]]; then
            sed '/^CHECK PASS$/d' "$dir/out"
            cat "$dir/err"
            echo "CHECK FAILED did not independently verify the last label exactly once"
            return 1
        fi
        cat "$dir/out" "$dir/err"
    elif [[ "$mode" == allocate ]]; then
        # A preview confirms an interaction only. Score the presented solution
        # independently before reporting a pass.
        sed '/^CHECK PASS$/d' "$dir/out"
        cat "$dir/err"
    else
        cat "$dir/out" "$dir/err"
    fi
    if [[ "$mode" == allocate ]];then
        python3 -I "$choice_case" "$dir" --judge || { echo "CHECK FAILED independent selection score"; return 1; }
        grep -q '^CHECK PASS$' "$dir/out" || return 1
        echo "CHECK PASS"
        return
    fi
    grep -q '^CHECK PASS$' "$dir/out"
}
{ run_signed_check; exit "$?"; }
