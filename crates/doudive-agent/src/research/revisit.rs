//! A single short-lived address for a public release page. This is not
//! an answer cache. A repeat gets a new browser navigation and two live
//! reads. No titles, voice transcript, pixels or article contents are kept.
use super::*;
use doudive_macos_sys::ax::Document;
use std::hash::{BuildHasher, RandomState};

const AGE: Duration = Duration::from_secs(300);

pub(in crate::orchestrator) struct RecentDocument {
    at: Instant,
    digest: RandomState,
    key: u64,
    address: String,
    credentials: std::sync::Weak<()>,
}

fn eligible(goal: &str, settings: &Settings) -> bool {
    let n = goal.to_ascii_lowercase();
    may_prepare(settings, goal)
        && viewing_releases(goal)
        && ![
            "首页",
            "主页",
            "导航",
            "先",
            "进入网站后",
            "搜索",
            "查找",
            "站内",
            "从",
            "入口",
            "home",
            "first",
            "search",
            "from ",
        ]
        .iter()
        .any(|p| n.contains(p))
}
fn repeat_key(goal: &str) -> String {
    let normalized = browser::normalize_name(goal.trim().trim_end_matches('。'));
    // Two transcripts of one explicit "open <browser>, then open <site>"
    // can disagree about the comma. Fold only this verified clause boundary,
    // preserving every target, connector, qualifier and search term.
    let normalized = if let Some((launch, rest)) = normalized.split_once("然后") {
        let app = launch.trim_end_matches(['，', ',', '。', ' ']);
        if browser::browser_launch(app) == Some(app) && browser::after_launch(&normalized).is_some()
        {
            format!("{app}然后{rest}")
        } else {
            normalized
        }
    } else {
        normalized
    };
    // Dictation can insert a breath between a site and the verb
    // introducing its release question. Ignore punctuation at this
    // boundary only. Never remove a qualifier, model name or digit.
    for noun in ["官网", "官方网站", "官方"] {
        if let Some((head, rest)) = normalized.split_once(noun) {
            let continuation = rest.trim_start_matches(['，', ',', '。', ' ']);
            if continuation.starts_with("看看") || continuation.starts_with("看一下") {
                return format!("{head}{noun}{continuation}");
            }
        }
    }
    normalized
}
fn identity(digest: &RandomState, goal: &str, site: &str, heading: &str) -> u64 {
    digest.hash_one((repeat_key(goal), site, heading))
}

pub(in crate::orchestrator) struct PreviousVisit {
    pub(super) direct: ToolInvocation,
    home: ToolInvocation,
}
impl PreviousVisit {
    pub(super) fn address(&self) -> &str {
        match &self.direct.action {
            AgentAction::OpenUrl { url, .. } => url,
            _ => unreachable!("only public_navigation can construct a PreviousVisit"),
        }
    }
}

impl Execution {
    pub(super) fn note_document(
        &self,
        goal: &str,
        settings: &Settings,
        visit: &Research,
        doc: &Document,
    ) {
        if !eligible(goal, settings) {
            return;
        }
        #[cfg(feature = "desktop-check")]
        if self.has_fixture()
            && self
                .fixture_navigation
                .lock()
                .as_ref()
                .is_some_and(|p| p.join("research").is_file())
        {
            eprintln!(
                "SYNTHETIC public key={:?} heading={:?}",
                repeat_key(goal),
                visit.document
            );
        }
        let Some(address) = doc
            .public_document_address(&visit.site)
            .filter(|u| navigation(u, &None, true).is_some())
        else {
            #[cfg(feature = "desktop-check")]
            eprintln!("SITE recent=false");
            return;
        };
        let at = Instant::now();
        let digest = RandomState::new();
        let key = identity(&digest, goal, &visit.site, &visit.document);
        let credentials = self.ark.read().credential_epoch();
        let mut memory = self.recent_document.lock();
        if self.token.load(Ordering::Acquire) {
            return;
        }
        *memory = Some(RecentDocument {
            at,
            digest,
            key,
            address,
            credentials,
        });
        drop(memory);
        #[cfg(feature = "desktop-check")]
        eprintln!("SITE recent=true");
        let weak = Arc::downgrade(&self.runtime);
        tokio::spawn(async move {
            tokio::time::sleep(AGE).await;
            if let Some(rt) = weak.upgrade() {
                rt.recent_document.lock().take_if(|r| r.at == at);
            }
        });
    }
    pub(super) fn previous_visit(
        &self,
        goal: &str,
        site: &str,
        heading: &str,
        browser: &Option<String>,
        settings: &Settings,
        home: &ToolInvocation,
    ) -> Option<PreviousVisit> {
        let previous = self.recent_document.lock().take()?;
        if previous.at.elapsed() >= AGE
            || !eligible(goal, settings)
            || !previous
                .credentials
                .ptr_eq(&self.ark.read().credential_epoch())
            || previous.key != identity(&previous.digest, goal, site, heading)
        {
            return None;
        }
        let direct = navigation(&previous.address, browser, true)?;
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_reopen");
        Some(PreviousVisit {
            direct,
            home: home.clone(),
        })
    }

    /// Never click through an unexpected redirect. Returning home is
    /// permitted only when the verified tab is still on the same site,
    /// the user has not taken over, and no modal field is present.
    pub(in crate::orchestrator) async fn return_home(
        &self,
        desktop: &mut desktop::Desktop,
        old: PreviousVisit,
        goal: &str,
        site: &str,
        settings: &Settings,
    ) -> Result<()> {
        self.check()?;
        self.require_surface().await?;
        let doc = self
            .observation
            .lock()
            .as_ref()
            .and_then(|s| {
                if s.web.as_ref()?.in_dialog {
                    return None;
                }
                s.document.clone()
            })
            .context("官网页面已变化，未继续访问")?;
        ensure!(
            doc.public_view(site) && doc.is_current(),
            "官网页面已变化，未继续访问"
        );
        let AgentAction::OpenUrl { browser, .. } = &old.home.action else {
            anyhow::bail!("官网入口已失效");
        };
        let (before, _) = self.visit_public(&old.home, goal, settings).await?;
        desktop.applied();
        desktop
            .arrive(self, &before, site, browser.as_deref(), None)
            .await?;
        #[cfg(feature = "desktop-check")]
        doudive_macos_sys::control_stamp("site_restart");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn language_is_allowed_only_on_verified_documents() {
        let public = "https://docs.example.org/docs/888/215?lang=zh";
        assert!(public_navigation(public, &None).is_none());
        assert!(navigation(public, &None, true).is_some());
        for q in [
            "lang=en&redirect=1",
            "token=zh",
            "lang=zh#id",
            "lang=../../delete",
            "lang=zh&lang=zh",
            "",
        ] {
            assert!(navigation(
                &format!("https://docs.example.org/docs/8/215?{q}"),
                &None,
                true
            )
            .is_none());
        }
    }

    #[test]
    fn dictated_browser_pause_keeps_the_same_release_lookup_only() {
        let utterance = "打开 Safari，然后打开火山引擎官方看看发布了什么新模型";
        let key = repeat_key(utterance);
        assert_eq!(
            key,
            repeat_key("打开 safari 然后打开火山引擎官方，看看发布了什么新模型。")
        );
        for change in [
            "打开 Chrome，然后打开火山引擎官方看看发布了什么新模型",
            "打开 Safari，不要打开火山引擎官方看看发布了什么新模型",
            "打开 Safari，然后打开火山引擎官方账号看看发布了什么新模型",
            "打开 Safari，然后打开火山引擎官方看看发布了什么新模型 2.0",
        ] {
            assert_ne!(key, repeat_key(change));
        }
    }
    #[test]
    fn same_site_is_not_same_intent() {
        let request = "用 Safari 打开厂商官网看看最近发布了什么新产品";
        let settings = Settings::default();
        assert!(eligible(request, &settings));
        let salt = RandomState::new();
        let key = |g: &str, s: &str, h: &str| identity(&salt, g, s, h);
        let first = key(request, "example.org", "更新公告");
        assert_eq!(
            first,
            key(&format!("{request}。"), "example.org", "更新公告")
        );
        assert_eq!(
            first,
            key(
                &request.replace("官网", "官网，"),
                "example.org",
                "更新公告"
            )
        );
        assert_ne!(
            first,
            key(
                &request.replace("官网", "官网，不要"),
                "example.org",
                "更新公告"
            )
        );
        assert_ne!(
            first,
            key(
                &request.replace("官网", "官网，先"),
                "example.org",
                "更新公告"
            )
        );
        assert_ne!(first, key(request, "other.org", "更新公告"));
        assert_ne!(first, key(request, "example.org", "驱动更新"));
        assert_ne!(
            first,
            key(
                &request.replace("Safari", "Chrome"),
                "example.org",
                "更新公告"
            )
        );
        for no in [
            "先在官网首页看看最近发布了哪些产品",
            "请用 Safari 打开厂商官网看看最近发布了哪些产品，然后复制价格",
            "打开厂商官网看看最近发布了几个新产品",
            "请用 Safari 打开厂商官网站内搜索最近发布了哪些产品",
        ] {
            assert!(!eligible(no, &settings), "{no}")
        }
    }
}
