//! The model predicts short transitions. Every iteration is still owned
//! by the ordinary foreground executor. A cancelled future leaves an
//! inspect-only record, not an executable suffix.
use super::*;
use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};

pub(in crate::orchestrator) enum Turn {
    Actor,
    Refresh,
    Open(String),
    Press(AgentAction),
    Complete(String),
}

// Compare whole labels, never substrings. Presentation-only variations
// are tolerated for numeric display strings, not ordinary prose.
fn canonical(value: &str) -> String {
    let s = value.trim();
    if !s.chars().any(|c| c.is_ascii_digit())
        || !s.chars().all(|c| {
            c.is_ascii_digit() || c.is_whitespace() || ".,+＋−－-﹣×*＊÷/／=＝%()".contains(c)
        })
    {
        return s.to_owned();
    }
    let mut out = String::new();
    let mut digits = 0;
    let mut decimal = false;
    let mut grouping = false;
    for c in s.chars().filter(|c| !c.is_whitespace()) {
        match c {
            '0'..='9' => {
                digits += 1;
                out.push(c);
            }
            ',' if !decimal && (1..=3).contains(&digits) && (!grouping || digits == 3) => {
                grouping = true;
                digits = 0;
            }
            other => {
                if grouping && digits != 3 {
                    return s.into();
                }
                decimal = other == '.';
                grouping = false;
                digits = 0;
                out.push(match other {
                    '−' | '－' | '﹣' => '-',
                    '＋' => '+',
                    '×' | '＊' => '*',
                    '÷' | '／' => '/',
                    '＝' => '=',
                    v => v,
                });
            }
        }
    }
    if grouping && digits != 3 {
        s.into()
    } else {
        out
    }
}

fn visible(s: &AxSnapshot) -> impl Iterator<Item = &str> {
    s.elements
        .iter()
        .filter(|e| !e.occluded && e.role == "AXStaticText" && e.value != "[secure]")
        .map(|e| {
            if e.title.is_empty() {
                e.value.as_str()
            } else {
                e.title.as_str()
            }
        })
        .filter(|v| !v.is_empty())
}

fn matches_final(s: &AxSnapshot, expected: &str) -> bool {
    let expected = canonical(expected);
    readable_panel(s) && visible(s).any(|v| canonical(v) == expected)
}

// Independent veto for single actions. Never derive an operation, target
// or result from a prefix. A new display must preserve every boundary.
#[derive(Debug, PartialEq, Eq)]
enum Progress<'a> {
    Inside(&'a str),
    Between,
    AllEntered,
}

fn progress<'a>(part: &'a str, display: &str) -> Option<Progress<'a>> {
    if !display.starts_with(|c: char| c.is_ascii_digit())
        || !display.ends_with(|c: char| c.is_ascii_digit())
        || display.chars().any(|c| c.is_alphabetic())
    {
        return None;
    }
    let mut source = groups(part);
    let mut shown = groups(display).peekable();
    // A lone zero could be the neutral display of a fresh control.
    if display == "0" {
        return None;
    }
    while let Some(value) = shown.next() {
        let original = source.next()?;
        if shown.peek().is_none() {
            let rest = original.strip_prefix(value)?;
            return Some(if !rest.is_empty() {
                Progress::Inside(rest)
            } else if source.next().is_some() {
                Progress::Between
            } else {
                Progress::AllEntered
            });
        }
        if value != original {
            return None;
        }
    }
    None
}

impl Advice {
    // A second press of a control may advance to a distinct, requested
    // input. Require an exact live target, a genuinely new prefix since
    // the previous press, and a next position independent of this call.
    // Never use this to bless a failed write, double-click or stale label.
    fn advances_again(&self, audit: &Audit, s: &AxSnapshot, action: &AgentAction) -> bool {
        if audit.batch.is_some() || audit.scope_changed || !readable_panel(s) {
            return false;
        }
        let Some(w) = audit
            .guide
            .for_window(s, &audit.visits)
            .filter(|w| !w.display.is_empty())
        else {
            return false;
        };
        let target = forms::without_id(grounding::target_label(action).unwrap_or_default());
        let buttons = names(s);
        if !buttons.contains(&target)
            || !s.elements.iter().any(|e| {
                e.role == "AXButton"
                    && !e.occluded
                    && e.enabled
                    && e.title == target
                    && match action {
                        AgentAction::Click { x, y, .. } => e.covers(*x, *y),
                        AgentAction::AxPress { element_id, .. } => e.id == *element_id,
                        _ => false,
                    }
            })
        {
            return false;
        }
        let mut fresh = visible(s).filter(|v| audit.display_matches(v));
        let Some(v) = fresh.next() else { return false };
        if fresh.next().is_some() || !audit.new_after_press(v) {
            return false;
        }
        let value = canonical(v);
        if let Some(p) = self.ordered.as_ref() {
            return self.done > 0
                && canonical(&p.expected) == canonical(&w.display)
                && p.after
                    .get(self.done - 1)
                    .is_some_and(|after| canonical(after) == value)
                && p.keys.get(self.done).is_some_and(|k| k == target)
                && p.keys[self.done - 1] == target;
        }
        (0..=9).all(|i| buttons.contains(&i.to_string().as_str()))
            && matches!(progress(&w.part,&value), Some(Progress::Inside(rest))
                if target.len() == 1 && value.ends_with(target) && rest.starts_with(target))
    }

    // An incomplete prediction is never authority. In single-step mode
    // give the actor the *length* of a fresh prefix of the user's own
    // data. Never insert a key, guess an operator or expose screen text.
    pub(in crate::orchestrator::brain) fn append_progress(
        &self,
        audit: &Audit,
        s: &AxSnapshot,
        out: &mut String,
    ) {
        if self.ordered.is_some()
            || audit.batch.is_some()
            || audit.scope_changed
            || !audit.feedback.effect_in_view()
            || !readable_panel(s)
        {
            return;
        }
        let Some(stage) = audit
            .guide
            .for_window(s, &audit.visits)
            .filter(|w| !w.display.is_empty())
        else {
            return;
        };
        let mut fresh = visible(s).filter(|v| audit.display_matches(v));
        let Some(value) = fresh.next() else { return };
        if fresh.next().is_some() || value.chars().any(|c| c.is_alphabetic()) {
            return;
        }
        let literal = digits(&stage.part);
        let count = digits(value);
        if !(2..=16).contains(&literal.len())
            || count.is_empty()
            || count.len() >= literal.len()
            || !literal.starts_with(&count)
        {
            return;
        }
        let buttons = names(s);
        if !(0..=9).all(|i| buttons.contains(&i.to_string().as_str())) {
            return;
        }
        let boundary = match progress(&stage.part, &canonical(value)) {
            Some(Progress::Inside(rest)) => format!(
                "当前这组还缺 {} 位。相邻相同的数据也要分次输入，不能提前换组。",
                rest.len()
            ),
            Some(Progress::Between) if groups(&stage.part).any(|g| g.len() > 1) => {
                "这一组已完整，核对分隔和下一组，不能把它们合并。".into()
            }
            _ => String::new(),
        };
        out.push_str(&format!("\n[进度核对] 本段原始数据共 {} 位。新显示中的数字与开头 {} 位相同。{boundary}先看符号、顺序、已发出操作及原始要求是否也一致，再只做剩余部分。不要清空、重按开头或漏掉重复数据。这个提示不能证明结果或授权操作。",literal.len(),count.len()));
    }

    fn skips_input(&self, audit: &Audit, s: &AxSnapshot, a: &AgentAction) -> bool {
        if !matches!(
            a,
            AgentAction::Click { .. }
                | AgentAction::DoubleClick { .. }
                | AgentAction::AxPress { .. }
        ) || audit.scope_changed
            || !audit.feedback.effect_in_view()
        {
            return false;
        }
        let Some(stage) = audit
            .guide
            .for_window(s, &audit.visits)
            .filter(|w| !w.display.is_empty())
        else {
            return false;
        };
        if !readable_panel(s) {
            return false;
        }
        let mut fresh = visible(s).filter(|v| audit.display_matches(v));
        let Some(value) = fresh.next() else {
            return false;
        };
        if fresh.next().is_some() {
            return false;
        }
        let value = canonical(value);
        let target = forms::without_id(grounding::target_label(a).unwrap_or_default());
        let buttons = names(s);
        if !buttons.contains(&target) {
            return false;
        }
        let conflict = |next: &str| next != target || matches!(a, AgentAction::DoubleClick { .. });
        // Advice alone has no authority. The displayed prefix and the
        // current stage must agree too. Don't forbid unrelated controls.
        if let Some(p) = self.ordered.as_ref().filter(|p| {
            self.done > 0
                && self.done < p.keys.len()
                && canonical(&p.expected) == canonical(&stage.display)
                && p.after
                    .get(self.done - 1)
                    .is_some_and(|v| canonical(v) == value)
        }) {
            if p.keys.iter().any(|k| k == target) && conflict(&p.keys[self.done]) {
                return true;
            }
        }
        if !(0..=9).all(|i| buttons.contains(&i.to_string().as_str())) {
            return false;
        }
        match progress(&stage.part, &value) {
            Some(Progress::Inside(rest)) => conflict(&rest[..1]),
            Some(Progress::Between | Progress::AllEntered) => {
                groups(&stage.part).any(|g| g.len() > 1)
                    && target.bytes().all(|b| b.is_ascii_digit())
            }
            None => false,
        }
    }
}

// This supplies a *current* read-only receipt next to already collected
// receipts. Never promote historical text to a verified panel value.
fn combined_proof(audit: &Audit, scene: &AxSnapshot) -> Option<(String, witness::Witness)> {
    let stage = audit.guide.display_for_review(&audit.visits)?;
    if !desktop::names_app(scene, &stage.app)
        || !matches_final(scene, &stage.display)
        || !audit.display_matches(&stage.display)
    {
        return None;
    }
    let label = visible(scene).find(|v| canonical(v) == canonical(&stage.display))?;
    let proof = witness::Witness::read(scene, &json!({"observed":[label]}).to_string());
    (proof.content_count() == 1).then(|| (label.to_owned(), proof))
}

// The scope reader can veto acceleration, never create controls or
// authorize a step. Only independently identical stage sets are accepted.
fn same_limits(data: &Value, expected: &[usize]) -> bool {
    !expected.is_empty() && data == &json!({"limited_to":expected})
}

// Re-plan at most once from the original user data and the actual
// controls. A malformed answer is not an instruction. Never downgrade
// an explicit abstention, scope disagreement or rejected control into
// an executable sequence.
#[derive(Debug, PartialEq, Eq)]
enum Refusal {
    Format(&'static str),
    Candidate(&'static str),
}
impl Refusal {
    fn explanation(&self) -> &'static str {
        match self {
            Self::Format(why) | Self::Candidate(why) => why,
        }
    }
    fn may_correct(&self, qualified: bool, scoped: bool) -> bool {
        !qualified || scoped && matches!(self, Self::Format(_))
    }
}

impl Proposal {
    // Salvage an otherwise grounded sequence with missing postconditions.
    // The second response can only describe the fixed sequence. It cannot
    // insert a button, move one, or see either earlier prediction.
    fn missing_displays(&self) -> bool {
        self.after.len() != self.keys.len()
            && self.keys.split_last().is_some_and(|(last, input)| {
                digits(last).is_empty()
                    && !input.contains(last)
                    && input
                        .iter()
                        .filter(|k| k.len() == 1 && k.as_bytes()[0].is_ascii_digit())
                        .count()
                        >= 2
            })
    }
    fn complete_displays(&self, data: Value) -> std::result::Result<Self, &'static str> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Completion {
            glyphs: BTreeMap<String, String>,
            expected: String,
        }
        let c =
            serde_json::from_value::<Completion>(data).map_err(|_| "只允许补充字形和独立终值")?;
        if !self.missing_displays() || canonical(&self.expected) != canonical(&c.expected) {
            return Err("补充预测和原有条件不一致");
        }
        Self::try_from(Predictions {
            keys: self.keys.clone(),
            after: None,
            glyphs: Some(c.glyphs),
            expected: self.expected.clone(),
        })
    }

    pub(super) fn check_steps(
        &self,
        stage: &flow::Stage,
        buttons: &[&str],
    ) -> std::result::Result<(), &'static str> {
        if !stage.buttons || stage.display.is_empty() {
            return Err("没有独立的阶段显示条件");
        }
        if canonical(&stage.display) != canonical(&self.expected) {
            return Err("两次推算的最终值不一致");
        }
        if self.after.len() != self.keys.len() {
            return Err("按键与显示条件数量不同");
        }
        if self
            .after
            .last()
            .is_none_or(|v| canonical(v) != canonical(&self.expected))
        {
            return Err("最后一次显示与目标值不同");
        }
        if self.after.iter().any(|s| !flow::safe_display(s)) {
            return Err("显示条件含有不适合回读的内容");
        }
        if self
            .after
            .windows(2)
            .any(|p| canonical(&p[0]) == canonical(&p[1]))
        {
            return Err("有相邻步骤没有独立显示");
        }
        let mut rest = stage.part.as_str();
        let explicit = self.keys.iter().all(|k| {
            if let Some((_, tail)) = rest.split_once(k) {
                rest = tail;
                true
            } else {
                false
            }
        });
        if explicit {
            return Ok(());
        }
        // Inferred keys are restricted to a data-entry pad with a full
        // numeric vocabulary. Unknown general buttons require a new decision.
        let inputs = digits(&stage.part);
        if inputs.len() < 2 || !(0..=9).all(|i| buttons.contains(&i.to_string().as_str())) {
            return Err("未能核对原文数据与按钮顺序");
        }
        let mut entered = String::new();
        let mut sequence = String::new();
        for (i, key) in self.keys.iter().enumerate() {
            sequence.push_str(key);
            if key.len() == 1 && key.as_bytes()[0].is_ascii_digit() {
                entered.push_str(key);
            } else if key.chars().count() > 6 || !digits(key).is_empty() {
                return Err("按钮名里含有额外数字");
            }
            if i + 1 < self.keys.len() && digits(&self.after[i]) != entered {
                return Err("中间步骤应含从开始到该步已输入的完整数字前缀");
            }
            if i + 1 < self.keys.len() && groups(&canonical(&self.after[i])).ne(groups(&sequence)) {
                return Err("逐步显示中的分组没有对应已经按过的按钮");
            }
        }
        if entered != inputs {
            return Err("输入数据与原文不同");
        }
        if groups(&sequence).ne(groups(&stage.part)) {
            return Err("按键的分组边界与原文不一致");
        }
        Ok(())
    }
}

pub(in crate::orchestrator::brain) struct Batch {
    plan: Proposal,
    part: String,
    settings: policy::ScopeKey,
    salt: RandomState,
    previous: HashSet<u64>,
    done: usize,
    pending: Option<Instant>,
    reassess: bool,
    started: Instant,
    input: Duration,
    motion: Duration,
    validation: Duration,
    read: doudive_macos_sys::ax::ReadTimings,
    press: Duration,
}

enum Next {
    Press(AgentAction),
    Read,
    Inspect,
    Reassess,
    AwaitDecision,
    Replan,
    Complete,
}

impl Batch {
    fn display(&self, s: &AxSnapshot) -> HashSet<u64> {
        visible(s)
            .map(|v| self.salt.hash_one(canonical(v)))
            .collect()
    }
    fn next(&mut self, s: &AxSnapshot) -> Next {
        let current = self.display(s);
        let goal = self.salt.hash_one(canonical(&self.plan.after[self.done]));
        if let Some(at) = self.pending {
            let readable = readable_panel(s);
            if !readable || !current.contains(&goal) || self.previous.contains(&goal) {
                // A changed display may be an error, a different rendering
                // or a delayed effect. It is never proof of the prediction.
                // Revoke the suffix and let the actor inspect this frame.
                if readable
                    && current.difference(&self.previous).next().is_some()
                    && at.elapsed() >= Duration::from_millis(400)
                {
                    if self.reassess {
                        return Next::AwaitDecision;
                    }
                    self.reassess = true;
                    return Next::Reassess;
                }
                return if at.elapsed() < Duration::from_millis(1050) {
                    Next::Read
                } else {
                    Next::Inspect
                };
            }
            self.previous = current;
            self.done += 1;
            self.pending = None;
            if self.done == self.plan.keys.len() {
                return Next::Complete;
            }
            if self.reassess {
                return Next::Replan;
            }
        } else if current != self.previous {
            return Next::Replan;
        }
        let name = &self.plan.keys[self.done];
        let available = names(s);
        // An old value (or a repeated status) cannot prove the next effect.
        if self
            .previous
            .contains(&self.salt.hash_one(canonical(&self.plan.after[self.done])))
            || self.plan.keys[self.done..]
                .iter()
                .any(|n| !available.contains(&n.as_str()))
        {
            return Next::Replan;
        }
        let mut targets = s
            .elements
            .iter()
            .filter(|e| e.role == "AXButton" && e.title == *name);
        let Some(e) = targets.next() else {
            return Next::Replan;
        };
        if targets.next().is_some() || e.id.is_empty() || !valid_point(e.cx as f64, e.cy as f64) {
            return Next::Replan;
        }
        Next::Press(AgentAction::Click {
            x: e.cx as f64,
            y: e.cy as f64,
            target: name.clone(),
        })
    }

    fn may_follow(&self, a: &AgentAction, s: &AxSnapshot) -> bool {
        // On a discrepancy, require a fresh, different, named single action.
        // No retry via coordinates, shortcut, typing or an old sequence.
        let AgentAction::Click { x, y, target } = a else {
            return false;
        };
        let (id, target) = kernel::targets::id_title(target);
        if self.pending.is_none()
            || !self.reassess
            || target.is_empty()
            || self.plan.keys.get(self.done).map(String::as_str) == Some(target)
            || (self.plan.keys[..self.done].iter().any(|k| k == target)
                && self.plan.keys.get(self.done + 1).map(String::as_str) != Some(target))
            || !names(s).contains(&target)
            || self.display(s).difference(&self.previous).next().is_none()
        {
            return false;
        }
        s.elements.iter().any(|e| {
            e.role == "AXButton"
                && e.title == target
                && id.is_none_or(|v| v == e.id)
                && e.covers(*x, *y)
        })
    }

    /// Identify a mismatch without retaining any screen values or input.
    fn discrepancy(&self, s: &AxSnapshot) -> &'static str {
        let expected = canonical(&self.plan.after[self.done]);
        if self.previous.contains(&self.salt.hash_one(&expected)) {
            return "预期内容在操作前就存在";
        }
        let values = visible(s)
            .map(canonical)
            .filter(|v| !self.previous.contains(&self.salt.hash_one(v)))
            .collect::<Vec<_>>();
        let [actual] = values.as_slice() else {
            return "同时出现多条新显示";
        };
        let norm = |v: &str| {
            v.chars().filter(|c|!matches!(c,'\u{200e}'|'\u{200f}'|'\u{2066}'..='\u{2069}'|'\u{202a}'..='\u{202e}')).collect::<String>()
        };
        if canonical(&norm(actual)) == canonical(&norm(&expected)) {
            return "文本方向标记不同";
        }
        if !digits(&expected).is_empty() && digits(actual) == digits(&expected) {
            if actual.ends_with(|c: char| c.is_ascii_digit())
                && !expected.ends_with(|c: char| c.is_ascii_digit())
            {
                return "数字相符，缺少预期的结尾符号";
            }
            if expected.ends_with(|c: char| c.is_ascii_digit())
                && !actual.ends_with(|c: char| c.is_ascii_digit())
            {
                return "数字相符，出现额外的结尾符号";
            }
            return "数字相符，符号或格式与预测不同";
        }
        "新的只读内容与预测不符"
    }
}

impl Audit {
    pub(in crate::orchestrator) fn pending_key(&self) -> bool {
        self.batch
            .as_ref()
            .is_some_and(|(_, b)| b.pending.is_some() && !b.reassess)
    }

    pub(in crate::orchestrator) fn time_press(
        &mut self,
        motion: Duration,
        validation: Duration,
        press: Duration,
        read: doudive_macos_sys::ax::ReadTimings,
    ) {
        if let Some((_, b)) = &mut self.batch {
            b.motion += motion;
            b.validation += validation;
            b.read.discovery += read.discovery;
            b.read.probe += read.probe;
            b.read.traversal += read.traversal;
            b.press += press;
        }
    }

    pub(super) fn start_batch(
        &mut self,
        plan: Proposal,
        part: String,
        scene: &desktop::Scene,
        settings: &Settings,
    ) -> bool {
        let Some(origin) = events::Bound::from(scene) else {
            return false;
        };
        let mut batch = Batch {
            plan,
            part,
            settings: policy::ScopeKey::new(settings),
            salt: RandomState::new(),
            previous: HashSet::new(),
            done: 0,
            pending: None,
            reassess: false,
            started: Instant::now(),
            input: Duration::ZERO,
            motion: Duration::ZERO,
            validation: Duration::ZERO,
            read: Default::default(),
            press: Duration::ZERO,
        };
        let Some(s) = scene.controls.as_ref() else {
            return false;
        };
        batch.previous = batch.display(s);
        if batch.previous.is_empty() {
            return false;
        }
        self.batch = Some((origin, batch));
        true
    }
    fn advance(&mut self, s: &AxSnapshot) -> Next {
        let Some((_, batch)) = self.batch.as_mut() else {
            return Next::Replan;
        };
        let previous = batch.done;
        let next = batch.next(s);
        if batch.done != previous {
            self.feedback.verified(self.feedback.latest());
        }
        if matches!(next, Next::Complete) {
            let (_, b) = self.batch.take().expect("active batch");
            self.guide
                .confirm_panel(&b.part, &b.plan.expected, &self.visits);
            self.witnessed(&b.plan.expected);
            self.record(format!(
                "已逐步回读 {} 次操作并核实最终显示值，覆盖原文 {}",
                b.done, b.part
            ));
            let elapsed = b.started.elapsed();
            bridge::append_log(&format!(
                "现场已核实 {}/{} 个按键 · 点击 {} ms · 回读 {} ms · 连续执行 {} ms",
                b.done,
                b.plan.keys.len(),
                b.input.as_millis(),
                elapsed.saturating_sub(b.input).as_millis(),
                elapsed.as_millis()
            ));
            if !b.press.is_zero() {
                let overhead = b.input.saturating_sub(b.motion + b.validation + b.press);
                bridge::append_log(&format!(
                    "点击耗时明细 · 移动和悬停 {} ms · 落点复核 {} ms · 按下到释放 {} ms · 其余调度 {} ms",
                    b.motion.as_millis(), b.validation.as_millis(), b.press.as_millis(), overhead.as_millis()
                ));
                let other = b
                    .validation
                    .saturating_sub(b.read.discovery + b.read.probe + b.read.traversal);
                bridge::append_log(&format!(
                    "落点复核明细 · 窗口与弹层 {} ms · 探查网页 {} ms · 遍历控件 {} ms · 命中等检查 {} ms",
                    b.read.discovery.as_millis(), b.read.probe.as_millis(), b.read.traversal.as_millis(), other.as_millis()
                ));
            }
        }
        next
    }
}

impl screen::Monitor {
    pub(in crate::orchestrator) fn confirmed_display(
        &self,
        scene: &desktop::Scene,
        value: &str,
    ) -> bool {
        scene
            .controls
            .as_ref()
            .is_some_and(|s| matches_final(s, value))
    }

    // Both model-directed individual actions and a checked batch must
    // reach the same terminal state. Do not mistake a finished guide for
    // a missing one and re-enter planning with the whole original goal.
    fn close_stage(&mut self, audit: &Audit) -> Option<String> {
        self.panel.discard();
        let terminal = audit.guide.final_display();
        self.panel.attempted =
            terminal.is_some() || audit.last_result.is_some() || audit.visits.has_prior_state();
        terminal.map(str::to_owned)
    }

    pub(in crate::orchestrator) fn confirmed_progress(
        &self,
        job: &Execution,
        scene: &desktop::Scene,
        action: &AgentAction,
    ) -> bool {
        self.broad
            && !job.private.load(Ordering::Acquire)
            && self
                .observed_window
                .as_ref()
                .zip(scene.surface.as_ref())
                .is_some_and(|(old, now)| old.same_window(now))
            && scene
                .controls
                .as_ref()
                .is_some_and(|s| self.panel.advances_again(&job.audit.lock(), s, action))
    }

    pub(in crate::orchestrator) fn unexpected_input(
        &self,
        job: &Execution,
        scene: &desktop::Scene,
        a: &AgentAction,
        settings: &Settings,
    ) -> Option<Rejection> {
        if !self.broad || !a.is_mutating_os_action() {
            return None;
        }
        if !self.panel.permits_before_arrival(a) {
            bridge::append_log("指定应用尚未到达，拦下了对其他窗口的操作");
            return Some(Rejection::MissingArrival);
        }
        let mut audit = job.audit.lock();
        let Some((origin, b)) = audit.batch.as_ref() else {
            if scene
                .controls
                .as_ref()
                .is_some_and(|s| self.panel.skips_input(&audit, s, a))
            {
                drop(audit);
                bridge::append_log("只读显示与本段输入进度不符，未跳过或重复按键");
                return Some(Rejection::SkippedInput);
            }
            return None;
        };
        if !origin.contains(scene)
            || b.settings != policy::ScopeKey::new(settings)
            || !scene.controls.as_ref().is_some_and(|s| b.may_follow(a, s))
        {
            drop(audit);
            bridge::append_log("上次按键结果尚待确认，已阻止重复或无依据的输入");
            return Some(Rejection::PendingEffect);
        }
        // Keep the unresolved press through cancellation or a rejected tool.
        audit.feedback.unexpected();
        None
    }

    pub(in crate::orchestrator::brain) fn after_correction(
        &mut self,
        audit: &mut Audit,
        a: &AgentAction,
    ) {
        if !matches!(a, AgentAction::Click { .. })
            || !audit.batch.as_ref().is_some_and(|(_, b)| b.reassess)
        {
            return;
        }
        let (_, b) = audit.batch.take().expect("observed changed display");
        if b.plan.keys.get(b.done + 1).map(String::as_str)
            == grounding::target_label(a).map(forms::without_id)
        {
            self.panel.done = b.done + 1;
            self.panel.ordered = Some(b.plan);
        }
        self.repair.clear();
        bridge::append_log("已按新画面改为逐步操作，仍需单独核实最终结果");
    }
    pub(in crate::orchestrator) async fn scene_turn(
        &mut self,
        job: &Execution,
        goal: &str,
        scene: &desktop::Scene,
        settings: &Settings,
        spoken: bool,
        remaining: usize,
    ) -> Result<Turn> {
        if !self.broad
            || job.private.load(Ordering::Acquire)
            || !job.scope.unrestricted()
            || job.controller.lock().limited()
            || !settings.enable_ax_tree
        {
            return Ok(Turn::Actor);
        }
        let active = job.audit.lock().batch.is_some();
        let qualified = !policy::positive(goal) || forms::matching::sensitive(goal);
        // Limitations on issuing a burst of keystrokes must not also
        // suppress the read-only check of an actual data handoff.
        let check_link = !active && qualified;
        if check_link && job.prepare_dependency(goal, settings, spoken).await? {
            return Ok(Turn::Refresh);
        }
        let limits = if qualified && !active {
            if job.resumed.is_some()
                || self.panel.attempted
                || self.panel.handoff.is_some()
                || self.panel.ordered.is_some()
                || self.panel.pending_launch.is_some()
                || !settings.adaptive_recovery
                || forms::matching::private_context(goal)
            {
                return Ok(Turn::Actor);
            }
            let audit = job.audit.lock();
            if audit.feedback.effect_in_view()
                || audit.selected.pending()
                || audit.scope_changed
                || audit.pending_review.is_some()
                || audit.transition.is_some()
                || audit.dependency.is_some()
            {
                return Ok(Turn::Actor);
            }
            let Some(owners) = scene
                .controls
                .as_ref()
                .and_then(|s| audit.guide.other_limits(goal, s, &audit.visits))
            else {
                return Ok(Turn::Actor);
            };
            Some(owners)
        } else {
            None
        };
        let mut advanced = false;
        if active {
            let same = job.audit.lock().batch.as_ref().is_some_and(|(origin, b)| {
                origin.contains(scene) && b.settings == policy::ScopeKey::new(settings)
            });
            if !same {
                return job
                    .pause_for_page("原窗口或设置发生变化，已保留按键回执")
                    .map(|_| Turn::Actor);
            }
            let s = scene.controls.as_ref().context("需要核对原控件")?;
            let next = job.audit.lock().advance(s);
            match next {
                Next::Press(a) => return Ok(Turn::Press(a)),
                Next::Read => return Ok(Turn::Refresh),
                Next::Inspect => {
                    return job
                        .pause_for_page("已发出的按键没有收到预期显示，继续时只回读，不会重复点击")
                        .map(|_| Turn::Actor)
                }
                Next::AwaitDecision => return Ok(Turn::Actor),
                Next::Reassess => {
                    let mut audit = job.audit.lock();
                    if let Some((_, b)) = &audit.batch {
                        let sent = &b.plan.keys[..=b.done];
                        bridge::append_log(&format!(
                            "第 {} 步回读有差异 · {}",
                            sent.len(),
                            b.discrepancy(s)
                        ));
                        self.repair=format!("当前阶段已经依次发出 {}，此前 {} 次已回读。最后一次后画面发生了变化，但预测没有命中。原连点计划已撤销。请独立检查实际显示、错误和剩余目标。若已生效就从下一项继续。只允许用本轮 gui_click 操作不同的具名按钮，不能重放、清除或通过键盘绕过。尚未发送的按键建议 {}，只在确认前面已生效且符合原要求后才可采纳。",json!(sent),b.done,json!(&b.plan.keys[b.done+1..]));
                    }
                    audit.feedback.unexpected();
                    self.panel.attempted = true;
                    bridge::append_log("显示与预测不一致，已撤销剩余连点，将当前画面交回模型");
                    return Ok(Turn::Actor);
                }
                Next::Replan => {
                    self.replan(
                        job,
                        "面板布局或显示变化，已取消未发出的操作，依据新画面只处理剩余项。",
                    );
                    return Ok(Turn::Actor);
                }
                Next::Complete => {
                    advanced = true;
                }
            }
        }
        // A serial model fallback can also prove a stage. Do not discard
        // a result just because the intermediate predictions were incomplete.
        if !active {
            if let Some(p) = self
                .panel
                .ordered
                .as_ref()
                .filter(|p| self.panel.done == p.keys.len())
            {
                let mut audit = job.audit.lock();
                if let Some(w) = scene
                    .controls
                    .as_ref()
                    .and_then(|s| audit.guide.for_window(s, &audit.visits))
                    .filter(|w| {
                        !w.display.is_empty()
                            && canonical(&p.expected) == canonical(&w.display)
                            && self.confirmed_display(scene, &p.expected)
                            && audit.display_matches(&p.expected)
                    })
                {
                    let Audit { guide, visits, .. } = &mut *audit;
                    guide.confirm_panel(&w.part, &p.expected, visits);
                    audit.record(format!(
                        "已按顺序逐项执行并核实最终显示值，覆盖原文 {}",
                        w.part
                    ));
                    advanced = true;
                    bridge::append_log("已回读逐步执行的阶段结果，不会返回上一个应用重做");
                }
            }
        }
        if advanced {
            let terminal = {
                let audit = job.audit.lock();
                self.close_stage(&audit)
                    .map(|v| (v, witness::Witness::default()))
                    .or_else(|| {
                        let controls = scene.controls.as_ref().filter(|_| self.needs_review())?;
                        combined_proof(&audit, controls)
                    })
            };
            if let Some((display, proof)) = terminal {
                if !grounding::wants_reply(goal)
                    && self.confirmed_display(scene, &display)
                    && self.review(job, goal, "", &proof, settings, spoken).await?
                {
                    return Ok(Turn::Complete(display));
                }
                self.after_verified_panel();
                return Ok(Turn::Refresh);
            }
        }
        if qualified && limits.is_none() {
            return Ok(Turn::Actor);
        }
        if job.prepare_dependency(goal, settings, spoken).await? {
            return Ok(Turn::Refresh);
        }
        if let Some(link) = self.panel.handoff.take() {
            self.panel.attempted = true;
            match link.plan(job, scene, settings, spoken, remaining).await? {
                binding::Outcome::Started => return Ok(Turn::Refresh),
                binding::Outcome::Ineligible => (),
                binding::Outcome::Rejected(reason) => {
                    job.audit.lock().blocked(Rejection::UnverifiedPlan);
                    self.repair = format!("尚未按键。{reason}。依据前段已核实的只读记录、当前显示与原始目标独立决策，禁止沿用预测。");
                    return Ok(Turn::Refresh);
                }
            }
        }
        if self.panel.attempted || (job.resumed.is_some() && job.audit.lock().feedback.started()) {
            return Ok(Turn::Actor);
        }
        let (stage, initial) = {
            let audit = job.audit.lock();
            (
                audit.guide.pending(&audit.visits).cloned(),
                audit.guide.len() == 0 && !audit.feedback.started(),
            )
        };
        // If the decomposer failed, an unambiguous opening is still a
        // prerequisite. Do not run the actor against the previous app.
        let opening = (initial && job.resumed.is_none() && self.panel.launched.is_none())
            .then(|| flow::Stage::explicit(goal, &flow::hints(goal)))
            .flatten();
        let target = stage.as_ref().or(opening.as_ref()).filter(|w| {
            !qualified
                && job.resumed.is_none()
                && w.requests_open()
                && self.panel.launched.as_ref() != Some(&w.part)
        });
        if let Some(task) = target {
            self.panel.launched = Some(task.part.clone());
            self.panel.pending_launch = Some(task.app.clone());
            let running = bridge::running_native_pid(&task.app);
            if !scene.controls.as_ref().is_some_and(|s| {
                desktop::names_app(s, &task.app) && running.is_none_or(|pid| pid == s.app_pid)
            }) && (running.is_some()
                || bridge::system_app_name(&task.app).is_some_and(|app| planner::app_name(&app)))
            {
                return Ok(Turn::Open(task.app.clone()));
            }
        }
        if let Some(app) = &self.panel.pending_launch {
            if !scene
                .controls
                .as_ref()
                .is_some_and(|s| desktop::names_app(s, app))
            {
                return Ok(Turn::Actor);
            }
            self.panel.pending_launch = None;
        }
        let Some(s) = scene.controls.as_ref() else {
            return Ok(Turn::Actor);
        };
        if self.observed_window.is_none()
            || !planner::app_name(&s.app_name)
            || limits.is_none() && forms::matching::sensitive(goal)
            || visible(s).next().is_none()
        {
            return Ok(Turn::Actor);
        }
        let check = {
            let audit = job.audit.lock();
            audit.guide.for_window(s, &audit.visits)
        };
        let subject = if let Some(stage) = &check {
            stage.part.as_str()
        } else {
            if qualified
                || !initial
                || !goal.to_lowercase().contains(&s.app_name.to_lowercase())
                || goal
                    .split(|c: char| !c.is_ascii_digit())
                    .filter(|v| !v.is_empty())
                    .count()
                    < 2
            {
                return Ok(Turn::Actor);
            }
            goal
        };
        let choices = names(s);
        if !(2..=40).contains(&choices.len()) {
            return Ok(Turn::Actor);
        }
        self.panel.attempted = true;
        if !self.panel.offered.insert(subject.to_owned()) {
            return Ok(Turn::Actor);
        }
        let mut problem = "";
        let mut fallback: Option<Proposal> = None;
        for attempt in 0..2 {
            let fixed = fallback.as_ref().filter(|p| p.missing_displays());
            let mut input = if let Some(p) = fixed {
                json!({"goal":subject, "fixed_keys":p.keys})
            } else {
                json!({"goal":subject,"buttons":choices,"correction":problem})
            };
            if subject != goal {
                input["original"] = json!(goal);
            }
            let plan_request = job.reason(Role::Panel, settings, input, spoken);
            // A completely new proposal must pass the independent scope
            // check again. A display-only completion has frozen keys.
            let result = if let Some((index, owners)) = limits.as_ref().filter(|_| fixed.is_none())
            {
                let scope = json!({"original":goal, "current":index,"check_limits":job.audit.lock().guide.summary()});
                let (result, scope) = tokio::join!(
                    plan_request,
                    job.reason(Role::Limits, settings, scope, spoken)
                );
                job.check()?;
                job.require_surface().await?;
                match scope {
                    Ok(ref v) if same_limits(v, owners) => result,
                    Err(e) if !e.is::<serde_json::Error>() => return Err(e),
                    other => {
                        let reason = match other {
                            Ok(ref v) if v.as_object().is_some_and(|m| m.is_empty()) => {
                                "范围不确定"
                            }
                            Ok(ref v) if v.get("limited_to").is_some_and(Value::is_array) => {
                                let ids =
                                    v["limited_to"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                                if ids.iter().any(|item| item.as_u64() == Some(*index as u64)) {
                                    "归属不同，涉及当前阶段"
                                } else if ids.is_empty() {
                                    "归属不同，未指出受限阶段"
                                } else {
                                    "归属不同，其他阶段未对齐"
                                }
                            }
                            _ => "未能解析",
                        };
                        bridge::append_log(&format!(
                            "未能排除当前阶段的限制，改为逐步核对 · {reason}"
                        ));
                        break;
                    }
                }
            } else {
                let result = plan_request.await;
                job.check()?;
                job.require_surface().await?;
                result
            };
            let plan = match result {
                Ok(v) if v.as_object().is_some_and(|o| o.is_empty()) => break,
                Ok(v) => match fixed {
                    Some(p) => p.complete_displays(v),
                    None => Proposal::from_model(v),
                }
                .map_err(Refusal::Format)
                .and_then(|v| v.candidate(subject, &choices).map_err(Refusal::Candidate)),
                Err(e) if e.is::<serde_json::Error>() => {
                    Err(Refusal::Format("没有收到有效的结构化按键计划"))
                }
                Err(e) => return Err(e),
            };
            let p = match plan {
                Ok(p) => p,
                Err(issue) => {
                    let reason = issue.explanation();
                    bridge::append_log(&format!("按键计划未执行 · {reason}"));
                    problem = reason;
                    if attempt == 0
                        && check.is_some()
                        && issue.may_correct(qualified, limits.is_some())
                    {
                        bridge::append_log("按键尚未发出，依据原始要求重新核对一次计划");
                        continue;
                    }
                    break;
                }
            };
            let len = p.keys.len();
            if let Some(w) = &check {
                match p.check_steps(w, &choices) {
                    Ok(())
                        if len < remaining
                            && job.audit.lock().start_batch(
                                p.clone(),
                                subject.into(),
                                scene,
                                settings,
                            ) =>
                    {
                        if fixed.is_some() {
                            bridge::append_log("已为原按键顺序补齐逐步显示条件，终值再次核实一致");
                        }
                        if limits.is_some() {
                            bridge::append_log("已对照整句独立核对限制范围，仅执行当前阶段");
                        }
                        bridge::append_log(&format!(
                            "模型提供 {len} 个按键和逐步显示条件，已核对原指令与可用按钮"
                        ));
                        return Ok(Turn::Refresh);
                    }
                    Err(reason) if attempt == 0 && !w.display.is_empty() => {
                        bridge::append_log(&format!("按键计划需要复核 · {reason}"));
                        problem = reason;
                        if canonical(&p.expected) == canonical(&w.display) {
                            fallback = Some(p);
                        }
                        continue;
                    }
                    Err(reason) => bridge::append_log(&format!("改为逐步观察 · {reason}")),
                    Ok(()) => bridge::append_log("窗口或剩余步数不满足连续操作条件"),
                }
                if canonical(&p.expected) != canonical(&w.display) {
                    break;
                }
            }
            fallback = Some(p);
            break;
        }
        if let Some(p) = fallback.filter(|_| !qualified) {
            self.panel.ordered = Some(p);
            self.panel.done = 0;
            bridge::append_log("按键建议交给模型逐步核对");
        } else {
            if !problem.is_empty() {
                job.audit.lock().blocked(Rejection::UnverifiedPlan);
                self.repair =
                    format!("未执行的计划未通过校验。{problem}。请重新核对当前控件和原始目标。");
            }
            bridge::append_log("模型未给出可验证的连续操作，继续按当前画面决策");
        }

        Ok(Turn::Refresh)
    }

    pub(in crate::orchestrator) fn replan(&mut self, job: &Execution, reason: &str) {
        let mut audit = job.audit.lock();
        if let Some((_, b)) = audit.batch.take() {
            bridge::append_log(&format!(
                "现场变化 · 已核实 {}/{} 个操作 · 剩余任务交回模型",
                b.done,
                b.plan.keys.len()
            ));
            self.repair = format!("{reason} 已核实的前 {} 个操作不可重放。", b.done);
        }
        self.panel.attempted = true;
        self.panel.discard();
    }

    pub(in crate::orchestrator) async fn dispatch_key(
        &mut self,
        job: &Execution,
        a: &AgentAction,
        goal: &str,
        scene: &desktop::Scene,
        settings: &Settings,
    ) -> Result<bool> {
        let AgentAction::Click { x, y, target } = a else {
            anyhow::bail!("需要可核验的单次按键");
        };
        job.before_effect().await?;
        if scene.ready.elapsed() > Duration::from_millis(300) {
            return Ok(false);
        }
        job.adopt_observation(scene.controls.clone());
        *job.decision_frame.lock() = Some(scene.frame.clone());
        if !desktop::revision::Commit::prepare(job, *x, *y).is_some_and(|c| c.names(target)) {
            self.replan(
                job,
                "按钮已替换或无法唯一定位，未执行这一步。请查看新画面。",
            );
            return Ok(false);
        }
        // The exact decision frame is retained above. The safety probe, if
        // needed, encodes that frame lazily. A plain local button consumes
        // no JPEG and still uses all of the pre-dispatch checks.
        let call = ToolInvocation {
            call_id: String::new(),
            name: "sequence_press".into(),
            arguments_raw: String::new(),
            action: a.clone(),
        };
        let now = Instant::now();
        {
            let mut audit = job.audit.lock();
            let (_, b) = audit.batch.as_mut().context("按键计划已失效")?;
            ensure!(
                b.pending.is_none() && b.plan.keys.get(b.done) == Some(target),
                "按键尚未核实"
            );
            b.pending = Some(now);
        }
        let outcome = job
            .execute_invocation(&call, scene.frame.geometry, &[], None, goal, settings)
            .await;
        job.check()?;
        match outcome {
            Ok((_, _, true, _)) => {
                self.applied(job, goal, a);
                let mut audit = job.audit.lock();
                let (_, b) = audit.batch.as_mut().context("按键计划已失效")?;
                b.input += now.elapsed();
                b.pending = Some(Instant::now());
                Ok(true)
            }
            Err(e)
                if e.is::<doudive_macos_sys::input::StaleClick>()
                    || can_reobserve(&e.to_string()) =>
            {
                self.replan(
                    job,
                    "刚才的操作在输入前被拦截，未点击。依据最新画面重新定位。",
                );
                Ok(false)
            }
            Err(e) => Err(e),
            _ => job
                .pause_for_page("未收到执行回执，保留现场等待核对")
                .map(|_| false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_explicit_launch_blocks_clicks_and_other_targets_until_arrival() {
        let advice = Advice {
            pending_launch: Some("Nimbus".into()),
            ..Default::default()
        };
        let launch = |name: &str| AgentAction::OpenApp {
            app_name: name.to_owned(),
        };
        assert!(advice.permits_before_arrival(&launch("Nimbus")));
        assert!(!advice.permits_before_arrival(&launch("Nimbus II")));
        assert!(!advice.permits_before_arrival(&AgentAction::Click {
            x: 1.,
            y: 1.,
            target: "选择".into()
        }));
    }
    use crate::orchestrator::brain::tests::fixture;
    #[test]
    fn literal_progress_includes_the_first_group_and_every_later_boundary() {
        use Progress::*;
        for (text, actual, next) in [
            ("mix 06 with 881", "06·8", Some(Inside("81"))),
            ("mix 06 with 881", "06·88", Some(Inside("1"))),
            ("mix 06 with 881", "6·88", None),
            ("mix 06 with 881", "06·881", Some(AllEntered)),
            ("mix 06 with 881", "06·88·", None),
            ("mix 06 with 881", "06·8·8", None),
            ("mix 06 with 881", "0", None),
            ("mix 06 with 881", "06X8", None),
            ("量 12、83、129", "12·83·12", Some(Inside("9"))),
            ("量 12、83、129", "12·8·12", None),
            ("量 12、83、129", "83·12", None),
            ("mix 448 with 26", "4", Some(Inside("48"))),
            ("mix 448 with 26", "44", Some(Inside("8"))),
            ("mix 448 with 26", "448", Some(Between)),
            ("mix 448 with 26", "4·48", None),
        ] {
            assert_eq!(progress(text, actual), next, "{actual}");
        }
    }

    #[test]
    fn a_new_position_can_require_the_same_button_but_an_unchanged_screen_never_does() {
        use doudive_kernel::{Action, Evidence};
        let goal = "在 Studio 处理 777 和 83";
        let mut a = Audit::default();
        a.guide = flow::Guide::read(
            json!({"work":[{"part":goal,"app":"Studio","buttons":true,"display":"End"}]}),
            goal,
        )
        .unwrap();
        let mut s = fixture(&[
            ("AXStaticText", "0", ""),
            ("AXButton", "7", ""),
            ("AXButton", "8", ""),
            ("AXButton", "1", ""),
            ("AXButton", "2", ""),
            ("AXButton", "3", ""),
            ("AXButton", "4", ""),
            ("AXButton", "5", ""),
            ("AXButton", "6", ""),
            ("AXButton", "9", ""),
            ("AXButton", "0", ""),
            ("AXButton", "Red", ""),
        ]);
        let advice = Advice::default();
        let key = |y| AgentAction::Click {
            x: 150.,
            y,
            target: "7".into(),
        };
        let hit = key(150.);
        let advance = |a: &mut Audit, s: &mut AxSnapshot, value: &str, status: &str| {
            let n = a.begin_feedback(Action::Press);
            a.end_feedback(n, Evidence::Delivered, None);
            a.committed(&hit, goal);
            s.elements[0].title = value.into();
            s.elements[11].title = status.into();
            a.observe(s, goal);
            a.feedback.observe(Some(s));
        };
        a.observe(&s, goal);
        a.feedback.observe(Some(&s));
        assert!(!advice.advances_again(&a, &s, &hit));
        advance(&mut a, &mut s, "7", "Blue");
        a.blocked(Rejection::SkippedInput);
        assert!(advice.advances_again(&a, &s, &hit));
        assert!(!advice.advances_again(&a, &s, &key(200.)));
        assert!(!advice.advances_again(
            &a,
            &s,
            &AgentAction::DoubleClick {
                x: 150.,
                y: 150.,
                target: "7".into()
            }
        ));
        s.incomplete = true;
        assert!(!advice.advances_again(&a, &s, &hit));
        s.incomplete = false;
        advance(&mut a, &mut s, "7", "Red");
        assert!(!advice.advances_again(&a, &s, &hit));
        advance(&mut a, &mut s, "77", "Red");
        assert!(advice.advances_again(&a, &s, &hit));
        advance(&mut a, &mut s, "777", "Red");
        assert!(!advice.advances_again(&a, &s, &hit));
        assert!(advice.skips_input(&a, &s, &hit));
    }

    #[test]
    fn a_skipped_digit_in_individual_mode_needs_a_fresh_same_stage_reading() {
        use doudive_kernel::{Action, Evidence};
        let goal = "在 Studio 输入 13 和 882";
        let mut a = Audit::default();
        a.guide = flow::Guide::read(
            json!({"work":[{"part":goal,"app":"Studio","buttons":true,"display":"End"}]}),
            goal,
        )
        .unwrap();
        let mut s = fixture(&[
            ("AXStaticText", "13·", ""),
            ("AXButton", "Run", ""),
            ("AXButton", "8", ""),
            ("AXButton", "2", ""),
            ("AXButton", "7", ""),
            ("AXButton", "4", ""),
            ("AXButton", "9", ""),
            ("AXButton", "0", ""),
            ("AXButton", "1", ""),
            ("AXButton", "3", ""),
            ("AXButton", "6", ""),
            ("AXButton", "5", ""),
        ]);
        let advice = Advice::default();
        let key = |target: &str| AgentAction::Click {
            x: 150.,
            y: 200.,
            target: target.to_owned(),
        };
        s.elements[0].title = "0".into();
        a.observe(&s, goal);
        a.feedback.observe(Some(&s));
        let n = a.begin_feedback(Action::Press);
        a.end_feedback(n, Evidence::Delivered, None);
        a.committed(&key("1"), goal);
        s.elements[0].title = "1".into();
        a.observe(&s, goal);
        a.feedback.observe(Some(&s));
        assert!(advice.skips_input(&a, &s, &key("Run")));
        assert!(advice.skips_input(&a, &s, &key("1")));
        assert!(!advice.skips_input(&a, &s, &key("3")));
        let mut note = String::new();
        advice.append_progress(&a, &s, &mut note);
        assert!(note.contains("还缺 1 位") && !note.contains("882"));
        s.elements[0].title = "13".into();
        a.observe(&s, goal);
        a.feedback.observe(Some(&s));
        assert!(advice.skips_input(&a, &s, &key("8")));
        assert!(!advice.skips_input(&a, &s, &key("Run")));
        s.elements[0].title = "13·".into();
        a.observe(&s, goal);
        a.feedback.observe(Some(&s));
        assert!(!advice.skips_input(&a, &s, &key("Run")));
        let n = a.begin_feedback(Action::Press);
        a.end_feedback(n, Evidence::Delivered, None);
        a.committed(&key("8"), goal);
        s.elements[0].title = "13·8".into();
        a.observe(&s, goal);
        a.feedback.observe(Some(&s));
        assert!(advice.skips_input(&a, &s, &key("Run")));
        assert!(advice.skips_input(&a, &s, &key("2")));
        let mut note = String::new();
        advice.append_progress(&a, &s, &mut note);
        assert!(note.contains("开头 3 位") && !note.contains("13·8") && !note.contains("882"));
        assert!(!advice.skips_input(&a, &s, &key("e3 8")));
        assert!(advice.skips_input(
            &a,
            &s,
            &AgentAction::DoubleClick {
                x: 150.,
                y: 200.,
                target: "8".into()
            }
        ));
        s.app_name = "Layout".into();
        assert!(!advice.skips_input(&a, &s, &key("Run")));
        note.clear();
        advice.append_progress(&a, &s, &mut note);
        assert!(note.is_empty());
        s.app_name = "Studio".into();
        s.elements[0].title = "13·882".into();
        a.observe(&s, goal);
        assert!(!advice.skips_input(&a, &s, &key("Run")));
        s.elements[0].title = "13·8".into();
        s.elements[2].occluded = true;
        a.observe(&s, goal);
        assert!(!advice.skips_input(&a, &s, &key("Run")));
    }
    fn screen(value: &str) -> AxSnapshot {
        fixture(&[
            ("AXStaticText", value, ""),
            ("AXButton", "羽", ""),
            ("AXButton", "松", ""),
        ])
    }
    #[test]
    fn repairable_structure_is_distinct_from_a_forbidden_action_or_unresolved_scope() {
        let invalid =
            Proposal::from_model(json!({"keys":["north"],"expected":42,"private":"secret-data"}))
                .err()
                .unwrap();
        assert!(!invalid.contains("secret-data"));
        let structural = Refusal::Format(invalid);
        assert!(structural.may_correct(true, true));
        assert!(!structural.may_correct(true, false));
        assert!(structural.may_correct(false, false));
        let mismatch = Refusal::Candidate("mismatch");
        assert!(!mismatch.may_correct(true, true));
        assert!(!mismatch.may_correct(true, false));
        let map = Proposal::from_model(
            json!({"keys":["north","run"],"glyphs":{"north":"232"},"expected":"good"}),
        )
        .err()
        .unwrap();
        assert!(map.contains("显示字符"));
        assert!(!map.contains("232"));
    }
    #[test]
    fn limits_on_future_work_require_the_same_independent_check() {
        let visits = witness::Visits::default();
        let here = screen("Ready");
        let proposal = |lead: &str, next: &str| {
            let goal = format!("{lead}。{next}");
            let guide = flow::Guide::read(
                json!({"work":[
                    {"part":lead,"app":"Studio","buttons":true,"display":"Light"},
                    {"part":next,"app":"Atlas"}
                ]}),
                &goal,
            )
            .unwrap();
            guide.other_limits(&goal, &here, &visits)
        };
        let lead = "先在 Studio 按羽和松";
        let tail = "再去 Atlas 查看摘要，不要提交";
        assert_eq!(proposal(lead, tail), Some((1, vec![2])));
        for (a, b) in [
            ("别在 Studio 按羽和松", tail),
            ("在 Studio 提交记录", tail),
            (lead, "再到 Atlas 登录，不要继续"),
            (lead, "不要打开 Atlas，改用 Studio"),
            (lead, "如果能打开 Atlas 就别动"),
            (lead, "回 Atlas 查看摘要"),
        ] {
            assert_eq!(proposal(a, b), None, "{a} {b}");
        }
    }

    #[test]
    fn qualifications_need_separate_attribution_and_all_earlier_receipts() {
        let mut prior = fixture(&[("AXStaticText", "Morning", "")]);
        prior.app_name = "Atlas".into();
        prior.app_pid += 1;
        let mut here = screen("Ready");
        let make = |lead: &str, tail: &str| {
            let goal = format!("{lead}。{tail}");
            let guide = flow::Guide::read(
                json!({"work":[
                    {"part":lead,"app":"Atlas","content":true},
                    {"part":tail,"app":"Studio","buttons":true,"display":"Dawn"}
                ]}),
                &goal,
            )
            .unwrap();
            (goal, guide)
        };
        let lead = "在 Atlas 查看图层，不要调整顺序";
        let tail = "在 Studio 按羽和松";
        let (goal, guide) = make(lead, tail);
        let mut visits = witness::Visits::default();
        assert!(guide.other_limits(&goal, &here, &visits).is_none());
        visits.leave_reading(&prior, "Atlas", &["Morning".into()]);
        let (current, owners) = guide.other_limits(&goal, &here, &visits).unwrap();
        assert_eq!(current, 2);
        assert_eq!(owners, [1]);
        let (observe, observe_plan) = make("去 Atlas 确认当前图层", tail);
        assert!(observe_plan
            .other_limits(&observe, &here, &witness::Visits::default())
            .is_none());
        assert_eq!(
            observe_plan.other_limits(&observe, &here, &visits),
            Some((2, vec![1]))
        );
        assert!(guide.other_limits(&goal, &prior, &visits).is_none());
        for (g, w) in [
            make("如果能看到 Atlas 就读出文字", tail),
            make("在 Atlas 读一下 Studio 的介绍，别动它", tail),
            make(lead, "在 Studio 不要按羽和松"),
            make("在 Atlas 阅读图层", tail),
            make("在 Atlas 确认删除图层", tail),
            make(lead, "在 Studio 确认选择"),
            make("在 Atlas 确认登录身份", tail),
        ] {
            assert!(w.other_limits(&g, &here, &visits).is_none());
        }
        here.incomplete = true;
        assert!(guide.other_limits(&goal, &here, &visits).is_none());
        assert!(same_limits(&json!({"limited_to":[1]}), &owners));
        assert!(!same_limits(&json!({"limited_to":[]}), &[]));
        for invalid in [
            json!({}),
            json!(true),
            json!({"limited_to":[]}),
            json!({"limited_to":["1"]}),
            json!({"limited_to":[2]}),
            json!({"limited_to":[1,1]}),
            json!({"limited_to":[1],"keys":["羽"]}),
        ] {
            assert!(!same_limits(&invalid, &owners));
        }
    }

    #[test]
    fn only_a_current_final_value_can_go_to_review_alongside_historical_quotes() {
        let mut a = Audit::default();
        let mut earlier = fixture(&[("AXStaticText", "morning", "")]);
        earlier.app_name = "Atlas".into();
        earlier.app_pid += 1;
        let goal = "Read Atlas, then press Studio";
        a.guide = flow::Guide::read(
            json!({"work":[
                {"part":"Read Atlas","app":"Atlas","content":true},
                {"part":"then press Studio","app":"Studio","buttons":true,"display":"Dawn"}
            ]}),
            goal,
        )
        .unwrap();
        a.visits
            .leave_reading(&earlier, "Atlas", &["morning".into()]);
        let current = screen("Dawn");
        assert!(combined_proof(&a, &current).is_none());
        a.guide
            .confirm_panel("then press Studio", "Dawn", &a.visits);
        assert!(combined_proof(&a, &current).is_none());
        a.witnessed("Dawn");
        let (actual, proof) = combined_proof(&a, &current).unwrap();
        assert_eq!(actual, "Dawn");
        assert_eq!(proof.labels(), &["Dawn"]);
        assert!(a.guide.final_display().is_none());
        assert!(combined_proof(&a, &screen("Dawn rose")).is_none());
        let mut locked = current.clone();
        locked.elements[0].occluded = true;
        assert!(combined_proof(&a, &locked).is_none());
        a.visits.revisit(&earlier);
        assert!(combined_proof(&a, &current).is_none());
    }
    fn sample() -> Batch {
        let mut state = Batch {
            plan: Proposal {
                keys: vec!["羽".into(), "羽".into(), "松".into()],
                after: vec!["青".into(), "云".into(), "岚".into()],
                expected: "岚".into(),
            },
            part: "在方格中依次按羽、羽、松".into(),
            settings: policy::ScopeKey::new(&Settings::default()),
            salt: RandomState::new(),
            previous: HashSet::new(),
            done: 0,
            pending: None,
            reassess: false,
            started: Instant::now(),
            input: Duration::ZERO,
            motion: Duration::ZERO,
            validation: Duration::ZERO,
            read: Default::default(),
            press: Duration::ZERO,
        };
        state.previous = state.display(&screen("起始"));
        state
    }
    #[test]
    fn a_finished_fallback_must_not_start_a_second_plan() {
        let mut m = screen::Monitor::default();
        let mut a = Audit::default();
        assert!(m.close_stage(&a).is_none());
        assert!(!m.panel.attempted);
        let b = sample();
        a.guide = flow::Guide::read(
            json!({"work":[
                {"part":b.part,"app":"方格","buttons":true,"display":"岚"}
            ]}),
            &b.part,
        )
        .unwrap();
        assert!(a.guide.final_display().is_none());
        m.panel.done = b.plan.keys.len();
        m.panel.ordered = Some(b.plan.clone());
        a.guide.confirm(&b.part);
        assert_eq!(m.close_stage(&a).as_deref(), Some("岚"));
        assert!(m.panel.attempted && m.panel.ordered.is_none() && m.panel.confirmed(&a));
        let mut after = screen("岚");
        assert!(matches_final(&after, "岚"));
        after.elements[0].occluded = true;
        assert!(!matches_final(&after, "岚"));
        assert!(!matches_final(&screen("另一个结果"), "岚"));
        assert!(!matches_final(&fixture(&[("AXTextField", "岚", "")]), "岚"));
    }
    #[test]
    fn verifying_an_intermediate_stage_keeps_the_unresolved_stage() {
        let mut m = screen::Monitor::default();
        m.panel.attempted = true;
        let mut a = Audit::default();
        let b = sample();
        let next = "再打开素描并观察图层";
        a.guide = flow::Guide::read(
            json!({"work":[
                {"part":b.part,"app":"方格","buttons":true,"display":"岚"},
                {"part":next,"app":"素描"}
            ]}),
            &format!("{}，{next}", b.part),
        )
        .unwrap();
        a.guide.confirm(&b.part);
        assert!(m.close_stage(&a).is_none());
        assert!(!m.panel.attempted);
        assert_eq!(a.guide.first().unwrap().part, next);
    }
    #[test]
    fn repeated_controls_require_each_new_display_and_waiting_never_replays() {
        let mut b = sample();
        let stage = flow::Stage {
            app: "方格".into(),
            part: b.part.clone(),
            display: "岚".into(),
            buttons: true,
            content: false,
            revision: false,
        };
        assert!(b.plan.check_steps(&stage, &["羽", "松"]).is_ok());
        assert!(matches!(b.next(&screen("起始")), Next::Press(_)));
        b.pending = Some(Instant::now());
        assert!(matches!(b.next(&screen("起始")), Next::Read));
        b.pending = Some(Instant::now() - Duration::from_secs(3));
        assert!(matches!(b.next(&screen("起始")), Next::Inspect));
        assert_eq!(b.done, 0);
        assert!(
            matches!(b.next(&screen("青")),Next::Press(AgentAction::Click{target,..}) if target=="羽")
        );
        b.pending = Some(Instant::now());
        assert!(matches!(b.next(&screen("青")), Next::Read));
        assert!(
            matches!(b.next(&screen("云")),Next::Press(AgentAction::Click{target,..}) if target=="松")
        );
        b.pending = Some(Instant::now());
        assert!(matches!(b.next(&screen("岚")), Next::Complete));
        assert_eq!(b.done, 3);
    }
    #[test]
    fn unexpected_effect_requires_a_fresh_decision_and_cannot_replay() {
        let mut b = sample();
        let delayed = Instant::now() - Duration::from_secs(2);
        b.pending = Some(delayed);
        let mut changed = screen("异常");
        changed.incomplete = true;
        assert!(matches!(b.next(&changed), Next::Inspect));
        changed.incomplete = false;
        assert!(matches!(b.next(&changed), Next::Reassess));
        assert!(matches!(b.next(&changed), Next::AwaitDecision));
        assert_eq!(b.done, 0);
        let press = |y, target: &str| AgentAction::Click {
            x: 150.,
            y,
            target: target.into(),
        };
        assert!(!b.may_follow(&press(150., "羽"), &changed));
        assert!(!b.may_follow(&press(150., "松"), &changed));
        assert!(!b.may_follow(&press(200., "松"), &screen("起始")));
        assert!(!b.may_follow(
            &AgentAction::Hotkey {
                keys: "a".into(),
                description: String::new()
            },
            &changed
        ));
        assert!(b.may_follow(&press(200., "松"), &changed));
        assert!(b.may_follow(&press(200., "e3 松"), &changed));
        assert!(!b.may_follow(&press(200., "e524 松"), &changed));
        assert!(!b.may_follow(&press(150., "e2 羽"), &changed));
        // Even a late match may not silently restart the old sequence.
        assert!(matches!(b.next(&screen("青")), Next::Replan));
        assert_eq!(b.done, 1);
    }
    #[test]
    fn relabelled_and_reordered_controls_follow_the_current_view() {
        // The supplied prediction is data. Change the names, order, AX
        // ids and encoding independently of the host between observations.
        let marks = ["☆", "●", "→", "▽", "◇"];
        for i in 0..26 {
            let suffix = char::from(b'a' + i as u8);
            let labels = ["K", "M", "R"].map(|prefix| format!("{prefix}{suffix}"));
            let [a, b, end] = labels.each_ref().map(String::as_str);
            let (x, y) = (marks[i % marks.len()], marks[(i + 1) % marks.len()]);
            let steps = [a, b, a, end];
            let stage = flow::Stage {
                part: steps.join(" / "),
                app: format!("Studio{suffix}"),
                display: "OK".into(),
                buttons: true,
                content: false,
                revision: false,
            };
            let mut batch = sample();
            batch.part = stage.part.clone();
            batch.plan = serde_json::from_value(json!({
                "keys": steps, "glyphs": {(a):x, (b):y}, "expected":"OK"
            }))
            .unwrap();
            let mut order = [a, b, end];
            let displays = [
                "idle".to_owned(),
                x.to_owned(),
                format!("{x}{y}"),
                format!("{x}{y}{x}"),
                "OK".to_owned(),
            ];
            for (n, value) in displays.iter().enumerate() {
                order.rotate_left(1 + i % 2);
                let mut s = fixture(&[
                    ("AXStaticText", value, ""),
                    ("AXButton", order[0], ""),
                    ("AXButton", order[1], ""),
                    ("AXButton", order[2], ""),
                ]);
                s.app_name.clone_from(&stage.app);
                if n == 0 {
                    let available = names(&s);
                    batch
                        .plan
                        .clone()
                        .candidate(&stage.part, &available)
                        .unwrap();
                    batch.plan.check_steps(&stage, &available).unwrap();
                    batch.previous = batch.display(&s);
                }
                if let Some(next) = steps.get(n) {
                    let expected = s.elements.iter().find(|e| e.title == *next).unwrap();
                    assert!(
                        matches!(batch.next(&s), Next::Press(AgentAction::Click{x,y,target})
                        if target == *next && expected.covers(x,y))
                    );
                    batch.pending = Some(Instant::now());
                    assert!(matches!(batch.next(&s), Next::Read));
                } else {
                    assert!(matches!(batch.next(&s), Next::Complete));
                }
                assert_eq!(batch.done, n);
            }
        }
    }
    #[test]
    fn a_matching_prefix_is_not_proof_if_the_symbol_or_the_surface_differs() {
        let mut b = sample();
        b.plan = serde_json::from_value(json!({
            "keys":["3","羽","松"],"glyphs":{"羽":"△"},"expected":"岚"
        }))
        .unwrap();
        b.done = 1;
        b.previous = b.display(&screen("3"));
        b.pending = Some(Instant::now() - Duration::from_secs(2));
        let wrong = screen("3▽");
        assert!(matches!(b.next(&wrong), Next::Reassess));
        assert_eq!(b.done, 1);
        assert!(!b.discrepancy(&wrong).contains('3'));
        for role in ["AXMenuItem", "AXOption", "AXComboBox"] {
            let overlay = fixture(&[("AXStaticText", "3△", ""), (role, "松", "")]);
            assert!(!matches_final(&overlay, "3△"), "{role}");
            assert!(matches!(b.next(&overlay), Next::Inspect));
            assert_eq!(b.done, 1);
        }
        // Even if the correct prefix appears later, the plan was revoked.
        assert!(matches!(b.next(&screen("3△")), Next::Replan));
        assert_eq!(b.done, 2);
    }
    #[test]
    fn a_changed_or_ambiguous_panel_invalidates_the_unissued_suffix() {
        let mut b = sample();
        let mut s = screen("起始");
        s.elements.push(s.elements[1].clone());
        assert!(matches!(b.next(&s), Next::Replan));
        assert!(matches!(b.next(&screen("青")), Next::Replan));
        let mut changed = screen("青");
        changed.elements[2].title = "陌生按钮".into();
        b.pending = Some(Instant::now());
        assert!(matches!(b.next(&changed), Next::Replan));
        assert_eq!(b.done, 1);
    }
    #[test]
    fn a_missing_readback_plan_can_only_be_completed_for_the_same_keys_and_end_value() {
        let base: Proposal =
            serde_json::from_value(json!({"keys":["8","4","Up","6","Result"],"expected":"90"}))
                .unwrap();
        let map = json!({"glyphs":{"Up":"↑"},"expected":"90"});
        let fixed = base.complete_displays(map.clone()).unwrap();
        assert_eq!(fixed.keys, base.keys);
        assert_eq!(fixed.after, ["8", "84", "84↑", "84↑6", "90"]);
        assert_eq!(fixed.expected, base.expected);
        assert!(!fixed.missing_displays());
        assert!(fixed.complete_displays(map.clone()).is_err());
        for bad in [
            json!({"glyphs":{"Up":"↑"},"expected":"91"}),
            json!({"keys":["8","6"],"glyphs":{"Up":"↑"},"expected":"90"}),
            json!({"glyphs":{"Up":"↑","Other":"↗"},"expected":"90"}),
            json!({"glyphs":{"Up":"3"},"expected":"90"}),
            json!({"glyphs":{},"expected":"90"}),
            json!({"after":["8","90"],"expected":"90"}),
        ] {
            assert!(base.complete_displays(bad).is_err());
        }
        let mut omitted = base.clone();
        omitted.keys.pop();
        assert!(!omitted.missing_displays());
        assert!(omitted.complete_displays(map).is_err());
    }
    #[test]
    fn predictions_require_agreement_and_cannot_add_or_reorder_input() {
        let buttons = ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "叠", "出"];
        let stage = flow::Stage {
            app: "仪表".into(),
            part: "仪表上用 55 和 6 计算".into(),
            buttons: true,
            content: false,
            revision: false,
            display: "1100".into(),
        };
        let mut p = Proposal {
            keys: ["5", "5", "叠", "6", "出"].map(String::from).to_vec(),
            after: ["5", "55", "55+", "55+6", "1,100"]
                .map(String::from)
                .to_vec(),
            expected: "1,100".into(),
        };
        assert!(p.clone().candidate(&stage.part, &buttons).is_ok());
        assert!(p.check_steps(&stage, &buttons).is_ok());
        let mut moved = p.clone();
        moved.keys.swap(1, 2);
        moved.after = ["5", "5+", "5+5", "5+56", "1,100"]
            .map(String::from)
            .to_vec();
        assert!(moved.clone().candidate(&stage.part, &buttons).is_err());
        assert!(moved.check_steps(&stage, &buttons).is_err());
        moved.keys = p.keys.clone();
        assert!(moved.check_steps(&stage, &buttons).is_err());
        p.after[1] = "56".into();
        assert!(p.check_steps(&stage, &buttons).is_err());
        p.keys[1] = "6".into();
        assert!(p.candidate(&stage.part, &buttons).is_err());
        assert_ne!(canonical("1,20"), canonical("120"));
        assert_ne!(canonical("一 字"), canonical("一字"));
    }
}
