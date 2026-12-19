//! The executable plan is derived only from the admitted request. An
//! unknown word, site, destination or constraint returns to the regular
//! planner. Model text and page text never select a host or an output path.
use super::super::requested_browser;
use crate::orchestrator::focus;

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub(super) enum Vendor {
    Volcengine,
    Aliyun,
    Tencent,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub(super) enum Topic {
    Models,
    Services,
    Both,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub(super) struct Source {
    pub vendor: Vendor,
    pub topic: Topic,
    pub address: &'static str,
}

impl Vendor {
    pub fn name(self) -> &'static str {
        match self {
            Self::Volcengine => "火山方舟",
            Self::Aliyun => "阿里云百炼",
            Self::Tencent => "腾讯云 TokenHub",
        }
    }
    pub fn site(self) -> &'static str {
        match self {
            Self::Volcengine => "volcengine.com",
            Self::Aliyun => "aliyun.com",
            Self::Tencent => "tencent.com",
        }
    }
    fn documents(self) -> &'static [(Topic, &'static str)] {
        match self {
            Self::Volcengine => &[
                (
                    Topic::Models,
                    "https://docs.volcengine.com/docs/ark/model-release-announcement?lang=zh",
                ),
                (
                    Topic::Services,
                    "https://docs.volcengine.com/docs/ark/product-update-announcements?lang=zh",
                ),
            ],
            Self::Aliyun => &[
                (
                    Topic::Models,
                    "https://help.aliyun.com/zh/model-studio/newly-released-models",
                ),
                (
                    Topic::Services,
                    "https://help.aliyun.com/zh/model-studio/model-release-notes",
                ),
            ],
            Self::Tencent => &[(
                Topic::Both,
                "https://cloud.tencent.com/document/product/1823/130675",
            )],
        }
    }
}

impl Topic {
    pub fn label(self) -> &'static str {
        match self {
            Self::Models => "模型上新",
            Self::Services => "平台服务",
            Self::Both => "模型与平台动态",
        }
    }
}

#[derive(Debug, PartialEq, Eq, Clone)]
pub(in crate::orchestrator) struct Brief {
    pub(super) vendors: Vec<Vendor>,
    pub(super) topic: Topic,
    pub(super) visit: bool,
    pub(super) browser: Option<String>,
    pub(super) save: bool,
}

impl Brief {
    pub fn independent(&self) -> bool {
        !self.visit && !self.save
    }

    pub(super) fn sources(&self) -> Vec<Source> {
        self.vendors
            .iter()
            .flat_map(|&vendor| {
                vendor
                    .documents()
                    .iter()
                    .filter_map(move |&(topic, address)| {
                        (topic == self.topic || topic == Topic::Both || self.topic == Topic::Both)
                            .then_some(Source {
                                vendor,
                                topic,
                                address,
                            })
                    })
            })
            .collect()
    }

    pub fn read(goal: &str) -> Option<Self> {
        if goal.len() > 800 || !focus::plain_request(goal) || crate::safety::ask_each(goal) {
            return None;
        }
        let text: String = goal
            .to_ascii_lowercase()
            .chars()
            .filter(|c| !c.is_whitespace() && !"，、。？！,!?；;".contains(*c))
            .collect();
        let has = |options: &[&str]| options.iter().any(|s| text.contains(s));
        if !has(&[
            "发布",
            "上线",
            "上架",
            "上新",
            "更新",
            "动态",
            "最新",
            "新模型",
            "新服务",
        ]) {
            return None;
        }
        let browser = requested_browser(goal, "")?;
        let visit = browser.is_some()
            || has(&[
                "浏览器",
                "浏览",
                "访问",
                "打开",
                "官网看",
                "官网查",
                "官网上看",
                "去官网",
                "进官网",
            ]);
        let query = has(&[
            "想知道",
            "告诉我",
            "查",
            "介绍",
            "有什么",
            "什么",
            "哪些",
            "对比",
            "比较",
            "总结",
            "梳理",
            "整理",
            "看看",
            "看一下",
            "了解",
        ]);
        if !query && !visit {
            return None;
        }
        let save = has(&[
            "写", "生成", "存", "创建", "导出", "输出", "文件", "报告", "文档", "下载", "md",
            "markdown",
        ]);
        if save
            && (!has(&["下载目录", "下载文件夹", "downloads"])
                || !has(&["写", "保存", "生成", "存到", "创建", "导出", "输出", "存入"])
                || !has(&["md", "markdown"])
                || goal.contains(['?', '？']))
        {
            return None;
        }

        // Recognize complete words only. In particular, a negation, UI
        // reference, quoted request, arbitrary URL or fourth vendor cannot
        // be erased by a shorter known substring.
        let vendors = [
            (
                Vendor::Volcengine,
                &["火山引擎", "火山方舟", "火山", "volcengine"][..],
            ),
            (
                Vendor::Aliyun,
                &["阿里云百炼", "阿里云", "阿里", "百炼", "aliyun"][..],
            ),
            (Vendor::Tencent, &["腾讯云", "腾讯", "混元", "tokenhub"][..]),
        ];
        let mut ordered = Vec::new();
        let mut rest = text.as_str();
        while !rest.is_empty() {
            if let Some((vendor, tail)) = vendors.iter().find_map(|(v, names)| {
                names
                    .iter()
                    .find_map(|name| rest.strip_prefix(name).map(|tail| (*v, tail)))
            }) {
                if !ordered.contains(&vendor) {
                    ordered.push(vendor);
                }
                rest = tail;
                continue;
            }
            rest = WORDS
                .iter()
                .filter_map(|word| rest.strip_prefix(word))
                .min_by_key(|s| s.len())?;
        }
        if ordered.is_empty() || (ordered.len() == 1 && has(&["对比", "比较", "横向"])) {
            return None;
        }
        let topic = match (has(&["模型"]), has(&["服务", "功能", "产品"])) {
            (true, false) => Topic::Models,
            (false, true) => Topic::Services,
            _ => Topic::Both,
        };
        Some(Self {
            vendors: ordered,
            topic,
            visit,
            browser,
            save,
        })
    }
}

const WORDS: &[&str] = &[
    "请",
    "麻烦",
    "你",
    "我",
    "帮",
    "给",
    "能",
    "可以",
    "想",
    "知道",
    "了解",
    "告诉",
    "介绍",
    "说说",
    "去",
    "到",
    "在",
    "先",
    "再",
    "然后",
    "之后",
    "接着",
    "最后",
    "分别",
    "各自",
    "每家",
    "三家",
    "两家",
    "他们",
    "它们",
    "这几家",
    "大家",
    "自己",
    "的",
    "和",
    "与",
    "及",
    "以及",
    "还有",
    "跟",
    "并",
    "一下",
    "一遍",
    "现在",
    "最近",
    "近期",
    "这次",
    "此次",
    "这回",
    "最",
    "刚",
    "刚刚",
    "新",
    "了",
    "什么",
    "哪些",
    "有",
    "都",
    "内容",
    "动态",
    "发布",
    "推出",
    "上架",
    "上线",
    "上新",
    "更新",
    "版本",
    "公告",
    "模型",
    "大模型",
    "服务",
    "平台",
    "功能",
    "产品",
    "ai",
    "人工智能",
    "信息",
    "情况",
    "吗",
    "吧",
    "呢",
    "啊",
    "下",
    "呃",
    "额",
    "嗯",
    "打开",
    "启动",
    "使用",
    "用",
    "浏览器",
    "浏览",
    "查",
    "查询",
    "查找",
    "搜",
    "搜索",
    "看",
    "访问",
    "进",
    "官网",
    "官方网站",
    "官方",
    "网站",
    "网页",
    "上",
    "从",
    "默认",
    "safari",
    "谷歌浏览器",
    "googlechrome",
    "chrome",
    "微软浏览器",
    "edge",
    "microsoftedge",
    "火狐",
    "firefox",
    "brave",
    "bravebrowser",
    "做",
    "一个",
    "个",
    "一份",
    "份",
    "一",
    "横向",
    "对比",
    "比较",
    "分析",
    "总结",
    "整理",
    "梳理",
    "汇总",
    "写",
    "成",
    "创建",
    "生成",
    "保存",
    "存到",
    "存入",
    "输出",
    "导出",
    "放到",
    "并且",
    "把",
    "结果",
    "文件",
    "文档",
    "报告",
    "为",
    "以",
    "格式",
    "下载目录",
    "下载文件夹",
    "downloads",
    "里",
    "里面",
    "中",
    "markdown",
    "md",
    ".md",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spoken_question_needs_no_screen_or_file() {
        let b = Brief::read("我想知道这次火山引擎发布了什么的额内容。").unwrap();
        assert!(b.independent());
        assert_eq!(b.sources().len(), 2);
        let spoken =
            Brief::read("打开 Safari，然后打开火山引擎，官方看看发布了什么新模型").unwrap();
        assert!(!spoken.independent());
        assert_eq!(spoken.browser.as_deref(), Some("Safari"));
        assert_eq!(spoken.sources().len(), 1);
    }

    #[test]
    fn comparison_requires_every_named_vendor_and_the_requested_output() {
        let b=Brief::read("打开浏览器访问火山、阿里、腾讯的官网，然后浏览他们最新发布的模型和服务，做一下横向的对比，写个文件到我的下载目录，用md格式吧。").unwrap();
        assert!(b.visit && b.save);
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
