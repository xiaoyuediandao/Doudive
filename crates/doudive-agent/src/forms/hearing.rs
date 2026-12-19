//! The cloud sometimes writes a verb as a person's name. A possible
//! homophone can request an independent hearing, never a click, a name
//! substitution or a value. Restrict the extra evidence to matching
//! named fields on the same page. All value checks remain in verbatim.
use super::*;
use tokio::task::JoinSet;

const BOUNDARIES: [char; 8] = ['，', '。', '！', '、', '；', ',', ';', '\n'];
struct Candidate {
    token: String,
    expected: String,
    pair: String,
}

// Only two explicitly enumerated identifiers after a standalone token.
// In particular, never interpret an instruction to *enter* a name.
fn candidate(goal: &str) -> Option<Candidate> {
    if verbatim::wanted(goal)
        || !focus::plain_request(goal)
        || crate::safety::ask_each(goal)
        || grounding::wants_reply(goal)
        || !(16..=175).contains(&goal.chars().count())
        || [
            "不许",
            "禁止",
            "如果",
            "除非",
            "只读",
            "别填",
            "不填",
            "不要填",
            "发送",
            "提交给",
            "交给",
            "收件人",
            "联系人",
            "授权",
            "输入",
            "写入",
            "改为",
            "换成",
            "删除",
            "转给",
            "地址",
            "密码",
            "姓名",
            "人名",
        ]
        .iter()
        .any(|p| goal.contains(p))
    {
        return None;
    }
    let mut found = None;
    let parts: Vec<_> = goal
        .split(BOUNDARIES)
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .collect();
    for pair in parts.windows(2) {
        let [token, names] = pair else { continue };
        if !(2..=4).contains(&token.chars().count())
            || !token
                .chars()
                .all(|c| ('\u{4e00}'..='\u{9fff}').contains(&c))
            || token.contains(['不', '别', '勿', '无', '未', '非', '莫', '禁', '停'])
            || goal.matches(token).count() != 1
        {
            continue;
        }
        let Some((a, b)) = names.split_once(['和', '与', '跟', '及']) else {
            continue;
        };
        if a == b
            || ![a, b].into_iter().all(|label| {
                (2..=20).contains(&label.chars().count())
                    && label.chars().all(char::is_alphanumeric)
                    && goal.matches(label).count() == 1
                    && !matching::sensitive(label)
                    && !dictation::asks_to_keep(goal, label)
            })
        {
            continue;
        }
        if let Some(verb) = ["照抄", "复制", "抄录", "原样抄录", "逐字复制", "原样复制"]
            .into_iter()
            .find(|v| v.len() == token.len() && bridge::same_mandarin_reading(token, v))
        {
            if found.is_some() {
                return None;
            }
            found = Some(Candidate {
                token: (*token).to_owned(),
                expected: goal.replacen(token, verb, 1),
                pair: (*names).to_owned(),
            });
        }
    }
    found
}

impl Candidate {
    fn confirms(&self, heard: &str) -> bool {
        focus::plain_request(heard)
            && verbatim::wanted(heard)
            && live::same_copy_request(&self.expected, heard)
            && heard.contains(&self.pair)
    }
    fn visible(&self, s: &AxSnapshot, verified: bool) -> bool {
        if s.incomplete
            || s.web.as_ref().is_none_or(|w| w.in_dialog)
            || s.elements
                .iter()
                .any(|e| e.title.contains(&self.token) || e.value.contains(&self.token))
        {
            return false;
        }
        self.pair.split(['和', '与', '跟', '及']).all(|label| {
            s.unique_control(label, true).is_some_and(|e| {
                e.role == "AXTextField"
                    && !e.occluded
                    && e.enabled
                    && (verified || e.value.is_empty())
            })
        })
    }
}

pub(in crate::orchestrator) struct Review {
    candidate: Candidate,
    result: JoinSet<Option<String>>,
    verified: Option<bool>,
    document: Option<Arc<doudive_macos_sys::ax::Document>>,
    sources: Option<Vec<(String, String)>>,
}
impl Review {
    pub fn begin(
        job: &Execution,
        goal: &str,
        audio: Option<(Vec<i16>, u64)>,
        settings: &Settings,
    ) -> Option<Self> {
        let (pcm, ms) = audio?;
        if !(3500..=20000).contains(&ms)
            || pcm.len() > 21 * 16000
            || settings.operating_mode != OperatingMode::Live
            || settings.require_wake_word
            || !settings.enable_ax_tree
            || settings.capture_strategy == CaptureStrategy::ImageOnly
            || !doudive_ark::verification::standard(&settings.custom_instructions)
            || job.resumed.is_some()
        {
            return None;
        }
        let candidate = candidate(goal)?;
        #[cfg(feature = "desktop-check")]
        let synthetic = job.has_fixture()
            && job
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|d| d.join("synthetic-supervision").is_file());
        let mut result = JoinSet::new();
        let client = job.ark.read().clone();
        let settings = settings.clone();
        // Do not reveal the candidate, page, or control names to the reviewer.
        let stop = job.token.clone();
        result.spawn(async move {
            let heard =
                voice_review::listen(&client, &settings, pcm, || !stop.load(Ordering::Acquire))
                    .await
                    .ok();
            #[cfg(feature = "desktop-check")]
            if synthetic {
                eprintln!(
                    "SYNTHETIC copy_review={:?}",
                    heard
                        .as_deref()
                        .unwrap_or_default()
                        .chars()
                        .take(190)
                        .collect::<String>()
                );
            }
            heard
        });
        #[cfg(feature = "desktop-check")]
        eprintln!("COPY independent verb review");
        Some(Self {
            candidate,
            result,
            verified: None,
            document: None,
            sources: None,
        })
    }

    pub fn bound(&mut self, bindings: &[verbatim::Binding]) -> bool {
        let Some(mut pairs) = bindings
            .iter()
            .map(verbatim::Binding::reviewed_literal)
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        pairs.sort();
        if self.verified != Some(true)
            || pairs.len() != 2
            || pairs[0].0 == pairs[1].0
            || !pairs.iter().all(|(name, _)| {
                self.candidate
                    .pair
                    .split(['和', '与', '跟', '及'])
                    .any(|n| n == name)
            })
        {
            return false;
        }
        self.sources.get_or_insert_with(|| pairs.clone()) == &pairs
    }
    pub async fn confirm(&mut self, s: &AxSnapshot) -> Result<Option<&str>> {
        let Some(doc) = s.document.as_ref() else {
            return Ok(None);
        };
        if self.document.as_ref().is_some_and(|d| !d.same_page(doc))
            || !self.candidate.visible(s, self.verified == Some(true))
        {
            return Ok(None);
        }
        if self.verified.is_none() {
            let heard = self.result.join_next().await.and_then(Result::ok).flatten();
            if heard.as_deref().is_some_and(focus::private_call) {
                bridge::request_stop();
                anyhow::bail!("麦克风已关")
            }
            self.document = Some(doc.clone());
            self.verified = Some(
                heard
                    .as_deref()
                    .is_some_and(|text| self.candidate.confirms(text)),
            );
            #[cfg(feature = "desktop-check")]
            eprintln!("COPY verb confirmed={}", self.verified == Some(true));
        }
        ensure!(
            self.verified == Some(true),
            "未能确认这两栏需要复制，请明确要填写的内容"
        );
        Ok(Some(&self.candidate.expected))
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{control, view};
    use super::*;
    #[test]
    fn a_phonetic_hint_cannot_choose_a_person_or_supply_a_field() {
        let original = "打开所选发票的详情，赵超，批次号和设备代码，保留日期，最后只看预览";
        let item = candidate(original).unwrap();
        let correct = original.replace("赵超", "照抄").replace('，', "");
        assert!(item.confirms(&correct));
        let restricted = candidate(&format!("{original}，不要预定")).unwrap();
        assert!(restricted.confirms(&format!("{correct}不要预订")));
        for unsafe_tail in [
            "预订",
            "要预订",
            "不要预订后付款",
            "不要取消",
            "不要预订张三",
            "",
        ] {
            assert!(!restricted.confirms(&format!("{correct}{unsafe_tail}")));
        }
        for revision in [
            &correct.replace("设备代码", "设备型号"),
            &correct.replace("照抄", "照常"),
            &correct.replace("照抄", "别照抄"),
            &correct.replace("发票", "收据"),
            original,
        ] {
            assert!(!item.confirms(revision))
        }
        for text in [
            original.replace("赵超", "照抄"),
            original.replace("赵超", "张华"),
            original.replace("赵超", "发给赵超"),
            original.replace("赵超", "不要赵超"),
            original.replace("批次号和设备代码", "批次号和密码"),
            original.replace("批次号和设备代码", "批次号"),
            original.replace("保留日期", "保留设备代码"),
        ] {
            assert!(candidate(&text).is_none(), "{text}")
        }
        let mut s = view(vec![
            control("AXTextField", "批次号", 380, 300),
            control("AXTextField", "设备代码", 380, 480),
        ]);
        assert!(item.visible(&s, false));
        s.elements[0].value = "already set".into();
        assert!(!item.visible(&s, false));
        s.elements[0].value.clear();
        s.elements
            .push(control("AXStaticText", "项目经理赵超", 340, 310));
        assert!(!item.visible(&s, false));
    }
}
