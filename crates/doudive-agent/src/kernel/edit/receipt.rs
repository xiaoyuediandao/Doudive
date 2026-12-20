//! Only confirmed local edits may become receipts. No editor text,
//! file paths, or element ids are sent to the reviewer. It can see
//! matches from the request and independently established expectations.
use super::*;
use std::hash::{BuildHasher, RandomState};
use std::ops::Range;

pub(super) struct Revision {
    salt: RandomState,
    task: u64,
    state: u64,
    line: usize,
    lines: usize,
    old: Option<Range<usize>>,
    order: Option<comparison::Order>,
    change: Range<usize>,
}

// No inferred synonyms or token prefixes. Only strings already present
// in the request may describe context. An old or new number must not
// masquerade as part of some other identifier.
pub(super) fn from_request(goal: &str, part: &str) -> Option<Range<usize>> {
    if part.is_empty()
        || part.chars().count() > 64
        || part.trim() != part
        || part
            .chars()
            .any(|c| !c.is_alphanumeric() && !" -_.".contains(c))
    {
        return None;
    }
    let edge = |c: char| c.is_ascii_alphanumeric() || ".-_".contains(c);
    goal.match_indices(part).find_map(|(i, _)| {
        let end = i + part.len();
        let embedded = (part.starts_with(edge) && goal[..i].ends_with(edge))
            || (part.ends_with(edge) && goal[end..].starts_with(edge));
        (!embedded).then_some(i..end)
    })
}

impl Revision {
    pub(super) fn new(goal: &str, before: &str, after: &str) -> Option<Self> {
        let (start, old_end, end) = doudive_macos_sys::ax::local_change(before, after)?;
        let salt = RandomState::new();
        let line = before[..start].matches('\n').count() + 1;
        let old = from_request(goal, &before[start..old_end]);
        let order = old.as_ref().and_then(|r| {
            from_request(goal, &after[start..end])?;
            comparison::measure(before, goal.get(r.clone())?, line)
        });
        Some(Self {
            task: salt.hash_one(goal),
            state: salt.hash_one(after),
            salt,
            line,
            lines: before.matches('\n').count() + 1,
            old,
            order,
            change: start..end,
        })
    }
    fn same(&self, after: &str) -> bool {
        self.state == self.salt.hash_one(after)
    }
    // A value must cover the actual edit, not merely occur in an
    // unchanged row. Include a common prefix/suffix of the same word
    // when only one digit or character needed replacing.
    fn term_matches(&self, after: &str, term: &str) -> bool {
        if self.change.is_empty() || term.is_empty() || term.len() > 256 {
            return false;
        }
        let edge = |c: char| c.is_alphanumeric() || ".-_".contains(c);
        after.match_indices(term).any(|(i, _)| {
            let end = i + term.len();
            i <= self.change.start
                && end >= self.change.end
                && !after[..i].ends_with(edge)
                && !after[end..].starts_with(edge)
        })
    }
    fn report(&self, goal: &str, after: &str, terms: &[&str]) -> Option<(Value, Option<String>)> {
        if self.task != self.salt.hash_one(goal)
            || !self.same(after)
            || brain::sensitive(goal)
            || forms::matching::private_context(goal)
        {
            return None;
        }
        let old = self.old.clone().and_then(|r| goal.get(r));
        let changed = after.get(self.change.clone())?;
        let new = from_request(goal, changed).and_then(|r| goal.get(r));
        let left = after[..self.change.start].rsplit('\n').next()?;
        let right = after[self.change.end..].split('\n').next()?;
        let separator = |c: char| !c.is_alphanumeric();
        let context = |text: &str| {
            from_request(goal, text)
                .filter(|_| text.chars().count() >= 2)
                .and_then(|r| goal.get(r))
        };
        let prefix = left.rsplit(separator).find_map(context);
        let suffix = right.split(separator).find_map(context);
        let bound = terms
            .iter()
            .find(|v| self.term_matches(after, v))
            .map(|s| s.to_string());
        Some((
            json!({
                "line":self.line,"total_lines":self.lines,
                "from_goal":old,"to_goal":new,
                "left_goal":prefix,"right_goal":suffix,
                "row_comparison": self.order,
                "matches_prior":bound,
                "deletion":changed.is_empty(),"rest_unchanged":true
            }),
            bound,
        ))
    }
}

#[derive(Clone)]
pub(in crate::orchestrator) struct Receipt {
    commit: Arc<Commit>,
    fact: Value,
    bound: Option<String>,
}

impl Commit {
    fn current_revision(&self, scene: &desktop::Scene) -> Option<(&Revision, String)> {
        let revision = self.revision.as_ref()?;
        let s = scene.controls.as_ref()?;
        if self.pid != s.app_pid || !scene.surface.as_ref()?.identifies(self.pid) {
            return None;
        }
        let editor = s.elements.iter().find(|e| e.is_text_editor())?;
        if !sole_native_editor(s, editor)
            || !view::inside(s, editor)
            || !self.editor.matches(&scene.handles, editor)
        {
            return None;
        }
        Some((revision, scene.handles.original_value(editor)?))
    }
}

impl Ledger {
    pub(in crate::orchestrator) fn latest_is(&self, proof: &Receipt) -> bool {
        self.0.last().is_some_and(|c| Arc::ptr_eq(c, &proof.commit))
    }

    pub(in crate::orchestrator) fn needs_revision(&self, scene: &desktop::Scene) -> bool {
        self.0.iter().any(|c| {
            c.revision.is_some() && scene.surface.as_ref().is_some_and(|w| w.identifies(c.pid))
        })
    }

    pub(in crate::orchestrator) fn receipt(
        &self,
        scene: &desktop::Scene,
        goal: &str,
        terms: &[&str],
    ) -> Option<Receipt> {
        self.0.iter().rev().find_map(|commit| {
            let (revision, after) = commit.current_revision(scene)?;
            let (fact, bound) = revision.report(goal, &after, terms)?;
            Some(Receipt {
                commit: commit.clone(),
                fact,
                bound,
            })
        })
    }
}

impl Receipt {
    pub(in crate::orchestrator) fn matches(&self, scene: &desktop::Scene) -> bool {
        self.commit
            .current_revision(scene)
            .is_some_and(|(r, after)| r.same(&after))
    }
    pub(in crate::orchestrator) fn bound(&self) -> Option<&str> {
        self.bound.as_deref()
    }
    pub(in crate::orchestrator) fn fact(&self) -> &Value {
        &self.fact
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edit_proves_exact_position_without_forwarding_the_document() {
        let before = "unrelated text\n🎨 fern at dawn\nfern at dusk\n";
        let after = before.replacen("fern", "palm", 1);
        let goal = "replace the first fern with palm";
        let record = Revision::new(goal, before, &after).unwrap();
        let (fact, bound) = record.report(goal, &after, &[]).unwrap();
        assert_eq!(bound, None);
        assert_eq!(fact["line"], 2);
        assert_eq!(fact["total_lines"], 4);
        assert_eq!(fact["from_goal"], "fern");
        assert_eq!(fact["to_goal"], "palm");
        for private in ["unrelated", "dawn", "dusk", "🎨"] {
            assert!(!fact.to_string().contains(private));
        }
        assert!(record.report("new goal", &after, &[]).is_none());
        assert!(record
            .report(goal, &after.replace("dusk", "evening"), &[])
            .is_none());
        assert!(record.report(goal, after.trim(), &[]).is_none());
    }
    #[test]
    fn relative_position_describes_the_applied_change_even_when_the_wrong_row_changed() {
        let prior = "Jade 90 plain\nOnyx 15 plain\nQuartz 51 plain";
        let goal = "replace plain with rich for the largest quantity";
        for (name, lower, higher) in [("90", 2, 0), ("15", 0, 2), ("51", 1, 1)] {
            let after = prior.replace(&format!("{name} plain"), &format!("{name} rich"));
            let r = Revision::new(goal, prior, &after).unwrap();
            let (note, _) = r.report(goal, &after, &[]).unwrap();
            assert_eq!(note["row_comparison"]["lower"], lower);
            assert_eq!(note["row_comparison"]["higher"], higher);
            assert!(!note.to_string().contains("Jade"));
            assert!(!note.to_string().contains(name));
            assert!(r.report(goal, prior, &[]).is_none());
        }
    }
    #[test]
    fn an_action_restriction_does_not_discard_a_local_readback() {
        let before = "Red\nGoods 24\nValue";
        let after = "Red\nGoods 35\nValue";
        for goal in [
            "更正 Goods 的数目，不要删除条目",
            "Edit Goods, do not submit",
        ] {
            assert!(forms::matching::restricted_data(goal));
            let r = Revision::new(goal, before, after).unwrap();
            let (note, term) = r.report(goal, after, &["35"]).unwrap();
            assert_eq!(note["left_goal"], "Goods");
            assert_eq!(term.as_deref(), Some("35"));
        }
        for goal in ["更改验证码", "处理付款", "check password", "核对银行卡"] {
            let r = Revision::new(goal, before, after).unwrap();
            assert!(r.report(goal, after, &["35"]).is_none());
        }
    }

    #[test]
    fn independently_verified_term_must_cover_the_changed_token() {
        let goal = "在赤道站填入新的读数";
        let before = "old 12\n赤道站 806 件\nunchanged 5";
        let after = before.replace("806", "816");
        let r = Revision::new(goal, before, &after).unwrap();
        for wrong in ["1", "16", "12", "8160", "5", ""] {
            assert!(!r.term_matches(&after, wrong));
        }
        let (fact, bound) = r.report(goal, &after, &["12", "816"]).unwrap();
        assert_eq!(bound.as_deref(), Some("816"));
        assert_eq!(fact["left_goal"], "赤道站");
        assert_eq!(fact["from_goal"], Value::Null);
        assert_eq!(fact["to_goal"], Value::Null);
        assert_eq!(fact["right_goal"], Value::Null);
        assert!(!fact.to_string().contains("806"));
    }
}
