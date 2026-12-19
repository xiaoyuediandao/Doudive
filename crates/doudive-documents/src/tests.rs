use super::*;

fn package(body: &str) -> Vec<u8> {
    let xml = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("[Content_Types].xml", "<Types/>"),
        ("word/styles.xml", "<Styles/>"),
        (MAIN, &xml),
        ("word/media/image.png", "image bytes"),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}
fn p(s: &str) -> String {
    format!("<w:p><w:r><w:t>{s}</w:t></w:r></w:p>")
}
struct Work(PathBuf);
impl Work {
    fn new() -> Self {
        let path =
            std::env::temp_dir().join(format!("doudive-doc-test-{}", getrandom::u64().unwrap()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
    fn write(&self, id: &str, body: &str) -> Document {
        let path = self.0.join(format!("{id}.docx"));
        fs::write(&path, package(body)).unwrap();
        Document::open(id.to_owned(), &path).unwrap()
    }
}
impl Drop for Work {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn rev(docs: &[Document], edits: Vec<Edit>) -> Result<Revision> {
    revise(
        docs,
        &Plan {
            target: "b".into(),
            edits,
        },
    )
}
fn sub(find: &str, text: &str) -> Edit {
    Edit::ReplaceAll {
        find: find.into(),
        text: text.into(),
    }
}
fn strings(r: &Revision) -> Vec<String> {
    xml::Body::parse(unpack(&r.data).unwrap())
        .unwrap()
        .paragraphs
        .into_iter()
        .map(|p| p.text)
        .collect()
}

#[test]
fn cross_run_edits_are_literal_and_preserve_styles_and_tables() {
    let w = Work::new();
    let body=format!("<w:p><w:pPr><w:jc w:val=\"center\"/></w:pPr><w:r><w:t>投标🌐（旧</w:t></w:r><w:r><w:rPr><w:b/></w:rPr><w:t>名字）￥9</w:t></w:r></w:p><w:tbl><w:tr><w:tc>{}</w:tc></w:tr></w:tbl>",p("旧名字 / 旧名字"));
    let docs = [w.write("b", &body)];
    let r = rev(&docs, vec![sub("旧名字", " 新 & <A> ")]).unwrap();
    assert_eq!(r.changes, 3);
    assert_eq!(
        strings(&r),
        ["投标🌐（ 新 & <A> ）￥9", " 新 & <A>  /  新 & <A> "]
    );
    let xml = unpack(&r.data).unwrap();
    for s in ["<w:jc w:val=\"center\"/>", "<w:b/>", "<w:tbl>", "&lt;A&gt;"] {
        assert!(xml.contains(s));
    }
    let mut member = String::new();
    ZipArchive::new(Cursor::new(&r.data))
        .unwrap()
        .by_name("word/media/image.png")
        .unwrap()
        .read_to_string(&mut member)
        .unwrap();
    assert_eq!(member, "image bytes");
}
#[test]
fn same_ids_after_insert_move_copy_and_rewrite() {
    use Placement::*;
    let w = Work::new();
    let docs = [
        w.write(
            "a",
            "<w:p><w:r><w:rPr><w:b/></w:rPr><w:t>复制原格式</w:t></w:r></w:p>",
        ),
        w.write("b", &[p("第一"), p("第二"), p("第三")].concat()),
    ];
    let r = rev(
        &docs,
        vec![
            Edit::Insert {
                paragraph: 1,
                position: Before,
                text: "<开头>".into(),
            },
            Edit::Copy {
                from: "a".into(),
                source: 1,
                paragraph: 2,
                position: Replace,
            },
            Edit::Move {
                source: 3,
                paragraph: 1,
                position: Before,
            },
            Edit::Rewrite {
                paragraph: 1,
                text: "修订".into(),
            },
            Edit::Insert {
                paragraph: 3,
                position: After,
                text: "解释".into(),
            },
            Edit::Copy {
                from: "a".into(),
                source: 1,
                paragraph: 2,
                position: After,
            },
        ],
    )
    .unwrap();
    assert_eq!(
        strings(&r),
        ["<开头>", "第三", "解释", "修订", "复制原格式", "复制原格式"]
    );
    assert_eq!(unpack(&r.data).unwrap().matches("<w:b/>").count(), 2);
}
#[test]
fn refuse_partial_updates_unknown_ids_and_unsafe_structure() {
    let w = Work::new();
    let doc = w.write(
        "b",
        &format!(
            "{}<w:p><w:hyperlink><w:r><w:t>原文</w:t></w:r></w:hyperlink></w:p>",
            p("原文和原文")
        ),
    );
    let docs = [doc];
    for edits in [
        vec![sub("原文", "新")],
        vec![Edit::Replace {
            paragraph: 1,
            find: "原文".into(),
            text: "新".into(),
        }],
        vec![Edit::Rewrite {
            paragraph: 0,
            text: "越界".into(),
        }],
        vec![Edit::ReplaceBody {
            text: "全文重写".into(),
        }],
        vec![sub("和", "或"), sub("不存在", "新")],
        vec![Edit::Copy {
            from: "../other".into(),
            source: 1,
            paragraph: 1,
            position: Placement::Before,
        }],
        vec![sub("和", "坏\0文本")],
        vec![sub("和", "或"), sub("或", "和")],
    ] {
        assert!(rev(&docs, edits).is_err());
    }
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 1);
}
#[test]
fn revision_is_verified_no_clobber_and_cancellable() {
    let w = Work::new();
    let docs = [w.write("b", &p("原文"))];
    let r = rev(
        &docs,
        vec![Edit::ReplaceBody {
            text: "甲\n乙".into(),
        }],
    )
    .unwrap();
    assert_eq!(strings(&r), ["甲", "乙"]);
    let first = r.publish(&docs, || false).unwrap();
    assert_eq!(fs::read(&first).unwrap(), r.data);
    assert_ne!(r.publish(&docs, || false).unwrap(), first);
    assert!(r.publish(&docs, || true).is_err());
    docs[0].unchanged().unwrap();
    fs::write(docs[0].path(), b"concurrent edits").unwrap();
    assert!(r.publish(&docs, || false).is_err());
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 3);
    assert_eq!(fs::read(docs[0].path()).unwrap(), b"concurrent edits");
}

#[test]
fn literal_body_keeps_spacers_and_paragraph_properties() {
    let w = Work::new();
    let body = format!(
        r#"{}<w:p/><w:p><w:pPr><w:jc w:val="center"/></w:pPr></w:p>{}"#,
        p("旧标题"),
        p("旧内容")
    );
    let docs = [w.write("b", &body)];
    let edit = || Edit::ReplaceBody {
        text: "A  & <B>\n  库存 03\n第二行\n\n".into(),
    };
    let result = rev(&docs, vec![edit()]).unwrap();
    assert_eq!(
        strings(&result),
        ["A  & <B>", "  库存 03", "第二行", "", ""]
    );
    let xml = unpack(&result.data).unwrap();
    assert!(xml.contains(r#"<w:jc w:val="center"/>"#));
    assert!(!xml.contains("旧标题") && !xml.contains("旧内容"));
    let other = Work::new();
    let locked = [other.write(
        "b",
        &format!("{}<w:p><w:r><w:drawing/></w:r></w:p>", p("正文")),
    )];
    assert!(rev(&locked, vec![edit()]).is_err());
}

#[test]
fn markdown_only_publishes_new_verified_files_in_downloads() {
    let work = Work::new();
    let dir = work.0.join("Downloads");
    fs::create_dir(&dir).unwrap();
    let save = |body: &str| publish_in_downloads(&work.0, body, "2026-12-19", || false);
    let a = save("# 第一份\n").unwrap();
    let b = save("# 第二份\n").unwrap();
    assert_ne!(a, b);
    assert_eq!(a.parent(), Some(dir.as_path()));
    assert_eq!(fs::read_to_string(&a).unwrap(), "# 第一份\n");
    assert_eq!(fs::read_to_string(&b).unwrap(), "# 第二份\n");
    assert_eq!(fs::metadata(&a).unwrap().mode() & 0o777, 0o600);
    let count = std::cell::Cell::new(0);
    assert!(publish_in_downloads(&work.0, "# 第三份", "2026-12-19", || {
        count.set(count.get() + 1);
        count.get() > 1
    })
    .is_err());
    assert!(publish_in_downloads(&work.0, "# x", "../../tmp/", || false).is_err());
    assert_eq!(dir.read_dir().unwrap().count(), 2);
}

#[test]
fn downloads_symlink_does_not_redirect_a_local_report() {
    let work = Work::new();
    let other = Work::new();
    std::os::unix::fs::symlink(&other.0, work.0.join("Downloads")).unwrap();
    assert!(publish_in_downloads(&work.0, "# x", "2026-12-19", || false).is_err());
    assert!(other.0.read_dir().unwrap().next().is_none());
}
