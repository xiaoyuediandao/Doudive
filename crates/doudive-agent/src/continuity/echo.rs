//! A renderer can detach its editor while handling the last key. The
//! original event may have worked. Only read. Never submit from here.
use super::*;

fn unique_search(s: &AxSnapshot, semantic: impl Fn(&str) -> bool) -> Option<&ReadableElement> {
    if s.incomplete
        || s.app_pid <= 0
        || s.web.is_some()
        || s.document.is_some()
        || brain::handoff(s)
    {
        return None;
    }
    let mut visible = s
        .elements
        .iter()
        .filter(|e| e.is_text_editor() && !e.occluded && semantic(&e.id));
    let e = visible.next()?;
    (visible.next().is_none() && e.enabled && e.value != "[secure]").then_some(e)
}

fn intent<'a>(a: &'a AgentAction, field: &ReadableElement) -> Option<&'a str> {
    let content = match a {
        AgentAction::Fill {
            x,
            y,
            replace,
            content,
            ..
        } if field.covers(*x, *y) && (*replace || field.value.is_empty()) => content,
        AgentAction::TypeText {
            content,
            submit: false,
        } if field.focused && field.value.is_empty() => content,
        _ => return None,
    };
    (!content.is_empty()
        && content != &field.value
        && content.len() <= 256
        && !content.chars().any(char::is_control)
        && !brain::sensitive(content))
    .then_some(content)
}

fn exact(old: &ReadableElement, new: &ReadableElement, expected: &str) -> bool {
    new.focused
        && new.value == expected
        && new.role == old.role
        && new.title == old.title
        && new.cx.abs_diff(old.cx) <= 6
        && new.cy.abs_diff(old.cy) <= 6
}

impl Execution {
    pub(in crate::orchestrator) async fn verify_posted_text(
        &self,
        action: &AgentAction,
        geom: DisplayGeometry,
        issued: Instant,
    ) -> std::result::Result<(), &'static str> {
        let surface = self.active_task.lock().surface.clone();
        let Some(surface) = surface else {
            return Err("未保留原窗口");
        };
        let Some((pid, field)) = self.observation.lock().as_ref().and_then(|s| {
            Some((
                s.app_pid,
                unique_search(s, |id| self.ax.native_search(id))?.clone(),
            ))
        }) else {
            return Err("原观察缺少唯一可核对的原生搜索框");
        };
        let Some(text) = intent(action, &field) else {
            return Err("不是可独立核对的无提交整框输入");
        };
        let ledger = self.watch.text_ledger();
        if !ledger.unresolved(pid, text) || !surface.identifies(pid) {
            return Err("投递记录与原窗口不一致");
        }
        let cancelled = || {
            self.token.load(Ordering::Acquire)
                || self.private.load(Ordering::Acquire)
                || self.interrupt.readback_interrupted_since(issued)
                || self.feed.speaking()
        };
        let mut issue = "原窗口还不可用";
        let deadline = Instant::now() + Duration::from_millis(120);
        for delay in [35, 75] {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(delay).min(remaining)).await;
            if cancelled() {
                return Err("用户接管、任务状态或实际窗口已变化");
            }
            if !self.watch.foreground(self.interrupt.clone()).await {
                continue;
            }
            let reader = self.ax.isolated_read();
            let original = surface.clone();
            let Ok(Some((ax, view))) = tokio::task::spawn_blocking(move || {
                if !original.current() {
                    return None;
                }
                let fresh = reader.retry_frontmost_with_hint(Some(pid), None, geom, 168);
                (fresh.app_pid == pid && original.current()).then_some((reader, fresh))
            })
            .await
            else {
                continue;
            };
            let Some(new) = unique_search(&view, |id| ax.native_search(id)) else {
                issue = "未重新读到唯一的搜索框";
                continue;
            };
            if !exact(&field, new, text) {
                issue = if !new.focused {
                    "搜索框已失去焦点"
                } else if new.value != text {
                    "当前完整值未匹配"
                } else {
                    "搜索框的名称、角色或位置有变化"
                };
                continue;
            }
            if !cancelled() && ledger.confirm_observed(pid, text) {
                return Ok(());
            }
            return Err("投递状态或窗口在核对期间发生变化");
        }
        Err(issue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rechecking_a_query_requires_one_real_focused_field_and_exact_content() {
        let mut s: AxSnapshot = serde_json::from_value(serde_json::json!({
            "app_name":"Window","app_pid":98,"elapsed_ms":1.,
            "elements":[{"id":"e1","role":"AXTextField","title":"Find","focused":true,
                "value":"","cx":50,"cy":80,"x1":1,"x2":100,"y1":70,"y2":90}]
        }))
        .unwrap();
        let old = unique_search(&s, |_| true).unwrap().clone();
        let type_word = |submit| AgentAction::TypeText {
            content: "cloud".into(),
            submit,
        };
        assert_eq!(intent(&type_word(false), &old), Some("cloud"));
        assert!(intent(&type_word(true), &old).is_none());
        let fill = |replace, x| AgentAction::Fill {
            x,
            y: 80.,
            target: "Find".into(),
            replace,
            content: "cloud".into(),
        };
        assert_eq!(intent(&fill(false, 50.), &old), Some("cloud"));
        assert!(intent(&fill(false, 120.), &old).is_none());
        let mut occupied = old.clone();
        occupied.value = "prefix".into();
        assert!(intent(&fill(false, 50.), &occupied).is_none());
        assert_eq!(intent(&fill(true, 50.), &occupied), Some("cloud"));
        assert!(unique_search(&s, |_| false).is_none());
        s.elements[0].value = "cloud".into();
        let new = &mut s.elements[0];
        assert!(exact(&old, new, "cloud"));
        assert!(intent(&type_word(false), new).is_none());
        assert!(!exact(&old, new, "clou"));
        new.focused = false;
        assert!(!exact(&old, new, "cloud"));
        new.focused = true;
        new.cx += 14;
        assert!(!exact(&old, new, "cloud"));
        s.incomplete = true;
        assert!(unique_search(&s, |_| true).is_none());
        s.incomplete = false;
        s.elements.push(old);
        assert!(unique_search(&s, |_| true).is_none());
    }
}
