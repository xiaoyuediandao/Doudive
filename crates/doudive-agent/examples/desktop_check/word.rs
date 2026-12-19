use super::*;
use doudive_macos_sys::ax::open_documents;
const WORD: &str = "com.microsoft.Word";

/// A test never requests Word automation or edits an open buffer. It
/// reads only the prepared saved inputs and opens a separate DOCX.
pub(super) async fn run(rt: Arc<DoudiveRuntime>, dir: PathBuf, mode: String) -> Result<()> {
    let base = PathBuf::from(fs::read_to_string(dir.join("bids"))?).canonicalize()?;
    let temp = std::env::temp_dir().canonicalize()?;
    ensure!(
        base.starts_with(&temp) || base.starts_with("/private/tmp"),
        "use disposable bids"
    );
    let mut originals = Vec::new();
    let voice = mode == "wordvoice";
    let long = mode == "wordlong";
    let body = mode == "wordbody";
    let replace = mode == "wordreplace";
    let files: &[&str] = if body {
        &["江湾交接记录.docx"]
    } else if replace {
        &["明川施工方案.docx"]
    } else if long {
        &["远岚履约方案.docx", "磐石交付说明.docx"]
    } else if voice {
        &["服务响应方案.docx"]
    } else {
        &["云杉标书甲.docx", "云杉标书乙.docx"]
    };
    for &name in files {
        let src = base.join(name);
        ensure!(src.canonicalize()? == src, "expected original fixture");
        let doc = doudive_documents::Document::open(name.into(), &src)?;
        ensure!(
            doc.paragraphs().first().is_some_and(|p| p.text == doc.name)
                && if long {
                    doc.paragraphs().len() == 170
                } else {
                    doc.paragraphs().len() <= 12
                },
            "unexpected Word content"
        );
        originals.push(doc);
    }

    let before: std::collections::HashSet<_> =
        fs::read_dir(&base)?.flatten().map(|e| e.path()).collect();
    let status = tokio::process::Command::new("/usr/bin/open")
        .args(["-b", WORD])
        .args(originals.iter().map(|d| d.path()))
        .status()
        .await?;
    ensure!(status.success(), "cannot open Word test fixtures");
    let deadline = now() + 14000;
    let pid = loop {
        ensure!(
            now() < deadline,
            "Word did not expose the active test files"
        );
        sleep(Duration::from_millis(200)).await;
        if bridge::frontmost_bundle_id().as_deref() != Some(WORD) {
            continue;
        }
        let Some((pid, _)) = bridge::frontmost_app_info() else {
            continue;
        };
        if let Ok(list) = open_documents(pid) {
            let matched = |q: &doudive_macos_sys::ax::OpenDocument| {
                originals
                    .iter()
                    .any(|d| q.path.canonicalize().ok().as_deref() == Some(d.path()))
            };
            if list.iter().any(|q| q.focused && matched(q))
                && list.iter().filter(|q| matched(q)).count() == files.len()
                && !list.iter().any(|q| {
                    !matched(q)
                        && q.path
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| {
                                files
                                    .iter()
                                    .any(|file| file.strip_suffix(".docx") == Some(s))
                            })
                })
            {
                println!(
                    "WORD prepared inputs, edited={}",
                    list.iter().filter(|q| matched(q) && q.edited).count()
                );
                break pid;
            }
        }
    };
    if mode == "wordview" {
        return Ok(());
    }
    rt.bind_word_fixture(
        pid,
        originals.iter().map(|doc| doc.path().to_owned()).collect(),
    );
    *rt.settings.write() = Settings::default();
    {
        let mut s = rt.settings.write();
        s.active_model = fs::read_to_string(dir.join("model"))?;
        s.operating_mode = OperatingMode::Live;
        s.model_speed = doudive_config::ModelSpeed::Fastest;
        s.completion_tip = false;
    }
    let prompt = if body {
        "请把当前文档的全文换成：“江湾现场记录\n保留  A&B 及编号 0027。\n交付时间为 8 个工作日。\n\n确认后归档。”"
    } else if replace {
        "全文把“旧版 A”替换为“试行 B-02”。"
    } else if long {
        "以原文段号为准。把远岚履约方案的第109段原样复制到磐石交付说明的第136段后面。在磐石交付说明中把第120段移到第23段前面，全文把“旧版项目组”替换成“仓配小组”，再精简第151段的措辞，保留响应、书面答复和两个原有时限，数字和单位照原样。其他内容都不要改。"
    } else {
        "把云杉标书甲里以“终验合格后”开头的那段原样复制，替换云杉标书乙中“质保期由双方商议。”那一段。乙的全文把“云杉服务组”替换成“海风项目组”，再把“收到通知以后会尽快地给出回复”那一段改得简洁正式。不改数字，其他段落保持原样。"
    };
    let start = if voice {
        // No capture of Word or the desktop. Only a synthetic blank frame
        // and the prepared audio packets reach the realtime socket.
        rt.handle_bridge_event(BridgeEvent::FrameBgra {
            bgra: vec![255; 960 * 600 * 4],
            width: 960,
            height: 600,
            bytes_per_row: 3840,
            geometry: DisplayGeometry {
                logical_width: 960.,
                logical_height: 600.,
                scale_factor: 1.,
                ..Default::default()
            },
        });
        let mut timer = tokio::time::interval(Duration::from_millis(BLOCK_MS));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let check = Check {
            pid,
            dir: dir.clone(),
            noise: false,
            runtime: rt.clone(),
            clock: tokio::sync::Mutex::new(timer),
        };
        check.require_target()?;
        bridge::fixture_command(None);
        check.silence(970).await;
        let end = check.input("edit").await?;
        let mut seen = false;
        while now() < end + 28000 {
            check.silence(80).await;
            if rt.is_task_running() {
                seen = true
            } else if seen
                || rt.last_error().is_some()
                || rt.last_tip().is_some()
                || rt.test_action_state().1
            {
                break;
            }
        }
        end
    } else {
        let start = now();
        rt.submit_turn(doudive_agent::UserInputTurn::Text(prompt.into()));
        start
    };
    while rt.is_task_running() && now() < start + 38000 {
        sleep(Duration::from_millis(45)).await;
    }
    ensure!(
        rt.last_error().is_none() && !rt.is_task_running(),
        "Word edit error {:?}",
        rt.last_error()
    );
    ensure!(rt.last_tip().is_none(), "unexpected verbal response");
    for doc in &originals {
        doc.unchanged()?;
    }
    let candidate = fs::read_dir(&base)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| !before.contains(p))
        .filter(|p| {
            p.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                s.starts_with(if body {
                    "江湾交接记录（修订稿"
                } else if replace {
                    "明川施工方案（修订稿"
                } else if long {
                    "磐石交付说明（修订稿"
                } else if voice {
                    "服务响应方案（修订稿"
                } else {
                    "云杉标书乙（修订稿"
                }) && s.ends_with(".docx")
            })
        })
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
        .context("missing result")?;
    let out = doudive_documents::Document::open("copy".into(), &candidate)?;
    let ps = out.paragraphs();
    let sentence = if long {
        151
    } else if body || replace {
        1
    } else {
        9
    };
    if body {
        ensure!(
            ps.iter().map(|p| p.text.as_str()).eq([
                "江湾现场记录",
                "保留  A&B 及编号 0027。",
                "交付时间为 8 个工作日。",
                "",
                "确认后归档。"
            ]),
            "literal body differed"
        );
    } else if replace {
        ensure!(
            ps.iter().map(|p| &p.text).eq(originals[0]
                .paragraphs()
                .iter()
                .map(|p| p.text.replace("旧版 A", "试行 B-02"))
                .collect::<Vec<_>>()
                .iter()),
            "literal replace_all differed"
        );
    } else if long {
        let destination = originals[1].paragraphs();
        let mut ids = (1..=170).collect::<Vec<_>>();
        let moved = ids.remove(119);
        ids.insert(22, moved);
        ids.insert(136, 0);
        ensure!(ps.len() == ids.len(), "unexpected paragraph count");
        for (idx, (&id, paragraph)) in ids.iter().zip(ps).enumerate() {
            let source = if id == 0 {
                &originals[0].paragraphs()[108]
            } else {
                &destination[id - 1]
            };
            let got = &paragraph.text;
            if id == 151 {
                let flat = got.replace(' ', "");
                ensure!(
                    idx == sentence
                        && got.chars().count() < source.text.chars().count()
                        && flat.contains("2小时")
                        && flat.contains("三个工作日")
                        && flat.contains("响应")
                        && flat.contains("书面")
                        && flat.contains("通知"),
                    "lost terms in rewritten sentence"
                );
            } else {
                ensure!(
                    *got == source.text.replace("旧版项目组", "仓配小组"),
                    "wrong paragraph at revised position {}, original {id}",
                    idx + 1
                );
            }
        }
        println!("WORD verified both inputs, revised copy, 171 paragraphs");
    } else if voice {
        ensure!(
            ps.len() == 12
                && ps
                    .iter()
                    .zip(originals[0].paragraphs())
                    .enumerate()
                    .all(|(i, (a, b))| {
                        if i == 9 {
                            a.text.contains("云杉服务组")
                                && a.text.contains("通知")
                                && (a.text.contains("回复")
                                    || a.text.contains("答复")
                                    || a.text.contains("响应"))
                                && a.text.chars().count() < b.text.chars().count()
                        } else {
                            a.text == b.text
                        }
                    }),
            "voice changed the wrong content"
        );
    } else {
        ensure!(
            ps.len() == 12
                && ps[8].text == "终验合格后，设备享有 24 个月免费质保。"
                && ps[9].text.contains("海风项目组")
                && ps[9].text.chars().count() < 21
                && ps[11].text.contains("128,000 元")
                && ps.iter().all(|p| !p.text.contains("云杉服务组")),
            "incorrect output"
        );
    }
    println!(
        "WORD edit={}ms, checked sentence {:?}",
        now() - start,
        ps[sentence].text
    );
    let deadline = now() + 8000;
    loop {
        if open_documents(pid).is_ok_and(|list| {
            list.iter()
                .any(|q| q.focused && q.path.canonicalize().ok().as_ref() == Some(&candidate))
        }) {
            println!("WORD opened={}ms", now() - start);
            break;
        }
        ensure!(now() < deadline, "revision not visible");
        sleep(Duration::from_millis(120)).await;
    }
    Ok(())
}
