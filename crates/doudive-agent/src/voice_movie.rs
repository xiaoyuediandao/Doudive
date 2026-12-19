//! A single QuickTime Photo-JPEG track with millisecond sample times. Reuse
//! the already encoded live images without opening a second display stream,
//! invoking a codec on the microphone worker, or staging any frames on disk.
use std::io::{self, Write};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Screen {
    frames: Vec<(u32, Arc<Vec<u8>>)>,
    width: u16,
    height: u16,
    size: usize,
}
impl Screen {
    pub fn len(&self) -> usize {
        self.frames.len()
    }
    pub fn add(&mut self, ms: u64, w: u32, h: u32, jpeg: Arc<Vec<u8>>) {
        if w == 0
            || h == 0
            || self.len() >= 90
            || jpeg.is_empty()
            || self.size + jpeg.len() > 12 * 1024 * 1024
        {
            return;
        }
        // Same scaling as RawFrame::jpeg(1280, 76). Keep one stable format.
        let width = w.min(1280) as u16;
        let height = (h as f64 * (width as f64 / w as f64)).round().max(1.) as u16;
        if self.len() > 0 && (self.width, self.height) != (width, height) {
            return;
        }
        self.width = width;
        self.height = height;
        self.size += jpeg.len();
        self.frames.push((ms as u32, jpeg));
    }
    pub fn write(&self, out: &mut impl Write, end: u64) -> io::Result<()> {
        let n = self.len() as u32;
        let duration = (end as u32).max(1);
        let unity = [0x10000, 0, 0, 0, 0x10000, 0, 0, 0, 0x40000000];
        let mut header = Vec::new();
        atom(&mut header, b"ftyp", |v| v.extend(b"qt  \0\0\0\0qt  "));
        words(&mut header, &[self.size as u32 + 8]);
        header.extend(b"mdat");
        let data_offset = header.len() as u32;
        out.write_all(&header)?;
        for (_, bytes) in &self.frames {
            out.write_all(bytes)?;
        }
        let mut index = Vec::new();
        atom(&mut index, b"moov", |v| {
            atom(v, b"mvhd", |v| {
                words(v, &[0, 0, 0, 1000, duration, 0x10000, 0x01000000, 0, 0]);
                words(v, &unity);
                words(v, &[0, 0, 0, 0, 0, 0, 2]);
            });
            atom(v, b"trak", |v| {
                atom(v, b"tkhd", |v| {
                    words(v, &[7, 0, 0, 1, 0, duration, 0, 0, 0, 0]);
                    words(v, &unity);
                    words(v, &[(self.width as u32) << 16, (self.height as u32) << 16]);
                });
                atom(v, b"mdia", |v| {
                    atom(v, b"mdhd", |v| words(v, &[0, 0, 0, 1000, duration, 0]));
                    atom(v, b"hdlr", |v| {
                        words(v, &[0]);
                        v.extend(b"mhlrvide");
                        words(v, &[0; 3]);
                        v.push(0);
                    });
                    atom(v, b"minf", |v| {
                        atom(v, b"vmhd", |v| words(v, &[1, 0, 0]));
                        atom(v, b"dinf", |v| {
                            atom(v, b"dref", |v| {
                                words(v, &[0, 1]);
                                atom(v, b"url ", |v| words(v, &[1]));
                            })
                        });
                        atom(v, b"stbl", |v| {
                            atom(v, b"stsd", |v| {
                                words(v, &[0, 1]);
                                atom(v, b"jpeg", |v| {
                                    words(
                                        v,
                                        &[
                                            0,
                                            1,
                                            0,
                                            0,
                                            0,
                                            0,
                                            (self.width as u32) << 16 | self.height as u32,
                                            72 << 16,
                                            72 << 16,
                                            0,
                                        ],
                                    );
                                    v.extend(1_u16.to_be_bytes());
                                    v.extend([0; 32]);
                                    words(v, &[0x0018ffff]);
                                });
                            });
                            // The first sampled frame also covers the initial
                            // polling interval. A static screen holds until stop.
                            atom(v, b"stts", |v| {
                                words(v, &[0, n]);
                                let mut at = 0;
                                for next in
                                    self.frames.iter().skip(1).map(|f| f.0).chain([duration])
                                {
                                    words(v, &[1, next.saturating_sub(at).max(1)]);
                                    at = next;
                                }
                            });
                            atom(v, b"stsc", |v| words(v, &[0, 1, 1, n, 1]));
                            atom(v, b"stsz", |v| {
                                words(v, &[0, 0, n]);
                                for (_, jpeg) in &self.frames {
                                    words(v, &[jpeg.len() as u32]);
                                }
                            });
                            atom(v, b"stco", |v| words(v, &[0, 1, data_offset]));
                        });
                    });
                });
            });
        });
        out.write_all(&index)
    }
}
fn atom(buf: &mut Vec<u8>, tag: &[u8; 4], f: impl FnOnce(&mut Vec<u8>)) {
    let start = buf.len();
    words(buf, &[0]);
    buf.extend(tag);
    f(buf);
    let size = (buf.len() - start) as u32;
    buf[start..start + 4].copy_from_slice(&size.to_be_bytes());
}
fn words(buf: &mut Vec<u8>, values: &[u32]) {
    for v in values {
        buf.extend(v.to_be_bytes());
    }
}
