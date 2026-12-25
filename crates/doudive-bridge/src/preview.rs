//! An optional on-device endpoint hint. No microphone or network APIs live here.
#[cfg(local_preview)]
mod apple {
    use libc::{c_char, c_void};
    use std::{ffi::CStr, ptr::NonNull};
    unsafe extern "C" {
        fn dd_voice_preview_create() -> *mut c_void;
        fn dd_voice_preview_push(raw: *mut c_void, samples: *const f32, count: u32) -> i32;
        fn dd_voice_preview_take(
            raw: *mut c_void,
            from: *mut i64,
            to: *mut i64,
            stable: *mut i32,
        ) -> *mut c_char;
        fn dd_voice_preview_destroy(raw: *mut c_void);
    }
    pub struct LocalPreview(NonNull<c_void>);
    // The owning audio pump serializes all access. Swift owns its decoder
    // task and protects the single result slot with a lock.
    unsafe impl Send for LocalPreview {}
    impl LocalPreview {
        pub fn new() -> Option<Self> {
            NonNull::new(unsafe { dd_voice_preview_create() }).map(Self)
        }
        pub fn push(&mut self, samples: &[f32]) -> bool {
            u32::try_from(samples.len()).is_ok_and(|len| unsafe {
                dd_voice_preview_push(self.0.as_ptr(), samples.as_ptr(), len) != 0
            })
        }
        pub fn pad(&mut self, count: u32) -> bool {
            unsafe { dd_voice_preview_push(self.0.as_ptr(), std::ptr::null(), count) != 0 }
        }
        pub fn take(&mut self) -> Option<super::PreviewResult> {
            let (mut start, mut end, mut stable) = (0, 0, 0);
            let raw = NonNull::new(unsafe {
                dd_voice_preview_take(self.0.as_ptr(), &mut start, &mut end, &mut stable)
            })?;
            let words = serde_json::from_slice::<Vec<String>>(unsafe {
                CStr::from_ptr(raw.as_ptr()).to_bytes()
            });
            unsafe { libc::free(raw.as_ptr().cast()) }
            let mut words = words.ok()?.into_iter();
            Some(super::PreviewResult {
                start,
                end,
                stable: stable != 0,
                text: words.next()?,
                alternatives: words.collect(),
            })
        }
    }
    impl Drop for LocalPreview {
        fn drop(&mut self) {
            unsafe { dd_voice_preview_destroy(self.0.as_ptr()) }
        }
    }
}
#[derive(Debug)]
pub struct PreviewResult {
    pub start: i64,
    pub end: i64,
    pub stable: bool,
    pub text: String,
    pub alternatives: Vec<String>,
}
#[cfg(local_preview)]
pub use apple::LocalPreview;
#[cfg(not(local_preview))]
pub struct LocalPreview;
#[cfg(not(local_preview))]
impl LocalPreview {
    pub fn new() -> Option<Self> {
        None
    }
    pub fn push(&mut self, _: &[f32]) -> bool {
        false
    }
    pub fn pad(&mut self, _: u32) -> bool {
        false
    }
    pub fn take(&mut self) -> Option<PreviewResult> {
        None
    }
}
