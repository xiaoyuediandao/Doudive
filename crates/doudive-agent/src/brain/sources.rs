//! Bind a public reading request once, before asking for any missing
//! source names. All proposed sites go through the same local checks,
//! whether they came from a full plan or a source-only response.
use super::*;
use briefing::{Topic, Vendor};
use doudive_ark::responses::Role;
use planner::Step;
use policy::any;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    sources: Vec<Site>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Site {
    target: String,
    url: String,
}

pub(super) struct WebRequest<'a> {
    goal: &'a str,
    browser: Option<String>,
    output: report::Output,
    urls: Vec<Page>,
    vendors: Vec<Vendor>,
    topic: Option<Topic>,
    official: bool,
    visit: bool,
    literals_only: bool,
}

fn official_site(t: &str, browser: Option<&str>) -> bool {
    any(
        t,
        &[
            "官网",
            "官方网站",
            "官方网页",
            "official site",
            "official website",
        ],
    ) || ((browser.is_some() || t.contains("浏览器"))
        && t.split("官方").skip(1).any(|tail| {
            let rest = tail.trim_start();
            rest.is_empty()
                || rest.starts_with(['，', ',', '。', '、', '；', ';'])
                || ["看看", "看一下", "查一下", "查查"]
                    .iter()
                    .any(|s| rest.starts_with(s))
        }))
}

// The shared suffix in “A 和 B 的官网” belongs to neither name. The
// planner can include it, but cannot combine the two or omit either one.
fn bare_name(s: &str) -> &str {
    let s = s.trim();
    [
        "官方网站",
        "官方网页",
        "官网",
        "官方",
        "网站",
        " official website",
        " official site",
    ]
    .iter()
    .find_map(|word| s.strip_suffix(word))
    .unwrap_or(s)
    .trim_end()
    .trim_end_matches('的')
    .trim_end()
}

fn missing_member(goal: &str, names: &[&str]) -> bool {
    let missing = |name: &str| {
        let name = bare_name(name);
        (2..=40).contains(&name.chars().count())
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || " .+-_".contains(c))
            && !names.contains(&name)
    };
    // Restrict the enumeration check to source phrases. A conjunction in
    // a question (e.g. “比较价格和交付时间”) is not another site.
    for clause in goal.split(['，', ',', '。', '；', ';', '\n']) {
        let clause = clause.trim();
        let subject = if let Some((before, _)) = clause
            .rsplit_once("官方")
            .or_else(|| clause.rsplit_once("官网"))
        {
            [
                "打开", "访问", "阅读", "查阅", "查看", "查询", "浏览", "对比", "比较",
            ]
            .iter()
            .filter_map(|verb| before.rsplit_once(verb).map(|(_, tail)| tail))
            .min_by_key(|tail| tail.len())
            .unwrap_or(before)
        } else if let Some(tail) = clause.strip_prefix("还有").filter(|s| s.ends_with('的')) {
            if missing(tail) {
                return true;
            }
            continue;
        } else {
            continue;
        };
        let list = subject
            .trim_start_matches("还有")
            .replace("以及", "、")
            .replace("还有", "、");
        let mut members = list.split(['、', '与', '和', '及']).peekable();
        let Some(first) = members.next() else {
            continue;
        };
        if members.peek().is_some() && (missing(first) || members.any(missing)) {
            return true;
        }
    }
    false
}

impl<'a> WebRequest<'a> {
    pub fn new(goal: &'a str) -> Result<Self> {
        let instruction = policy::instruction(goal);
        let t = instruction.to_ascii_lowercase();
        let output =
            report::Output::read(goal).context("请明确是否在下载目录新建 Markdown 文件")?;
        ensure!(
            policy::report_positive(goal)
                && !any(
                    &t,
                    &[
                        "输入",
                        "提交",
                        "点击",
                        "付款",
                        "复制",
                        "粘贴",
                        "表单",
                        "登录",
                        "上传",
                        "转发",
                        "发送",
                        "编辑",
                        "删除",
                        "当前网页",
                        "这个页面",
                        "当前页面",
                        "剪贴板",
                        "账号",
                        "账户",
                        "内网",
                        "官方客户端",
                        "公众号",
                        "click ",
                        "type ",
                        "submit ",
                        "upload ",
                        "send ",
                        "edit ",
                    ]
                ),
            "公开资料整理不能代办页面操作或读取私人内容"
        );
        let browser = research::public_browser(&instruction).context("请确认要使用的浏览器名称")?;
        let urls = policy::urls(goal).context("请检查要查阅的公开 HTTPS 地址")?;
        let official = official_site(&t, browser.as_deref());
        let query = report::ReleaseQuery::scan(&instruction);
        let topic = query.release_topic();
        let vendors = query.vendors;
        // Literal sources already establish scope. Subject words need not
        // belong to the optional release catalog's vocabulary. A request
        // for additional sites or discovery still needs a full binding.
        let literals_only = !urls.is_empty()
            && !official
            && vendors.is_empty()
            && !any(
                &t,
                &[
                    "http:",
                    "www.",
                    ".com",
                    ".org",
                    ".net",
                    "还有",
                    "另外打开",
                    "再访问",
                    "再搜索",
                    "搜一下",
                    "全网",
                    "search ",
                    "also visit",
                ],
            );
        ensure!(
            (!urls.is_empty() || official || (!vendors.is_empty() && topic.is_some()))
                && (grounding::asks_for_information(goal)
                    || any(
                        &t,
                        &[
                            "打开", "查阅", "查看", "阅读", "浏览", "访问", "对比", "比较", "查",
                            "整理", "open ", "visit ", "read ", "compare ",
                        ]
                    )),
            "已识别保存要求，请提供要查阅的官网名称或 HTTPS 原文地址"
        );
        let visit = query.visit || browser.is_some() || !urls.is_empty();
        Ok(Self {
            goal,
            browser,
            output,
            urls,
            vendors,
            topic,
            official,
            visit,
            literals_only,
        })
    }

    // Full desktop proposals may only consist of a uniform list, followed
    // by exactly the user's requested answer and publication steps.
    pub fn compile(&self, steps: &[Step]) -> Option<Plan> {
        let steps = if self.output.save {
            steps.strip_suffix(&[Step::Save {}])?
        } else {
            steps
        };
        let read = matches!(steps.first(), Some(Step::Read { .. }));
        let steps = if read {
            steps.strip_suffix(&[Step::Answer {}])?
        } else {
            if self.output.save
                || self.output.format == report::Format::Comparison
                || grounding::wants_reply(self.goal)
                || any(
                    &self.goal.to_ascii_lowercase(),
                    &["总结", "提取", "整理", "汇总", "summarize "],
                )
            {
                return None;
            }
            steps
        };
        let sites = steps
            .iter()
            .map(|s| match s {
                Step::Read { target, url } if read => Some((target.as_str(), url.as_str())),
                Step::Visit { target, url } if !read => Some((target.as_str(), url.as_str())),
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        self.bind(&sites, read).ok()
    }

    fn bind(&self, sites: &[(&str, &str)], read: bool) -> Result<Plan, &'static str> {
        if sites.is_empty() || sites.len() > 8 {
            return Err("请逐个列出要查阅的公开来源，最多八个");
        }
        if self.output.format == report::Format::Comparison && sites.len() < 2 {
            return Err("比较需要至少两个来源，请补齐站点");
        }
        let mut plan = Plan {
            browser: self.browser.clone(),
            ..Default::default()
        };
        let mut rest = self.goal;
        let mut bound = Vec::new();
        let mut names = Vec::new();
        let mut urls = policy::url_literals(self.goal).zip(&self.urls);
        for &(target, url) in sites {
            let exact_url = target.starts_with("https://");
            let name = if exact_url { target } else { bare_name(target) };
            if (!exact_url && !planner::title_in(self.goal, name)) || names.contains(&name) {
                return Err("站点名须逐字取自原指令，且不得重复");
            }
            names.push(name);
            rest = rest
                .split_once(name)
                .ok_or("请按提及顺序列出每个站点，勿重复")?
                .1;
            if exact_url {
                let (_, page) = urls
                    .next()
                    .filter(|(raw, _)| name == *raw && name == url)
                    .ok_or("请按原顺序列出全部 HTTPS 地址，勿增删或改写")?;
                plan.visit(page.clone(), read, true);
                continue;
            }
            let vendor = Vendor::at_start(&name.to_ascii_lowercase())
                .and_then(|(v, tail)| tail.is_empty().then_some(v));
            if let Some(v) = vendor {
                bound.push(v);
                if let Some(topic) = self.topic.filter(|_| read) {
                    // A model cannot override an announcement with a guessed homepage.
                    for source in v.sources(topic) {
                        plan.visit(Page::announcement(source), true, self.visit);
                    }
                    continue;
                }
            }
            let page = policy::explicit_page(url)
                .filter(|p| {
                    self.official
                        && policy::named_root(p, name)
                        && !plan.proposed_hosts.contains(&p.label)
                })
                .ok_or("未能确定公开官网，请提供 HTTPS 原文地址")?;
            plan.proposed_hosts.push(page.label.clone());
            plan.visit(page, read, true);
        }
        if urls.next().is_some() || bound != self.vendors || missing_member(self.goal, &names) {
            return Err("来源不全，请按原顺序包括后补的站点");
        }
        plan.respect_source_order(self.goal);
        if read {
            plan.finish_reading(self.output);
        }
        Ok(plan)
    }

    pub(super) fn literal_plan(&self) -> Option<Plan> {
        if !self.literals_only {
            return None;
        }
        let sites = policy::url_literals(self.goal)
            .map(|url| (url, url))
            .collect::<Vec<_>>();
        self.bind(&sites, true).ok()
    }

    pub async fn resolve(
        &self,
        job: &Execution,
        settings: &Settings,
        spoken: bool,
    ) -> Result<(Plan, planner::Proposal)> {
        ensure!(self.output.save, "缺少保存要求");
        bridge::set_status(PillStatusCode::Thinking, "核对资料来源");
        let catalog = self
            .vendors
            .iter()
            .filter(|_| self.topic.is_some())
            .map(|v| v.name())
            .collect::<Vec<_>>();
        let mut reason = "";
        for round in 0..2 {
            let input = json!({"goal":self.goal,"catalog":catalog,"revision":round,"fix":reason});
            let value = match job.reason(Role::Sources, settings, input, spoken).await {
                Ok(value) => value,
                Err(e) if e.is::<serde_json::Error>() => Value::Null,
                Err(e) => return Err(e),
            };
            let Ok(list) = serde_json::from_value::<List>(value) else {
                reason = "未能识别完整的站点清单，请提供官网名称或 HTTPS 原文地址";
                continue;
            };
            let sites = list
                .sources
                .iter()
                .map(|s| (s.target.as_str(), s.url.as_str()))
                .collect::<Vec<_>>();
            match self.bind(&sites, true) {
                Ok(plan) => {
                    let mut steps = list
                        .sources
                        .into_iter()
                        .map(|s| Step::Read {
                            target: s.target,
                            url: s.url,
                        })
                        .collect::<Vec<_>>();
                    steps.extend([Step::Answer {}, Step::Save {}]);
                    return Ok((plan, planner::Proposal { steps }));
                }
                Err(problem) => reason = problem,
            }
        }
        anyhow::bail!("已识别下载目录和 Markdown。{reason}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_or_reordered_names_cannot_be_silently_dropped_on_replan() {
        let goal = "麻烦用 Chrome 打开火山引擎和阿里云的官方，帮忙盘点这周发了啥新模型，还有腾讯的，在下载文件夹新建一个 MD 文件。";
        assert!(Plan::catalog(goal).is_none());
        let request = WebRequest::new(goal).unwrap();
        let mut sites = [("火山引擎", ""), ("阿里云", ""), ("腾讯", "")];
        let plan = request.bind(&sites, true).unwrap();
        assert!(plan.saves() && plan.proposed_hosts.is_empty());
        assert_eq!(plan.browser.as_deref(), Some("Google Chrome"));
        assert_eq!(plan.steps.len(), 8);
        assert!(request.bind(&sites[..2], true).is_err());
        sites.swap(0, 1);
        assert!(request.bind(&sites, true).is_err());
        assert!(request.bind(&[], true).is_err());
        assert!(request.bind(&[("火山", ""), ("别家", "")], true).is_err());
        for extra in [
            json!({"sources":[{"target":"火山引擎","url":"","path":"~/Desktop/a.md"}]}),
            json!({"sources":[],"steps":[{"kind":"save"}]}),
            json!({"sources":[],"browser":"Terminal"}),
        ] {
            assert!(serde_json::from_value::<List>(extra).is_err());
        }
    }

    #[test]
    fn only_unlisted_roots_need_review_and_bad_roots_never_run() {
        let goal = "用我的浏览器打开火山引擎和星云科技的官方，看看各自的新模型，保存到下载目录的 Markdown 文件";
        assert!(Plan::catalog(goal).is_none());
        let request = WebRequest::new(goal).unwrap();
        let check = |url: &str| request.bind(&[("火山引擎", ""), ("星云科技", url)], true);
        let plan = check("https://www.example.org/").unwrap();
        assert_eq!(plan.proposed_hosts, ["www.example.org"]);
        assert_eq!(plan.steps.len(), 6);
        assert!(plan.saves());
        assert!(request.bind(&[("火山引擎", "")], true).is_err());
        for url in [
            "http://example.org/",
            "https://example.org/login",
            "https://localhost/",
        ] {
            assert!(check(url).is_err());
        }
        let account = goal.replace("官方，", "官方账号，");
        assert!(WebRequest::new(&account).is_err());
    }

    #[test]
    fn explicit_urls_are_inputs_never_save_authority() {
        let goal = "打开 https://example.org/Downloads/notes.md ，看看新发布的内容";
        assert!(!policy::explicit_save(goal));
        assert!(!policy::output_requested(goal));
        let goal =
            "阅读 https://example.org/a 和 https://example.org/b，总结并在下载目录新建 MD 文件";
        let req = WebRequest::new(goal).unwrap();
        let a = "https://example.org/a";
        let b = "https://example.org/b";
        assert!(req.bind(&[(a, a)], true).is_err());
        assert!(req.bind(&[(b, b), (a, a)], true).is_err());
        assert!(req
            .bind(&[(a, a), (b, "https://example.org/c")], true)
            .is_err());
        let plan = req.bind(&[(a, a), (b, b)], true).unwrap();
        assert!(plan.saves());
        assert_eq!(req.literal_plan(), Some(plan));
        assert!(WebRequest::new(
            "阅读 https://example.org/Downloads/notes.md，在下载目录创建 md 文件"
        )
        .is_err());
        let url = "https://example.org/Chrome/compare/aliyun.md";
        let goal = format!("用 Safari 阅读 {url}，然后在下载目录写一个 md 文件");
        let plan = WebRequest::new(&goal).unwrap().literal_plan().unwrap();
        assert_eq!(plan.browser.as_deref(), Some("Safari"));
        assert_eq!(plan.steps.len(), 4);
    }

    #[test]
    fn mixed_urls_and_named_notices_keep_each_source_and_its_order() {
        let web = "https://example.org/aliyun";
        let goal = format!("打开 {web} 和腾讯的官网，看看各自新模型，在下载目录创建 md 文件");
        let req = WebRequest::new(&goal).unwrap();
        assert!(req.literal_plan().is_none());
        let url = (web, web);
        let site = ("腾讯", "");
        let plan = req.bind(&[url, site], true).unwrap();
        assert!(plan.proposed_hosts.is_empty());
        assert!(plan.saves());
        assert_eq!(plan.steps.len(), 6);
        for partial in [
            vec![url],
            vec![site],
            vec![site, url],
            vec![url, ("阿里云", "")],
        ] {
            assert!(req.bind(&partial, true).is_err());
        }
    }
}
