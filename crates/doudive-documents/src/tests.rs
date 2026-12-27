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

#[test]
fn new_product_workbook_is_private_no_clobber_and_cancellable_before_publish() {
    let work = Work::new();
    let directory = work.0.join("Downloads");
    fs::create_dir(&directory).unwrap();
    let original = directory.join("京东商品-2026-12-26.xlsx");
    fs::write(&original, b"untouched").unwrap();
    let products: Vec<_> = (0..120)
        .map(|n| products::Product {
            page: if n < 60 { 1 } else { 2 },
            category: "咖啡".into(),
            name: format!("咖啡豆 {n}"),
            price_fen: 12345 + n,
            price_label: "页面标价".into(),
            shop: "店铺".into(),
            sales: "已售500+".into(),
            note: String::new(),
        })
        .collect();
    let date = "2026-12-26";
    let calls = std::cell::Cell::new(0);
    assert!(products::publish_at(&work.0, &products, date, None, || {
        calls.set(calls.get() + 1);
        calls.get() >= 5
    })
    .is_err());
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 1);
    assert!(products::publish_at(&work.0, &products, "../invalid", None, || false).is_err());
    let new = products::publish_at(&work.0, &products, date, None, || false).unwrap();
    assert_eq!(new, directory.join("京东商品-2026-12-26（2）.xlsx"));
    assert_eq!(new.metadata().unwrap().mode() & 0o077, 0);
    assert_eq!(fs::read(original).unwrap(), b"untouched");
    assert_eq!(fs::read_dir(&directory).unwrap().count(), 2);
    let mut sheet = String::new();
    ZipArchive::new(fs::File::open(new).unwrap())
        .unwrap()
        .by_name("xl/worksheets/sheet1.xml")
        .unwrap()
        .read_to_string(&mut sheet)
        .unwrap();
    assert!(sheet.contains(r#"<autoFilter ref="A3:I123""#));
    assert!(sheet.contains("咖啡豆 119"));
}
#[test]
fn workbook_creation_retries_name_races_without_overwriting_files_or_symlinks() {
    let work = Work::new();
    let dir = work.0.join("Downloads");
    fs::create_dir(&dir).unwrap();
    let first = dir.join("京东商品-2026-12-27.xlsx");
    let second = dir.join("京东商品-2026-12-27（2）.xlsx");
    let last = dir.join("京东商品-2026-12-27（3）.xlsx");
    let target = work.0.join("absent");
    let recorded = std::cell::RefCell::new(Vec::new());
    let path = publish_download(
        &work.0,
        b"verified output",
        "京东商品",
        "xlsx",
        "2026-12-27",
        || false,
        |candidate| {
            // The last check already found this name free. Simulate a
            // concurrent creator while the task ledger records its intent.
            recorded.borrow_mut().push(candidate.to_owned());
            if candidate == first {
                fs::write(candidate, b"user file")?;
            } else if candidate == second {
                std::os::unix::fs::symlink(&target, candidate)?;
            }
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(path, last);
    assert_eq!(fs::read(&first).unwrap(), b"user file");
    assert_eq!(fs::read_link(&second).unwrap(), target);
    assert!(!target.exists());
    assert_eq!(fs::read(&last).unwrap(), b"verified output");
    assert_eq!(recorded.into_inner(), [first, second, last]);
    assert_eq!(fs::read_dir(dir).unwrap().count(), 3);
}

#[test]
fn changed_staging_file_is_neither_published_nor_deleted() {
    let work = Work::new();
    let saved = work.0.join("saved.xlsx");
    let replacement = std::cell::RefCell::new(None);
    let err = publish_new(
        &work.0,
        b"original",
        || false,
        |_| "saved.xlsx".into(),
        || Ok(()),
        |_| {
            let staged = fs::read_dir(&work.0)?.next().unwrap()?.path();
            fs::remove_file(&staged)?;
            fs::write(&staged, b"replacement")?;
            replacement.replace(Some(staged));
            Ok(())
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("临时文件已变化"));
    assert!(!saved.exists());
    assert_eq!(
        fs::read(replacement.into_inner().unwrap()).unwrap(),
        b"replacement"
    );
}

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

fn package_with_styles(body: &str, styles: &str) -> Vec<u8> {
    let xml = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("[Content_Types].xml", "<Types/>"),
        (STYLES, styles),
        (MAIN, &xml),
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

#[test]
fn pure_format_and_inherited_styles_round_trip_and_publish_single_working_copy() {
    // Verify NIST FIPS 180-4 SHA-256 test vector ("abc")
    assert_eq!(
        sha256_bytes(b"abc"),
        [
            0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
            0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
            0xf2, 0x00, 0x15, 0xad
        ]
    );

    let work = Work::new();
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
        <w:style w:type="paragraph" w:styleId="Heading1"><w:rPr><w:b/></w:rPr></w:style>
    </w:styles>"#;
    let body = concat!(
        r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/></w:pPr><w:r><w:t>编制说明</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:rPr><w:sz w:val="24"/></w:rPr><w:t>本项目工期为 45 个日历天，质保期 2 年。</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>其余条款保持不变。</w:t></w:r></w:p>"#,
    );
    let src_path = work.0.join("明川施工方案.docx");
    fs::write(&src_path, package_with_styles(body, styles)).unwrap();
    let orig_doc = Document::open("d1".into(), &src_path).unwrap();
    let orig_ver = orig_doc.version();

    // Paragraph 1 inherits bold from Heading1; Paragraph 2 is effectively unbold.
    assert_eq!(orig_doc.paragraphs()[0].style.bold, Some(true));
    assert_eq!(orig_doc.paragraphs()[1].style.bold, Some(false));

    // Requesting bold=true on Paragraph 1 (already bold via style inheritance) returns AlreadySatisfied!
    let noop_plan = Plan {
        target: "d1".into(),
        edits: vec![Edit::Format {
            paragraph: 1,
            find: None,
            bold: Some(true),
            italic: None,
            underline: None,
        }],
    };
    assert!(matches!(
        revise_checked(std::slice::from_ref(&orig_doc), &noop_plan).unwrap(),
        ReviseOutcome::AlreadySatisfied
    ));

    // Pre-commit cancellation ("别存") right before first hard_link leaves ZERO revision files!
    let patch1 = Plan {
        target: "d1".into(),
        edits: vec![Edit::Rewrite {
            paragraph: 2,
            text: "项目总工期定为 45 个日历天，并提供 2 年质保服务。".into(),
        }],
    };
    let rev1 = revise(std::slice::from_ref(&orig_doc), &patch1).unwrap();
    assert!(rev1
        .publish_bound_working(&src_path, &orig_doc.name, &orig_ver, None, || {
            anyhow::bail!("用户改口别存")
        })
        .is_err());
    assert_eq!(
        fs::read_dir(&work.0)
            .unwrap()
            .flatten()
            .filter(|e| e.path().extension().and_then(|s| s.to_str()) == Some("docx"))
            .count(),
        1
    );

    // Patch 1: Rewrite paragraph 2 -> publishes single `明川施工方案（修订稿）.docx`
    let (wp1, wp_ver1) = rev1
        .publish_bound_working(&src_path, &orig_doc.name, &orig_ver, None, || Ok(()))
        .unwrap();
    assert_eq!(wp1, work.0.join("明川施工方案（修订稿）.docx"));

    // R3 CRITICAL REGRESSION: Patch 2 opens `wp1` as `edit_base` and ONLY applies `Format(bold=true)`
    // (a DIFFERENT patch, without repeating Patch 1!). Must NOT create `（修订稿）（修订稿）.docx`!
    let edit_base2 = Document::open("d1".into(), &wp1).unwrap();
    let patch2 = Plan {
        target: "d1".into(),
        edits: vec![Edit::Format {
            paragraph: 2,
            find: None,
            bold: Some(true),
            italic: None,
            underline: None,
        }],
    };
    let rev2 = revise(std::slice::from_ref(&edit_base2), &patch2).unwrap();
    let (wp2, wp_ver2) = rev2
        .publish_bound_working(
            &src_path,
            &orig_doc.name,
            &orig_ver,
            Some((&wp1, &wp_ver1)),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(wp1, wp2);
    assert_ne!(wp_ver1.content_sha256, wp_ver2.content_sha256);

    // Patch 3: Third distinct incremental edit (`Insert` paragraph after paragraph 3) on `wp2`!
    let edit_base3 = Document::open("d1".into(), &wp2).unwrap();
    let patch3 = Plan {
        target: "d1".into(),
        edits: vec![Edit::Insert {
            paragraph: 3,
            position: Placement::After,
            text: "四、补充验收节点说明。".into(),
        }],
    };
    let rev3 = revise(std::slice::from_ref(&edit_base3), &patch3).unwrap();
    let (wp3, wp_ver3) = rev3
        .publish_bound_working(
            &src_path,
            &orig_doc.name,
            &orig_ver,
            Some((&wp2, &wp_ver2)),
            || Ok(()),
        )
        .unwrap();
    assert_eq!(wp1, wp3);

    // Verify directory has ONLY original + 1 working revision, and ALL THREE edits survived!
    let docx_files: Vec<PathBuf> = fs::read_dir(&work.0)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("docx"))
        .collect();
    assert_eq!(docx_files.len(), 2, "got extra files: {docx_files:?}");
    assert!(orig_doc.unchanged().is_ok());

    let final_doc = Document::open("r3".into(), &wp3).unwrap();
    assert_eq!(final_doc.paragraphs().len(), 4);
    assert_eq!(
        final_doc.paragraphs()[1].text,
        "项目总工期定为 45 个日历天，并提供 2 年质保服务。"
    );
    assert_eq!(final_doc.paragraphs()[1].style.bold, Some(true));
    assert_eq!(final_doc.paragraphs()[2].text, "其余条款保持不变。");
    assert_eq!(final_doc.paragraphs()[3].text, "四、补充验收节点说明。");

    // External replacement / user hand-edit of working copy -> pauses with ZERO new files and ZERO overwrite!
    let external_bytes = package_with_styles(
        r#"<w:p><w:r><w:t>用户手工修改了修订稿</w:t></w:r></w:p>"#,
        styles,
    );
    fs::write(&wp3, &external_bytes).unwrap();
    assert!(rev3
        .publish_bound_working(
            &src_path,
            &orig_doc.name,
            &orig_ver,
            Some((&wp3, &wp_ver3)),
            || Ok(()),
        )
        .is_err());
    assert_eq!(
        fs::read(&wp3).unwrap(),
        external_bytes,
        "hand-edited working copy must NOT be overwritten"
    );

    // User deletes working copy -> pauses with ZERO auto-recreated files!
    fs::remove_file(&wp3).unwrap();
    assert!(rev3
        .publish_bound_working(
            &src_path,
            &orig_doc.name,
            &orig_ver,
            Some((&wp3, &wp_ver3)),
            || Ok(()),
        )
        .is_err());
    assert!(
        !wp3.exists(),
        "deleted working copy must NOT be silently recreated"
    );

    // Pre-existing external `（修订稿）.docx` on fresh task (`existing_working == None`) -> pauses with ZERO `修订稿 2`!
    fs::write(&wp1, &external_bytes).unwrap();
    assert!(rev1
        .publish_bound_working(&src_path, &orig_doc.name, &orig_ver, None, || Ok(()))
        .is_err());
    assert_eq!(fs::read(&wp1).unwrap(), external_bytes);
    assert!(!work.0.join("明川施工方案（修订稿 2）.docx").exists());
}

#[test]
fn publish_bound_working_final_commit_rejection_leaves_zero_files_and_unchanged_bytes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let work = Work::new();
    let styles = r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
        <w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style>
    </w:styles>"#;
    let body = concat!(
        r#"<w:p><w:r><w:t>第一段原文</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:t>第二段交付日期为 2026-12-30。</w:t></w:r></w:p>"#,
    );
    let src_path = work.0.join("交付方案.docx");
    let orig_bytes = package_with_styles(body, styles);
    fs::write(&src_path, &orig_bytes).unwrap();
    let orig_doc = Document::open("d1".into(), &src_path).unwrap();
    let orig_ver = orig_doc.version();

    // Case 1: First-time creation (`existing_working == None`)
    // First authorize_commit() allows staging; final authorize_commit() right before hard_link rejects!
    let patch1 = Plan {
        target: "d1".into(),
        edits: vec![Edit::Rewrite {
            paragraph: 1,
            text: "第一段正式改写文本。".into(),
        }],
    };
    let rev1 = revise(std::slice::from_ref(&orig_doc), &patch1).unwrap();
    let calls_create = AtomicUsize::new(0);
    let err1 = rev1
        .publish_bound_working(&src_path, &orig_doc.name, &orig_ver, None, || {
            let n = calls_create.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                Ok(())
            } else {
                anyhow::bail!("最终提交前用户改口别存")
            }
        })
        .unwrap_err();
    assert!(err1.to_string().contains("别存"));
    assert_eq!(
        calls_create.load(Ordering::SeqCst),
        2,
        "authorize_commit must be invoked both before staging and right before hard_link"
    );
    let docx_after_create: Vec<PathBuf> = fs::read_dir(&work.0)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("docx"))
        .collect();
    assert_eq!(docx_after_create, vec![src_path.clone()]);
    assert_eq!(fs::read(&src_path).unwrap(), orig_bytes);

    // Publish first working copy cleanly so we can test incremental replacement rejection.
    let (wp1, wp_ver1) = rev1
        .publish_bound_working(&src_path, &orig_doc.name, &orig_ver, None, || Ok(()))
        .unwrap();
    let wp1_bytes = fs::read(&wp1).unwrap();

    // Case 2: Incremental replacement (`existing_working == Some((&wp1, &wp_ver1))`)
    // First authorize_commit() allows staging; final authorize_commit() right before rename rejects!
    let edit_base2 = Document::open("d1".into(), &wp1).unwrap();
    let patch2 = Plan {
        target: "d1".into(),
        edits: vec![Edit::Format {
            paragraph: 2,
            find: None,
            bold: Some(true),
            italic: None,
            underline: None,
        }],
    };
    let rev2 = revise(std::slice::from_ref(&edit_base2), &patch2).unwrap();
    let calls_replace = AtomicUsize::new(0);
    let err2 = rev2
        .publish_bound_working(
            &src_path,
            &orig_doc.name,
            &orig_ver,
            Some((&wp1, &wp_ver1)),
            || {
                let n = calls_replace.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    Ok(())
                } else {
                    anyhow::bail!("增量替换前用户取消加粗")
                }
            },
        )
        .unwrap_err();
    assert!(err2.to_string().contains("取消加粗"));
    assert_eq!(
        calls_replace.load(Ordering::SeqCst),
        2,
        "authorize_commit must be invoked both before staging and right before rename"
    );
    // Zero new files created, original bytes untouched, AND existing working copy bytes untouched!
    let docx_after_replace: Vec<PathBuf> = fs::read_dir(&work.0)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("docx"))
        .collect();
    assert_eq!(docx_after_replace.len(), 2);
    assert_eq!(fs::read(&src_path).unwrap(), orig_bytes);
    assert_eq!(fs::read(&wp1).unwrap(), wp1_bytes);
}
