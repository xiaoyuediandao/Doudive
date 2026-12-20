//! A listing can be answered directly when the dated notice has a
//! recognizable model row. All strings in an entry are exact fields of
//! that notice. A missing or changed layout goes to normal summarization.
use super::plan::{Source, Topic, Vendor};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(in crate::orchestrator) struct Model {
    pub name: String,
    pub provider: String,
    pub status: String,
    pub kind: String,
}

fn identifier(s: &str) -> bool {
    (3..=90).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.ends_with(|c: char| c.is_ascii_alphanumeric())
        && s.bytes().any(|b| b.is_ascii_alphabetic())
        && s.bytes().any(|b| b.is_ascii_digit() || b == b'-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._/ +".contains(&b))
        && !s.contains("..")
        && !s.contains("//")
}

impl Source {
    pub fn models(self, text: &str) -> Vec<Model> {
        if self.topic != Topic::Models {
            return Vec::new();
        }
        let mut rows = Vec::new();
        let mut add = |name: &str, provider: &str, status: &str, kind: &str| {
            if identifier(name) && !rows.iter().any(|m: &Model| m.name == name) && rows.len() < 12 {
                rows.push(Model {
                    name: name.to_owned(),
                    provider: provider.to_owned(),
                    status: status.to_owned(),
                    kind: kind.to_owned(),
                });
            }
        };
        match self.vendor {
            Vendor::Volcengine => {
                // The ID and model type precede the release status. An
                // ordinary update or a dated suffix isn't a new release.
                let fields = text.split_whitespace().collect::<Vec<_>>();
                let has_provider = text.contains("提供方 模型 ID");
                for (index, row) in fields.windows(3).enumerate() {
                    let status = match row[2] {
                        "新发布" => "新发布",
                        "新发布（邀测）" => "新发布（邀测）",
                        _ => continue,
                    };
                    if row[1].ends_with("模型")
                        && row[1].chars().count() <= 20
                        && row[1].chars().all(char::is_alphanumeric)
                    {
                        let provider = index.checked_sub(1).map(|i| fields[i]).filter(|name| {
                            has_provider
                                && (2..=16).contains(&name.chars().count())
                                && name.chars().all(char::is_alphanumeric)
                                && name.chars().any(char::is_alphabetic)
                        });
                        add(row[0], provider.unwrap_or(""), status, row[1]);
                    }
                }
            }
            Vendor::Aliyun => {
                // The first heading under an ISO date is a catalog ID.
                // Do not label a third-party listing as an in-house launch.
                let mut fields = text.split_whitespace();
                if let (Some(date), Some(name)) = (fields.next(), fields.next()) {
                    if date.len() == 10 && date.as_bytes()[4] == b'-' && date.as_bytes()[7] == b'-'
                    {
                        let category = fields.next().filter(|s| {
                            s.chars().count() <= 24
                                && s.split('、').all(|item| {
                                    matches!(
                                        item,
                                        "文本生成"
                                            | "视觉理解"
                                            | "深度思考"
                                            | "视频生成"
                                            | "图像生成"
                                            | "图像编辑"
                                            | "语音合成"
                                            | "语音识别"
                                            | "向量化"
                                            | "多模态理解"
                                    )
                                })
                        });
                        add(name, "", "上架或更新", category.unwrap_or(""));
                    }
                }
            }
            Vendor::Tencent => {
                if let Some((ids, _)) = text
                    .strip_prefix("新增支持模型 新增支持 ")
                    .and_then(|s| s.split_once("模型"))
                {
                    for id in ids.split('、') {
                        add(id.trim(), "", "新增支持", "");
                    }
                }
            }
        }
        rows
    }
}
