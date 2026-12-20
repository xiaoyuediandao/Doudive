//! Static release resources only. The caller binds the requested topic,
//! browser and output before any access. No URL comes from model text.
#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub(in crate::orchestrator) enum Vendor {
    Volcengine,
    Aliyun,
    Tencent,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub(in crate::orchestrator) enum Topic {
    Models,
    Services,
    Both,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy, Hash)]
pub(in crate::orchestrator) struct Source {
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
    pub fn at_start(text: &str) -> Option<(Self, &str)> {
        const NAMES: &[(Vendor, &[&str])] = &[
            (
                Vendor::Volcengine,
                &["火山引擎", "火山方舟", "火山", "volcengine"],
            ),
            (
                Vendor::Aliyun,
                &["阿里云百炼", "阿里云", "阿里", "百炼", "aliyun"],
            ),
            (Vendor::Tencent, &["腾讯云", "腾讯", "混元", "tokenhub"]),
        ];
        NAMES.iter().find_map(|(vendor, names)| {
            names
                .iter()
                .find_map(|name| text.strip_prefix(name).map(|tail| (*vendor, tail)))
        })
    }

    pub fn sources(self, requested: Topic) -> impl Iterator<Item = Source> {
        self.documents()
            .iter()
            .filter_map(move |&(topic, address)| {
                (topic == requested || topic == Topic::Both || requested == Topic::Both).then_some(
                    Source {
                        vendor: self,
                        topic: if topic == Topic::Both {
                            requested
                        } else {
                            topic
                        },
                        address,
                    },
                )
            })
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
