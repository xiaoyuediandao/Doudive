use super::*;
use std::collections::BTreeMap;
mod articles;

fn field_names(labels: Vec<String>) -> Vec<String> {
    let mut taken = HashSet::new();
    labels
        .into_iter()
        .enumerate()
        .map(|(i, s)| {
            let mut key = if s.is_empty() {
                format!("字段 {}", i + 1)
            } else {
                s
            };
            let original = key.clone();
            let mut n = 1;
            while !taken.insert(key.to_lowercase()) {
                n += 1;
                key = format!("{original} ({n})");
            }
            key
        })
        .collect()
}
fn grids(nodes: &[Node]) -> Vec<Vec<Vec<usize>>> {
    let mut result = Vec::new();
    for (idx, n) in nodes.iter().enumerate().filter(|(_, n)| n.role == Table) {
        let mut rows = vec![];
        for j in idx + 1..n.end {
            let row = &nodes[j];
            if row.role != Row {
                continue;
            }
            let cells = (j + 1..row.end)
                .filter(|&k| matches!(nodes[k].role, Cell | Header) && nodes[k].parent == Some(j))
                .collect::<Vec<_>>();
            if !cells.is_empty() && cells.iter().any(|&k| !text(nodes, k).is_empty()) {
                rows.push(cells);
            }
        }
        if rows.len() >= 2 && rows[0].len() >= 2 {
            result.push(rows);
        }
    }
    result
}
fn marked_header(nodes: &[Node], row: &[usize]) -> bool {
    row.iter().any(|&k| {
        nodes[k].role == Header
            || contents(nodes, k)
                .iter()
                .any(|v| v.role == Button && v.text.to_ascii_lowercase().contains("sort"))
    })
}
pub(super) fn table(nodes: &[Node], page: u16) -> Result<WebRows> {
    let mut grids = grids(nodes);
    ensure!(
        grids.len() == 1,
        "未找到唯一的网页数据表，请先定位到目标表格"
    );
    let grid = grids.pop().context("未读取到表格")?;
    let marked = marked_header(nodes, &grid[0]);
    let mut rows = grid
        .iter()
        .map(|r| r.iter().map(|&k| text(nodes, k)).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let width = rows[0].len();
    ensure!(
        width <= MAX_FIELDS && rows.iter().all(|r| r.len() == width),
        "表格含合并列或各行列数不一，未错位填充"
    );
    // Duplicate footer labels and sortable headings are strong proof. On a
    // headerless table preserve row 1, even if it happens to be all text.
    let repeated = rows.len() > 2 && rows.first() == rows.last();
    let headers = if marked || repeated {
        if repeated {
            rows.pop();
        }
        field_names(rows.remove(0))
    } else {
        field_names(vec![String::new(); width])
    };
    let rows = rows
        .into_iter()
        .map(|cells| WebRecord { page, cells })
        .collect();
    Ok(WebRows::Records {
        headers,
        rows,
        is_table: true,
    })
}

// A visual list is often marked up as a table of links. Preserve its
// section headings as data, not as records. Require one consistent title
// column and retain the other cells in reading order.
fn linked_rows(nodes: &[Node], grid: &[Vec<usize>], page: u16) -> Option<WebRows> {
    let mut rows = vec![];
    let mut group = String::new();
    let mut title_col = None;
    if marked_header(nodes, &grid[0]) || grid[0].len() > 6 {
        return None;
    }
    for row in grid {
        let mut fields = row.iter().map(|&i| text(nodes, i)).collect::<Vec<_>>();
        let mut titles = row.iter().enumerate().filter(|(_, i)| {
            contents(nodes, **i)
                .iter()
                .any(|v| v.role == Link && !v.text.is_empty())
        });
        let Some((col, _)) = titles.next() else {
            if fields.iter().filter(|v| !v.is_empty()).count() != 1
                || !row
                    .iter()
                    .any(|&i| contents(nodes, i).iter().any(|v| v.role == Heading))
            {
                return None;
            }
            group = fields.into_iter().find(|v| !v.is_empty())?;
            continue;
        };
        if titles.next().is_some()
            || title_col.is_some_and(|c| c != col)
            || row.len() != grid[0].len()
            || fields[col].is_empty()
        {
            return None;
        }
        title_col = Some(col);
        let title = fields.remove(col);
        fields.retain(|v| !v.is_empty());
        rows.push(WebRecord {
            page,
            cells: vec![title, fields.join(" · "), group.clone()],
        });
    }
    (rows.len() >= 3).then(|| WebRows::Records {
        is_table: false,
        headers: ["标题", "补充信息", "分组"].map(str::to_owned).to_vec(),
        rows,
    })
}

fn headline(s: &str) -> bool {
    s.chars().count() >= 6 && s.chars().filter(|c| c.is_alphabetic()).count() >= 3
}
fn decoration(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "next"
            | "previous"
            | "下一页"
            | "上一页"
            | "更多"
            | "more"
            | "read more"
            | "(about)"
            | "详情"
            | "查看详情"
            | "点击查看"
    )
}
fn collect_list(nodes: &[Node], page: u16, ids: &[usize], grouped: bool) -> Result<WebRows> {
    let mut result = vec![];
    let mut bylines = 0;
    for (j, &i) in ids.iter().enumerate() {
        let n = &nodes[i];
        let start = if grouped {
            (i + 1..n.end)
                .find(|&q| {
                    matches!(nodes[q].role, Heading | Link | Text) && headline(&nodes[q].text)
                })
                .context("列表标题缺失")?
        } else {
            i
        };
        let main = &nodes[start];
        let mut extra = vec![];
        let mut links = vec![];
        let mut author = None;
        let end = if grouped {
            n.end
        } else {
            let next = ids
                .get(j + 1)
                .copied()
                .unwrap_or_else(|| n.parent.map_or(nodes.len(), |v| nodes[v].end));
            let typical = if j > 0 {
                n.rect[1] - nodes[ids[j - 1]].rect[1]
            } else {
                nodes[ids[1]].rect[1] - n.rect[1]
            };
            let max_y = n.rect[1] + typical.max(n.rect[3] + 12).clamp(28, 550);
            (main.end..next)
                .find(|&k| {
                    let t = &nodes[k];
                    (t.parent == n.parent && (t.rect[1] >= max_y || t.rect[0] < n.rect[0] - 8))
                        || t.role == List
                })
                .unwrap_or(next)
        };
        let mut k = main.end;
        while k < end {
            let v = &nodes[k];
            let s = v.text.trim();
            if matches!(v.role, Link | Heading | Text)
                && !s.is_empty()
                && s != main.text
                && !decoration(s)
            {
                if matches!(
                    s.to_ascii_lowercase().as_str(),
                    "by" | "作者" | "作者：" | "作者:"
                ) && k + 1 < end
                    && matches!(nodes[k + 1].role, Text | Link)
                {
                    author = Some(clean(&nodes[k + 1].text));
                    k = nodes[k + 1].end;
                    continue;
                }
                if v.role == Link {
                    links.push(clean(s))
                } else if !matches!(
                    s.to_ascii_lowercase().as_str(),
                    "tags:" | "标签：" | "标签:"
                ) {
                    extra.push(clean(s))
                }
                k = v.end;
            } else {
                k += 1;
            }
        }
        if let Some(value) = author {
            bylines += 1;
            extra.insert(0, value);
        }
        result.push(WebRecord {
            page,
            cells: vec![clean(&main.text), extra.join(" · "), links.join(" · ")],
        });
    }
    let labels = if result.len() == bylines {
        ["正文", "作者", "相关条目"]
    } else {
        ["主要内容", "补充信息", "关联文字"]
    };
    Ok(WebRows::Records {
        headers: labels.map(str::to_owned).to_vec(),
        rows: result,
        is_table: false,
    })
}
pub(super) fn list(nodes: &[Node], page: u16) -> Result<WebRows> {
    let tables = grids(nodes);
    if let [grid] = tables.as_slice() {
        if let Some(rows) =
            articles::numbered(nodes, grid, page).or_else(|| linked_rows(nodes, grid, page))
        {
            return Ok(rows);
        }
    }
    // Sibling groups and ungrouped, left-aligned text blocks are different
    // ways of exposing the same repeated visual structure. Rank columns of
    // substantial content ahead of compact navigation and footer links.
    let mut clusters = BTreeMap::new();
    for (i, n) in nodes.iter().enumerate() {
        let [x, _, w, h] = n.rect;
        if w < 80
            || (!(12..=650).contains(&h) && !n.clipped)
            || n.parent
                .is_some_and(|p| matches!(nodes[p].role, Link | Heading | Button | Cell | Header))
        {
            continue;
        }
        let role = match n.role {
            Heading => 1,
            Link => 2,
            Text => 3,
            Item | Group
                if w >= 150
                    && (h >= 40 || n.clipped)
                    && n.end - i < 128
                    && contents(nodes, i)
                        .iter()
                        .any(|v| matches!(v.role, Link | Heading | Text) && headline(&v.text)) =>
            {
                4
            }
            _ => continue,
        };
        if role != 4 && (!headline(&n.text) || decoration(&n.text)) {
            continue;
        }
        let axis = if role == 4 { w / 16 } else { x / 6 };
        clusters
            .entry((n.parent, role, axis))
            .or_insert_with(Vec::new)
            .push(i);
    }
    let mut options = vec![];
    for ((_, role, _), ids) in clusters {
        if ids.len() < 3 {
            continue;
        }
        let mut size = 0u64;
        let mut prev = None;
        for &i in &ids {
            let n = &nodes[i];
            if prev.is_some_and(|v| v >= n.rect[1]) && role != 4 && !n.clipped {
                size = 0;
                break;
            }
            prev = Some(n.rect[1]);
            size += n.rect[2].clamp(0, 900) as u64 * u64::from(if role == 4 { 2u8 } else { 1 });
        }
        if size > 0 {
            options.push((size, ids, role == 4));
        }
    }
    options.sort_by_key(|t| t.0);
    // Never select a small header or footer over the actual data table.
    let largest = tables.iter().map(Vec::len).max().unwrap_or(0);
    if largest >= 3 && options.last().is_none_or(|t| largest >= t.1.len()) {
        return table(nodes, page);
    }
    let (size, ids, grouped) = options.pop().context("没有找到至少三项的重复内容")?;
    ensure!(
        options.last().is_none_or(|t| t.0 * 10 < size * 9),
        "多个列表大小接近，请先定位到需要的列表"
    );
    ensure!(ids.len() <= MAX_RECORDS, "列表超出行数上限");
    if let Some(items) = articles::cards(nodes, &ids, page) {
        return Ok(items);
    }
    collect_list(nodes, page, &ids, grouped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use doudive_macos_sys::ax::ListRole;
    fn add(ns: &mut Vec<Node>, role: ListRole, s: &str, parent: Option<usize>) -> usize {
        let i = ns.len();
        ns.push(Node {
            role,
            text: s.into(),
            rect: [10, i as i32 * 12, 420, 48],
            clipped: false,
            parent,
            end: i + 1,
        });
        let mut outer = parent;
        while let Some(p) = outer {
            ns[p].end = i + 1;
            outer = ns[p].parent;
        }
        i
    }
    fn row(ns: &mut Vec<Node>, data: &[(ListRole, &str)]) {
        let i = add(ns, Row, "", Some(0));
        for &(role, s) in data {
            let cell = add(ns, if role == Header { Header } else { Cell }, "", Some(i));
            if !s.is_empty() {
                add(ns, if role == Header { Text } else { role }, s, Some(cell));
            }
        }
    }
    #[test]
    fn headers_are_verified_and_unmarked_first_rows_are_data() {
        let mut ns = vec![];
        add(&mut ns, Table, "", None);
        row(&mut ns, &[(Header, "A"), (Header, "A"), (Header, "")]);
        row(&mut ns, &[(Text, "First"), (Text, ""), (Text, "1")]);
        row(&mut ns, &[(Text, "Last"), (Text, "x"), (Text, "3")]);
        let WebRows::Records { headers, rows, .. } = table(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(headers, ["A", "A (2)", "字段 3"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].cells[1], "");
        for n in &mut ns {
            if n.role == Header {
                n.role = Cell;
            }
        }
        assert_eq!(table(&ns, 1).unwrap().len(), 3);
        row(&mut ns, &[(Text, "Merged cells")]);
        assert!(table(&ns, 1).is_err());
    }
    #[test]
    fn layout_table_counts_records_without_section_headings() {
        let mut ns = vec![];
        add(&mut ns, Table, "", None);
        for y in 2023..=2025 {
            row(&mut ns, &[(Text, ""), (Heading, &format!("Section {y}"))]);
            for k in 0..100 {
                row(&mut ns, &[(Text, "03-03"), (Link, &format!("Article {k}"))]);
            }
        }
        let WebRows::Records { rows, .. } = list(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(rows.len(), 300);
        assert_eq!(rows[202].cells, ["Article 2", "03-03", "Section 2025"]);
    }
    #[test]
    fn ranks_can_bind_physical_rows_but_never_bridge_a_gap() {
        let mut ns = vec![];
        add(&mut ns, Table, "", None);
        for rank in 1..=3 {
            row(
                &mut ns,
                &[
                    (Text, &format!("{rank}.")),
                    (Text, ""),
                    (Link, &format!("Article {rank}")),
                ],
            );
            row(&mut ns, &[(Text, ""), (Text, &format!("Info {rank}"))]);
        }
        let WebRows::Records { rows, .. } = list(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(rows[1].cells, ["Article 2", "2", "", "Info 2"]);
        ns.iter_mut().find(|t| t.text == "2.").unwrap().text = "6.".into();
        assert!(list(&ns, 1).is_err());
    }
    #[test]
    fn missing_excerpt_does_not_move_a_tag_or_date() {
        let mut ns = vec![];
        for rank in 0..6 {
            let i = add(&mut ns, Link, "Article composite label", None);
            add(&mut ns, Heading, &format!("Heading {rank}"), Some(i));
            add(&mut ns, Text, "March 21, 2025", Some(i));
            if rank != 2 {
                add(&mut ns, Text, "Description of this item.", Some(i));
            }
            add(&mut ns, Text, "Guides", Some(i));
        }
        let WebRows::Records { headers, rows, .. } = list(&ns, 1).unwrap() else {
            panic!()
        };
        assert_eq!(headers, ["标题", "日期", "摘要", "标签"]);
        assert_eq!(rows[2].cells, ["Heading 2", "March 21, 2025", "", "Guides"]);
    }
}
