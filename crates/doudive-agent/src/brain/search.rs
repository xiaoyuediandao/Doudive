//! A search is a parameterized read, not an arbitrary URL from a model.
//! The user picks the site and browser. Only that site's connector can
//! generate navigation, and only observed links may appear in the report.
use super::*;
use doudive_ark::responses::Role;
use policy::any;
use serde_json::json;
use url::Url;

#[path = "search/refine.rs"]
mod refine;
#[path = "search/traverse.rs"]
mod traverse;
pub(super) use traverse::{valid_partial, Survey, Walk};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Engine {
    X,
    Github,
    Google,
    Bing,
    Duck,
}
impl Engine {
    fn address(self) -> &'static str {
        match self {
            Self::X => "https://x.com/search",
            Self::Github => "https://github.com/search",
            Self::Google => "https://www.google.com/search",
            Self::Bing => "https://www.bing.com/search",
            Self::Duck => "https://duckduckgo.com/",
        }
    }
    fn title(self) -> &'static str {
        match self {
            Self::X => "X",
            Self::Github => "GitHub",
            Self::Google => "Google",
            Self::Bing => "Bing",
            Self::Duck => "DuckDuckGo",
        }
    }
    fn url(self, q: &Query) -> String {
        let Ok(mut url) = Url::parse(self.address()) else {
            return self.address().to_owned();
        };
        url.query_pairs_mut().append_pair("q", &q.terms);
        match self {
            Self::X => {
                url.query_pairs_mut().append_pair("src", "typed_query");
                if q.publisher().is_some() {
                    url.query_pairs_mut().append_pair("f", "live");
                }
            }
            Self::Github => {
                url.query_pairs_mut().append_pair("type", "repositories");
            }
            _ => {}
        }
        url.into()
    }
    fn choose(text: &str) -> Option<Self> {
        let chars = text.chars().collect::<Vec<_>>();
        let normalized = chars
            .iter()
            .enumerate()
            .map(|(i, &c)| {
                if matches!(c, '。' | '．')
                    && i > 0
                    && chars[i - 1].is_ascii_alphanumeric()
                    && chars.get(i + 1).is_some_and(char::is_ascii_alphabetic)
                {
                    '.'
                } else {
                    c
                }
            })
            .collect::<String>();
        let domains = normalized
            .split(|c: char| !c.is_ascii_alphanumeric() && !".-_".contains(c))
            .map(|s| s.trim_end_matches('.').trim_start_matches("www."))
            .filter(|s| {
                s.split_once('.').is_some_and(|(_, suffix)| {
                    suffix.len() >= 2 && suffix.chars().all(|c| c.is_ascii_alphabetic())
                })
            })
            .collect::<Vec<_>>();
        let known = |s: &str| match s {
            "x.com" | "twitter.com" => Some(Self::X),
            "github.com" => Some(Self::Github),
            "google.com" => Some(Self::Google),
            "bing.com" => Some(Self::Bing),
            "duckduckgo.com" => Some(Self::Duck),
            _ => None,
        };
        if let Some(site) = domains.iter().find_map(|s| known(s)) {
            if domains.iter().any(|s| known(s) != Some(site))
                || normalized.contains("http://")
                || normalized
                    .replace("https://", "")
                    .contains(['/', '?', '#', '@'])
            {
                return None;
            }
            return Some(site);
        }
        if !domains.is_empty() || normalized.contains("://") {
            return None;
        }
        let mut engines = Vec::new();
        for (name, site) in [
            ("推特", Self::X),
            ("twitter", Self::X),
            ("x", Self::X),
            ("github", Self::Github),
            ("谷歌", Self::Google),
            ("google", Self::Google),
            ("bing", Self::Bing),
            ("必应", Self::Bing),
            ("duckduckgo", Self::Duck),
        ] {
            if normalized.match_indices(name).any(|(i, _)| {
                let prefix = normalized[..i].trim_end();
                let suffix = normalized[i + name.len()..].trim_start();
                ([
                    "在", "去", "打开", "用", "到", "上", "访问", "search", "using", "on",
                ]
                .iter()
                .any(|p| prefix.ends_with(p))
                    || prefix.is_empty())
                    && !suffix.starts_with(|c: char| {
                        c.is_ascii_alphanumeric() && normalized[i + name.len()..].starts_with(c)
                    })
                    && !suffix.starts_with("chrome")
            }) && !engines.contains(&site)
            {
                engines.push(site)
            }
        }
        (engines.len() == 1).then(|| engines[0])
    }
}

pub(super) struct Request<'a> {
    goal: &'a str,
    engine: Engine,
    browser: Option<String>,
    output: report::Output,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Query {
    pub focus: String,
    pub terms: String,
}
impl Query {
    fn publisher(&self) -> Option<&str> {
        let handle = self
            .terms
            .split_whitespace()
            .find_map(|s| s.strip_prefix("from:"))?;
        (!handle.is_empty()
            && handle.len() <= 15
            && handle
                .bytes()
                .all(|b| b == b'_' || b.is_ascii_alphanumeric()))
        .then_some(handle)
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Hit {
    #[serde(default)]
    detail: Option<String>,
    pub url: String,
    pub text: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Queries {
    queries: Vec<Query>,
}

fn names(s: &str) -> impl Iterator<Item = &str> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| s.len() >= 3 && s.bytes().any(|b| b.is_ascii_alphabetic()))
}
fn anchored(focus: &str, terms: &str) -> bool {
    let terms = terms.to_ascii_lowercase();
    if names(focus).any(|word| terms.contains(&word.to_ascii_lowercase())) {
        return true;
    }
    let mut last = None;
    for c in focus.chars() {
        if !c.is_alphanumeric() || c.is_ascii() {
            last = None;
            continue;
        }
        if let Some(prev) = last {
            if terms.contains(&format!("{prev}{c}")) {
                return true;
            }
        }
        last = Some(c);
    }
    false
}

impl<'a> Request<'a> {
    pub(super) fn read(goal: &'a str) -> Result<Option<Self>> {
        let t = goal.to_ascii_lowercase();
        if !any(
            &t,
            &[
                "搜",
                "查找",
                "检索",
                "找一下",
                "查一查",
                "查查",
                "调研",
                "search ",
                "look up ",
                "find ",
            ],
        ) {
            return Ok(None);
        }
        let Some(engine) = Engine::choose(&t) else {
            return Ok(None);
        };
        ensure!(
            policy::report_positive(goal)
                && !any(
                    &t,
                    &[
                        "私信",
                        "聊天",
                        "关注一下",
                        "发帖",
                        "回复",
                        "点赞",
                        "登录",
                        "输入",
                        "剪贴板",
                        "表单",
                        "我的收藏",
                        "我的消息",
                        "内部",
                        "内网",
                        "提交",
                        "转发",
                        "点击",
                        "上传",
                        "发送",
                        "删除",
                        "付费",
                        "购买",
                        "下载到",
                        "发送给",
                        "sign in",
                        "my messages",
                        "submit ",
                        "post a ",
                        "reply to ",
                        "private "
                    ]
                ),
            "只支持查阅明确指定的公开搜索结果，请将账号操作与搜索分开"
        );
        let browser = research::public_browser(goal).context("请确认用于搜索的浏览器")?;
        let mut output = report::Output::read(goal).context("请确认报告是否保存到下载目录")?;
        output.format = report::Format::Research;
        Ok(Some(Self {
            goal,
            engine,
            browser,
            output,
        }))
    }

    fn valid(&self, q: &Query) -> bool {
        let terms = q.terms.trim();
        writer::plain(&q.focus, 2, 65)
            && self.goal.contains(&q.focus)
            && !policy::output_requested(&q.focus)
            && writer::plain(terms, 2, 96)
            && terms == q.terms
            && !policy::sensitive(terms)
            && anchored(&q.focus, terms)
            && terms
                .chars()
                .all(|c| c.is_alphanumeric() || " -_+.:#“”\"".contains(c))
            && !terms.split_whitespace().any(|w| {
                w.contains(':')
                    && !(self.engine == Engine::X
                        && ["from:", "since:", "until:", "lang:"]
                            .iter()
                            .any(|p| w.starts_with(p)))
                    && !(self.engine == Engine::Github && github_qualifier(w))
            })
            && terms
                .split('.')
                .skip(1)
                .all(|part| !part.starts_with(|c: char| c.is_ascii_alphabetic()))
    }

    // The desired answer ("summarise their uses", for example) is not
    // another search. Only bind a single, unqualified topic here. An
    // additional subject, condition or comparison goes to the full planner.
    fn single_topic(&self) -> Option<&'a str> {
        let lower = self.goal.to_ascii_lowercase();
        if traverse::broad(&lower)
            || any(
                &lower,
                &[
                    "还有", "分别", "另", "再搜", "再查", "对比", "比较", "差异", "异同", "区别",
                    "只查", "只搜", "仅", "compare", "versus", " vs ",
                ],
            )
        {
            return None;
        }
        let (offset, len) = [
            "搜索一下",
            "搜索",
            "搜一下",
            "搜一搜",
            "检索",
            "查找",
            "search for ",
            "look up ",
            "搜",
        ]
        .iter()
        .filter_map(|s| lower.find(s).map(|n| (n, s.len())))
        .min_by_key(|&(n, _)| n)?;
        let mut parts = self.goal[offset + len..].split(['，', ',', '。', '；', ';', '\n']);
        let topic = parts.next()?.trim();
        if !writer::plain(topic, 2, 65)
            || policy::output_requested(topic)
            || !topic
                .chars()
                .all(|c| c.is_alphanumeric() || " -_+#".contains(c))
            || any(
                &topic.to_ascii_lowercase(),
                &[
                    "再",
                    "然后",
                    "保存",
                    "整理",
                    "总结",
                    "告诉我",
                    "汇总",
                    "帮我",
                    "并",
                    "和",
                    "以及",
                    " and ",
                    " then ",
                    "github",
                    "safari",
                ],
            )
            || parts.map(str::trim).filter(|p| !p.is_empty()).any(|part| {
                ![
                    "简要",
                    "请简要",
                    "整理",
                    "总结",
                    "汇总",
                    "给我",
                    "说说",
                    "告诉我",
                    "列出",
                    "概括",
                    "介绍",
                    "summarize",
                    "list ",
                ]
                .iter()
                .any(|v| part.starts_with(v))
                    || any(
                        part,
                        &[
                            "搜", "查找", "访问", "打开", "再查", "去看", "检索", "search ",
                        ],
                    )
            })
        {
            return None;
        }
        Some(topic)
    }

    fn topic_plan(&self, topic: &str, terms: &str) -> Option<Plan> {
        self.plan(&[Query {
            focus: topic.into(),
            terms: terms.trim().into(),
        }])
        .ok()
    }
    pub(super) fn plan(&self, queries: &[Query]) -> Result<Plan> {
        ensure!(
            (1..=4).contains(&queries.len()),
            "需要一到四个不同的搜索角度"
        );
        self.expanded_plan(queries)
    }
    pub(super) fn expanded_plan(&self, queries: &[Query]) -> Result<Plan> {
        ensure!((1..=6).contains(&queries.len()), "检索范围超出补查上限");
        if any(
            self.goal,
            &[
                "各种搜",
                "多角度",
                "分别搜",
                "还有",
                "另一个问题",
                "多种说法",
            ],
        ) {
            ensure!(queries.len() >= 2, "请为每个独立问题分别检索")
        }
        let mut plan = Plan {
            browser: self.browser.clone(),
            ..Plan::default()
        };
        for (i, q) in queries.iter().enumerate() {
            ensure!(
                self.valid(q),
                "搜索词须包含对应问题原文中的专名或连续关键词，问题须逐字摘自用户原话"
            );
            ensure!(
                !queries[..i]
                    .iter()
                    .any(|a| a.terms.eq_ignore_ascii_case(&q.terms)),
                "搜索词重复"
            );
            plan.visit(
                Page {
                    address: self.engine.url(q),
                    label: format!("{} · 第 {} 组", self.engine.title(), i + 1),
                    original: None,
                    query: Some(q.clone()),
                },
                true,
                true,
            );
        }
        // Preserve named follow-ups including a comparator in another
        // language. Ignore platform, app, file and connective words.
        let lower = self.goal.to_ascii_lowercase();
        for key in names(&lower).filter(|key| {
            !matches!(
                *key,
                "https"
                    | "www"
                    | "com"
                    | "safari"
                    | "browser"
                    | "chrome"
                    | "google"
                    | "edge"
                    | "firefox"
                    | "github"
                    | "twitter"
                    | "bing"
                    | "duckduckgo"
                    | "markdown"
                    | "downloads"
                    | "search"
                    | "find"
                    | "the"
                    | "and"
                    | "for"
                    | "save"
                    | "report"
                    | "write"
                    | "file"
                    | "new"
                    | "open"
                    | "please"
                    | "using"
                    | "use"
                    | "about"
                    | "with"
                    | "from"
                    | "into"
                    | "then"
                    | "compare"
                    | "latest"
            )
        }) {
            if lower.chars().any(|c| !c.is_ascii() && c.is_alphanumeric()) {
                ensure!(
                    queries
                        .iter()
                        .any(|q| q.focus.to_ascii_lowercase().contains(key)
                            && q.terms.to_ascii_lowercase().contains(key)),
                    "须在相应问题及搜索词中保留专名 {key}"
                )
            }
        }
        plan.respect_source_order(self.goal);
        plan.finish_reading(self.output);
        Ok(plan)
    }
    pub(super) async fn resolve(
        &self,
        job: &Execution,
        settings: &Settings,
        spoken: bool,
    ) -> Result<Plan> {
        bridge::set_status(PillStatusCode::Thinking, "拆解检索问题");
        let single = self.single_topic();
        let literal = single.and_then(|s| self.topic_plan(s, s));
        if self.engine == Engine::Github && single.is_some_and(str::is_ascii) {
            if let Some(plan) = literal.as_ref() {
                return Ok(plan.clone());
            }
        }
        let prefer_primary = self.engine == Engine::X
            && any(
                &self.goal.to_ascii_lowercase(),
                &[
                    "公告", "宣布", "发布", "发了", "官方", "上新", "上线", "更新", "最新",
                    "release", "announce", "latest",
                ],
            );
        let mut fix = if prefer_primary {
            "先查发布方近期原帖，尽量同时查产品方与研发方。第一组应采用 from:账号名 主题词 的格式，保留用户的专名，避免添加其他限缩词。再单独查比较对象和外部体验。".to_string()
        } else {
            String::new()
        };
        let mut fallback = None;
        for round in 0..3 {
            let payload = json!({"goal":self.goal,"site":self.engine.title(),"date":doudive_macos_sys::local_date(),"fix":fix,"single_topic":single});
            let value = match job.reason(Role::Queries, settings, payload, spoken).await {
                Ok(v) => v,
                Err(e) if e.is::<serde_json::Error>() => Value::Null,
                Err(e) => return Err(e),
            };
            let Ok(list) = serde_json::from_value::<Queries>(value) else {
                fix = "请按约定的查询列表格式返回。".to_string();
                continue;
            };
            if let Some(topic) = single {
                if let Some(plan) = list
                    .queries
                    .iter()
                    .filter(|q| {
                        // A word from the delivery request alone is never a topic.
                        !["用途", "整理", "说明", "总结", "告诉我", "列出", "生成报告"]
                            .iter()
                            .any(|s| q.terms.contains(s) && !topic.contains(s))
                    })
                    .find_map(|q| self.topic_plan(topic, &q.terms))
                {
                    return Ok(plan);
                }
                fix = "单主题检索只返回一组，逐字复制 single_topic 为 focus，保留主体名称。检索词不要出现整理要求、标点或网址。".into();
                continue;
            }
            match self.plan(&list.queries) {
                Ok(plan)
                    if prefer_primary
                        && round == 0
                        && list.queries.len() > 1
                        && !list.queries.iter().any(|q| q.publisher().is_some()) =>
                {
                    fallback = Some(plan);
                    fix="只有宽泛讨论很容易漏掉公告。保留其他主题，改用至少一条 from:发布方公开账号 主题词 的定向检索，账号不确定时不要编造。".into()
                }
                Ok(plan) => return Ok(plan),
                Err(e) => fix = e.to_string(),
            }
        }
        fallback
            .or(literal)
            .with_context(|| format!("尚未核实全部检索问题。{fix}"))
    }
}

fn github_qualifier(token: &str) -> bool {
    token.split_once(':').is_some_and(|(key, value)| {
        matches!(key, "language" | "topic")
            && (1..=36).contains(&value.len())
            && value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_+#".contains(&c))
    })
}

pub(super) fn navigation(
    goal: &str,
    page: &Page,
    browser: &Option<String>,
) -> Option<ToolInvocation> {
    let request = Request::read(goal).ok()??;
    let q = page.query.as_ref()?;
    if !request.valid(q) || &request.browser != browser || page.address != request.engine.url(q) {
        return None;
    }
    let action = AgentAction::OpenUrl {
        url: page.address.clone(),
        browser: browser.clone(),
    };
    (!evaluate_local_risk(&action).suspicious).then(|| ToolInvocation {
        call_id: String::new(),
        name: "gui_open_url".into(),
        arguments_raw: "{}".into(),
        action,
    })
}

fn link(engine: Engine, url: &Url) -> Option<String> {
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
        || !doudive_macos_sys::ax::public_route(url)
    {
        return None;
    }
    let host = url.domain()?;
    let path = url.path().trim_matches('/').split('/').collect::<Vec<_>>();
    match (engine, path.as_slice()) {
        (Engine::X, [author, "status", id])
            if host == "x.com"
                && !author.is_empty()
                && author.len() <= 15
                && author
                    .bytes()
                    .all(|c| c == b'_' || c.is_ascii_alphanumeric())
                && (5..=24).contains(&id.len())
                && id.bytes().all(|c| c.is_ascii_digit()) =>
        {
            Some(format!("https://x.com/{author}/status/{id}"))
        }
        (Engine::Github, [owner, repo])
            if host == "github.com"
                && !matches!(
                    *owner,
                    "search"
                        | "topics"
                        | "collections"
                        | "features"
                        | "marketplace"
                        | "orgs"
                        | "users"
                        | "settings"
                        | "sponsors"
                )
                && path.iter().all(|p| {
                    !p.is_empty()
                        && p.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
                }) =>
        {
            Some(format!("https://github.com/{owner}/{repo}"))
        }
        (Engine::X | Engine::Github, _) => None,
        _ if Url::parse(engine.address()).ok()?.domain() != Some(host)
            && url.query().is_none()
            && url.fragment().is_none()
            && !url.path().contains(['(', ')']) =>
        {
            policy::explicit_page(url.as_str()).map(|v| v.address)
        }
        _ => None,
    }
}

fn engine_for(page: &Page) -> Option<Engine> {
    let query = page.query.as_ref()?;
    [
        Engine::X,
        Engine::Github,
        Engine::Google,
        Engine::Bing,
        Engine::Duck,
    ]
    .into_iter()
    .find(|engine| engine.url(query) == page.address)
}

pub(super) fn extract(page: &Page, raw: &str, links: &[(usize, Url)]) -> Option<Extract> {
    let query = page.query.as_ref()?;
    let engine = engine_for(page)?;
    let markers = links
        .iter()
        .filter_map(|(offset, url)| link(engine, url).map(|v| (*offset, v)))
        .collect::<Vec<_>>();
    let mut hits = vec![];
    for (i, (start, url)) in markers.iter().enumerate() {
        let end = markers.get(i + 1).map_or(raw.len(), |(pos, _)| *pos);
        let Some(body) = raw.get(*start..end) else {
            continue;
        };
        let mut text = String::new();
        for line in body.lines().map(str::trim) {
            // Another account header ends this result. Do not join a
            // neighbour's author, bio or replies to the previous body.
            if engine == Engine::X && line.starts_with('@') && !text.is_empty() {
                break;
            }
            if line.contains('@')
                || line.contains("://")
                || line.starts_with("www.")
                || line.is_empty()
                || line
                    .chars()
                    .all(|c| c.is_ascii_digit() || " ,.·".contains(c))
            {
                continue;
            }
            if policy::sensitive(line) {
                text.clear();
                break;
            }
            if !text.is_empty() {
                text.push(' ')
            }
            text.push_str(line);
        }
        if text.chars().count() < 18
            || hits
                .iter()
                .any(|h: &Hit| traverse::identity(&h.url) == traverse::identity(url))
        {
            continue;
        }
        hits.push(Hit {
            detail: None,
            url: url.clone(),
            text: text.chars().take(700).collect(),
        });
        if hits.len() >= 8 {
            break;
        }
    }
    // GitHub separates its zero count and empty message from the query
    // heading. The caller has already verified the exact search URL.
    let empty_repositories = engine == Engine::Github
        && markers.is_empty()
        && raw.lines().map(str::trim).any(|line| {
            line == "0 results" || line.starts_with("0 results ") || line == "0 个结果"
        })
        && raw
            .lines()
            .map(|line| line.trim().trim_end_matches(['.', '。']))
            .any(|line| {
                line.eq_ignore_ascii_case("Your search did not match any repositories")
                    || matches!(line, "没有匹配的仓库" | "你的搜索未匹配任何仓库")
            });
    if hits.is_empty()
        && !empty_repositories
        && !raw.lines().any(|line| {
            let lower = line.trim().to_ascii_lowercase();
            lower.contains(&query.terms.to_ascii_lowercase())
                && any(
                    &lower,
                    &[
                        "no results for",
                        "did not match any",
                        "没有找到与",
                        "没有找到关于",
                        "没有关于",
                        "没有相关结果",
                        "找不到关于",
                        "没有搜索结果",
                        "无匹配结果",
                        "your search did not match",
                    ],
                )
        })
    {
        // Missing text, login walls and a loading skeleton are not a
        // verified empty set. They must keep the read pending.
        return None;
    }
    Some(Extract {
        survey: Survey::start(hits.len()),
        label: query.focus.clone(),
        address: page.address.clone(),
        models: vec![],
        text: query.terms.clone(),
        hits,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Brief {
    title: String,
    sections: Vec<Section>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Section {
    id: usize,
    heading: String,
    points: Vec<Point>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Point {
    source: usize,
    quote: String,
    summary: String,
}

// For a public feed a teaser can guide the next read, but it must never
// supply the quotation, numbers, or source for a published claim.
fn evidence(h: &Hit) -> Option<&str> {
    if h.url.starts_with("https://x.com/") {
        h.detail.as_deref()
    } else {
        Some(&h.text)
    }
}

fn coverage(facts: &[Extract]) -> String {
    use std::collections::HashSet;
    let scrolls: usize = facts.iter().map(|f| f.survey.scrolls).sum();
    let first = facts.iter().map(|f| f.survey.initial).sum::<usize>();
    let hits = facts.iter().flat_map(|f| &f.hits);
    let unique = hits
        .clone()
        .map(|h| traverse::identity(&h.url))
        .collect::<HashSet<_>>()
        .len();
    let originals = hits
        .filter(|h| h.detail.is_some())
        .map(|h| traverse::identity(&h.url))
        .collect::<HashSet<_>>()
        .len();
    if facts
        .iter()
        .any(|f| f.address.starts_with("https://x.com/search?"))
    {
        format!("在 X 做了 {} 组检索，下滑后复读 {scrolls} 次，按帖子编号去重后读到 {unique} 条结果。打开详情并匹配到正文的原帖有 {originals} 条，以下只引用这些原帖。检索范围有限，未找到依据的内容仍待核实。",facts.len())
    } else {
        format!("首批共读到 {first} 条结果，下滑后复读 {scrolls} 次。以下按浏览器中读取的 {unique} 条去重结果整理。")
    }
}

fn render(facts: &[Extract], brief: Brief, saving: bool) -> Option<Draft> {
    let all = facts
        .iter()
        .flat_map(|f| &f.hits)
        .filter(|h| evidence(h).is_some())
        .collect::<Vec<_>>();
    let corpus = all
        .iter()
        .filter_map(|v| evidence(v))
        .collect::<Vec<_>>()
        .join(" ");
    if !writer::plain(&brief.title, 2, 90)
        || policy::sensitive(&brief.title)
        || !writer::numbers_from(&brief.title, &corpus)
        || brief.sections.len() != facts.len()
    {
        return None;
    }
    let date = doudive_macos_sys::local_date();
    let mut markdown = format!(
        "# {}\n\n查阅日期 {date}。{}\n",
        brief.title,
        coverage(facts)
    );
    let mut answer = String::new();
    let mut total = 0;
    let mut seen = std::collections::HashSet::new();
    let mut omitted = 0;
    for (i, f) in facts.iter().enumerate() {
        let section = brief.sections.iter().find(|s| s.id == i + 1)?;

        let section_start = markdown.len();
        let mut count = 0;
        for item in section.points.iter().take(4) {
            let Some(hit) = item.source.checked_sub(1).and_then(|index| all.get(index)) else {
                continue;
            };
            let Some(body) = evidence(hit) else { continue };
            let point = &item.summary;
            if !f.hits.iter().any(|h| std::ptr::eq(h, *hit)) {
                continue;
            }
            if !writer::plain(&item.quote, 5, 60)
                || !body.contains(item.quote.trim())
                || !writer::plain(point, 10, 200)
                || !writer::numbers_from(point, body)
                || policy::sensitive(point)
                || point.contains('@')
            {
                continue;
            }
            if !seen.insert((traverse::identity(&hit.url), point.as_str())) {
                continue;
            }
            // Repository names come from canonical links observed in
            // the browser, even if the summary just says "this project".
            let repository = hit.url.strip_prefix("https://github.com/").filter(|_| {
                Url::parse(&hit.url)
                    .ok()
                    .and_then(|url| link(Engine::Github, &url))
                    .is_some_and(|url| url == hit.url)
            });
            let label = hit
                .url
                .strip_prefix("https://x.com/")
                .and_then(|s| s.split_once('/'))
                .map_or_else(
                    || repository.unwrap_or("来源").to_owned(),
                    |(handle, _)| {
                        if body.starts_with("页面自动翻译。") {
                            format!("X · @{handle} · 页面译文")
                        } else {
                            format!("X · @{handle}")
                        }
                    },
                );
            markdown.push_str(&format!("- {point} [{label}]({})\n", hit.url));
            // With no file the on-screen answer is the entire delivery.
            // Keep every checked point, not just the first per search.
            if !saving || count == 0 {
                if let Some(repo) = repository.filter(|&repo| !point.contains(repo)) {
                    answer.push_str(&format!("{repo} · "));
                }
                answer.push_str(point);
                answer.push('\n');
            }
            count += 1;
        }
        if count == 0 && f.hits.is_empty() {
            omitted += 1;
            markdown.push_str(
                "站点明确显示这组查询没有结果。单次检索未命中，无法据此判断相关产品是否存在。\n",
            );
        } else if count == 0 {
            omitted += 1;
            markdown.push_str("本次读取的材料不足以确认这一点。可用下方的检索链接继续核对。\n");
        }
        let section_corpus = f
            .hits
            .iter()
            .filter_map(evidence)
            .collect::<Vec<_>>()
            .join(" ");
        let title = if count == 0
            || !writer::plain(&section.heading, 2, 88)
            || !writer::numbers_from(&section.heading, &section_corpus)
            || policy::sensitive(&section.heading)
        {
            f.label.as_str()
        } else {
            &section.heading
        };
        markdown.insert_str(section_start, &format!("\n## {title}\n\n"));
        total += count;
        let more = f.hits.len().saturating_sub(f.survey.initial);
        let limit = if f.survey.truncated {
            "，后续列表未能核实，统计仅含此前读到的结果"
        } else if f.survey.stagnant >= 3 {
            "，连续三次未读到新结果"
        } else {
            ""
        };
        markdown.push_str(&format!(
            "\n[复查本组搜索]({}) · 首批 {} 条，下滑复读 {} 次，新增 {more} 条{limit}。\n",
            f.address, f.survey.initial, f.survey.scrolls
        ));
    }
    if omitted > 0 {
        answer.insert_str(
            0,
            &format!("有 {omitted} 组缺少可核实材料，相关问题仍待确认。\n"),
        )
    }
    (total > 0).then(|| Draft {
        answer,
        markdown,
        cited: facts.iter().map(|f| f.address.clone()).collect(),
    })
}

pub(super) async fn describe(
    job: &Execution,
    goal: &str,
    settings: &Settings,
    spoken: bool,
    facts: &[Extract],
) -> Result<Option<Draft>> {
    let mut id = 0;
    let questions = facts
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let materials = f
                .hits
                .iter()
                .filter_map(|h| {
                    let text=evidence(h)?;
                    id += 1;
                    Some(json!({"source":id,"url":h.url,"text":text,"opened_original":h.detail.is_some()}))
                })
                .collect::<Vec<_>>();
            json!({"id":i+1,"focus":f.label,"terms":f.text,"materials":materials})
        })
        .collect::<Vec<_>>();
    bridge::append_log(&coverage(facts));
    if !facts.is_empty() && facts.iter().all(|e| e.survey.finished && e.hits.is_empty()) {
        let answer = format!(
            "站点明确显示 {} 组检索均无结果，暂时无法据此回答。",
            facts.len()
        );
        let mut markdown = format!("# 站内检索记录\n\n{answer}\n");
        for e in facts {
            markdown.push_str(&format!("\n- {} [复查本组搜索]({})\n", e.text, e.address));
        }
        return Ok(Some(Draft {
            markdown,
            answer,
            cited: facts.iter().map(|f| f.address.clone()).collect(),
        }));
    }
    if !facts
        .iter()
        .flat_map(|f| &f.hits)
        .any(|h| evidence(h).is_some())
    {
        job.pause_for_page("没有读到可核实的正文，暂不生成报告，已保留检索记录")?;
    }
    let saving = job.journey(|j| j.plan.saves())?;
    let request = json!({"goal":goal,"questions":questions,"date":doudive_macos_sys::local_date()});
    match job.reason(Role::Research, settings, request, spoken).await {
        Ok(value) => Ok(serde_json::from_value::<Brief>(value)
            .ok()
            .and_then(|b| render(facts, b, saving))),
        Err(e) if e.is::<serde_json::Error>() => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_standalone_answer_keeps_each_supported_result_and_names_the_repository() {
        let r = Request::read("用 Safari 在 GitHub 搜索 cli charts，介绍几个项目。")
            .unwrap()
            .unwrap();
        let plan = r.topic_plan("cli charts", "cli charts").unwrap();
        let Goal::Visit(page) = &plan.steps[0].criterion else {
            panic!()
        };
        let a = "Draw bar charts on a terminal.\n";
        let b = "Export diagrams to vector images.\n";
        let rows = [
            (0, Url::parse("https://github.com/alpha/bars").unwrap()),
            (
                a.len(),
                Url::parse("https://github.com/beta/export").unwrap(),
            ),
        ];
        let fact = extract(page, &format!("{a}{b}"), &rows).unwrap();
        let brief = || Brief {
            title: "命令行图表工具".into(),
            sections: vec![Section {
                id: 1,
                heading: "图表显示与导出".into(),
                points: vec![
                    Point {
                        source: 1,
                        quote: "bar charts".into(),
                        summary: "该工具能在终端显示柱状图。".into(),
                    },
                    Point {
                        source: 2,
                        quote: "vector images".into(),
                        summary: "该项目可以将图表导出为矢量图像。".into(),
                    },
                    Point {
                        source: 1,
                        quote: "vector images".into(),
                        summary: "这个说法引用了另一条材料。".into(),
                    },
                ],
            }],
        };
        let standalone = render(std::slice::from_ref(&fact), brief(), false).unwrap();
        assert!(standalone.answer.contains("alpha/bars · 该工具"));
        assert!(standalone.answer.contains("beta/export · 该项目"));
        assert!(!standalone.answer.contains("另一条"));
        let file = render(&[fact], brief(), true).unwrap();
        assert_eq!(file.markdown, standalone.markdown);
        assert!(file
            .markdown
            .contains("[beta/export](https://github.com/beta/export)"));
        assert!(!file.answer.contains("beta/export"));
    }

    #[test]
    fn search_topic_and_output_instructions_have_separate_scopes() {
        for (goal, topic, terms) in [
            (
                "帮我用 Safari 在 GitHub 搜索 Rust 终端图表库，简要说说有哪些项目可以画折线图。",
                "Rust 终端图表库",
                "terminal chart language:Rust",
            ),
            (
                "在 GitHub 用 Safari 搜索 Rust terminal plot，整理几个终端绘图工具的用途。",
                "Rust terminal plot",
                "Rust terminal plot",
            ),
            (
                "请在必应搜索一下高山植物，介绍它们的用途。",
                "高山植物",
                "高山植物",
            ),
            (
                "在 GitHub 搜索 Go 文件系统，列出项目。",
                "Go 文件系统",
                "Go 文件系统",
            ),
        ] {
            let request = Request::read(goal).unwrap().unwrap();
            assert_eq!(request.single_topic(), Some(topic), "{goal}");
            let p = request.topic_plan(topic, terms).unwrap();
            assert_eq!(p.steps.len(), 3);
            assert!(!p.saves());
            assert!(request.topic_plan(topic, "Rust user:private").is_none());
        }
        for goal in [
            "用 Safari 在 GitHub 搜索 Rust terminal plot，再搜索 Rust CLI",
            "在推特搜索极地冰川和南极科考，分别写出进展",
            "在推特搜索海洋塑料，比较地区差异",
        ] {
            assert!(Request::read(goal)
                .unwrap()
                .unwrap()
                .single_topic()
                .is_none());
        }
    }

    #[test]
    fn repository_empty_page_requires_both_count_and_notice() {
        let req = Request::read("在 GitHub 搜索 Rust 图表，列出项目。")
            .unwrap()
            .unwrap();
        let plan = req.topic_plan("Rust 图表", "Rust charts").unwrap();
        let Goal::Read(p) = &plan.steps[1].criterion else {
            panic!()
        };
        let notice = "Your search did not match any repositories";
        let text = format!(
            "repositories Search Results · Rust charts\n0 results  (75 ms)\n0 results\n{notice}"
        );
        assert!(extract(p, &text, &[]).unwrap().hits.is_empty());
        for incomplete in [
            notice,
            "0 results",
            "10 results\nYour search did not match any repositories",
            "Loading",
            "Sign in",
        ] {
            assert!(extract(p, incomplete, &[]).is_none());
        }
        for token in ["language:python", "topic:game-engine", "language:C++"] {
            assert!(github_qualifier(token));
        }
        for token in [
            "user:x",
            "org:company",
            "topic:",
            "topic:https://x",
            "is:private",
        ] {
            assert!(!github_qualifier(token));
        }
    }
}
