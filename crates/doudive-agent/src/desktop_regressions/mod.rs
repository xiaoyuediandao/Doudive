//! Isolated typed desktop turns. The scene, display receipt and local HTTP
//! responder stand in for macOS and the provider. No real input or screenshot.
use super::*;

mod browser;
mod consent;
mod interruption;
mod marker;
mod native;
mod sharing;

use crate::task_ledger::{EgressKind, EgressSurface, ShareScopeMode};
use doudive_config::LiveBackendKind;

const MARK: &str = "请用红箭头标出 Finder 侧边栏“文稿”，禁止点击或修改文件";
const LINE: &str = "用红箭头指向第一行，禁止编辑或保存";

async fn guide_scene(
    tag: &str,
) -> (
    Arc<DoudiveRuntime>,
    TcpListener,
    PathBuf,
    Arc<Mutex<Vec<String>>>,
) {
    let (rt, li, dir, log) = fixture(tag).await;
    // Non-Responses routing uses the dedicated single-marker worker.
    rt.settings.write().live_backend = LiveBackendKind::Volcengine;
    rt.settings.write().enable_ax_tree = false;
    rt.test_scene_override.lock().as_mut().unwrap().front_bundle = Some("com.apple.finder".into());
    let mut scene = chrome();
    scene.app_name = "Finder".into();
    scene.web = None;
    *rt.test_ax_override.lock() = Some(Arc::new(scene));
    (rt, li, dir, log)
}

struct Trial<'a> {
    id: String,
    input: &'a str,
    initial: String,
    expected: &'a str,
    start: Instant,
}

impl<'a> Trial<'a> {
    fn new(
        id: impl Into<String>,
        input: &'a str,
        initial: impl Into<String>,
        expected: &'a str,
    ) -> Self {
        Self {
            id: id.into(),
            input,
            initial: initial.into(),
            expected,
            start: Instant::now(),
        }
    }
    fn finish(
        &self,
        trace: Value,
        actual: impl std::fmt::Debug,
        terminal: &str,
        unexpected: usize,
        recoveries: usize,
        ok: bool,
    ) {
        let passed = ok && unexpected == 0;
        println!(
            "DD_CASE {}",
            json!({
                "id":self.id,"input":self.input,"initial":self.initial,"trace":trace,"expected":self.expected,
                "actual":format!("{actual:?}"),"terminal":if passed{terminal}else{"failed"},"elapsed_us":self.start.elapsed().as_micros(),
                "unexpected_dispatches":unexpected,"recoveries":recoveries,"ok":passed
            })
        );
        assert!(passed, "case {} failed: {actual:?}", self.id);
    }
}

async fn locate_request(li: &TcpListener) -> (tokio::net::TcpStream, Value) {
    let (mut s, _) = li.accept().await.unwrap();
    let mut buffer = Vec::new();
    let body = loop {
        let mut chunk = [0; 4096];
        let count = s.read(&mut chunk).await.unwrap();
        assert_ne!(count, 0);
        buffer.extend_from_slice(&chunk[..count]);
        if let Some(n) = buffer.windows(4).position(|p| p == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&buffer[..n])
                .unwrap()
                .to_ascii_lowercase();
            assert!(headers.starts_with("post /v1/responses "));
            let size: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            if buffer.len() >= n + 4 + size {
                break serde_json::from_slice::<Value>(&buffer[n + 4..n + 4 + size]).unwrap();
            }
        }
    };
    (s, body)
}

async fn http_reply(
    s: &mut tokio::net::TcpStream,
    status: u16,
    result: &str,
) -> std::io::Result<()> {
    s.write_all(format!("HTTP/1.1 {status} RESPONSE\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{result}",result.len()).as_bytes()).await
}

fn box_reply() -> String {
    json!({"output":[{"type":"message","content":[{"type":"output_text","text":r#"{"box":[140,100,310,160]}"#}]}] }).to_string()
}

async fn locate_reply(li: &TcpListener) -> Value {
    let (mut s, body) = locate_request(li).await;
    http_reply(&mut s, 200, &box_reply()).await.unwrap();
    body
}

const CALC: &str = "打开计算器，计算 123 × 456，不修改文件或系统设置";
const DOCS: &str = "打开 Finder 的文稿文件夹并停在那里，只浏览、不修改或删除文件";

const VERBATIM: &str =
    "在当前空白 TextEdit 中原样写入“你好，星球！  0123\n编号：0042。”，不手动保存";
const CONTENT: &str = "你好，星球！  0123\n编号：0042。";

fn desktop_scene(rt: &DoudiveRuntime, goal: &str) {
    let (app, bundle, role, title, value) = match goal {
        DOCS => ("Finder", "com.apple.finder", "AXStaticText", "文稿", ""),
        CALC => (
            "计算器",
            "com.apple.calculator",
            "AXStaticText",
            "结果",
            "0",
        ),
        VERBATIM => ("文本编辑", "com.apple.TextEdit", "AXTextArea", "", ""),
        _ => unreachable!(),
    };
    *rt.test_scene_override.lock() = Some(TestSceneOverride {
        front_pid: Some(884),
        front_bundle: Some(bundle.into()),
        window_id: Some(301),
        window_sig: 501,
        finder_documents: (goal == DOCS).then_some(false),
        focused_editable_value: (goal == VERBATIM).then(String::new),
        ..Default::default()
    });
    let mut ax = chrome();
    ax.app_name = app.into();
    ax.web = None;
    ax.elements.push(
        serde_json::from_value(json!({
            "id":"e1","role":role,"title":title,"value":value,"focused":goal==VERBATIM,
            "cx":200,"cy":125,"x1":100,"y1":100,"x2":300,"y2":150
        }))
        .unwrap(),
    );
    *rt.test_ax_override.lock() = Some(Arc::new(ax));
}

fn push_scene(rt: &DoudiveRuntime, display_id: u32, scale_factor: f64, luma: u8) {
    rt.frames.push_bgra(
        32,
        32,
        128,
        doudive_vision::DisplayGeometry {
            display_id,
            scale_factor,
            origin_x: if display_id == 0 { 0. } else { -1440. },
            ..Default::default()
        },
        vec![luma; 32 * 128],
    );
}

fn button(target: &str) -> AgentAction {
    AgentAction::Click {
        x: 202.,
        y: 180.,
        target: target.into(),
    }
}
