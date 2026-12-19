//! Short, independent decisions for a user-requested sequence on one page.
//! After the first model decision, require a separate review of the full
//! rule table against the original manual, or have the model independently
//! name this item's exact option. Never use for submission or confirmation.
use super::super::forms::{button_anchor, matching::sensitive};
use super::{
    layout::Record, receipt, Advice, AgentAction, AxSnapshot, Document, Reference, ResponsesClient,
};
use doudive_ark::verification;
use doudive_vision::DisplayGeometry;
use std::sync::Arc;

pub(super) fn eligible(goal: &str) -> bool {
    let text = goal.to_ascii_lowercase();
    let has = |words: &[&str]| super::mentions(&text, words);
    super::requested(goal)
        && !crate::safety::ask_each(goal)
        && receipt::asked_to_stop(goal)
        && has(&[
            "逐件",
            "逐个",
            "逐项",
            "逐一",
            "每一",
            "每个",
            "每件",
            "每条",
            " each ",
            " every ",
            "one by one",
        ])
        && !text.contains(['\n', '@', '…'])
        && text.chars().count() <= 400
        && !text.chars().any(|c| c.is_ascii_digit())
        && !has(&[
            "除了",
            "排除",
            "跳过",
            "保留原",
            "暂不",
            "中止",
            "只处理",
            "不要选",
            "不要改",
            "先问",
            "每次问",
            "如果",
            "除非",
            "第一个",
            "前几",
            "前三",
            "其中",
            "直到",
            "特殊要求",
            " skip ",
            " except ",
            " unless ",
            " only ",
            " ask ",
            " until ",
            " if ",
            "exclude",
            "leave out",
            "do not select",
            "stop after",
        ])
}

fn direct(e: &doudive_macos_sys::ReadableElement) -> Option<AgentAction> {
    if !e.enabled
        || e.role != "AXButton"
        || e.title.chars().count() < 2
        || e.title.chars().count() > 46
        || sensitive(&e.title)
        || super::mentions(
            &e.title.to_ascii_lowercase(),
            &[
                "&",
                "并",
                "然后",
                " and ",
                " + ",
                "/",
                "退出",
                " download",
                "下载",
            ],
        )
    {
        return None;
    }
    let a = AgentAction::Click {
        x: e.cx as f64,
        y: e.cy as f64,
        target: e.title.clone(),
    };
    let risk = crate::safety::evaluate_local_risk(&a);
    (!risk.suspicious && !risk.hard_block_confirm).then_some(a)
}

fn explicitly_open(goal: &str, caption: &str, first: bool) -> bool {
    let g = goal.trim().to_lowercase();
    if super::mentions(
        &g,
        &[
            "不是要",
            "并非",
            "更正",
            "不要打开",
            "别打开",
            "先等",
            "等我",
            "到时候",
            "等一下",
            "等下",
            "do not open",
            "don't open",
            "never open",
            "wait for",
            "instead of",
            "not now",
            "actually ",
        ],
    ) {
        return false;
    }
    let title = caption.trim().to_lowercase();
    if title.is_empty() || title.contains(['。', '，', '?', '！', '!', '？', '、', ',', '…'])
    {
        return false;
    }
    if first {
        if !super::named(&title) {
            return false;
        }
        let lead = g.trim_start_matches("请").trim_start_matches("please ");
        return [
            "打开",
            "先打开",
            "先读",
            "先看",
            "先阅读",
            "阅读",
            "查看",
            "read the ",
            "read ",
            "open the ",
            "open ",
            "consult the ",
        ]
        .iter()
        .any(|verb| {
            lead.strip_prefix(verb)
                .and_then(|s| s.trim_start().strip_prefix(&title))
                .is_some_and(|after| {
                    after.starts_with([',', '，', '。', '、', ' '])
                        || after.starts_with("读清")
                        || after.starts_with("看完")
                        || after.starts_with("然后")
                })
        });
    }
    if !super::mentions(&title, &["预览", "review", "preview"]) {
        return false;
    }
    let Some(verb) = ["打开", "查看", "进入", "显示", "open ", "view ", "show "]
        .into_iter()
        .find(|v| title.starts_with(v))
    else {
        return false;
    };
    let actual = title.replacen(" the ", " ", 1);
    let norm = g.replace(" the ", " ");
    if norm.matches(&actual).count() != 1 {
        return false;
    }
    let Some((before, after)) = norm.split_once(&actual) else {
        return false;
    };
    if verb.is_ascii() && !before.is_empty() && !before.ends_with([' ', '.', ',']) {
        return false;
    }
    if !after.is_empty() && !after.starts_with([',', '，', '。', '、', ' ', '.']) {
        return false;
    }
    let clause = before
        .rsplit(['，', '。', '.', '!', '！', ','])
        .next()
        .unwrap_or("")
        .trim();
    (clause.is_empty()
        || clause.ends_with('后')
        || matches!(clause, "然后" | "并" | "then" | "when done" | "and"))
        && !super::mentions(
            clause,
            &[
                "不", "无须", "别", "请勿", "禁止", "不要", "not ", "never ", "don't",
            ],
        )
        && !super::mentions(
            after,
            &[
                "之前",
                "除非",
                "以后再",
                " unless ",
                " before ",
                " instead",
                " cancel",
                "不要打开",
                "先别",
                "取消",
            ],
        )
}

fn low_risk(row: &Record) -> bool {
    row.buttons.iter().all(|(_, b)| {
        if sensitive(&b.title) {
            return false;
        }
        let r = crate::safety::evaluate_local_risk(&AgentAction::Click {
            x: b.cx as f64,
            y: b.cy as f64,
            target: b.title.clone(),
        });
        !r.suspicious && !r.hard_block_confirm
    })
}

// Bind the current fields, warning labels, progress, choice set and
// positions to the observed page. Element IDs change on each AX read.
type VisibleControl = (String, String, String, bool, Option<bool>, i32, i32);
#[derive(PartialEq)]
struct View {
    page: doudive_macos_sys::WebPage,
    rows: Vec<VisibleControl>,
}
impl View {
    fn read(s: &AxSnapshot) -> Option<Self> {
        let page = s.web.clone().filter(|w| !w.in_dialog)?;
        let mut rows = s
            .elements
            .iter()
            .filter(|e| page.contains(e.cx as f64, e.cy as f64))
            .map(|e| {
                (
                    e.role.clone(),
                    e.title.clone(),
                    e.value.clone(),
                    e.enabled,
                    e.checked,
                    e.cx,
                    e.cy,
                )
            })
            .collect::<Vec<_>>();
        rows.sort_unstable();
        Some(Self { page, rows })
    }
}

pub(crate) struct Guard {
    doc: Arc<Document>,
    pid: i32,
    view: View,
    button: String,
}
impl Guard {
    pub(crate) fn read(s: &AxSnapshot, a: &AgentAction) -> Option<Self> {
        let dest = button_anchor(a, s)?;
        Some(Self {
            doc: s.document.clone()?,
            pid: s.app_pid,
            view: View::read(s)?,
            button: dest.title.clone(),
        })
    }
    pub(crate) fn validates(
        &self,
        ax: &doudive_macos_sys::AxEngine,
        geom: DisplayGeometry,
        x: f64,
        y: f64,
    ) -> bool {
        if !self.doc.is_current() {
            return false;
        }
        let current = ax
            .isolated_read()
            .retry_frontmost_with_hint(Some(self.pid), None, geom, 168);
        current
            .document
            .as_ref()
            .is_some_and(|d| self.doc.same_page(d))
            && View::read(&current).as_ref() == Some(&self.view)
            && doudive_macos_sys::hit_test(x, y).is_some_and(|h| {
                h.pid == self.pid
                    && matches!(h.role.as_str(), "AXButton" | "AXStaticText")
                    && h.label == self.button
            })
    }
}

fn same_choices(row: &Record, other: &Record) -> bool {
    row.buttons.len() == other.buttons.len()
        && row
            .buttons
            .iter()
            .all(|(_, b)| other.buttons.iter().any(|(_, c)| b.title == c.title))
}

pub(super) fn same_record(prev: &Record, next: &Record) -> bool {
    prev.context == next.context
        && prev.shape == next.shape
        && prev.values == next.values
        && same_choices(prev, next)
        && low_risk(next)
}
pub(super) fn consistent(prev: &Record, next: &Record) -> bool {
    prev.context == next.context
        && prev.shape.fields == next.shape.fields
        && prev.shape.outcomes == next.shape.outcomes
        && prev.values != next.values
        && same_choices(prev, next)
        && low_risk(next)
}

// One review per policy, scoped to the live task and the observed context.
// While a review is in flight, allow an individual decision to run as a fallback.
#[derive(Default)]
pub(super) struct Review {
    task: tokio::task::JoinSet<Option<serde_json::Value>>,
    policy: Option<serde_json::Value>,
    checked: bool,
    context: Option<super::layout::Context>,
}

impl Review {
    pub(super) fn start(
        client: ResponsesClient,
        model: &str,
        (goal, prefs): (&str, &str),
        manual: &[String],
        row: &Record,
        #[cfg(feature = "desktop-check")] synthetic: bool,
    ) -> Self {
        if !eligible(goal) || !verification::permitted(goal, prefs) || !low_risk(row) {
            return Self::default();
        }
        let mut task = tokio::task::JoinSet::new();
        let engine = model.to_owned();
        let input = serde_json::json!({"audit_only":true,"request":goal,"preferences":prefs,
            "manual":manual,"layout":row.shape});
        task.spawn(async move {
            let now = std::time::Instant::now();
            let proof = client.interpret_reference(&engine, &input).await.ok();
            #[cfg(feature = "desktop-check")]
            eprintln!("AUDIT {}ms", now.elapsed().as_millis());
            #[cfg(feature = "desktop-check")]
            if synthetic {
                if let Some(p) = proof.as_ref() {
                    eprintln!("AUDIT parsed={p}");
                }
            }
            tracing::debug!(ms = now.elapsed().as_millis(), "independent policy");
            proof
        });
        Self {
            task,
            context: Some(row.context.clone()),
            ..Default::default()
        }
    }
    pub(super) fn bind(&mut self, reader: Option<&super::criteria::Criteria>) {
        if !self.task.is_empty() {
            self.policy = reader.and_then(|v| serde_json::to_value(v).ok());
        }
    }
    fn received(&mut self, answer: Option<serde_json::Value>) -> bool {
        self.checked = self
            .policy
            .take()
            .zip(answer)
            .is_some_and(|(expected, proof)| verification::agrees(&expected, &proof));
        #[cfg(feature = "desktop-check")]
        eprintln!("AUDIT same={}", self.checked);
        self.checked
    }
    fn reusable(&mut self, row: &Record) -> bool {
        if self.context.as_ref() != Some(&row.context) {
            return false;
        }
        if let Some(proposal) = self.task.try_join_next() {
            self.received(proposal.ok().flatten());
        }
        self.checked
    }
    async fn finish(&mut self) -> bool {
        let proposal = self.task.join_next().await.and_then(Result::ok).flatten();
        self.received(proposal)
    }
}

fn independent(
    user: (&str, &str),
    s: &AxSnapshot,
    current: &Record,
    lines: &[String],
) -> serde_json::Value {
    let labels = current
        .buttons
        .iter()
        .map(|(_, e)| e.title.as_str())
        .collect::<Vec<_>>();
    serde_json::json!({"evaluate_only":true,"request":user.0,"preferences":user.1,
        "manual":lines,"values":current.values,"notices":current.shape.notices,"options":labels,
        "progress":receipt::count(s)})
}

async fn decision(
    client: ResponsesClient,
    model: &str,
    input: serde_json::Value,
) -> Option<String> {
    let proposal = tokio::time::timeout(
        std::time::Duration::from_millis(1800),
        client.interpret_reference(model, &input),
    )
    .await
    .ok()?
    .ok()?;
    let result = proposal.as_object()?;
    if result.len() != 1 {
        return None;
    }
    Some(result.get("pick")?.as_str()?.to_owned())
}

// A changed notice always invalidates the old review. While mapping the
// new notice, ask the model to solve the current item from source alone.
pub(super) fn parallel_decision(
    client: ResponsesClient,
    model: &str,
    user: (&str, &str),
    s: &AxSnapshot,
    row: &Record,
    manual: &[String],
) -> Option<tokio::task::JoinSet<Option<String>>> {
    if !eligible(user.0) || !verification::permitted(user.0, user.1) || !low_risk(row) {
        return None;
    }
    let mut tasks = tokio::task::JoinSet::new();
    let engine = model.to_owned();
    let input = independent(user, s, row, manual);
    tasks.spawn(async move { decision(client, &engine, input).await });
    Some(tasks)
}

impl Reference {
    fn navigate(
        &self,
        goal: &str,
        s: &AxSnapshot,
        receipt: &receipt::Receipt,
    ) -> Option<AgentAction> {
        let page = s.web.as_ref().filter(|p| !p.in_dialog)?;
        let first = self.lines.is_empty();
        if first {
            let at = receipt::count(s)?;
            if at.0 != 0 || !(2..=20).contains(&at.1) || !low_risk(&Record::read(s)?) {
                return None;
            }
        } else if !receipt.ready(s) {
            return None;
        }
        let mut buttons = s.elements.iter().filter(|e| {
            e.role == "AXButton"
                && page.contains(e.cx as f64, e.cy as f64)
                && (!first || super::named(&e.title))
        });
        let target = buttons.next()?;
        if buttons.next().is_some() || !explicitly_open(goal, &target.title, first) {
            return None;
        }
        let action = direct(target)?;
        Guard::read(s, &action)?;
        Some(action)
    }

    pub(crate) async fn next(
        &mut self,
        client: ResponsesClient,
        model: &str,
        user: (&str, &str),
        s: &AxSnapshot,
        receipt: &receipt::Receipt,
        advice: &mut Advice,
    ) -> Option<AgentAction> {
        let (goal, preferences) = user;

        if !eligible(goal) || !verification::permitted(goal, preferences) || advice.review {
            return None;
        }
        if advice.choice.is_none() {
            if self.lines.is_empty() && !advice.initial {
                return None;
            }
            return self.navigate(goal, s, receipt);
        }
        let choice = advice.choice.as_ref()?;
        let current = Record::read(s)?;
        let first = advice.first_match
            && advice.parallel.is_some()
            && receipt.untouched()
            && matches!(receipt::count(s), Some((0, 2..=20)));
        if !first && !receipt.follows(s, &current) {
            return None;
        }
        let clicked = || AgentAction::Click {
            x: choice.cx as f64,
            y: choice.cy as f64,
            target: choice.title.clone(),
        };
        // A single missing button identity could otherwise drop the
        // pre-mousedown guard when a label is ambiguous.
        Guard::read(s, &clicked())?;
        let audit = &mut self.compiled.as_mut()?.audit;
        if advice.parallel.is_none() && audit.reusable(&current) {
            #[cfg(feature = "desktop-check")]
            eprintln!("AUDIT verified row");
            return Some(clicked());
        }
        let now = std::time::Instant::now();
        let proposal = match advice.parallel.take() {
            Some(mut tasks) => tasks.join_next().await?.ok()??,
            None => {
                let pending =
                    !audit.task.is_empty() && audit.context.as_ref() == Some(&current.context);
                let fallback = async {
                    // Typically the review is nearly finished by the next
                    // observation. Avoid sending a redundant request.
                    if pending {
                        tokio::time::sleep(std::time::Duration::from_millis(135)).await;
                    }
                    decision(client, model, independent(user, s, &current, &self.lines)).await
                };
                tokio::pin!(fallback);
                tokio::select! {
                    candidate=&mut fallback=>candidate?,
                    passed=audit.finish(), if pending => {
                        if passed {return Some(clicked());}
                        fallback.await?
                    },
                }
            }
        };
        let ok = proposal == choice.title;
        #[cfg(feature = "desktop-check")]
        eprintln!("INDEPENDENT {}ms same={ok}", now.elapsed().as_millis());
        tracing::debug!(ms = now.elapsed().as_millis(), ok, "independent decision");
        ok.then(clicked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_progress_is_not_enough_without_the_same_record() {
        use super::super::layout::Record;
        use crate::orchestrator::handbook::cases::scene;
        let mut s = scene();
        let a = Record::read(&s).unwrap();
        let mut b = Record::read(&s).unwrap();
        assert!(same_record(&a, &b));
        b.shape.notices.push("updated".into());
        assert!(!same_record(&a, &b));
        s.elements[5].title = "New".into();
        assert!(!same_record(&a, &Record::read(&s).unwrap()));
    }
    #[test]
    fn exact_navigation_is_limited_to_the_requested_read_only_step() {
        assert!(explicitly_open(
            "请先读作业须知指南，然后逐个分类",
            "作业须知指南",
            true
        ));
        assert!(explicitly_open(
            "Read the lab policy, then follow the rules.",
            "Lab policy",
            true
        ));
        assert!(explicitly_open(
            "处理完后打开汇总预览，停在这里。",
            "打开汇总预览",
            false
        ));
        assert!(explicitly_open(
            "Then open the weekly review and stop there.",
            "Open weekly review",
            false
        ));
        for (s, b, first) in [
            ("读完以后不要打开月度预览", "打开月度预览", false),
            ("Do not open the weekly review", "Open weekly review", false),
            ("Open the guide, wait for my permission", "Guide", true),
            ("输入：先打开作业指南，好的", "作业指南", true),
            ("Open the guidelines", "Guide", true),
            ("Open reference guidebook", "Reference guide", true),
            ("Open the review copy", "Review copy", false),
            ("只需停在预览，不要点击", "打开预览", false),
            ("先读分配指南第二章，然后逐一处理", "分配指南", true),
        ] {
            assert!(!explicitly_open(s, b, first), "{s}");
        }
    }
    #[test]
    fn never_infer_bulk_permission_from_the_screen() {
        let s = "请先读分类指南，逐个为所有样品选择合适的颜色，完成后停在预览页。";
        assert!(eligible(s));
        assert!(eligible(
            "Consult the policy and classify each item, then open the review and leave it there."
        ));
        for extra in [
            "只处理前3件",
            "如果发现金属请停下",
            "跳过旧版",
            "先问我",
            "除了已经填过的",
            "不要选择蓝色",
            "\n补充要求",
        ] {
            assert!(!eligible(&format!("{s}{extra}")), "{extra}");
        }
        assert!(!eligible("请阅读说明手册然后告诉我怎么做"));
        assert!(!eligible("先读规范，逐个处理"));
        assert!(!eligible("请先阅读指南，选一个样品，停在预览"));
    }
}
