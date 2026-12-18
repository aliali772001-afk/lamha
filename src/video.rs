//! Video playback with Android's C APIs: MediaCodec, ImageReader and AAudio.
use eframe::egui::{self, Color32, ColorImage};
use std::ffi::{c_char, c_void, CStr};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type P = *mut c_void;

const LOG: &str = "/data/data/com.lamha.gallery/files/video.log";

/// Written straight to disk so it survives a crash.
pub fn log(msg: &str) {
    use std::io::Write;
    let _ = std::fs::create_dir_all("/data/data/com.lamha.gallery/files");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(LOG) {
        let _ = writeln!(f, "{msg}");
    }
}
pub fn read_log() -> String {
    std::fs::read_to_string(LOG).unwrap_or_default()
}

#[repr(C)]
#[derive(Default)]
struct Info { offset: i32, size: i32, time: i64, flags: u32 }

#[link(name = "mediandk")]
extern "C" {
    fn AMediaExtractor_new() -> P;
    fn AMediaExtractor_delete(e: P) -> i32;
    fn AMediaExtractor_setDataSourceFd(e: P, fd: i32, off: i64, len: i64) -> i32;
    fn AMediaExtractor_getTrackCount(e: P) -> usize;
    fn AMediaExtractor_getTrackFormat(e: P, i: usize) -> P;
    fn AMediaExtractor_selectTrack(e: P, i: usize) -> i32;
    fn AMediaExtractor_readSampleData(e: P, buf: *mut u8, cap: usize) -> isize;
    fn AMediaExtractor_getSampleTime(e: P) -> i64;
    fn AMediaExtractor_advance(e: P) -> bool;
    fn AMediaFormat_delete(f: P) -> i32;
    fn AMediaFormat_getString(f: P, k: *const c_char, v: *mut *const c_char) -> bool;
    fn AMediaFormat_setInt32(f: P, k: *const c_char, v: i32);
    fn AMediaFormat_getInt64(f: P, k: *const c_char, v: *mut i64) -> bool;
    fn AMediaFormat_getInt32(f: P, k: *const c_char, v: *mut i32) -> bool;
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> P;
    fn AMediaCodec_configure(c: P, f: P, window: P, crypto: P, flags: u32) -> i32;
    fn AMediaCodec_start(c: P) -> i32;
    fn AMediaCodec_stop(c: P) -> i32;
    fn AMediaCodec_delete(c: P) -> i32;
    fn AMediaCodec_dequeueInputBuffer(c: P, timeout: i64) -> isize;
    fn AMediaCodec_getInputBuffer(c: P, i: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(c: P, i: usize, off: i64, size: usize, time: u64, flags: u32) -> i32;
    fn AMediaCodec_dequeueOutputBuffer(c: P, info: *mut Info, timeout: i64) -> isize;
    fn AMediaCodec_getOutputBuffer(c: P, i: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_getOutputFormat(c: P) -> P;
    fn AMediaCodec_releaseOutputBuffer(c: P, i: usize, render: bool) -> i32;
}

#[link(name = "aaudio")]
extern "C" {
    fn AAudio_createStreamBuilder(out: *mut P) -> i32;
    fn AAudioStreamBuilder_setSampleRate(b: P, v: i32);
    fn AAudioStreamBuilder_setChannelCount(b: P, v: i32);
    fn AAudioStreamBuilder_setFormat(b: P, v: i32);
    fn AAudioStreamBuilder_openStream(b: P, out: *mut P) -> i32;
    fn AAudioStreamBuilder_delete(b: P) -> i32;
    fn AAudioStream_requestStart(s: P) -> i32;
    fn AAudioStream_write(s: P, data: *const c_void, frames: i32, timeout: i64) -> i32;
    fn AAudioStream_close(s: P) -> i32;
}

unsafe fn int(format: P, key: &[u8]) -> Option<i32> {
    let mut v = 0;
    AMediaFormat_getInt32(format, key.as_ptr().cast(), &mut v).then_some(v)
}

/// One extractor plus its decoder.
struct Track {
    ex: P,
    format: P,
    codec: P,
    input_done: bool,
    _file: std::fs::File,
}

impl Drop for Track {
    fn drop(&mut self) {
        unsafe {
            if !self.codec.is_null() {
                AMediaCodec_stop(self.codec);
                AMediaCodec_delete(self.codec);
            }
            if !self.format.is_null() {
                AMediaFormat_delete(self.format);
            }
            AMediaExtractor_delete(self.ex);
        }
    }
}

impl Track {
    unsafe fn open(path: &Path, kind: &str) -> Option<Track> {
        let file = std::fs::File::open(path).ok()?;
        let len = file.metadata().ok()?.len() as i64;
        let mut t = Track { ex: AMediaExtractor_new(), format: null_mut(), codec: null_mut(), input_done: false, _file: file };
        if AMediaExtractor_setDataSourceFd(t.ex, t._file.as_raw_fd(), 0, len) != 0 {
            return None;
        }
        for i in 0..AMediaExtractor_getTrackCount(t.ex) {
            let format = AMediaExtractor_getTrackFormat(t.ex, i);
            let mut mime = null();
            if AMediaFormat_getString(format, b"mime\0".as_ptr().cast(), &mut mime)
                && CStr::from_ptr(mime).to_string_lossy().starts_with(kind)
            {
                AMediaExtractor_selectTrack(t.ex, i);
                t.codec = AMediaCodec_createDecoderByType(mime);
                t.format = format;
                return (!t.codec.is_null()).then_some(t);
            }
            AMediaFormat_delete(format);
        }
        None
    }

    unsafe fn start(&mut self, window: P) -> bool {
        AMediaCodec_configure(self.codec, self.format, window, null_mut(), 0) == 0 && AMediaCodec_start(self.codec) == 0
    }

    unsafe fn feed(&mut self) {
        if self.input_done {
            return;
        }
        let i = AMediaCodec_dequeueInputBuffer(self.codec, 5000);
        if i < 0 {
            return;
        }
        let mut cap = 0;
        let buf = AMediaCodec_getInputBuffer(self.codec, i as usize, &mut cap);
        let n = AMediaExtractor_readSampleData(self.ex, buf, cap);
        if n < 0 {
            AMediaCodec_queueInputBuffer(self.codec, i as usize, 0, 0, 0, 4);
            self.input_done = true;
        } else {
            let time = AMediaExtractor_getSampleTime(self.ex).max(0) as u64;
            AMediaCodec_queueInputBuffer(self.codec, i as usize, 0, n as usize, time, 0);
            AMediaExtractor_advance(self.ex);
        }
    }
}

struct Fmt {
    stride: usize,
    slice: usize,
    planar: bool,
    left: usize,
    top: usize,
    w: usize,
    h: usize,
}

unsafe fn read_fmt(codec: P, size: (i32, i32)) -> Fmt {
    let f = AMediaCodec_getOutputFormat(codec);
    let width = int(f, b"width\0").unwrap_or(size.0).max(1);
    let height = int(f, b"height\0").unwrap_or(size.1).max(1);
    let stride = int(f, b"stride\0").unwrap_or(width).max(width);
    let slice = int(f, b"slice-height\0").unwrap_or(height).max(height);
    let color = int(f, b"color-format\0").unwrap_or(21);
    let left = int(f, b"crop-left\0").unwrap_or(0).max(0);
    let top = int(f, b"crop-top\0").unwrap_or(0).max(0);
    let right = int(f, b"crop-right\0").unwrap_or(width - 1);
    let bottom = int(f, b"crop-bottom\0").unwrap_or(height - 1);
    AMediaFormat_delete(f);
    log(&format!("video: color {color} stride {stride} slice {slice}"));
    Fmt {
        stride: stride as usize,
        slice: slice as usize,
        planar: color == 19,
        left: left as usize,
        top: top as usize,
        w: (right + 1 - left).max(0) as usize,
        h: (bottom + 1 - top).max(0) as usize,
    }
}

/// Converts one decoded YUV 4:2:0 frame (NV12 or I420) to RGB. Every read is bounds-checked.
fn to_image(buf: &[u8], f: &Fmt, rotation: i32, max: usize) -> Option<ColorImage> {
    let step = (f.w.max(f.h) + max - 1) / max;
    let (w, h) = (f.w / step.max(1), f.h / step.max(1));
    if step == 0 || w == 0 || h == 0 {
        return None;
    }
    let size = if rotation % 180 == 0 { [w, h] } else { [h, w] };
    let y_len = f.stride * f.slice;
    let at = |i: usize| buf.get(i).copied().unwrap_or(0) as i32;
    let mut pixels = vec![Color32::BLACK; w * h];
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = (f.left + x * step, f.top + y * step);
            let luma = at(sy * f.stride + sx);
            let (u, v) = if f.planar {
                let cs = f.stride / 2;
                (at(y_len + (sy / 2) * cs + sx / 2), at(y_len + (f.slice / 2) * cs + (sy / 2) * cs + sx / 2))
            } else {
                let i = y_len + (sy / 2) * f.stride + (sx / 2) * 2;
                (at(i), at(i + 1))
            };
            let c = 298 * (luma - 16) + 128;
            let (d, e) = (u - 128, v - 128);
            let px = |n: i32| (n >> 8).clamp(0, 255) as u8;
            let (dx, dy) = match rotation {
                90 => (h - 1 - y, x),
                180 => (w - 1 - x, h - 1 - y),
                270 => (y, w - 1 - x),
                _ => (x, y),
            };
            pixels[dy * size[0] + dx] = Color32::from_rgb(px(c + 409 * e), px(c - 100 * d - 208 * e), px(c + 516 * d));
        }
    }
    Some(ColorImage { size, pixels })
}

/// Decodes frames in order. `wait` paces playback; `show` receives each frame and returns false to stop.
unsafe fn decode_video(
    path: &Path,
    max: usize,
    shared: Option<&Shared>,
    mut wait: impl FnMut(i64) -> bool,
    mut show: impl FnMut(ColorImage) -> bool,
) -> Option<()> {
    log("video: opening");
    let Some(mut t) = Track::open(path, "video/") else {
        log("video: open failed");
        return None;
    };
    let (w, h) = (int(t.format, b"width\0")?, int(t.format, b"height\0")?);
    let rotation = int(t.format, b"rotation-degrees\0").unwrap_or(0);
    let mut micros = 0i64;
    if AMediaFormat_getInt64(t.format, b"durationUs\0".as_ptr().cast(), &mut micros) {
        if let Some(s) = shared {
            s.dur.store(micros, SeqCst);
        }
    }
    log(&format!("video: {w}x{h} rot {rotation}"));
    // Ask for a flexible YUV layout in ordinary memory; no surface is needed.
    AMediaFormat_setInt32(t.format, b"color-format\0".as_ptr().cast(), 0x7F420888);
    let started = t.start(null_mut());
    log(if started { "video: codec started" } else { "video: codec start failed" });
    if started {
        let (mut idle, mut first, mut bad) = (0, true, false);
        let mut fmt: Option<Fmt> = None;
        while idle < 300 {
            t.feed();
            let mut info = Info::default();
            let i = AMediaCodec_dequeueOutputBuffer(t.codec, &mut info, 5000);
            if i == -2 {
                fmt = None;
                continue;
            }
            if i < 0 {
                idle += 1;
                if !wait(-1) {
                    break;
                }
                continue;
            }
            idle = 0;
            if first {
                first = false;
                log("video: first output");
            }
            let mut go = true;
            if info.size > 0 {
                if fmt.is_none() {
                    fmt = Some(read_fmt(t.codec, (w, h)));
                }
                let mut cap = 0usize;
                let ptr = AMediaCodec_getOutputBuffer(t.codec, i as usize, &mut cap);
                let frame = match (ptr.is_null(), fmt.as_ref()) {
                    (false, Some(f)) => {
                        let buf = std::slice::from_raw_parts(ptr, cap);
                        let start = (info.offset.max(0) as usize).min(cap);
                        to_image(&buf[start..], f, rotation, max)
                    }
                    _ => None,
                };
                if frame.is_none() && !bad {
                    bad = true;
                    log("video: convert failed");
                }
                if !wait(info.time) {
                    go = false;
                } else {
                    if let Some(s) = shared {
                        s.pos.store(info.time, SeqCst);
                    }
                    if let Some(f) = frame {
                        go = show(f);
                    }
                }
            }
            AMediaCodec_releaseOutputBuffer(t.codec, i as usize, false);
            if !go || info.flags & 4 != 0 {
                break;
            }
        }
    }
    drop(t);
    Some(())
}

pub fn thumbnail(path: &Path, max: u32) -> Option<ColorImage> {
    let mut out = None;
    unsafe {
        decode_video(path, max as usize, None, |_| true, |f| {
            out = Some(f);
            false
        });
    }
    out
}

struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    ended: AtomicBool,
    pos: AtomicI64,
    dur: AtomicI64,
    seen: Mutex<Instant>,
    frame: Mutex<Option<ColorImage>>,
}

impl Shared {
    fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }
    /// Also true when the screen stopped drawing (app in the background).
    fn halted(&self) -> bool {
        self.paused.load(SeqCst) || self.seen.lock().unwrap().elapsed() > Duration::from_secs(1)
    }
}

unsafe fn play_audio(path: &Path, s: &Shared) -> Option<()> {
    log("audio: opening");
    let mut t = Track::open(path, "audio/")?;
    if !t.start(null_mut()) {
        return None;
    }
    let mut stream: P = null_mut();
    let mut channels = 2;
    while !s.stopped() {
        if s.halted() {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        t.feed();
        let mut info = Info::default();
        let i = AMediaCodec_dequeueOutputBuffer(t.codec, &mut info, 5000);
        if i < 0 {
            continue;
        }
        if info.size > 0 {
            if stream.is_null() {
                let f = AMediaCodec_getOutputFormat(t.codec);
                let rate = int(f, b"sample-rate\0").unwrap_or(44100);
                channels = int(f, b"channel-count\0").unwrap_or(2);
                AMediaFormat_delete(f);
                let mut b = null_mut();
                AAudio_createStreamBuilder(&mut b);
                AAudioStreamBuilder_setSampleRate(b, rate);
                AAudioStreamBuilder_setChannelCount(b, channels);
                AAudioStreamBuilder_setFormat(b, 1); // 16-bit PCM
                let ok = AAudioStreamBuilder_openStream(b, &mut stream) == 0;
                AAudioStreamBuilder_delete(b);
                if !ok {
                    break;
                }
                log("audio: stream opened");
                AAudioStream_requestStart(stream);
            }
            let mut size = 0;
            let data = AMediaCodec_getOutputBuffer(t.codec, i as usize, &mut size).add(info.offset as usize);
            let frames = info.size / (2 * channels);
            AAudioStream_write(stream, data as *const c_void, frames, 500_000_000);
        }
        AMediaCodec_releaseOutputBuffer(t.codec, i as usize, false);
        if info.flags & 4 != 0 {
            break;
        }
    }
    if !stream.is_null() {
        AAudioStream_close(stream);
    }
    Some(())
}

pub struct Player {
    pub path: PathBuf,
    s: Arc<Shared>,
}

impl Player {
    pub fn start(path: PathBuf, ctx: egui::Context) -> Player {
        let _ = std::fs::remove_file(LOG);
        let s = Arc::new(Shared {
            stop: false.into(),
            paused: false.into(),
            ended: false.into(),
            pos: 0.into(),
            dur: 0.into(),
            seen: Mutex::new(Instant::now()),
            frame: Mutex::new(None),
        });
        let (a, file) = (s.clone(), path.clone());
        std::thread::spawn(move || unsafe {
            play_audio(&file, &a);
        });
        let (v, file) = (s.clone(), path.clone());
        std::thread::spawn(move || {
            // Frame time 0 corresponds to this instant; pausing moves it forward.
            let mut clock: Option<Instant> = None;
            let wait = |time: i64| {
                while v.halted() && !v.stopped() {
                    std::thread::sleep(Duration::from_millis(20));
                    if let Some(c) = clock.as_mut() {
                        *c += Duration::from_millis(20);
                    }
                }
                if time >= 0 {
                    let t = Duration::from_micros(time as u64);
                    let start = *clock.get_or_insert_with(|| Instant::now() - t);
                    if let Some(d) = (start + t).checked_duration_since(Instant::now()) {
                        std::thread::sleep(d.min(Duration::from_secs(1)));
                    }
                }
                !v.stopped()
            };
            unsafe {
                decode_video(&file, 720, Some(&*v), wait, |f| {
                    *v.frame.lock().unwrap() = Some(f);
                    ctx.request_repaint();
                    !v.stopped()
                });
            }
            v.ended.store(true, SeqCst);
            ctx.request_repaint();
        });
        Player { path, s }
    }

    pub fn frame(&self) -> Option<ColorImage> {
        *self.s.seen.lock().unwrap() = Instant::now();
        self.s.frame.lock().unwrap().take()
    }
    /// (position, duration) in microseconds.
    pub fn progress(&self) -> (i64, i64) {
        (self.s.pos.load(SeqCst), self.s.dur.load(SeqCst))
    }
    pub fn toggle(&self) {
        self.s.paused.fetch_xor(true, SeqCst);
    }
    pub fn paused(&self) -> bool {
        self.s.paused.load(SeqCst)
    }
    pub fn ended(&self) -> bool {
        self.s.ended.load(SeqCst)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.s.stop.store(true, SeqCst);
    }
}
