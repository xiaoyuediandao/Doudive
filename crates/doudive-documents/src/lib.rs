//! Local Word revision copies and new Markdown reports.
//!
//! Neither file paths nor XML are provided by the model. The input package is
//! read-only. Each change is checked against the same immutable snapshot.
//! Output is published under a new name only after the round-trip checks.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, OpenOptions},
    io::{Cursor, Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Mutex as StdMutex,
};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

static BOUND_PUBLISH_LOCK: StdMutex<()> = StdMutex::new(());

pub mod products;
mod xml;
pub use xml::{EffectiveStyle, Paragraph};
const MAIN: &str = "word/document.xml";
const STYLES: &str = "word/styles.xml";
const MAX_PACKAGE: u64 = 64 << 20;
const MAX_XML: u64 = 12 << 20;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub target: String,
    pub edits: Vec<Edit>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case", tag = "op", deny_unknown_fields)]
pub enum Edit {
    Replace {
        paragraph: usize,
        find: String,
        text: String,
    },
    ReplaceAll {
        find: String,
        text: String,
    },
    Rewrite {
        paragraph: usize,
        text: String,
    },
    Copy {
        from: String,
        source: usize,
        paragraph: usize,
        position: Placement,
    },
    Move {
        source: usize,
        paragraph: usize,
        position: Placement,
    },
    Insert {
        paragraph: usize,
        position: Placement,
        text: String,
    },
    ReplaceBody {
        text: String,
    },
    Format {
        paragraph: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        find: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bold: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        italic: Option<bool>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        underline: Option<bool>,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Before,
    After,
    Replace,
}

/// Only freshly observed files can be used. The opaque IDs, e.g. d1,
/// have no interpretation as filesystem paths.
pub struct Document {
    pub id: String,
    pub name: String,
    path: PathBuf,
    data: Vec<u8>,
    body: xml::Body,
    meta: Fingerprint,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocVersion {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    pub mtime: i64,
    pub nsec: i64,
    pub content_sha256: [u8; 32],
}

impl DocVersion {
    pub fn probe(path: &Path) -> Result<Self> {
        let (_bytes, meta) = read_local(path)?;
        Ok(meta.to_doc_version())
    }

    pub fn verify_matches(path: &Path, expected: &Self) -> Result<()> {
        let actual = Self::probe(path).map_err(|_| {
            anyhow::anyhow!("目标修订文档已被移动、删除或无法读取，已暂停并保留现场")
        })?;
        ensure!(
            &actual == expected,
            "目标文档在磁盘上已发生外部变更（包括同秒改写或手工保存），已暂停以免覆盖冲突"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    nsec: i64,
    content_sha256: [u8; 32],
}
impl Fingerprint {
    fn from_meta_and_bytes(m: &fs::Metadata, bytes: &[u8]) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: m.mtime(),
            nsec: m.mtime_nsec(),
            content_sha256: sha256_bytes(bytes),
        }
    }

    fn to_doc_version(self) -> DocVersion {
        DocVersion {
            dev: self.dev,
            ino: self.ino,
            size: self.size,
            mtime: self.mtime,
            nsec: self.nsec,
            content_sha256: self.content_sha256,
        }
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 for exact sub-second / equal-length `.docx` tamper detection.
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (dst, add) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *dst = dst.wrapping_add(add);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn read_local(path: &Path) -> Result<(Vec<u8>, Fingerprint)> {
    ensure!(
        path.is_absolute()
            && path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("docx")),
        "暂时只支持本地 .docx 文档"
    );
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| anyhow::anyhow!("无法读取已打开的文档，请确认已保存到本机"))?;
    let attr = f.metadata()?;
    ensure!(
        attr.is_file() && attr.len() <= MAX_PACKAGE,
        "文档大小或类型不适合处理"
    );
    let mut buf = Vec::with_capacity(attr.len() as usize);
    f.take(MAX_PACKAGE + 1).read_to_end(&mut buf)?;
    ensure!(buf.len() as u64 == attr.len(), "读取时文档已改变");
    let fp = Fingerprint::from_meta_and_bytes(&attr, &buf);
    Ok((buf, fp))
}

fn unpack(data: &[u8]) -> Result<String> {
    Ok(unpack_with_styles(data)?.0)
}

fn unpack_with_styles(data: &[u8]) -> Result<(String, Option<String>)> {
    ensure!(data.len() as u64 <= MAX_PACKAGE, "文档过大");
    let mut zip = ZipArchive::new(Cursor::new(data)).context("Word 文件已加密或不是有效的 DOCX")?;
    ensure!(
        zip.len() < 8_192 && zip.index_for_name("[Content_Types].xml").is_some(),
        "无效的 Word 文档"
    );
    let mut size = 0u64;
    for n in 0..zip.len() {
        let member = zip.by_index_raw(n)?;
        let name = member.name().to_ascii_lowercase();
        size = size.saturating_add(member.size());
        ensure!(
            size <= 384 << 20
                && member.enclosed_name().is_some()
                && !member.is_symlink()
                && !member.encrypted()
                && !name.starts_with("_xmlsignatures/")
                && !name.ends_with("vbaproject.bin"),
            "不处理加密、含宏、签名或非标准文件"
        );
    }
    let text = {
        let main = zip.by_name(MAIN).context("找不到文档正文")?;
        ensure!(main.size() <= MAX_XML, "正文过大，建议分卷编辑");
        let mut s = String::new();
        main.take(MAX_XML + 1).read_to_string(&mut s)?;
        ensure!((s.len() as u64) <= MAX_XML, "正文超过限制");
        s
    };
    let styles_xml = if let Ok(st) = zip.by_name(STYLES) {
        if st.size() <= MAX_XML {
            let mut s = String::new();
            let _ = st.take(MAX_XML + 1).read_to_string(&mut s);
            ((s.len() as u64) <= MAX_XML && !s.is_empty()).then_some(s)
        } else {
            None
        }
    } else {
        None
    };
    Ok((text, styles_xml))
}

fn repack(original: &[u8], xml: &str) -> Result<Vec<u8>> {
    let mut src = ZipArchive::new(Cursor::new(original))?;
    let mut out = ZipWriter::new(Cursor::new(Vec::with_capacity(original.len())));
    for index in 0..src.len() {
        let member = src.by_index_raw(index)?;
        if member.name() == MAIN {
            out.start_file(
                MAIN,
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )?;
            out.write_all(xml.as_bytes())?;
        } else {
            out.raw_copy_file(member)?;
        }
    }
    let data = out.finish()?.into_inner();
    ensure!(unpack(&data)? == xml, "修改后正文校验失败");
    Ok(data)
}

impl Document {
    pub fn open(id: String, path: &Path) -> Result<Self> {
        let (data, meta) = read_local(path)?;
        let (doc_xml, styles_xml) = unpack_with_styles(&data)?;
        let body = xml::Body::parse_with_styles(doc_xml, styles_xml.as_deref())?;
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("文件名无效")?
            .to_string();
        Ok(Self {
            id,
            name,
            path: path.to_owned(),
            data,
            body,
            meta,
        })
    }
    pub fn from_bytes(id: String, name: String, path: PathBuf, data: Vec<u8>) -> Result<Self> {
        let (doc_xml, styles_xml) = unpack_with_styles(&data)?;
        let body = xml::Body::parse_with_styles(doc_xml, styles_xml.as_deref())?;
        let digest = sha256_bytes(&data);
        Ok(Self {
            id,
            name,
            path,
            data,
            body,
            meta: Fingerprint {
                dev: 0,
                ino: 0,
                size: 0,
                mtime: 0,
                nsec: 0,
                content_sha256: digest,
            },
        })
    }
    pub fn version(&self) -> DocVersion {
        self.meta.to_doc_version()
    }
    pub fn fingerprint(&self) -> (u64, u64, u64, i64) {
        (
            self.meta.dev,
            self.meta.ino,
            self.meta.size,
            self.meta.mtime,
        )
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn paragraphs(&self) -> &[Paragraph] {
        &self.body.paragraphs
    }
    pub fn unchanged(&self) -> Result<()> {
        let (now, meta) = read_local(&self.path)?;
        ensure!(
            meta == self.meta && self.data == now,
            "原文在编辑期间有变化，已停止。请重新下达指令"
        );
        Ok(())
    }
}

pub struct Revision {
    pub target: String,
    pub changes: usize,
    data: Vec<u8>,
}

pub enum ReviseOutcome {
    Modified(Revision),
    AlreadySatisfied,
}

pub fn revise_checked(open: &[Document], plan: &Plan) -> Result<ReviseOutcome> {
    ensure!(
        (1..=32).contains(&plan.edits.len()),
        "没有明确且可核实的编辑指令"
    );
    let target = open
        .iter()
        .find(|d| d.id == plan.target)
        .context("没有找到指定的目标文档")?;
    match target.body.apply_checked(open, &plan.edits)? {
        xml::ApplyOutcome::AlreadySatisfied => Ok(ReviseOutcome::AlreadySatisfied),
        xml::ApplyOutcome::Modified { xml, changes } => {
            let data = repack(&target.data, &xml)?;
            Ok(ReviseOutcome::Modified(Revision {
                target: target.id.clone(),
                changes,
                data,
            }))
        }
    }
}

pub fn revise(open: &[Document], plan: &Plan) -> Result<Revision> {
    match revise_checked(open, plan)? {
        ReviseOutcome::Modified(rev) => Ok(rev),
        ReviseOutcome::AlreadySatisfied => bail!("目标文本或样式已满足要求，无需修改"),
    }
}

impl Revision {
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// Publishes into the single task-bound working revision copy while keeping `original_path`,
    /// `edit_base`, and `working_copy` strictly separated (R3):
    /// - First publish (`existing_working == None`): atomically creates `<original_stem>（修订稿）.docx`
    ///   via `hard_link`. If an external file already occupies that exact path, pauses with ZERO
    ///   overwrites and ZERO fallback `修订稿 2` proliferation!
    /// - Incremental publish (`existing_working == Some((wp, expected_ver))`): verifies `wp != original_path`,
    ///   verifies both `original_path` (`original_expected`) and `wp` (`expected_ver`, including
    ///   sub-second `nsec` + `content_sha256`) are untouched on disk, re-checks `authorize_commit()`
    ///   under `BOUND_PUBLISH_LOCK` immediately before `fs::rename`, and returns `(wp, new_ver)`.
    pub fn publish_bound_working(
        &self,
        original_path: &Path,
        original_stem: &str,
        original_expected: &DocVersion,
        existing_working: Option<(&Path, &DocVersion)>,
        authorize_commit: impl Fn() -> Result<()>,
    ) -> Result<(PathBuf, DocVersion)> {
        authorize_commit()?;
        let parent = original_path.parent().context("原文档目录无效")?;
        let stem: String = original_stem.chars().take(68).collect();
        ensure!(!stem.trim().is_empty(), "原文档名称无效");

        DocVersion::verify_matches(original_path, original_expected)
            .context("原文档在编辑期间已发生变化，已安全停止写入")?;

        let nonce = getrandom::u64().map_err(|_| anyhow::anyhow!("无法创建唯一的临时文件名"))?;
        let scratch = parent.join(format!(".doudive-work-{nonce:016x}.tmp"));
        let mut pending = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&scratch)
            .context("无法在目标目录写入工作修订稿临时文件")?;
        struct ScratchGuard(PathBuf);
        impl Drop for ScratchGuard {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let _guard = ScratchGuard(scratch.clone());

        pending.write_all(&self.data)?;
        pending.sync_all()?;
        use std::io::Seek;
        pending.rewind()?;
        let mut check = Vec::new();
        (&mut pending)
            .take(self.data.len() as u64 + 1)
            .read_to_end(&mut check)?;
        let fd_meta = pending.metadata()?;
        drop(pending);
        ensure!(check == self.data, "工作修订稿临时文件回读校验失败，未发布");
        let link_meta = fs::symlink_metadata(&scratch)?;
        ensure!(
            link_meta.is_file()
                && fd_meta.dev() == link_meta.dev()
                && fd_meta.ino() == link_meta.ino(),
            "工作修订稿临时文件身份异常，未发布"
        );

        let _lock = BOUND_PUBLISH_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        DocVersion::verify_matches(original_path, original_expected)
            .context("原文档在最终提交前发生变化，已停止写入")?;

        match existing_working {
            None => {
                let target_path = parent.join(format!("{stem}（修订稿）.docx"));
                ensure!(
                    target_path != original_path,
                    "工作修订稿路径不得与原文档相同"
                );
                if target_path.try_exists()? {
                    bail!(
                        "目标目录已存在同名「{}（修订稿）.docx」，为防止覆盖已有文件或生成多份重复修订稿，已暂停并保留现场",
                        stem
                    );
                }
                authorize_commit()?;
                match fs::hard_link(&scratch, &target_path) {
                    Ok(()) => {
                        let new_ver = DocVersion::probe(&target_path)?;
                        Ok((target_path, new_ver))
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        bail!(
                            "目标目录已存在同名「{}（修订稿）.docx」，已暂停并保留现场",
                            stem
                        )
                    }
                    Err(e) => Err(e).context("无法安全创建工作修订稿文件"),
                }
            }
            Some((wp, expected_wp_ver)) => {
                ensure!(
                    wp != original_path && wp.parent() == Some(parent),
                    "工作修订稿路径越界或与原件冲突，已拒绝写入"
                );
                let is_rev_name = wp
                    .file_name()
                    .and_then(|s| s.to_str())
                    .is_some_and(|n| n.contains("修订稿") && n.ends_with(".docx"));
                ensure!(is_rev_name, "绑定的工作修订稿文件名不合法");
                DocVersion::verify_matches(wp, expected_wp_ver).context(
                    "工作修订稿已被用户删除、手工修改或外部替换，已暂停并保留现场（未新建或覆盖任何文件）",
                )?;
                authorize_commit()?;
                fs::rename(&scratch, wp).context("原子替换工作修订稿失败")?;
                let new_ver = DocVersion::probe(wp)?;
                Ok((wp.to_path_buf(), new_ver))
            }
        }
    }
    /// Write once, verify, then publish without clobbering a user file.
    /// Publish the hidden sibling atomically and only to an unused name.
    pub fn publish(&self, open: &[Document], cancelled: impl Fn() -> bool) -> Result<PathBuf> {
        ensure!(!cancelled(), "任务已停止");
        let doc = open
            .iter()
            .find(|d| d.id == self.target)
            .context("目标文档已关闭")?;
        let parent = doc.path.parent().context("文档位置无效")?;
        let stem: String = doc.name.chars().take(68).collect();
        publish_new(
            parent,
            &self.data,
            cancelled,
            |n| {
                let tag = if n == 1 {
                    "修订稿".into()
                } else {
                    format!("修订稿 {n}")
                };
                format!("{stem}（{tag}）.docx")
            },
            || {
                for item in open {
                    item.unchanged()?;
                }
                Ok(())
            },
            |_| Ok(()),
        )
    }
}

/// No path, extension or filename comes from a model or webpage.
pub fn publish_markdown(
    markdown: &str,
    date: &str,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    publish_markdown_recording(markdown, date, cancelled, |_| Ok(()))
}

/// Record the actual candidate before publication. A losing name race must
/// record the next candidate too. No caller can supply a destination.
pub fn publish_markdown_recording(
    markdown: &str,
    date: &str,
    cancelled: impl Fn() -> bool,
    record: impl Fn(&Path) -> Result<()>,
) -> Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .context("无法定位下载目录")?;
    publish_recorded(&home, markdown, date, cancelled, record)
}

/// Check an issued publication on resume without creating a new file.
pub fn matches_markdown(path: &Path, body: &str) -> bool {
    fn check(path: &Path, body: &str) -> std::io::Result<bool> {
        let Some(dir) = path.parent() else {
            return Ok(false);
        };
        let before = fs::symlink_metadata(path)?;
        if !fs::symlink_metadata(dir)?.is_dir()
            || !before.is_file()
            || before.len() != body.len() as u64
        {
            return Ok(false);
        }
        let f = fs::File::open(path)?;
        let seen = f.metadata()?;
        if seen.ino() != before.ino() || seen.dev() != before.dev() {
            return Ok(false);
        }
        let mut bytes = Vec::new();
        f.take(body.len() as u64 + 1).read_to_end(&mut bytes)?;
        Ok(bytes == body.as_bytes())
    }
    check(path, body).unwrap_or(false)
}

#[cfg(test)]
fn publish_in_downloads(
    home: &Path,
    markdown: &str,
    date: &str,
    cancelled: impl Fn() -> bool,
) -> Result<PathBuf> {
    publish_recorded(home, markdown, date, cancelled, |_| Ok(()))
}
fn publish_recorded(
    home: &Path,
    markdown: &str,
    date: &str,
    cancelled: impl Fn() -> bool,
    record: impl Fn(&Path) -> Result<()>,
) -> Result<PathBuf> {
    ensure!(
        markdown.starts_with("# ") && markdown.len() <= 64 * 1024 && !markdown.contains('\0'),
        "报告内容无效"
    );
    publish_download(
        home,
        markdown.as_bytes(),
        "资料整理",
        "md",
        date,
        cancelled,
        record,
    )
}

/// Only local format adapters choose the basename and extension.
fn publish_download(
    home: &Path,
    data: &[u8],
    title: &'static str,
    extension: &'static str,
    date: &str,
    cancelled: impl Fn() -> bool,
    record: impl Fn(&Path) -> Result<()>,
) -> Result<PathBuf> {
    ensure!(
        date.len() == 10
            && date.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            }),
        "无法确定报告日期"
    );
    let parent = home.join("Downloads");
    let folder = fs::symlink_metadata(&parent).context("无法读取下载目录")?;
    ensure!(folder.is_dir(), "下载目录不可用或是符号链接");
    let verify = || -> Result<()> {
        let now = fs::symlink_metadata(&parent)?;
        ensure!(
            now.is_dir() && now.dev() == folder.dev() && now.ino() == folder.ino(),
            "下载目录已变化"
        );
        Ok(())
    };
    publish_new(
        &parent,
        data,
        cancelled,
        |n| {
            let suffix = if n == 1 {
                String::new()
            } else {
                format!("（{n}）")
            };
            format!("{title}-{date}{suffix}.{extension}")
        },
        verify,
        record,
    )
}

/// A GUI app may be able to create and rename its own file in Downloads
/// even when macOS rejects hard links there. Never use a replacing rename.
struct StagedFile<'a> {
    path: &'a Path,
    identity: fs::Metadata,
    moved: bool,
}

impl StagedFile<'_> {
    fn is_ours(&self) -> bool {
        fs::symlink_metadata(self.path).is_ok_and(|m| {
            m.is_file() && m.dev() == self.identity.dev() && m.ino() == self.identity.ino()
        })
    }

    fn commit(&mut self, destination: &Path) -> std::io::Result<()> {
        #[cfg(target_os = "macos")]
        {
            use std::{ffi::CString, os::unix::ffi::OsStrExt};
            let from = CString::new(self.path.as_os_str().as_bytes())?;
            let to = CString::new(destination.as_os_str().as_bytes())?;
            // SAFETY: Both C strings live through this synchronous call.
            // RENAME_EXCL also rejects a symlink or file created after record().
            if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) } == 0 {
                self.moved = true;
                return Ok(());
            }
            let error = std::io::Error::last_os_error();
            if !matches!(
                error.raw_os_error(),
                Some(libc::ENOTSUP | libc::EINVAL | libc::ENOSYS)
            ) {
                return Err(error);
            }
        }
        // Volumes without exclusive rename still need atomic no-clobber.
        fs::hard_link(self.path, destination)
    }
}

impl Drop for StagedFile<'_> {
    fn drop(&mut self) {
        if !self.moved && self.is_ours() {
            let _ = fs::remove_file(self.path);
        }
    }
}

fn publish_new(
    parent: &Path,
    data: &[u8],
    cancelled: impl Fn() -> bool,
    filename: impl Fn(usize) -> String,
    verify: impl Fn() -> Result<()>,
    record: impl Fn(&Path) -> Result<()>,
) -> Result<PathBuf> {
    ensure!(!cancelled(), "任务已停止");
    let nonce = getrandom::u64().map_err(|_| anyhow::anyhow!("无法创建唯一的临时文件名"))?;
    let scratch = parent.join(format!(".doudive-{nonce:016x}.tmp"));
    let mut pending = OpenOptions::new()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&scratch)
        .context("无法在目标目录创建新文件，请检查文件夹权限")?;
    let mut staged = StagedFile {
        path: &scratch,
        identity: pending.metadata()?,
        moved: false,
    };
    pending.write_all(data)?;
    pending.sync_all()?;
    use std::io::Seek;
    pending.rewind()?;
    let mut persisted = Vec::new();
    (&mut pending)
        .take(data.len() as u64 + 1)
        .read_to_end(&mut persisted)?;
    ensure!(persisted == data, "新文件回读失败，未发布");
    verify()?;
    ensure!(staged.is_ours(), "临时文件已变化");
    for n in 1..=250 {
        ensure!(!cancelled(), "任务已停止");
        let path = parent.join(filename(n));
        match fs::symlink_metadata(&path) {
            Ok(_) => continue,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("无法检查目标文件名"),
        }
        record(&path)?;
        ensure!(!cancelled(), "任务已停止");
        verify()?;
        ensure!(staged.is_ours(), "临时文件已变化");
        match staged.commit(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(e).context("没有权限在目标文件夹保存新文件，请检查文件夹访问权限")
            }
            Err(e) => return Err(e).context("当前磁盘无法安全创建新文件"),
        }
    }
    bail!("文件名已占用")
}

#[cfg(test)]
mod tests;
