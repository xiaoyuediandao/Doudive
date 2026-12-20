use super::*;
use audit::Finding;
use doudive_macos_sys::AxSnapshot;
use planner::{Proposal, Step};
use serde_json::json;

pub(super) fn fixture(items: &[(&str, &str, &str)]) -> AxSnapshot {
    let elements = items
        .iter()
        .enumerate()
        .map(|(i, (role, title, value))| {
            json!({
                "id":format!("e{}",i+1),"role":role,"title":title,"value":value,"focused":false,
                "cx":150,"cy":100+i*50,"x1":120,"x2":180,"y1":95+i*50,"y2":105+i*50
            })
        })
        .collect::<Vec<_>>();
    serde_json::from_value(
        json!({"app_name":"Studio","app_pid":45,"elements":elements,"elapsed_ms":3.0}),
    )
    .unwrap()
}
fn apps(names: &[&str]) -> Proposal {
    Proposal {
        steps: names
            .iter()
            .map(|s| Step::App {
                target: (*s).to_owned(),
            })
            .collect(),
    }
}
fn run(plan: Plan) -> Journey {
    Journey::new(plan, &Settings::default(), false, true).unwrap()
}

const TYPED_REPORT: &str = "用我的浏览器打开火山引擎和阿里云的官方，看看他们各自发了什么新的模型，还有腾讯的，然后在我的下载目录下创建一个md文件，把内容写进去，我要看，";

const OPEN_RESEARCH: &str = "操作我的浏览器safari，访问x。com看看推特，主要是Gemini发了什么新的模型，还有他是不是也发了跟skydive相类似的东西，各种搜，我要尽量完成的内容，然后在下载目录下给我一份md文件。";

#[test]
fn preservation_and_derived_results_are_not_literal_labels() {
    for (goal, word) in [
        ("打开 Studio，点击一次刷新，保留历史记录。", "历史记录"),
        ("打开 Studio，用两个数生成图形，把结果留在屏幕上。", "结果"),
        ("打开 Studio，依次输入 42 和 9，最后保留图表。", "图表"),
    ] {
        let mut p = apps(&["Studio"]);
        p.steps.push(Step::Visible {
            target: word.into(),
        });
        assert!(Plan::compile(goal, &p).is_none());
    }
    let mut p = apps(&["Studio"]);
    p.steps.push(Step::Visible {
        target: "结果".into(),
    });
    assert!(Plan::compile("打开 Studio，等到「结果」出现。", &p).is_some());
}

#[test]
fn open_research_binds_the_deliverable_without_a_vendor_catalog() {
    assert!(policy::enabled(&Settings::default(), OPEN_RESEARCH));
    assert!(Plan::catalog(OPEN_RESEARCH).is_none());
    assert!(policy::explicit_save(OPEN_RESEARCH));
    assert_eq!(
        research::public_browser(OPEN_RESEARCH),
        Some(Some("Safari".into()))
    );
    for unsafe_clause in [
        "别给我一份",
        "如果能就给我一份",
        "要是能搜到再给我一份",
        "是不是给我一份",
        "不要给我一份",
    ] {
        assert!(
            !policy::explicit_save(&OPEN_RESEARCH.replace("给我一份", unsafe_clause)),
            "{unsafe_clause}"
        );
    }
}

#[test]
fn typed_report_keeps_late_sources_browser_and_file() {
    let goal = TYPED_REPORT;
    let settings = Settings::default();
    assert!(!document::requested(goal));
    assert!(policy::enabled(&settings, goal));
    assert!(policy::explicit_save(goal));
    assert!(compound(goal));
    let plan = Plan::catalog(goal).expect("all three release notices are in the catalog");
    assert_eq!(plan.browser, None);
    assert!(plan.saves());
    assert_eq!(plan.effects(), 4);
    assert_eq!(plan.steps.len(), 8);
    assert_eq!(plan.steps[6].after, [1, 3, 5]);
    assert_eq!(plan.steps[7].after, [6]);
    assert_eq!(plan, Plan::catalog(goal.trim_end_matches('，')).unwrap());
}

fn replay_typed_report(
    mut read: impl FnMut(usize, &Page) -> (String, String),
    create: impl FnOnce(&str) -> Result<PathBuf>,
) -> PathBuf {
    use briefing::{Topic, Vendor};
    let mut j = run(Plan::catalog(TYPED_REPORT).unwrap());
    let expected = [Vendor::Volcengine, Vendor::Aliyun, Vendor::Tencent];
    let mut addresses = Vec::new();
    for (idx, vendor) in expected.into_iter().enumerate() {
        let (mut a, Goal::Visit(page)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(page.original, vendor.sources(Topic::Models).next());
        assert!(research::navigation(&page.address, &j.plan.browser, true).is_some());
        j.agenda.issue(&a).unwrap();
        let (address, text) = read(idx, &page);
        if idx == 2 {
            // Interrupted after navigation. Inspect in place, never reissue.
            j.agenda.resume();
            assert_eq!(j.status(), (4, 8));
            assert_eq!(j.pending_reads().as_slice(), std::slice::from_ref(&page));
            (a, _) = j.next(None).unwrap().unwrap();
            assert_eq!(a.phase(), Phase::Inspect);
            assert!(j.agenda.issue(&a).is_err());
        }
        j.agenda.verify(a, Proof::Visited(address.clone())).unwrap();
        let (mut r, Goal::Read(item)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(item, page);
        if idx == 1 {
            assert!(item.extract("正在加载").is_none());
            assert_eq!(j.agenda.fail(r, Failure::NoEffect).unwrap(), Phase::Inspect);
            (r, _) = j.next(None).unwrap().unwrap();
            assert_eq!(r.index(), 3);
        }
        assert!(j.agenda.begin(6).is_err());
        assert!(j.agenda.begin(7).is_err());
        let extract = item.extract(&text).expect("expected a dated notice");
        assert!(!extract.models.is_empty(), "{vendor:?}");
        j.agenda.verify(r, Proof::Read(extract)).unwrap();
        addresses.push(address);
    }
    let (a, Goal::Describe { format, .. }) = j.next(None).unwrap().unwrap() else {
        panic!()
    };
    assert_eq!(format, report::Format::ModelList);
    let facts = j.facts();
    let draft = writer::model_list(&facts).unwrap();
    assert_eq!(draft.cited, addresses);
    for fact in &facts {
        assert!(draft.markdown.contains(&fact.address));
        assert!(draft.markdown.contains(&fact.models[0].name));
    }
    j.agenda.verify(a, Proof::Draft(draft)).unwrap();
    let (a, Goal::Publish) = j.next(None).unwrap().unwrap() else {
        panic!()
    };
    let body = j.proof().unwrap().markdown.clone();
    j.agenda.issue(&a).unwrap();
    let Some(Proof::Written(path)) =
        runner::publish_once(&j.published, &body, false, || create(&body)).unwrap()
    else {
        panic!()
    };
    // Drop the receipt between file creation and the final verification.
    j.agenda.resume();
    assert!(j.result().is_none());
    assert_eq!(j.status(), (7, 8));
    let (a, Goal::Publish) = j.next(None).unwrap().unwrap() else {
        panic!()
    };
    assert_eq!(a.phase(), Phase::Inspect);
    let receipt =
        runner::publish_once(&j.published, &body, true, || panic!("second write")).unwrap();
    j.agenda.verify(a, receipt.unwrap()).unwrap();
    assert!(j
        .result()
        .unwrap()
        .contains(path.file_name().unwrap().to_str().unwrap()));
    assert_eq!(j.status(), (8, 8));
    assert!(j.next(None).unwrap().is_none());
    path
}

#[test]
fn a_blocked_site_cannot_hold_an_unordered_sibling_or_authorize_a_report() {
    for (goal, ordered) in [
        ("请分别查两家", false),
        ("请先查第一家，然后再查第二家", true),
    ] {
        let mut plan = Plan::catalog(TYPED_REPORT).unwrap();
        plan.respect_source_order(goal);
        let mut j = run(plan);
        let (first, Goal::Visit(a)) = j.next(None).unwrap().unwrap() else {
            panic!()
        };
        j.agenda.fail(first, Failure::Human).unwrap();
        let next = j.next(None).unwrap();
        if ordered {
            assert!(next.is_none());
        } else {
            let (other, Goal::Visit(b)) = next.unwrap() else {
                panic!()
            };
            assert_ne!(a.address, b.address);
            j.agenda.issue(&other).unwrap();
            j.agenda
                .verify(other, Proof::Visited(b.address.clone()))
                .unwrap();
            let (_, Goal::Read(p)) = j.next(None).unwrap().unwrap() else {
                panic!()
            };
            assert_eq!(p.address, b.address);
        }
        assert!(j.partial().contains(&a.label));
        assert!(j.result().is_none());
        assert!(j.agenda.begin(j.plan.steps.len() - 1).is_err());
    }
}

#[test]
fn a_held_read_identifies_the_source_and_continues_in_place() {
    let mut journey = run(Plan::catalog(TYPED_REPORT).unwrap());
    let (visit, Goal::Visit(page)) = journey.next(None).unwrap().unwrap() else {
        panic!()
    };
    journey.agenda.issue(&visit).unwrap();
    journey
        .agenda
        .verify(visit, Proof::Visited(page.address.clone()))
        .unwrap();
    for phase in [Phase::Inspect, Phase::Repair, Phase::Held] {
        let (attempt, Goal::Read(p)) = journey.next(None).unwrap().unwrap() else {
            panic!()
        };
        assert_eq!(p, page);
        assert_eq!(
            journey.agenda.fail(attempt, Failure::NoEffect).unwrap(),
            phase
        );
    }
    let message = journey.held_progress().unwrap();
    assert!(message.contains("1/8") && message.contains("火山方舟"));
    assert!(journey.result().is_none());
    journey.agenda.resume();
    assert!(journey.held_progress().is_none());
    assert_eq!(journey.next(None).unwrap().unwrap().1, Goal::Read(page));
}

#[test]
fn report_requires_all_sources_and_reuses_only_a_matching_file_on_resume() {
    let texts = [
        "202612 202611 202612 平台 Test-V3 视觉模型 新发布 支持图像处理。平台 Test-V2 视觉模型 更新 202611 旧款 M-1 视觉模型 新发布",
        "最近更新时间 2026-12-16 复制 MD 格式 2026-12-14 lab/Model-4 这是第三方上架的模型。 2026-12-09 旧款 Old-2",
        "动态名称 平台更新 新增计费界面 2026-12-18 新增支持模型 新增支持 Test-A3 模型。 2026-12-17 新增支持模型 新增支持 Test-A2 模型。 2026-12-10",
    ];
    let dir = std::env::temp_dir().join(format!("doudive-report-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = replay_typed_report(
        |i, page| (page.address.clone(), texts[i].to_owned()),
        |body| {
            for name in [
                "Test-V3",
                "lab/Model-4",
                "Test-A3",
                "新发布",
                "上架或更新",
                "新增支持",
            ] {
                assert!(body.contains(name), "{name}");
            }
            for stale in ["Test-V2", "Old-2", "Test-A2", "2026-12-18", "M-1"] {
                assert!(!body.contains(stale), "{stale}");
            }
            let file = dir.join("report.md");
            std::fs::write(&file, body)?;
            Ok(file)
        },
    );
    let slot = Mutex::new(Some(path.clone()));
    assert!(
        runner::publish_once(&slot, "# different", true, || panic!())
            .unwrap()
            .is_none()
    );
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
}

#[test]
#[ignore = "requires public browser fixture and an isolated HOME"]
fn browser_report_replay() {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(home.file_name().unwrap(), "doudive-report-home");
    let rows: Vec<serde_json::Value> =
        serde_json::from_slice(&std::fs::read(home.join("browser.json")).unwrap()).unwrap();
    assert_eq!(rows.len(), 3);
    let file = replay_typed_report(
        |i, _| {
            let row = &rows[i];
            assert_eq!(row["status"], 200);
            (
                row["url"].as_str().unwrap().to_owned(),
                row["body"].as_str().unwrap().to_owned(),
            )
        },
        |body| {
            doudive_documents::publish_markdown(body, &doudive_macos_sys::local_date(), || false)
        },
    );
    assert_eq!(file.parent(), Some(home.join("Downloads").as_path()));
    eprintln!("8/8 {}", file.display());
}

#[test]
fn proof_graph_ignores_guessed_operators_and_omissions() {
    let t = "打开 Notes，然后打开 Maps，最后打开 Calendar";
    let valid = apps(&["Notes", "Maps", "Calendar"]);
    assert!(Plan::compile(t, &valid).is_some());
    for bad in [
        apps(&["Notes", "Calendar"]),
        apps(&["Maps", "Notes", "Calendar"]),
        apps(&["Notes", "Terminal"]),
        apps(&["Notes", "Maps", "Shell"]),
    ] {
        assert!(Plan::compile(t, &bad).is_none());
    }
    for refusal in ["不要", "如果有必要再", "先等我确认再", "你觉得该不该"] {
        assert!(Plan::compile(&format!("{refusal}{t}"), &valid).is_none());
    }
    for invalid in [
        json!({"steps":[{"kind":"shell","command":"run"}]}),
        json!({"steps":[{"kind":"app","target":"Notes","x":3}]}),
        json!({"steps":[{"kind":"save","path":"/tmp/x"}]}),
        json!({"steps":[{"kind":"press","target":"按钮","confirm":true}]}),
    ] {
        assert!(serde_json::from_value::<Proposal>(invalid).is_err());
    }
}

#[test]
fn live_priority_cannot_override_order_or_add_work() {
    let p = apps(&["日历", "备忘录", "计算器"]);
    for (goal, expected) in [
        ("请先打开日历，然后打开备忘录，最后打开计算器。", 1),
        ("请分别打开日历、打开备忘录、打开计算器。", 2),
    ] {
        let mut job = run(Plan::compile(goal, &p).unwrap());
        let (a, _) = job.next(Some(123)).unwrap().unwrap();
        assert_eq!(a.index(), 0);
        job.agenda.issue(&a).unwrap();
        let other = job.alternatives();
        assert_eq!(other.len(), if expected == 1 { 0 } else { 2 });
        job.agenda
            .verify(a, Proof::Foreground("日历".into()))
            .unwrap();
        let (b, _) = job.next(Some(2)).unwrap().unwrap();
        assert_eq!(b.index(), expected);
        job.agenda.issue(&b).unwrap();
        job.agenda.resume();
        let (c, _) = job.next(None).unwrap().unwrap();
        assert_eq!(c.index(), expected);
        assert_eq!(c.phase(), Phase::Inspect);
        assert!(job.agenda.issue(&c).is_err());
    }
}
#[test]
fn typed_and_voice_plans_need_all_links_read_before_a_deliverable() {
    let a = "https://www.rust-lang.org/";
    let b = "https://go.dev/doc/";
    let goal = format!("阅读 {a} 与 {b} 然后比较特点，在下载目录保存一份 Markdown 文件。");
    let read = |s: &str| Step::Read {
        target: s.into(),
        url: s.into(),
    };
    let good = Proposal {
        steps: vec![read(a), read(b), Step::Answer {}, Step::Save {}],
    };
    let plan = Plan::compile(&goal, &good).unwrap();
    let mut job = run(plan);
    assert_eq!(job.status(), (0, 6));
    assert!(job.result().is_none());
    assert!(job.agenda.begin(5).is_err());
    let (a1, _) = job.next(None).unwrap().unwrap();
    job.agenda.issue(&a1).unwrap();
    job.agenda.verify(a1, Proof::Visited(a.into())).unwrap();
    let (r, _) = job.next(None).unwrap().unwrap();
    assert!(job
        .agenda
        .verify(
            r,
            Proof::Read(Extract {
                survey: Default::default(),
                hits: vec![],
                models: vec![],
                address: b.into(),
                label: "x".into(),
                text: "有正文".into()
            })
        )
        .is_err());
    assert!(job.result().is_none());
    for omitted in 0..good.steps.len() {
        let mut bad = good.clone();
        bad.steps.remove(omitted);
        assert!(Plan::compile(&goal, &bad).is_none(), "{omitted}");
    }
    assert!(Plan::compile(&format!("不要{goal}"), &good).is_none());
    let mut changed = good.clone();
    changed.steps[1] = read("https://go.dev/admin");
    assert!(Plan::compile(&goal, &changed).is_none());
}
#[test]
fn the_public_reader_does_not_infer_private_routes_or_grant_output() {
    for s in [
        "http://example.org/about",
        "https://127.0.0.1/",
        "https://a.corp/",
        "https://example.org/logout",
        "https://u:p@example.org/",
        "https://site.local/",
        "https://example.org/?secret=f",
        "https://example.org/account/",
        "https://example.org/file#section",
    ] {
        assert!(policy::explicit_page(s).is_none(), "{s}");
    }
    for t in [
        "把 Markdown 存到桌面",
        "不要在下载目录写 Markdown 文件",
        "在下载目录生成 Markdown 再把它发给张三",
        "上传下载目录的 Markdown",
        "覆盖下载目录旧的 Markdown",
        "如果成功，保存 Markdown 到下载目录",
        "在下载目录新建一个 Markdownlint 项目",
        "在下载目录新建 AMD 文件",
        "在 mydownloads 新建 Markdown 文件",
        "保存到 https://example.org/Downloads/latest.md",
    ] {
        assert!(!policy::explicit_save(t), "{t}");
    }
}

#[test]
fn unlisted_organizations_require_review_of_every_domain_before_running() {
    let goal = "请分别阅读 Rust 和 Zig 的官网，然后对比两种语言的目标。";
    let draft = |url: &str| Proposal {
        steps: vec![
            Step::Read {
                target: "Rust".into(),
                url: "https://www.rust-lang.org/".into(),
            },
            Step::Read {
                target: "Zig".into(),
                url: url.into(),
            },
            Step::Answer {},
        ],
    };
    let plan = Plan::compile(goal, &draft("https://ziglang.org/")).unwrap();
    assert_eq!(
        plan.proposed_hosts,
        vec!["www.rust-lang.org", "ziglang.org"]
    );
    let mut qualified = draft("https://ziglang.org/");
    if let Step::Read { target, .. } = &mut qualified.steps[0] {
        target.push_str(" 官网");
    }
    assert_eq!(Plan::compile(goal, &qualified), Some(plan.clone()));
    assert!(!plan.independent());
    assert!(!plan.saves());
    for addr in [
        "https://ziglang.org/submit",
        "https://ziglang.org/?from=me",
        "https://ziglang.org/login",
        "https://zig.local/",
    ] {
        assert!(Plan::compile(goal, &draft(addr)).is_none());
    }
    let explicit = "对比 https://www.rust-lang.org/ 和 https://ziglang.org/ 的内容";
    assert!(Plan::compile(explicit, &draft("https://other.org/")).is_none());
}
fn form() -> (String, Proposal) {
    let goal = "填写表单\n城市：“杭州”\n项目：“青禾”".to_owned();
    let draft = Proposal {
        steps: vec![
            Step::Field {
                target: "城市".into(),
                value: "杭州".into(),
            },
            Step::Field {
                target: "项目".into(),
                value: "青禾".into(),
            },
        ],
    };
    (goal, draft)
}
#[test]
fn skill_rebinds_literals_on_every_run_and_new_consents_are_never_cached() {
    let (goal, draft) = form();
    let mut skills = Skills::default();
    assert!(skills.remember(&goal, &draft));
    let changed = goal.replace("杭州", "西安").replace("青禾", "九章工作室");
    let rebound = skills.lookup(&changed).unwrap();
    assert_ne!(rebound, draft);
    assert!(matches!(&rebound.steps[1], Step::Field{value,..} if value=="九章工作室"));
    assert!(Plan::compile(&changed, &rebound).is_some());
    assert!(skills
        .lookup(&changed.replace("西安", "登录密码"))
        .is_none());
    assert!(skills.lookup(&format!("{changed}\n保存并上传")).is_none());
    skills.forget(&changed);
    assert!(skills.lookup(&goal).is_none());
}
#[test]
fn local_form_only_authorizes_the_full_literal_mapping_and_reads_back() {
    let (goal, draft) = form();
    let mut job = run(Plan::compile(&goal, &draft).unwrap());
    let mut view = fixture(&[("AXTextField", "城市", ""), ("AXTextField", "项目", "")]);
    assert_eq!(job.sample(&view).unwrap(), 0);
    let fields = job.local_form(&goal, &view, Some("项目")).unwrap();
    assert_eq!(fields[0].id, "e2");
    assert_eq!(fields[0].value, "青禾");
    assert!(job
        .local_form(&format!("{goal}\n第三个值"), &view, None)
        .is_none());
    assert!(!job.agenda.complete());
    view.elements[0].value = "杭州".into();
    assert_eq!(job.sample(&view).unwrap(), 1);
    assert_eq!(job.local_form(&goal, &view, None).unwrap().len(), 1);
    view.elements[1].value = "未授权的值".into();
    assert!(job.local_form(&goal, &view, None).is_none());
    assert_eq!(job.sample(&view).unwrap(), 0);
    view.elements[1].value = "青禾".into();
    view.incomplete = true;
    assert_eq!(job.sample(&view).unwrap(), 0);
    view.incomplete = false;
    view.elements.push(view.elements[1].clone());
    assert_eq!(job.sample(&view).unwrap(), 0);
    view.elements.pop();
    assert_eq!(job.sample(&view).unwrap(), 1);
    assert!(job.agenda.complete());
    assert!(job.form_current(Some(&view)));
    view.elements[0].value.clear();
    assert!(!job.form_current(Some(&view)));
    assert!(!job.form_current(None));
}
#[test]
fn protected_challenges_are_not_ordinary_links_or_visible_goals() {
    let link = fixture(&[("AXLink", "登录", "")]);
    assert!(!handoff(&link));
    for s in [
        fixture(&[("AXTextField", "密码", "")]),
        fixture(&[("AXSecureTextField", "", "")]),
        fixture(&[("AXStaticText", "", "请完成安全验证")]),
        fixture(&[("AXTextField", "用户", "[secure]")]),
    ] {
        assert!(handoff(&s));
    }
}
#[test]
fn model_judgment_cannot_create_evidence_or_a_repair_instruction() {
    let goal = "打开 A 和 B 然后对比产品";
    let facts = vec![
        "已调用打开站点 one.example".to_owned(),
        "已调用打开站点 two.example".into(),
    ];
    let judge = |complete, evidence: Vec<usize>, missing: &str| {
        Finding::check(
            json!({"complete":complete,"evidence":evidence,"missing":missing}),
            goal,
            &facts,
        )
    };
    assert_eq!(judge(true, vec![1, 2], ""), Finding::Unclear);
    assert_eq!(judge(true, vec![99], ""), Finding::Unclear);
    assert_eq!(judge(false, vec![], "点击支付"), Finding::Unclear);
    assert_eq!(
        judge(false, vec![], "对比产品"),
        Finding::Missing("对比产品".into())
    );
    let mut audit = Audit::default();
    audit.observe(
        &fixture(&[
            ("AXTextField", "账户", "私人字段值"),
            ("AXButton", "对比产品", ""),
        ]),
        goal,
    );
    assert_eq!(audit.facts(), vec!["可见 AXButton 对比产品"]);
}

#[test]
fn a_hidden_literal_in_a_batch_gets_the_same_protection_as_plain_typing() {
    use doudive_ark::types::FieldEdit;
    for value in [
        "{{vault:private}}",
        "{{VAULT:private}}",
        "Api key",
        "普通文字",
    ] {
        let action = AgentAction::Form {
            fields: vec![
                FieldEdit {
                    id: "e1".into(),
                    value: "first".into(),
                },
                FieldEdit {
                    id: "e2".into(),
                    value: value.into(),
                },
            ],
        };
        if value.starts_with('{') {
            assert!(disclosure(&action, false).is_err());
        } else {
            assert_eq!(disclosure(&action, false).unwrap(), value == "Api key");
            assert!(disclosure(&action, true).unwrap());
        }
    }
}

#[tokio::test]
async fn observation_during_input_changes_the_next_ready_goal_without_reissuing_the_first() {
    let text = "请分别打开日历、打开备忘录、打开计算器、打开地图。";
    let p = apps(&["日历", "备忘录", "计算器", "地图"]);
    let mut j = run(Plan::compile(text, &p).unwrap());
    let feed = perception::Feed::default();
    let (a, _) = j.next(None).unwrap().unwrap();
    let pending = feed.input();
    j.agenda.issue(&a).unwrap();
    feed.offer(j.alternatives());
    let changes = feed.clone();
    let peer = tokio::spawn(async move {
        changes.test_scene(&fixture(&[("AXButton", "计算器", "")]), text);
        let (old, _) = changes.feedback(0).unwrap();
        tokio::task::yield_now().await;
        changes.test_scene(&fixture(&[("AXButton", "地图", "")]), text);
        let (now, info) = changes.feedback(old).unwrap();
        assert!(info.contains(r#""in_flight":true"#));
        assert!(info.contains(r#""matching_controls":["地图"]"#));
        assert!(!changes.suggest(old, old * 10 + 2));
        assert!(changes.suggest(now, now * 10 + 3));
    });
    peer.await.unwrap();
    assert_eq!(j.status(), (0, 4));
    drop(pending);
    j.agenda
        .verify(a, Proof::Foreground("日历".into()))
        .unwrap();
    let (b, step) = j.next(feed.take_rank()).unwrap().unwrap();
    assert_eq!(step, Goal::Foreground("地图".into()));
    j.agenda.issue(&b).unwrap();
    j.agenda.resume();
    let (c, step) = j.next(Some(1)).unwrap().unwrap();
    assert_eq!(step, Goal::Foreground("地图".into()));
    assert!(j.agenda.issue(&c).is_err());
    j.agenda
        .verify(c, Proof::Foreground("地图".into()))
        .unwrap();
    assert_eq!(j.status(), (2, 4));
    assert_eq!(
        j.alternatives(),
        vec![(1, "备忘录".into()), (2, "计算器".into())]
    );
}

fn inquiry() -> Vec<search::Query> {
    [
        ("Gemini发了什么新的模型", "from:GeminiApp new model"),
        ("跟skydive相类似的东西", "Gemini Skydive"),
    ]
    .into_iter()
    .map(|(focus, terms)| search::Query {
        focus: focus.into(),
        terms: terms.into(),
    })
    .collect()
}
#[test]
fn search_requires_every_subtopic_and_observed_links() {
    let request = search::Request::read(OPEN_RESEARCH).unwrap().unwrap();
    let q = inquiry();
    let plan = request.plan(&q).unwrap();
    assert!(plan.saves());
    assert!(request.plan(&q[..1]).is_err());
    for term in [
        "https://x.com/",
        "from:nobody",
        "cat &next=Gemini",
        "Gemini @a.b",
        "Gemini data:secret",
        "Gemini password",
    ] {
        let mut bad = inquiry();
        bad[0].terms = term.into();
        assert!(request.plan(&bad).is_err(), "{term}");
    }
    let Goal::Visit(page) = &plan.steps[0].criterion else {
        panic!()
    };
    assert!(search::navigation(OPEN_RESEARCH, page, &plan.browser).is_some());
    assert!(research::navigation(&page.address, &plan.browser, false).is_none());
    assert!(search::navigation(OPEN_RESEARCH, page, &None).is_none());
    let text = "Search\nThis model is now available for public use.\n";
    let url = url::Url::parse("https://x.com/author/status/123456789?token=discard").unwrap();
    let fact = search::extract(page, text, &[(7, url)]).unwrap();
    assert_eq!(fact.hits[0].url, "https://x.com/author/status/123456789");
    assert!(!fact.hits[0].text.contains("Search"));
    for url in [
        "https://x.com/home",
        "https://x.com/abc",
        "https://x.com/i/flow/login",
        "https://other.com/author/status/123456789",
    ] {
        assert!(search::extract(page, text, &[(7, url::Url::parse(url).unwrap())]).is_none())
    }
}
#[test]
fn different_topics_and_engines_use_the_same_search_contract() {
    for (goal,focus,terms,host) in [
        ("用 Safari 在 GitHub 搜索开源的 Rust 终端绘图工具，整理用途，在下载目录创建 Markdown 文件","Rust 终端绘图工具","Rust terminal charts","github.com"),
        ("用我的浏览器访问 bing.com 搜古建筑保护的技术，给我一份总结","古建筑保护的技术","古建筑保护 技术","www.bing.com"),
        ("请用 Safari 在推特搜一下海洋塑料回收项目，简单整理","海洋塑料回收项目","海洋塑料回收","x.com"),
        ("Search DuckDuckGo for volcano maps and summarize the results","volcano maps","volcano maps","duckduckgo.com")
    ]{
        let request=search::Request::read(goal).unwrap().unwrap_or_else(||panic!("{goal}"));
        let plan=request.plan(&[search::Query{focus:focus.into(),terms:terms.into()}]).unwrap();
        let Goal::Visit(page)=&plan.steps[0].criterion else{panic!()};
        assert_eq!(url::Url::parse(&page.address).unwrap().domain(),Some(host));
        assert_eq!(plan.saves(),goal.contains("下载目录"));
    }
}

#[test]
fn a_public_document_omits_address_lines_and_retains_other_text() {
    let page = policy::explicit_page("https://example.org/doc/").unwrap();
    let text="This reference explains the language and demonstrates its network library.\nexample@latest\nContact private@example.org for more details.";
    let data = page.extract(text).unwrap();
    assert!(data.text.contains("language"));
    assert!(!data.text.contains('@') && !data.text.contains("private"));
    assert!(page.extract("email only: private@example.org").is_none());
}

#[test]
fn a_preservation_request_cannot_authorize_a_field_write() {
    let draft = Proposal {
        steps: vec![
            Step::App {
                target: "计算器".into(),
            },
            Step::Field {
                target: "屏幕".into(),
                value: "结果".into(),
            },
        ],
    };
    assert!(Plan::compile("用计算器算一下 17 加 39，结果留在屏幕上", &draft).is_none());
    assert!(Plan::compile("打开计算器，在屏幕填入结果", &draft).is_some());
}
