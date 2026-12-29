//! Repeated article links expose both the composite label and individual
//! lines. Derive fields from the local heading, date and repeated tag,
//! retaining empty fields even when a particular card has no excerpt.
use super::*;

fn date_like(value: &str) -> bool {
    if value.len() > 55 {
        return false;
    }
    let numbers = value
        .split(|c: char| !c.is_ascii_digit())
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>();
    if !numbers
        .iter()
        .any(|s| s.len() == 4 && s.parse::<u16>().is_ok_and(|v| (1500..=2200).contains(&v)))
    {
        return false;
    }
    if numbers.len() == 3
        && (value.contains(['-', '/', '.']) || value.contains('月') && value.contains('年'))
    {
        return value
            .chars()
            .all(|c| c.is_ascii_digit() || c.is_whitespace() || "-./年月日".contains(c));
    }
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    numbers.len() == 2
        && value.split_whitespace().any(|s| {
            s.get(..3)
                .is_some_and(|m| months.contains(&m.to_ascii_lowercase().as_str()))
        })
}

pub(super) fn cards(nodes: &[Node], ids: &[usize], page: u16) -> Option<WebRows> {
    let mut items = Vec::with_capacity(ids.len());
    for &i in ids {
        let card = &nodes[i];
        if !matches!(card.role, Link | Item | Group) {
            return None;
        }
        let mut headings = (i + 1..card.end).filter(|&k| nodes[k].role == Heading);
        let heading = headings.next()?;
        if headings.next().is_some() {
            return None;
        }
        let title = text(nodes, heading);
        if title.is_empty() {
            return None;
        }
        let mut date = String::new();
        let mut content = vec![];
        for n in &nodes[nodes[heading].end..card.end] {
            if n.role != Text || n.text.is_empty() || decoration(&n.text) {
                continue;
            }
            if date.is_empty() && date_like(&n.text) {
                date = clean(&n.text);
            } else {
                content.push(clean(&n.text));
            }
        }
        items.push((title, date, content));
    }
    if items.iter().filter(|(_, date, _)| !date.is_empty()).count() * 3 < items.len() * 2 {
        return None;
    }
    let mut labels = std::collections::HashMap::new();
    for (_, _, lines) in &items {
        if let Some(t) = lines.last().filter(|t| t.chars().count() <= 36) {
            *labels.entry(t.clone()).or_insert(0usize) += 1;
        }
    }
    // A short, consistently repeated final line is independent of an
    // optional excerpt. Never move a date or title to fill a missing one.
    let tagged = labels.values().filter(|&&v| v >= 2).sum::<usize>() * 3 >= 2 * items.len();
    let mut rows = vec![];
    let mut has_body = false;
    for (title, date, mut lines) in items {
        let tag = if tagged
            && lines
                .last()
                .is_some_and(|s| labels.get(s).is_some_and(|v| *v >= 2 || lines.len() > 1))
        {
            lines.pop().unwrap_or_default()
        } else {
            String::new()
        };
        has_body |= !lines.is_empty();
        let mut cells = vec![title, date, lines.join(" · ")];
        if tagged {
            cells.push(tag);
        }
        rows.push(WebRecord { page, cells });
    }
    let mut headers = vec!["标题".into(), "日期".into()];
    if has_body {
        headers.push("摘要".into())
    } else {
        for r in &mut rows {
            r.cells.remove(2);
        }
    }
    if tagged {
        headers.push("标签".into());
    }
    Some(WebRows::Records {
        headers,
        rows,
        is_table: false,
    })
}

// Ranked lists commonly put the title and its metadata on adjacent
// physical rows. Pair them by the contiguous, explicit displayed rank,
// never by a fixed number of rows or a website-specific label.
pub(super) fn numbered(nodes: &[Node], grid: &[Vec<usize>], page: u16) -> Option<WebRows> {
    if marked_header(nodes, &grid[0]) {
        return None;
    }
    let rank = |row: &[usize]| {
        let label = text(nodes, *row.first()?);
        let digits = label.trim_end_matches(['.', ')', '、', '．']);
        digits
            .parse::<u32>()
            .ok()
            .filter(|v| *v > 0 && *v < 1_000_000)
    };
    let mut expected = rank(&grid[0])?;
    let mut rows = Vec::new();
    let mut start = 0;
    let mut details = 0;
    while start < grid.len() {
        let row = &grid[start];
        if row.len() != grid[0].len() || rank(row) != Some(expected) {
            return None;
        }
        let mut links = row[1..]
            .iter()
            .flat_map(|&i| contents(nodes, i))
            .filter(|n| n.role == Link && !n.text.is_empty());
        let title = clean(&links.next()?.text);
        let related = links
            .map(|n| clean(&n.text))
            .collect::<Vec<_>>()
            .join(" · ");
        let mut end = start + 1;
        let mut info = vec![];
        while end < grid.len() && rank(&grid[end]).is_none() {
            let extra = &grid[end];
            if extra.len() > row.len() || end > start + 2 {
                return None;
            }
            for &k in extra {
                let value = text(nodes, k);
                if !value.is_empty() && !decoration(&value) {
                    info.push(value);
                }
            }
            end += 1;
        }
        if !info.is_empty() {
            details += 1;
        }
        rows.push(WebRecord {
            page,
            cells: vec![title, expected.to_string(), related, info.join(" · ")],
        });
        start = end;
        expected += 1;
    }
    (rows.len() >= 3 && details * 2 >= rows.len()).then(|| WebRows::Records {
        headers: ["标题", "原序号", "关联文字", "补充信息"]
            .map(str::to_owned)
            .to_vec(),
        rows,
        is_table: false,
    })
}
