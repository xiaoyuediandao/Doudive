use anyhow::{ensure, Result};
use std::process::Command;
pub const UTTERANCES: &[(&str, &str)] = &[
    (
        "Tingting",
        "请先点击素材库，再点击历史记录，再点击收藏夹，再点击财务月报，再点击查看来源。",
    ),
    (
        "Tingting",
        "请先点击草稿箱，再点击团队相册，再点击全部标签，再点击运营周报，再点击切换视图。",
    ),
    (
        "Tingting",
        "请先点击近期报告，然后点击资产清单，最后点击存储位置。",
    ),
    ("Tingting", "点击共享目录，再点击概览，再点击合同附录。"),
    ("Tingting", "点击用量统计，再点击折线图，再点击数据来源。"),
    (
        "Tingting",
        "请先点击重点关注，再点击新建分组，最后点击查看详情。",
    ),
    ("Tingting", "换个任务，打开公司目录。"),
    ("Tingting", "刚才他说换个任务打开公司目录。"),
    ("Meijia", "请先点击图书馆，再点击已收藏，再点击完整目录。"),
    ("Meijia", "请点击通讯录，再点击合作伙伴，最后点击切换视图。"),
    ("Meijia", "我没有让你换个任务，打开通讯录是他刚才说的。"),
    ("Meijia", "继续刚才的任务。"),
];

// Entirely separate prompts for a second pass after choosing a route.
// Repeated endings, homophones and unrelated verbs make length insufficient.
pub const HOLDOUT: &[(&str, &str)] = &[
    (
        "Tingting",
        "请先点击设计中心，再点击演示资料，再点击产品画册，再点击冬季特刊，再点击切换视图。",
    ),
    (
        "Tingting",
        "请先点击项目简报，再点击过去一年，再点击版本历史，再点击团队日志，再点击收藏夹。",
    ),
    ("Tingting", "依次点击设备列表、运行记录、总览和详细信息。"),
    (
        "Tingting",
        "请先点击周报，再点击文章目录，再点击图形效果，再点击合并视图。",
    ),
    (
        "Tingting",
        "点击版式预览，然后点击双页显示，最后点击上一页。",
    ),
    ("Tingting", "先点击行程单，再点击出发城市，再点击上海虹桥。"),
    ("Tingting", "点开学习中心，先看看公开课程，再看看个人收藏。"),
    ("Tingting", "我在打电话，先不要切换视图。"),
    (
        "Meijia",
        "请先点击会议中心，再点击近期安排，再点击值班计划，再点击全部成员。",
    ),
    (
        "Meijia",
        "先点击文件列表，再点击公告目录，最后点击文档摘要。",
    ),
    ("Meijia", "点击工具箱，再点击格式刷，再点击预览。"),
    ("Meijia", "先别点下一页，我还在看附件。"),
];

// Held apart from both initial sets and from the desktop fixtures. Vary
// rate and speaker. The quoted/negated examples must retain the beginning.
pub const VARIABLE: &[(&str, &str)] = &[
    (
        "Tingting",
        "先点击最近访问，再点击规划草案，再点击阶段划分，最后点击参考文档。",
    ),
    ("Meijia", "空白画布旁边有个图层列表，你帮我圈一下。"),
    ("Tingting", "先不要点结束，刚才的修改还没有保存。"),
    ("Meijia", "我接个电话，你还按原来的目标继续找。"),
    ("Tingting", "刚才旁边的人说换个任务，不用管他。"),
    ("Meijia", "换个任务，打开在线帮助。"),
    (
        "Tingting",
        "请先点击收件箱，再点击草稿，再点击共享文件夹，再点击出差申请，再点击预览。",
    ),
    ("Meijia", "点一下站内搜索，不是浏览器的地址栏。"),
    (
        "Tingting",
        "先点击最近使用，再点击快速收藏，然后点击图文排版，最后点击我的模板。",
    ),
    ("Meijia", "停一下，刚才那段我自己来。"),
    ("Tingting", "喂，我正在开会，等会给你回过去。"),
    (
        "Meijia",
        "请先点击文档中心，再点击资料归档，再点击列表视图。",
    ),
    ("Tingting", "他说的是继续刚才的任务。"),
    ("Meijia", "点击设备管理，选择耳机，然后打开降噪。"),
    ("Tingting", "别打开云端备份，先回到原来的页面。"),
    ("Meijia", "把选中的段落写得更正式一点，保留所有日期和金额。"),
    (
        "Tingting",
        "从左侧选择我的关注，再点进最新发布，最后查看原文。",
    ),
    (
        "Meijia",
        "先点击文件夹，再点击文稿，再点击项目进度，最后点击查看详情。",
    ),
];
pub fn compact(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn sample(
    dir: &std::path::Path,
    index: usize,
    voice: &str,
    text: &str,
    rate: &str,
) -> Result<Vec<u8>> {
    let aiff = dir.join(format!("sample-{index}.aiff"));
    let wave = dir.join(format!("sample-{index}.wav"));
    ensure!(
        !aiff.exists() && !wave.exists(),
        "expected an unused sample directory"
    );
    ensure!(
        Command::new("/usr/bin/say")
            .args(["-v", voice, "-r", rate, "-o"])
            .arg(&aiff)
            .arg(text)
            .status()?
            .success(),
        "no TTS voice installed"
    );
    ensure!(
        Command::new("/usr/bin/afconvert")
            .args(["-f", "WAVE", "-d", "LEI16@16000", "-c", "1"])
            .arg(aiff)
            .arg(&wave)
            .status()?
            .success(),
        "invalid fixture"
    );
    Ok(std::fs::read(wave)?)
}
