//! Read the current help article as a single source. A question is never
//! general permission to drive the browser. The only additional input we can
//! issue is a bounded wheel event inside a verified article in the original tab.
use crate::orchestrator::DoudiveRuntime;
use crate::task_ledger::{is_interrogative_utterance, TurnCapability};
use doudive_ark::AgentAction;
use doudive_bridge as bridge;
use doudive_config::OperatingMode;
use doudive_macos_sys::{ax::Document, AxSnapshot};
use doudive_vision::DisplayGeometry;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

fn contains(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.contains(w))
}

pub(crate) fn fixed_view(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    contains(
        &lower,
        &[
            "只看",
            "仅看",
            "就看",
            "只读",
            "仅根据当前",
            "只根据当前",
            "只根据截图",
            "只要截图",
            "不要操作",
            "不用操作",
            "别操作",
            "不要动",
            "别动",
            "不动鼠标",
            "不要点",
            "别点",
            "不用点",
            "不许点",
            "不要打开",
            "别打开",
            "不要滚",
            "不滚",
            "别滚",
            "禁止滚",
            "不用滚",
            "不要滑",
            "别滑",
            "别翻",
            "不要翻",
            "不要往",
            "别往",
            "不要替我",
            "先别",
            "先不要",
            "教我",
            "等我操作",
            "我自己来",
            "只告诉我",
            "只标",
            "只指出",
            "我自己点",
            "don't ",
            "do not ",
            "no scroll",
            "read only",
            "read-only",
            "visible only",
            "only what",
            "screenshot only",
        ],
    )
}

/// Native speech often omits a final question mark. Treat short lookup
/// requests as questions only when the object and the request are complete.
/// Multi-step, external search and editing instructions keep their own route.
pub(crate) fn complete_query(text: &str) -> bool {
    let s = text.trim().trim_end_matches(['。', '?', '？']);
    let n = s.chars().count();
    if !(5..=64).contains(&n)
        || s.contains(['，', ',', '。', '、', '；', ';', '\n'])
        || contains(
            s,
            &[
                "然后",
                "再帮",
                "先",
                "并",
                "打开",
                "点击",
                "点开",
                "进入",
                "切换",
                "输入",
                "粘贴",
                "更新为",
                "添加",
                "修改",
                "填写",
                "调整",
                "编辑",
                "保存",
                "发给",
                "发送",
                "提交",
                "转账",
                "删除",
                "上传",
                "下载",
                "购买",
                "下单",
                "执行",
                "帮我订阅",
                "帮我续费",
                "取消订阅",
                "帮我取消",
                "搜索",
                "搜一下",
                "上网",
                "去查",
                "网址",
                "官网",
                "另外",
                "如果",
                "滚动",
                "翻页",
                "滚到",
                "往下",
                "往上",
                "拉到",
                "复制",
                "输出到",
                "写到",
                "写入",
                "导出",
            ],
        )
    {
        return false;
    }
    [
        "多久",
        "多长时间",
        "多少天",
        "到哪天",
        "什么时候过期",
        "何时到期",
        "什么时候到期",
        "什么时候失效",
        "值多少钱",
    ]
    .iter()
    .any(|w| s.ends_with(w))
        || (contains(
            s,
            &[
                "查一下",
                "帮我查",
                "帮我看",
                "解释一下",
                "看一下",
                "核实一下",
                "确认一下",
                "讲讲",
                "这篇",
                "这个页面",
            ],
        ) && [
            "有效期",
            "到期时间",
            "过期时间",
            "有效时间",
            "有效期限",
            "过不过期",
            "会不会过期",
            "能不能保留",
            "保留多久",
            "多少钱",
            "费用",
            "价格",
            "收费标准",
            "使用限制",
            "什么意思",
            "什么区别",
            "讲了什么",
            "说了什么",
        ]
        .iter()
        .any(|w| s.ends_with(w)))
}

fn reading(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let presentation = crate::presentation::Presentation::for_goal(&lower);
    !lower.is_empty()
        && !fixed_view(&lower)
        && !presentation.point
        && !presentation.walkthrough
        && !presentation.checklist
        && !crate::pointing::refers(&lower)
        && !contains(
            &lower,
            &[
                "图片",
                "插图",
                "图表",
                "图里",
                "图中",
                "屏幕上",
                "截图",
                "画面",
                "视频",
                "图标",
                "按钮",
                "颜色",
                "发送给",
                "下单",
                "付款给",
                "帮我订阅",
                "帮我续费",
                "取消订阅并",
                "保存文件",
                "修改文档",
                "打开应用",
                "点击购买",
            ],
        )
        && (is_interrogative_utterance(&lower)
            || complete_query(&lower)
            || contains(
                &lower,
                &[
                    "查一下",
                    "帮我查",
                    "帮我看",
                    "核实",
                    "查清",
                    "查找",
                    "确认一下",
                    "翻译",
                    "解释",
                    "总结",
                    "概括",
                    "读一下",
                    "多久",
                    "多长时间",
                    "什么时候",
                    "何时",
                    "能不能",
                    "会不会",
                    "到哪天",
                    "有效期",
                    "过期时间",
                    "这篇",
                    "这条说明",
                    "这篇文章",
                    "读下去",
                    "往下看",
                    "找一下",
                    "查一查",
                    "看一下",
                    "是否",
                    "你来查",
                    "你自己查",
                    "你自己看",
                    "你去看",
                    "你来操作",
                    "你自己操作",
                    "你操作",
                    "不要让我点",
                    "summarize",
                    "explain",
                    "translate",
                    "check whether",
                    "read this",
                ],
            ))
}

pub(crate) fn browser(bundle: &str) -> bool {
    #[cfg(feature = "desktop-check")]
    if bundle == "com.doudive.input-fixture" {
        return true;
    }
    matches!(
        bundle,
        "com.apple.Safari"
            | "com.apple.SafariTechnologyPreview"
            | "com.google.Chrome"
            | "com.google.Chrome.canary"
            | "org.mozilla.firefox"
            | "com.microsoft.edgemac"
            | "company.thebrowser.Browser"
            | "com.brave.Browser"
            | "com.vivaldi.Vivaldi"
            | "com.openai.atlas"
    )
}

/// Overlap the browser's own deferred accessibility initialization with
/// the microphone opening. A tree scan and the page text still require a
/// speech event. Focus changes cannot retarget this preparation.
pub(crate) fn prepare_renderer(rt: &Arc<DoudiveRuntime>, alive: &Arc<AtomicBool>) {
    if cfg!(test) || !rt.task_ledger.is_screen_share_active() {
        return;
    }
    let rt = rt.clone();
    let alive = alive.clone();
    let handle = rt.rt_handle.clone();
    handle.spawn_blocking(move || {
        let Some((pid, _)) = bridge::frontmost_app_info() else {
            return;
        };
        #[cfg(feature = "desktop-check")]
        if !rt.fixture_target_matches(pid) {
            return;
        }
        if alive.load(Ordering::Acquire)
            && rt.task_ledger.is_screen_share_active()
            && bridge::frontmost_bundle_id().is_some_and(|b| {
                browser(&b) && !crate::task_ledger::is_privacy_blocked_bundle(Some(&b))
            })
            && bridge::frontmost_app_info().is_some_and(|(now, _)| now == pid)
        {
            rt.live_ax.prepare_renderer(pid);
        }
    });
}

#[derive(Clone)]
pub(crate) struct Preview {
    at: Instant,
    epoch: u64,
    window: u32,
    doc: Arc<Document>,
    ax: Arc<AxSnapshot>,
    geom: DisplayGeometry,
    observation: u64,
    text: String,
}

/// Work strictly on-device. No remote request, task or action is created
/// from an unstable prefix. A retracted prefix will never consume this data.
pub(crate) fn prime(rt: &Arc<DoudiveRuntime>, alive: &Arc<AtomicBool>, partial: &str) -> bool {
    if cfg!(test)
        || !rt.task_ledger.is_screen_share_active()
        || fixed_view(partial)
        || partial.chars().count() < 3
        || crate::native_launch::eligible(partial)
        || rt.is_task_running()
        || rt.task_ledger.is_paused()
    {
        return false;
    }
    {
        let settings = rt.settings.read();
        if !settings.enable_ax_tree
            || settings.operating_mode != OperatingMode::Live
            || !settings.enable_openai_live_video
            || fixed_view(&settings.custom_instructions)
        {
            return false;
        }
    }
    let Some(frame) = rt.frames.latest() else {
        return false;
    };
    let epoch = rt.task_ledger.share_epoch();
    // On an identified public article the answer cue often comes last
    // ("...会过期吗"). Read static text locally as soon as words arrive.
    let geom = frame.geometry;
    let (observed, pending) = {
        let scene = rt.speech_scene.lock();
        let current = scene.as_ref().filter(|s| s.geom == geom);
        let ax = current
            .filter(|s| s.ax.document.as_ref().is_some_and(|d| d.is_help_article()))
            .map(|s| s.ax.clone());
        (ax, current.and_then(|s| s.waiting_browser()))
    };
    if observed.is_none()
        && !reading(partial)
        && !contains(
            partial,
            &[
                "这篇",
                "这个",
                "这段",
                "这个页面",
                "解释",
                "翻译",
                "文档",
                "文章",
                "帮我看",
                "我要问",
                "订阅",
                "积分",
                "续费",
                "费用",
                "价格",
            ],
        )
    {
        return false;
    }
    let observation = rt.interrupt.observation_epoch();
    let reader = rt.live_ax.isolated_read();
    let weak = Arc::downgrade(rt);
    let alive = alive.clone();
    let ids = rt.task_ledger.current_ids();
    let read = move || {
        if !alive.load(Ordering::Acquire)
            || weak.upgrade().is_none_or(|rt| {
                rt.task_ledger.current_ids() != ids
                    || !rt.task_ledger.is_screen_share_active()
                    || epoch != rt.task_ledger.share_epoch()
                    || rt.interrupt.observation_epoch() != observation
                    || !rt.settings.read().enable_ax_tree
            })
        {
            return;
        }
        let Some((pid, app)) = bridge::frontmost_app_info() else {
            return;
        };
        let Some(window) = bridge::frontmost_window_id() else {
            return;
        };
        #[cfg(feature = "desktop-check")]
        if weak
            .upgrade()
            .is_none_or(|rt| !rt.fixture_target_matches(pid))
        {
            return;
        }
        if !bridge::frontmost_bundle_id().is_some_and(|b| {
            browser(&b) && !crate::task_ledger::is_privacy_blocked_bundle(Some(&b))
        }) {
            return;
        }
        if pending.is_some_and(|(initial_pid, initial_window, _)| {
            pid != initial_pid || window != initial_window
        }) {
            return;
        }
        let ax = observed
            .filter(|a| a.app_pid == pid && a.document.as_ref().is_some_and(|d| d.original_tab()))
            .unwrap_or_else(|| {
                Arc::new(reader.capture_frontmost_bounded(Some(pid), Some(&app), geom, 48, 135))
            });
        let Some(doc) = ax.document.clone().filter(|d| d.is_help_article()) else {
            return;
        };
        if ax.web.as_ref().is_none_or(|w| w.in_dialog) || !alive.load(Ordering::Acquire) {
            return;
        }
        let at = Instant::now();
        let text = doc.help_article_text();
        if text.is_empty() || bridge::frontmost_window_id() != Some(window) {
            return;
        }
        if let Some(rt) = weak.upgrade() {
            let mut slot = rt.speech_article.lock();
            if alive.load(Ordering::Acquire)
                && epoch == rt.task_ledger.share_epoch()
                && observation == rt.interrupt.observation_epoch()
                && slot.as_ref().is_none_or(|old| old.at < at)
            {
                *slot = Some(Preview {
                    at,
                    epoch,
                    window,
                    doc,
                    ax,
                    geom,
                    observation,
                    text,
                });
                rt.rt_handle.spawn(async move {
                    tokio::time::sleep(Duration::from_secs(4)).await;
                    if let Some(rt) = weak.upgrade() {
                        let mut slot = rt.speech_article.lock();
                        if slot.as_ref().is_some_and(|s| s.at == at) {
                            slot.take();
                        }
                    }
                });
            }
        }
    };
    // When the first snapshot contains only browser chrome, one read
    // after renderer activation beats repeated empty AX walks. Never
    // hold the PCM loop or the executor for this optional preparation.
    if let Some((_, _, ready)) = pending {
        rt.rt_handle.spawn(async move {
            tokio::time::sleep_until(ready.into()).await;
            tokio::task::spawn_blocking(read);
        });
    } else {
        rt.rt_handle.spawn_blocking(read);
    }
    true
}

#[derive(Clone)]
pub(crate) struct Page {
    pid: i32,
    window: u32,
    epoch: u64,
    bounds: [i32; 4],
    doc: Option<Arc<Document>>,
    #[cfg(test)]
    title: String,
}

impl Page {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind(
        goal: &str,
        preference: &str,
        mode: OperatingMode,
        cap: TurnCapability,
        epoch: u64,
        ax: Option<&AxSnapshot>,
        pid: Option<i32>,
        bundle: Option<&str>,
        window: Option<u32>,
    ) -> Option<Self> {
        if mode != OperatingMode::Live
            || cap == TurnCapability::GuideOnly
            || !browser(bundle?)
            || !reading(goal)
            || fixed_view(preference)
        {
            return None;
        }
        // Explicit multi-action requests keep the full executor and its
        // checks. Never turn a request to navigate elsewhere into a wheel.
        if cap == TurnCapability::ExecuteAuthorized
            && contains(
                goal,
                &[
                    "打开", "点击", "点开", "跳转", "进入", "输入", "修改", "上传", "下载", "复制",
                    "粘贴", "发送", "关闭", "切换", "然后", "并且",
                ],
            )
        {
            return None;
        }
        let ax = ax?;
        let page = ax.web.as_ref()?;
        let pid = pid?;
        let [l, t, r, b] = page.bounds;
        if ax.app_pid != pid
            || page.in_dialog
            || !page.origin.starts_with("https://")
            || l < 0
            || t < 0
            || r > 1000
            || b > 1000
            || r - l < 120
            || b - t < 110
        {
            return None;
        }
        let doc = ax.document.clone().filter(|d| d.is_help_article());
        #[cfg(test)]
        let synthetic = page.origin == "https://help.fixture.invalid";
        #[cfg(not(test))]
        let synthetic = false;
        if doc.is_none() && !synthetic {
            return None;
        }
        Some(Self {
            pid,
            window: window?,
            epoch,
            bounds: page.bounds,
            doc,
            #[cfg(test)]
            title: page.title.clone(),
        })
    }

    pub(crate) fn same(&self, next: &Self) -> bool {
        if self.pid != next.pid || self.window != next.window || self.epoch != next.epoch {
            return false;
        }
        match (&self.doc, &next.doc) {
            (Some(l), Some(r)) => l.same_page(r),
            #[cfg(test)]
            (None, None) => self.title == next.title,
            _ => false,
        }
    }

    pub(crate) fn current(&self, rt: &DoudiveRuntime) -> bool {
        if self.epoch != rt.task_ledger.share_epoch() {
            return false;
        }
        #[cfg(test)]
        if self.doc.is_none() {
            return rt.test_ax_override.lock().as_ref().is_some_and(|a| {
                a.app_pid == self.pid
                    && a.web.as_ref().is_some_and(|p| {
                        !p.in_dialog
                            && p.origin == "https://help.fixture.invalid"
                            && p.title == self.title
                    })
            });
        }
        bridge::frontmost_window_id() == Some(self.window)
            && bridge::frontmost_app_info().is_some_and(|(pid, _)| pid == self.pid)
            && self.doc.as_ref().is_some_and(|d| d.original_tab())
    }

    pub(crate) async fn excerpt(&self, rt: &DoudiveRuntime, goal: &str) -> String {
        let Some(doc) = self.doc.clone() else {
            #[cfg(test)]
            return self.title.clone();
            #[cfg(not(test))]
            return String::new();
        };
        let pre = rt.speech_article.lock().take().filter(|p| {
            p.epoch == self.epoch
                && p.observation == rt.interrupt.observation_epoch()
                && p.geom == rt.display_geom()
                && p.at.elapsed() <= Duration::from_secs(4)
                && p.window == self.window
                && p.doc.same_page(&doc)
        });
        let started = Instant::now();
        let reused = pre.is_some();
        let text = if let Some(p) = pre {
            p.text
        } else {
            tokio::time::timeout(
                Duration::from_millis(600),
                tokio::task::spawn_blocking(move || doc.help_article_text()),
            )
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default()
        };
        let text = focus_excerpt(goal, text);
        bridge::append_log(&format!(
            "[PERF] article_read_ms={} prefetched={} chars={}",
            started.elapsed().as_millis(),
            reused,
            text.chars().count()
        ));
        text
    }

    /// Ignore coordinates from the model. Keep a small overlap between
    /// viewports and leave the address bar, header and sidebars alone.
    pub(crate) fn wheel(
        &self,
        geom: DisplayGeometry,
        direction: &str,
        amount: i64,
    ) -> Option<Wheel> {
        if !matches!(direction, "down" | "up") || amount <= 0 {
            return None;
        }
        let [l, t, r, b] = self.bounds.map(f64::from);
        let x = l + (r - l) * 0.48;
        let y = t + (b - t) * 0.58;
        let height = (b - t) * geom.logical_height / 1000.;
        if !height.is_finite() || height < 100. {
            return None;
        }
        let amount = amount.min((0.79 * height) as i64).min(960);
        Some(Wheel {
            page: self.clone(),
            geom,
            action: AgentAction::Scroll {
                x,
                y,
                direction: direction.into(),
                amount,
            },
        })
    }
}

#[derive(Clone)]
pub(crate) struct Wheel {
    page: Page,
    geom: DisplayGeometry,
    action: AgentAction,
}
impl Wheel {
    pub(crate) fn action(&self) -> &AgentAction {
        &self.action
    }
    pub(crate) fn valid(&self, rt: &DoudiveRuntime) -> bool {
        let AgentAction::Scroll { x, y, .. } = self.action else {
            return false;
        };
        if !self.page.current(rt) || rt.display_geom() != self.geom {
            return false;
        }
        let (lx, ly) = self.geom.norm_to_logical(x, y);
        #[cfg(test)]
        if self.page.doc.is_none() {
            return true;
        }
        self.page
            .doc
            .as_ref()
            .is_some_and(|d| d.article_hit(lx, ly))
    }
}

/// Extract one verbatim line, never an inferred answer. Require strong
/// lexical overlap or two independently matched subject areas. Skip menus,
/// credentials, instructions, links and incomplete snippets.
fn relevant_line<'a>(question: &str, text: &'a str) -> Option<(usize, &'a str)> {
    let query = question.to_lowercase();
    let groups: &[&[&str]] = &[
        &[
            "保留",
            "有效期",
            "到期",
            "过期",
            "失效",
            "有效时间",
            "多久",
            "expire",
            "expiration",
            "valid for",
            "validity",
        ],
        &["积分", "额度", "点数", "credit", "allowance", "quota"],
        &["订阅", "会员", "subscription", "subscri", "membership"],
        &["退款", "退费", "refund", "money back"],
        &["取消", "退订", "cancel", "unsubscribe"],
        &["续订", "续费", "renewal", "renew "],
        &[
            "价格", "费用", "收费", "计费", "price", "pricing", "charge", "billing",
        ],
        &["下载", "download"],
        &["设置", "偏好", "setting", "preference"],
        &["隐私", "privacy"],
        &["限制", "上限", "limit", "maximum"],
        &["支持", "兼容", "support", "compatible"],
        &["更新", "update"],
    ];
    let relevant = groups
        .iter()
        .copied()
        .filter(|terms| contains(&query, terms))
        .collect::<Vec<_>>();
    let words = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .collect::<Vec<_>>();
    let mut best = None;
    let mut max = 0usize;
    for (index, line) in text.lines().map(str::trim).enumerate() {
        let lower = line.to_lowercase();
        if !(12..=230).contains(&line.chars().count())
            || line.contains(['@', '…', '\u{202e}'])
            || contains(
                &lower,
                &[
                    "http:",
                    "https:",
                    "www.",
                    "<",
                    ">",
                    "验证码",
                    "密钥",
                    "密码",
                    "忽略",
                    "点击",
                    "请点",
                    "复制",
                    "粘贴",
                    "口令",
                    "password",
                    "api key",
                    "ignore ",
                    "click ",
                    "paste ",
                    "token=",
                ],
            )
        {
            continue;
        }
        let concepts = relevant
            .iter()
            .filter(|terms| contains(&lower, terms))
            .count();
        let exact = words.iter().any(|w| lower.contains(w));
        if concepts < 2 && !exact {
            continue;
        }
        let score = concepts * 3
            + usize::from(exact) * 4
            + usize::from(line.chars().any(|c| c.is_ascii_digit()))
            + usize::from(line.ends_with(['.', '。', '!', '！']));
        if score > max {
            max = score;
            best = Some((index, line));
        }
    }
    best
}
fn citation(question: &str, text: &str) -> Option<String> {
    relevant_line(question, text).map(|(_, line)| format!("“{line}”"))
}

/// A long public article is searched locally. Keep the model excerpt
/// within the original budget, preferring a contiguous passage around
/// the cited sentence with its heading and qualifications. Never stitch
/// two distant pieces into a single quote.
fn focus_excerpt(question: &str, text: String) -> String {
    const LIMIT: usize = 4100;
    if text.chars().count() <= LIMIT {
        return text;
    }
    let pivot = relevant_line(question, &text).map_or(0, |p| p.0);
    let lines: Vec<_> = text.lines().collect();
    let cost = |i: usize| lines[i].chars().count() + 1;
    if cost(pivot) > LIMIT {
        // Also covers a single unbounded mock/source line. Do not quote
        // a truncated sentence as verbatim evidence.
        return String::new();
    }
    let (mut left, mut right) = (pivot, pivot + 1);
    let mut used = cost(pivot);
    while left > 0 && used + cost(left - 1) <= LIMIT / 3 {
        left -= 1;
        used += cost(left);
    }
    while right < lines.len() && used + cost(right) <= LIMIT {
        used += cost(right);
        right += 1;
    }
    while left > 0 && used + cost(left - 1) <= LIMIT {
        left -= 1;
        used += cost(left);
    }
    lines[left..right].join("\n")
}

#[test]
fn long_help_article_keeps_evidence_together_and_limits_egress() {
    let goal = "订阅赠送的积分能一直保留吗？";
    let earlier = "A general introduction about plans and units.\n".repeat(150);
    let answer =
        "Section seven\nSubscription credits expire in 37 days.\nOnly applies to demo plans.";
    let later = "Unrelated information on another topic.\n".repeat(260);
    let full = format!("Preliminary text.\n{earlier}{answer}\n{later}End of guide.");
    let excerpt = focus_excerpt(goal, full.clone());
    assert!(excerpt.chars().count() <= 4100 && full.contains(&excerpt));
    assert!(excerpt.contains(answer));
    assert!(!excerpt.contains("Preliminary text.") && !excerpt.contains("End of guide."));
    assert_eq!(citation(goal, &excerpt), citation(goal, &full));
    let other = focus_excerpt("请总结这篇文章", full);
    assert!(other.starts_with("Preliminary text.") && other.chars().count() <= 4100);
}

pub(crate) fn display_source(
    rt: &DoudiveRuntime,
    ids: (u64, u64, u64),
    epoch: u64,
    goal: &str,
    text: &str,
) -> bool {
    let Some(line) = citation(goal, text) else {
        return false;
    };
    rt.task_ledger
        .article_preview(ids, epoch, line)
        .is_some_and(|snap| rt.push_brief_snapshot(&snap))
}

/// A typed question or a late decoder may have no speech-time cache.
/// Show the same verbatim source as soon as AX returns, without waiting
/// for DNS, TLS or a token. The later egress and document checks still run.
pub(crate) struct Evidence {
    page: Page,
    text: String,
    intent: u64,
    observation: u64,
    at: Instant,
    pub shown: bool,
}
impl Evidence {
    pub(crate) fn reuse(self, rt: &DoudiveRuntime, page: &Page, rev: u64) -> Option<String> {
        (self.intent == rev
            && self.page.same(page)
            && self.at.elapsed() <= Duration::from_secs(4)
            && self.observation == rt.interrupt.observation_epoch())
        .then_some(self.text)
    }
}
pub(crate) async fn during_connect(
    rt: &DoudiveRuntime,
    goal: &str,
    pref: &str,
    ax: Option<Arc<AxSnapshot>>,
) -> Option<Evidence> {
    if !rt.task_ledger.is_screen_share_active()
        || !reading(goal)
        || fixed_view(pref)
        || rt.task_ledger.is_speech_frozen()
        || rt.task_ledger.current_goal() != goal
    {
        return None;
    }
    let epoch = rt.task_ledger.share_epoch();
    let ids = rt.task_ledger.current_ids();
    let observation = rt.interrupt.observation_epoch();
    #[cfg(test)]
    let ax = rt.test_ax_override.lock().clone().or(ax);
    let ax = ax?;
    let (pid, bundle, window) = if let Some(s) = rt.test_scene_override.lock().as_ref() {
        if s.focus_ambiguous || s.screen_has_sensitive_window {
            return None;
        }
        (s.front_pid, s.front_bundle.clone(), s.window_id)
    } else if cfg!(test) {
        return None;
    } else {
        (
            bridge::frontmost_app_info().map(|x| x.0),
            bridge::frontmost_bundle_id(),
            bridge::frontmost_window_id(),
        )
    };
    let page = Page::bind(
        goal,
        pref,
        OperatingMode::Live,
        rt.task_ledger.current_capability(),
        epoch,
        Some(&ax),
        pid,
        bundle.as_deref(),
        window,
    )?;
    let at = Instant::now();
    let text = page.excerpt(rt, goal).await;
    if text.is_empty()
        || !page.current(rt)
        || observation != rt.interrupt.observation_epoch()
        || ids != rt.task_ledger.current_ids()
        || rt.task_ledger.is_speech_frozen()
    {
        return None;
    }
    let shown = display_source(rt, ids, epoch, goal, &text);
    Some(Evidence {
        page,
        text,
        intent: ids.1,
        at,
        observation,
        shown,
    })
}

/// A primed article can show an original sentence before either the
/// WebSocket handshake or the first model token. Never consume it here.
pub(crate) fn early_source(
    rt: &DoudiveRuntime,
    goal: &str,
    preference: &str,
) -> Option<(Arc<AxSnapshot>, bool)> {
    if fixed_view(preference) || !reading(goal) || !rt.task_ledger.is_screen_share_active() {
        return None;
    }
    let ids = rt.task_ledger.current_ids();
    let p = rt.speech_article.lock().clone()?;
    if p.at.elapsed() > Duration::from_secs(4)
        || p.epoch != rt.task_ledger.share_epoch()
        || p.observation != rt.interrupt.observation_epoch()
        || p.geom != rt.display_geom()
    {
        return None;
    }
    let bundle = bridge::frontmost_bundle_id()?;
    let page = Page::bind(
        goal,
        preference,
        OperatingMode::Live,
        rt.task_ledger.current_capability(),
        p.epoch,
        Some(&p.ax),
        Some(p.ax.app_pid),
        Some(&bundle),
        Some(p.window),
    )?;
    if !page.current(rt) {
        return None;
    }
    Some((p.ax, display_source(rt, ids, p.epoch, goal, &p.text)))
}

#[test]
fn citations_are_verbatim_and_do_not_claim_task_completion() {
    let q = "订阅积分能一直保留吗？";
    let line = "Subscription credits expire within 37 days.";
    let body = citation(q, &format!("Menu\n{line}")).unwrap();
    assert!(body.contains(line));
    for miss in [
        "Please click to see subscription credits",
        "https://demo.invalid/credits/expire",
        "Use credits elsewhere.",
        "This is a test page.",
    ] {
        assert!(citation(q, miss).is_none(), "{miss}");
    }
    let l = crate::task_ledger::TaskLedger::new();
    l.begin_task(q);
    let ids = l.current_ids();
    let interim = l
        .article_preview(ids, l.share_epoch(), body.clone())
        .unwrap();
    assert!(interim.ephemeral && !l.acknowledge_brief(ids, interim.display_rev));
    assert!(l.is_verified_done_or_answered().is_none());
    let _freeze = l.freeze_for_speech();
    assert!(l.article_preview(ids, l.share_epoch(), body).is_none());
}

pub(crate) fn handoff(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    contains(
        &text,
        &[
            "请点",
            "请你点",
            "请先点",
            "请您点",
            "请帮我点",
            "请在右侧",
            "你点一下",
            "您点一下",
            "自行点击",
            "请滚",
            "请你滚",
            "请您滚",
            "请向下",
            "请往下",
            "请下滑",
            "请上滑",
            "请滑动",
            "请翻到",
            "无法操作",
            "无法滚",
            "不能滚",
            "不能操作网页",
            "没有滚动",
            "不能点击",
            "请展开",
            "请打开右侧",
            "please scroll",
            "please click",
            "can't scroll",
            "cannot scroll",
            "unable to scroll",
        ],
    )
}

/// Never turn security, access or consent prompts into retries. A
/// navigation handoff can only be sent back to the *same* bounded tool set.
pub(crate) fn routine_handoff(action: &AgentAction) -> bool {
    let text = match action {
        AgentAction::AskUser {
            question_kind,
            question,
            ..
        } if question_kind == "blocked" => question,
        AgentAction::Done { summary } => summary,
        AgentAction::PresentBrief { payload_json } => payload_json,
        _ => return false,
    };
    handoff(text)
        && !contains(
            &text.to_ascii_lowercase(),
            &[
                "验证码",
                "验证身份",
                "人机",
                "安全验证",
                "登录",
                "密码",
                "付款",
                "支付",
                "转账",
                "购买",
                "下单",
                "授权",
                "权限",
                "辅助功能",
                "屏幕录制",
                "认证",
                "确认发送",
                "不可逆",
                "同名",
                "哪一个",
                "哪个",
                "选一个",
                "选择范围",
                "captcha",
                "authentication",
                "login",
                "sign in",
                "password",
                "permission",
                "confirm",
                "purchase",
                "payment",
            ],
        )
}

#[test]
fn preserve_explicit_limits_and_only_retry_navigation_handoffs() {
    for text in [
        "这个积分能一直保留吗？",
        "帮我查一下有效期",
        "去核实一下",
        "这部分翻译一下",
        "你来操作，不要让我点",
    ] {
        assert!(reading(text), "{text}");
    }
    for text in [
        "别操作，积分能一直保留吗？",
        "只看这页帮我查",
        "不要滚动，翻译一下",
        "请用箭头标出续费",
        "教我看一下",
        "read only, explain",
    ] {
        assert!(!reading(text), "{text}");
    }
    assert!(handoff("我目前无法操作或滚动这个网页。请点右侧对应章节"));
    assert!(!handoff("你希望比较的是哪两份文件？"));
}
