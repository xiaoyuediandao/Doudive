//! Bind what to read separately from how to deliver it. The source catalog
//! knows only names and addresses. The original instruction owns the browser,
//! comparison requirement and permission to create a file.
use super::*;
use briefing::{Topic, Vendor};
use policy::any;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Format {
    Summary,
    Comparison,
    ModelList,
    Research,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Output {
    pub save: bool,
    pub format: Format,
}

impl Output {
    pub fn read(goal: &str) -> Option<Self> {
        let save = policy::explicit_save(goal);
        if !save && policy::output_requested(goal) {
            return None;
        }
        let compare = any(
            &policy::instruction(goal).to_ascii_lowercase(),
            &[
                "对比",
                "比较",
                "异同",
                "区别",
                "差异",
                "横向",
                "compare ",
                "comparison",
                "differences",
            ],
        );
        Some(Self {
            save,
            format: if compare {
                Format::Comparison
            } else {
                Format::Summary
            },
        })
    }
}

struct Brief {
    vendors: Vec<Vendor>,
    topic: Topic,
    visit: bool,
    browser: Option<String>,
    output: Output,
}

impl Brief {
    fn sources(&self) -> Vec<Source> {
        self.vendors
            .iter()
            .flat_map(|v| v.sources(self.topic))
            .collect()
    }

    fn read(goal: &str) -> Option<Self> {
        if goal.len() > 800
            || !focus::plain_request(goal)
            || crate::safety::ask_each(goal)
            || !policy::positive(goal.trim_end_matches(['?', '？', '。', ' ']))
        {
            return None;
        }
        let mut output = Output::read(goal)?;
        let browser = research::public_browser(goal)?;
        let query = ReleaseQuery::scan(goal);
        if !query.closed
            || !query.is_release()
            || query.vendors.is_empty()
            || (output.format == Format::Comparison && query.vendors.len() < 2)
            || (query.file && !output.save)
        {
            return None;
        }
        let visit = browser.is_some() || query.visit;
        if !query.lookup && !visit && output.format != Format::Comparison {
            return None;
        }
        if query.topic() == Topic::Models
            && output.format == Format::Summary
            && !any(goal, &["总结", "分析", "介绍", "梳理", "比较", "解释"])
        {
            output.format = Format::ModelList;
        }
        Some(Self {
            topic: query.topic(),
            vendors: query.vendors,
            visit,
            browser,
            output,
        })
    }
}

impl Page {
    pub(super) fn announcement(source: Source) -> Self {
        Self {
            label: format!("{} · {}", source.vendor.name(), source.topic.label()),
            address: source.address.to_owned(),
            original: Some(source),
            query: None,
        }
    }
}

impl Plan {
    pub(super) fn catalog_subject(goal: &str) -> Option<Self> {
        let brief = Brief::read(goal)?;
        let mut plan = Self::default();
        for source in brief.sources() {
            plan.visit(Page::announcement(source), true, brief.visit);
        }
        plan.browser = brief.browser;
        plan.respect_source_order(goal);
        plan.finish_reading(brief.output);
        Some(plan)
    }
}

// Retain source bindings even in a request needing further interpretation.
// Only a completely understood request may skip the source planner. A
// fourth company, constraint or reference to the screen cannot be dropped.
#[derive(Default)]
pub(super) struct ReleaseQuery {
    pub vendors: Vec<Vendor>,
    models: bool,
    services: bool,
    news: bool,
    recent: bool,
    lookup: bool,
    pub visit: bool,
    file: bool,
    pub closed: bool,
}

impl ReleaseQuery {
    pub fn release_topic(&self) -> Option<Topic> {
        self.is_release().then(|| self.topic())
    }

    fn topic(&self) -> Topic {
        match (self.models, self.services) {
            (true, false) => Topic::Models,
            (false, true) => Topic::Services,
            _ => Topic::Both,
        }
    }

    fn is_release(&self) -> bool {
        self.news || (self.recent && (self.models || self.services))
    }

    pub fn scan(goal: &str) -> Self {
        let after_browser = research::after_browser_prefix(goal);
        let mut q = Self {
            closed: true,
            visit: after_browser.is_some(),
            ..Self::default()
        };
        let text = after_browser.unwrap_or(goal).to_ascii_lowercase();
        let mut rest = text.as_str();
        while let Some(c) = rest.chars().next() {
            if c.is_whitespace() || "，、。？！,!?；;".contains(c) {
                rest = &rest[c.len_utf8()..];
                continue;
            }
            if let Some((vendor, tail)) = Vendor::at_start(rest) {
                if !q.vendors.contains(&vendor) {
                    q.vendors.push(vendor);
                }
                rest = tail;
                continue;
            }
            let Some((word, cue)) = cue(rest, c) else {
                q.closed = false;
                rest = &rest[c.len_utf8()..];
                continue;
            };
            match cue {
                Cue::Models => q.models = true,
                Cue::Services => q.services = true,
                Cue::Release => q.news = true,
                Cue::Recent => q.recent = true,
                Cue::Visit => q.visit = true,
                Cue::Lookup => q.lookup = true,
                Cue::File => q.file = true,
                Cue::Neutral => {}
            }
            rest = &rest[word.len()..];
        }
        q
    }
}

#[derive(Clone, Copy)]
enum Cue {
    Models,
    Services,
    Release,
    Recent,
    Visit,
    Lookup,
    File,
    Neutral,
}

// Only the optional local fast path needs a closed vocabulary. Index by
// first character once for repeated voice captions. Longest phrase wins,
// so “新建” describes a file and cannot make an unrelated query “recent”.
fn cue(text: &str, first: char) -> Option<(&'static str, Cue)> {
    use std::{collections::HashMap, sync::LazyLock};
    type Dictionary = HashMap<char, Vec<(&'static str, Cue)>>;
    static WORDS: LazyLock<Dictionary> = LazyLock::new(|| {
        let mut map = Dictionary::new();
        for (cue, words) in [
            (Cue::Models, "模型 大模型"),
            (Cue::Services, "服务 功能 产品"),
            (Cue::Release, "发布 发了 推出 上线 上架 上新 更新 动态 最新"),
            (Cue::Recent, "最近 近期 新 刚刚 刚"),
            (Cue::Visit, "打开 启动 浏览器 浏览 访问 进入 去官网 进官网 官网看 官网查 官网上看"),
            (Cue::Lookup, "想知道 告诉 查找 查询 查 阅读 查阅 查看 搜索 搜 介绍 什么 哪些 总结 梳理 整理 汇总 看看 看一下 了解 列出"),
            (Cue::File, "下载文件夹 下载目录 downloads markdown .md md 文件 文档 报告
                         写入 写进 写 保存 存到 存入 另存 新建 创建 生成 导出 输出 放到"),
            (Cue::Neutral, "请 麻烦 你 我 帮 给 能 可以 想 要 知道 说说 去 到 在 先 再 然后 之后 接着 最后
                            分别 各自 每家 三家 两家 他们 它们 这几家 大家 自己 的 和 与 及 以及 还有 跟 并且 并
                            一下 一遍 现在 这次 此次 这回 最 了 有 都 内容 版本 公告 平台 ai 人工智能 信息 情况
                            吗 吧 呢 啊 下 呃 额 嗯 使用 用 看 进 官方网站 官方网页 官网 官方 网站 网页 上 从 默认 系统
                            safari 谷歌浏览器 chrome 微软浏览器 edge 火狐 firefox brave browser
                            做 一个 个 一份 份 一 横向 对比 比较 分析 成 把 结果 为 以 格式 里面 里 中"),
        ] {
            for word in words.split_ascii_whitespace() {
                if let Some(ch) = word.chars().next() {
                    map.entry(ch).or_default().push((word, cue));
                }
            }
        }
        for bucket in map.values_mut() {
            bucket.sort_unstable_by_key(|(word, _)| std::cmp::Reverse(word.len()));
        }
        map
    });
    WORDS
        .get(&first)?
        .iter()
        .copied()
        .find(|(word, _)| text.starts_with(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spoken_question_needs_no_screen_or_file() {
        let b = Brief::read("我想知道这次火山引擎发布了什么的额内容。").unwrap();
        assert!(!b.visit && !b.output.save);
        assert_eq!(b.sources().len(), 2);
        let spoken =
            Brief::read("打开 Safari，然后打开火山引擎，官方看看发布了什么新模型").unwrap();
        assert!(spoken.visit);
        assert_eq!(spoken.browser.as_deref(), Some("Safari"));
        assert_eq!(spoken.sources().len(), 1);
    }

    #[test]
    fn comparison_requires_every_named_vendor_and_the_requested_output() {
        let b=Brief::read("打开浏览器访问火山、阿里、腾讯的官网，然后浏览他们最新发布的模型和服务，做一下横向的对比，写个文件到我的下载目录，用md格式吧。").unwrap();
        assert!(b.visit && b.output.save);
        assert_eq!(
            b.vendors,
            [Vendor::Volcengine, Vendor::Aliyun, Vendor::Tencent]
        );
        assert_eq!(b.sources().len(), 5);
        assert_eq!(
            Brief::read("请比较腾讯云和阿里最新上架了哪些模型")
                .unwrap()
                .sources()
                .len(),
            2
        );
    }

    #[test]
    fn named_browsers_and_output_variants_keep_their_meaning() {
        for name in [
            "Google Chrome",
            "Microsoft Edge",
            "Firefox",
            "Safari",
            "Brave Browser",
            "Arc 浏览器",
        ] {
            let goal = format!("用 {name} 打开腾讯和阿里云的官网，看一下各自的新模型，然后在下载文件夹新建一个 Markdown 文件。");
            let plan = Brief::read(&goal).unwrap_or_else(|| panic!("{goal}"));
            assert!(plan.visit && plan.output.save);
            assert_eq!(
                plan.browser.as_deref(),
                Some(name.trim_end_matches(" 浏览器"))
            );
            assert_eq!(plan.output.format, Format::ModelList);
            assert_eq!(plan.vendors, [Vendor::Tencent, Vendor::Aliyun]);
        }
        let b = Brief::read("总结近期腾讯云和火山引擎的模型").unwrap();
        assert_eq!(b.output.format, Format::Summary);
        assert!(!b.output.save && !b.visit);
        let b = Brief::read("对比腾讯和阿里云最新发布的模型").unwrap();
        assert_eq!(b.output.format, Format::Comparison);
        for goal in [
            "用 Safri 浏览器打开阿里云的官网，查查最新模型",
            "用 Safari 和 Firefox 打开阿里云的官网，看一下最新模型",
            "用我的浏览器打开腾讯的官方账号，看看最近发布的模型",
        ] {
            assert!(Brief::read(goal).is_none(), "{goal}");
        }
    }

    #[test]
    fn no_interpreting_a_fragment_as_an_independent_instruction() {
        for goal in [
            "打开 Safari",
            "看看这里火山引擎发布了什么",
            "把当前页面上的火山更新内容给我",
            "想知道火山引擎发布了什么，别打开浏览器",
            "不要查询阿里最新模型",
            "查查阿里和百度有什么新模型",
            "比较阿里和腾讯最近的模型，生成 PDF",
            "如果我说打开火山看看新模型",
            "他说想知道火山最新发布了什么",
            "打开火山引擎官网看新模型，点击这个",
            "查火山最新模型，直接发给我",
            "查火山最新模型，不要写 md 文件到下载目录",
            "查火山新模型写到下载目录 md 文件并删除旧文件",
            "查火山最新模型，文件写入 ~/Downloads/a.md",
            "查火山最新模型，保存为 md 吗？",
        ] {
            assert!(Brief::read(goal).is_none(), "{goal}");
        }
    }
}
