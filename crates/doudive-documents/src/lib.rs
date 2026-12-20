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
};
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

mod xml;
pub use xml::Paragraph;
const MAIN: &str = "word/document.xml";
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

#[derive(Debug, PartialEq)]
struct Fingerprint {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    nsec: i64,
}
impl From<&fs::Metadata> for Fingerprint {
    fn from(m: &fs::Metadata) -> Self {
        Self {
            dev: m.dev(),
            ino: m.ino(),
            size: m.size(),
            mtime: m.mtime(),
            nsec: m.mtime_nsec(),
        }
    }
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
    Ok((buf, Fingerprint::from(&attr)))
}

fn unpack(data: &[u8]) -> Result<String> {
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
    let main = zip.by_name(MAIN).context("找不到文档正文")?;
    ensure!(main.size() <= MAX_XML, "正文过大，建议分卷编辑");
    let mut text = String::new();
    main.take(MAX_XML + 1).read_to_string(&mut text)?;
    ensure!((text.len() as u64) <= MAX_XML, "正文超过限制");
    Ok(text)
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
        let body = xml::Body::parse(unpack(&data)?)?;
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

pub fn revise(open: &[Document], plan: &Plan) -> Result<Revision> {
    ensure!(
        (1..=32).contains(&plan.edits.len()),
        "没有明确且可核实的编辑指令"
    );
    let target = open
        .iter()
        .find(|d| d.id == plan.target)
        .context("没有找到指定的目标文档")?;
    let (xml, changes) = target.body.apply(open, &plan.edits)?;
    let data = repack(&target.data, &xml)?;
    Ok(Revision {
        target: target.id.clone(),
        changes,
        data,
    })
}

impl Revision {
    /// Write once, verify, then publish without clobbering a user file.
    /// Use a hidden sibling and link(2), which atomically fails if occupied.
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

/// Record the actual candidate before link(2). A losing name race must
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
    ensure!(
        markdown.starts_with("# ") && markdown.len() <= 64 * 1024 && !markdown.contains('\0'),
        "报告内容无效"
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
        markdown.as_bytes(),
        cancelled,
        |n| {
            let suffix = if n == 1 {
                String::new()
            } else {
                format!("（{n}）")
            };
            format!("资料整理-{date}{suffix}.md")
        },
        verify,
        record,
    )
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
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _guard = Scratch(scratch.clone());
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
    let fd = pending.metadata()?;
    let actual = fs::symlink_metadata(&scratch)?;
    ensure!(
        actual.is_file() && fd.ino() == actual.ino() && fd.dev() == actual.dev(),
        "临时文件已变化"
    );
    for n in 1..=250 {
        ensure!(!cancelled(), "任务已停止");
        let path = parent.join(filename(n));
        if path.try_exists()? {
            continue;
        }
        record(&path)?;
        ensure!(!cancelled(), "任务已停止");
        verify()?;
        match fs::hard_link(&scratch, &path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).context("当前磁盘无法安全创建新文件"),
        }
    }
    bail!("文件名已占用")
}

#[cfg(test)]
mod tests;
