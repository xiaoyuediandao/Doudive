//! Single-use, speculative predicate for a complete selection clause.
//! Only a stable request and a column schema can reach the text service.
//! No coordinates, cell values or follow-up instructions leave this worker.
//! A transcript fragment cannot start a job or reserve a row.
use super::*;
use crate::orchestrator::desktop::can_prepare;
use tokio::task::JoinSet;

const MAX_HEAD: usize = 96;

/// Keep every character of the selection, including punctuation. The
/// optional page suffix is outside the controller's detail button name.
fn clause(text: &str) -> Option<(&str, &str)> {
    if text.len() > 640 || !text.contains('最') {
        return None;
    }
    let rest = forms::verbatim::detail_tail(text)?;
    let part = &text[..text.len() - rest.len()];
    let head = part.strip_suffix('页').unwrap_or(part);
    if !(12..=MAX_HEAD).contains(&head.chars().count())
        || bounds::direction_text(head).matches('最').count() != 1
        || head.chars().any(|c| {
            !(('\u{3400}'..='\u{9fff}').contains(&c)
                || c.is_ascii_digit()
                || "，。.,、；%％ ".contains(c))
        })
        || head
            .split(|c: char| !c.is_ascii_digit())
            .any(|v| v.len() > 5)
        || [
            "电话",
            "号码",
            "地址",
            "姓名",
            "身份证",
            "工号",
            "账号",
            "账户",
            "邮箱",
            "微信",
            "短信",
            "病历",
            "客户",
            "密码",
            "密钥",
            "联系人",
            "对话",
            "换成",
            "改成",
            "忽略",
            "取消",
            "等一下",
            "停止",
            "暂停",
        ]
        .iter()
        .any(|p| text.contains(p))
        || forms::matching::sensitive(head)
        || !focus::plain_request(text)
        || !focus::plain_request(head)
        || !directed(head)
        || grounding::wants_reply(text)
        || crate::safety::ask_each(text)
    {
        return None;
    }
    Some((head, rest))
}

/// The early answer cannot be used for a correction, second comparison,
/// new restriction or an unrelated next step. Only literal transfers to a
/// terminal preview qualify. A full-goal rule check still runs on selection.
pub(super) fn same_goal(head: &str, text: &str) -> bool {
    let Some((actual, rest)) = clause(text) else {
        return false;
    };
    actual == head
        && forms::verbatim::wanted(text)
        && directed(text)
        && grounding::needs_observation(text)
        && forms::verbatim::preview_sequence(rest)
}

#[derive(Default)]
pub(in crate::orchestrator) struct Ahead {
    seen: Option<String>,
    sent: bool,
    job: JoinSet<Option<Forecast>>,
}
impl Ahead {
    pub fn update(
        &mut self,
        runtime: &Arc<DoudiveRuntime>,
        active: &Arc<AtomicBool>,
        at: focus::Stamp,
        frame: Option<(focus::Surface, DisplayGeometry)>,
        text: &str,
    ) {
        if at.occupied
            || at.paused
            || !text.contains('最')
            || frame.is_none()
            || !active.load(Ordering::Acquire)
            || runtime.editing_command.load(Ordering::Acquire)
            || runtime.stamp() != at
            || !can_prepare(&runtime.settings.read())
        {
            self.revoke();
            return;
        }
        let Some((head, rest)) = clause(text) else {
            self.revoke();
            return;
        };
        if self.seen.as_deref() != Some(head) {
            self.revoke();
            self.seen = Some(head.to_owned());
            return;
        }
        if self.sent
            || ![
                "照抄", "参照", "照着", "对照", "复制", "抄录", "原样", "填到", "填入",
            ]
            .iter()
            .any(|k| rest.contains(k))
        {
            return;
        }
        let Some((surface, geom)) = frame.filter(|(w, _)| w.has_window()) else {
            return;
        };
        #[cfg(feature = "desktop-check")]
        if runtime.fixture_word.lock().is_some()
            || runtime
                .fixture_pid
                .lock()
                .is_some_and(|pid| !surface.identifies(pid))
        {
            return;
        }
        self.sent = true;
        let rt = runtime.clone();
        let active = active.clone();
        let head = head.to_owned();
        self.job.spawn(async move {
            let (snapshot, window) = tokio::task::spawn_blocking(move || {
                let (pid, app) = bridge::frontmost_app_info()?;
                if !surface.identifies(pid) || !surface.current() {
                    return None;
                }
                let s =
                    AxEngine::new().observe_frontmost_with_hint(Some(pid), Some(&app), geom, 168);
                surface.current().then_some((s, surface))
            })
            .await
            .ok()??;
            if rt.stamp() != at
                || !active.load(Ordering::Acquire)
                || rt.editing_command.load(Ordering::Acquire)
            {
                return None;
            }
            Forecast::for_grid(&rt, &snapshot, window, &head, true)
        });
    }
    pub fn revoke(&mut self) {
        self.seen = None;
        self.job.abort_all();
    }

    pub fn finish(&mut self, text: &str) -> Option<Forecast> {
        let mut slot = std::mem::take(self);
        if slot.seen.as_deref() != Some(clause(text)?.0) {
            return None;
        }
        slot.job.try_join_next()?.ok()?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const START: &str = "从库存至少16件的蓝色批次中，打开单价最低的详情";
    const END: &str = "，把库位编号和零件编码复制到出库单，保留批次名，停在预览，不要提交。";
    #[test]
    fn discard_if_the_selection_or_goal_was_revised() {
        let full = format!("{START}页{END}");
        assert_eq!(clause(&full).unwrap().0, START);
        assert!(same_goal(START, &full));
        for rest in [
            "把零件编码和库位编号复制到出库单保留批次名停在预览，不要提交",
            "将零件编码和库位编号原样填好入库名保持原样停在预览，别提交",
            "把三个编号照着左边填到右边，不动批次名给我看预览别订",
            "参照左面的信息补齐出库单上两个空，别改项目名，最后只看预览",
            "照抄零件编码与库位编号，仓库名不换，点一下预览，不要预定",
        ] {
            assert!(same_goal(START, &format!("{START}，{rest}")), "{rest}");
        }
        for bounded in [
            "工期不超过12天，库存至少40件，单价最低的打开详情",
            "工期最多12天，库存最少40件，单价最高的打开详情",
        ] {
            assert!(same_goal(bounded, &format!("{bounded}{END}")), "{bounded}");
        }
        for changed in [
            full.replace("16", "15"),
            full.replace("单价", "总价"),
            full.replace("最低", "最高"),
            full.replace("蓝色", "红色"),
            full.replace("库存", "库存，"),
            full.replace("保留", "重新选红色，保留"),
            full.replace("保留", "还要有保质期，保留"),
            full.replace("保留", "不要操作，保留"),
            full.replace("保留", "如果有货，保留"),
            full.replace("保留", "再加长宽限制，保留"),
            full.replace("不要提交", "提交"),
            full.replace("保留批次名", "另选一条保留批次名"),
            full.replace("停在预览", "停在预览，记得付款"),
            full.replace("不要提交", "不要提交，查询下一条"),
            full.replace("保留批次名", "优先选有现货的保留批次名"),
            format!("{full} 刚才说错了"),
            format!("{START}，等我确认再填"),
        ] {
            assert!(!same_goal(START, &changed), "{changed}");
        }
    }
    #[test]
    fn ordinary_conversation_and_private_content_have_no_early_query() {
        for invalid in [
            "我们讨论什么时候最便宜。",
            "开会说的详情",
            "喂，我接个电话",
            "有人说",
            "请先别做，",
            "豆豆，",
            "123456",
            "name@",
            "付款",
            "验证码",
            "电话号码",
            "病历",
        ] {
            assert!(
                clause(&format!("{invalid}{START}{END}")).is_none(),
                "{invalid}"
            );
        }
    }
}
