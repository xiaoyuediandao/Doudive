//! Read only the file URLs exposed by the foreground application's
//! document windows. No Apple Events, window switching or selection changes.
use super::*;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct OpenDocument {
    pub path: PathBuf,
    pub focused: bool,
    pub edited: bool,
}

pub fn open_documents(pid: i32) -> Result<Vec<OpenDocument>> {
    ensure!(pid > 0, "没有前台应用");
    unsafe {
        let app = AXUIElementCreateApplication(pid);
        ensure!(!app.is_null(), "无法读取前台窗口");
        let app = RetainedAx(app);
        AXUIElementSetMessagingTimeout(app.0, 0.15);
        let front = copy_ax_attr(app.0, "AXFocusedWindow")
            .map(RetainedAx)
            .context("没有聚焦的文档窗口")?;
        let windows = copy_raw_attr(app.0, "AXWindows").context("无法获取文档窗口列表")?;
        let mut out = Vec::new();
        if CFGetTypeID(windows) == CFArrayGetTypeID() {
            for i in 0..CFArrayGetCount(windows).min(48) {
                let Some(el) = child_at(windows, i) else {
                    continue;
                };
                if copy_bool_attr(el, "AXMinimized") == Some(true) {
                    continue;
                }
                let Some(value) = copy_raw_attr(el, "AXDocument") else {
                    continue;
                };
                let text = if CFGetTypeID(value) == CFURLGetTypeID() {
                    cfstring_to_rust(CFURLGetString(value))
                } else {
                    cfstring_to_rust(value)
                };
                CFRelease(value);
                let Some(path) = text.and_then(|s| file_path(&s)) else {
                    continue;
                };
                out.push(OpenDocument {
                    focused: CFEqual(front.0, el),
                    edited: copy_bool_attr(el, "AXEdited").unwrap_or(false),
                    path,
                });
            }
        }
        CFRelease(windows);
        Ok(out)
    }
}

fn local_path(name: &str) -> Option<PathBuf> {
    let path = if name.starts_with('/') {
        PathBuf::from(name)
    } else {
        let url = url::Url::parse(name).ok()?;
        if url.scheme() != "file"
            || url.host_str().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return None;
        }
        url.to_file_path().ok()?
    };
    path.is_absolute().then_some(path)
}

fn file_path(name: &str) -> Option<PathBuf> {
    let path = local_path(name)?;
    path.extension()?
        .to_str()?
        .eq_ignore_ascii_case("docx")
        .then_some(path)
}

impl FocusWindow {
    /// Local identity only. Do not export the user's home path or infer a
    /// directory from a window title, selection, or visible sidebar label.
    pub fn is_documents_directory(&self) -> Option<bool> {
        if self.is_dialog() {
            return None;
        }
        let expected = std::env::home_dir()?.join("Documents");
        unsafe {
            let value = copy_raw_attr(self.window.0, "AXDocument")
                .or_else(|| copy_raw_attr(self.window.0, "AXURL"))?;
            let raw = if CFGetTypeID(value) == CFURLGetTypeID() {
                cfstring_to_rust(CFURLGetString(value))
            } else {
                cfstring_to_rust(value)
            };
            CFRelease(value);
            let path = local_path(&raw?)?;
            let focused = Self::window(self.pid)?;
            CFEqual(focused.0, self.window.0).then_some(path == expected)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_saved_docx_only() {
        assert_eq!(
            file_path("file:///tmp/a%20b.docx").unwrap(),
            PathBuf::from("/tmp/a b.docx")
        );
        assert_eq!(
            file_path("/tmp/文档.DOCX").unwrap(),
            PathBuf::from("/tmp/文档.DOCX")
        );
        for name in [
            "file://remote/path.docx",
            "file:///tmp/doc.docx#hidden",
            "https://office.example/test.docx",
            "smb://docs/bid.docx",
            "test.docx",
            "/tmp/test.docm",
        ] {
            assert!(file_path(name).is_none(), "{name}");
        }
    }
}
