//! Video playback with Android's C APIs: MediaCodec, ImageReader and AAudio.
use eframe::egui::{self, Color32, ColorImage};
use std::ffi::{c_char, c_void, CStr};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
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

#[repr(C)]
#[derive(Default)]
struct Crop { left: i32, top: i32, right: i32, bottom: i32 }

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
    fn AImageReader_new(w: i32, h: i32, format: i32, max: i32, out: *mut P) -> i32;
    fn AImageReader_getWindow(r: P, out: *mut P) -> i32;
    fn AImageReader_acquireLatestImage(r: P, out: *mut P) -> i32;
    fn AImageReader_delete(r: P);
    fn AImage_getCropRect(i: P, out: *mut Crop) -> i32;
    fn AImage_getPlaneData(i: P, plane: i32, data: *mut *mut u8, len: *mut i32) -> i32;
    fn AImage_getPlaneRowStride(i: P, plane: i32, out: *mut i32) -> i32;
    fn AImage_getPlanePixelStride(i: P, plane: i32, out: *mut i32) -> i32;
    fn AImage_delete(i: P);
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

unsafe fn convert(image: P, rotation: i32, max: usize) -> Option<ColorImage> {
    let mut crop = Crop::default();
    AImage_getCropRect(image, &mut crop);
    let mut planes = [(null_mut::<u8>(), 0usize, 0usize, 0usize); 3];
    for (n, p) in planes.iter_mut().enumerate() {
        let (mut data, mut len, mut row, mut pixel) = (null_mut(), 0, 0, 0);
        if AImage_getPlaneData(image, n as i32, &mut data, &mut len) != 0 {
            return None;
        }
        AImage_getPlaneRowStride(image, n as i32, &mut row);
        AImage_getPlanePixelStride(image, n as i32, &mut pixel);
        *p = (data, len as usize, row as usize, pixel as usize);
    }
    let get = |n: usize, x: usize, y: usize| {
        let (data, len, row, pixel) = planes[n];
        let at = (y * row + x * pixel).min(len.saturating_sub(1));
        *data.add(at) as i32
    };
    let (cw, ch) = ((crop.right - crop.left) as usize, (crop.bottom - crop.top) as usize);
    let step = (cw.max(ch) + max - 1) / max;
    if step == 0 {
        return None;
    }
    let (w, h) = (cw / step, ch / step);
    if w == 0 || h == 0 {
        return None;
    }
    let size = if rotation % 180 == 0 { [w, h] } else { [h, w] };
    let mut pixels = vec![Color32::BLACK; w * h];
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = (crop.left as usize + x * step, crop.top as usize + y * step);
            let c = 298 * (get(0, sx, sy) - 16) + 128;
            let (d, e) = (get(1, sx / 2, sy / 2) - 128, get(2, sx / 2, sy / 2) - 128);
            let px = |v: i32| (v >> 8).clamp(0, 255) as u8;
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

/// Decodes frames in order. `show` gets (time in µs, frame producer) and returns false to stop.
unsafe fn decode_video(path: &Path, max: usize, mut wait: impl FnMut(i64) -> bool, mut show: impl FnMut(ColorImage) -> bool) -> Option<()> {
    log("video: opening");
    let Some(mut t) = Track::open(path, "video/") else {
        log("video: open failed");
        return None;
    };
    let (w, h) = (int(t.format, b"width\0")?, int(t.format, b"height\0")?);
    let rotation = int(t.format, b"rotation-degrees\0").unwrap_or(0);
    log(&format!("video: {w}x{h} rot {rotation}"));
    let mut reader = null_mut();
    if AImageReader_new(w, h, 0x23, 3, &mut reader) != 0 {
        return None;
    }
    let mut window = null_mut();
    AImageReader_getWindow(reader, &mut window);
    let started = t.start(window);
    log(if started { "video: codec started" } else { "video: codec start failed" });
    if started {
        let mut idle = 0;
        let mut first = true;
        while idle < 300 {
            t.feed();
            let mut info = Info::default();
            let i = AMediaCodec_dequeueOutputBuffer(t.codec, &mut info, 5000);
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
            let end = info.flags & 4 != 0;
            if !wait(info.time) {
                break;
            }
            AMediaCodec_releaseOutputBuffer(t.codec, i as usize, info.size > 0);
            if info.size > 0 {
                let mut image = null_mut();
                for _ in 0..50 {
                    if AImageReader_acquireLatestImage(reader, &mut image) == 0 {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                if !image.is_null() {
                    log("video: image acquired");
                    let frame = convert(image, rotation, max);
                    log(if frame.is_some() { "video: frame converted" } else { "video: convert failed" });
                    AImage_delete(image);
                    if let Some(f) = frame {
                        if !show(f) {
                            break;
                        }
                    }
                }
            }
            if end {
                break;
            }
        }
    }
    drop(t); // The decoder must go before the surface it draws on.
    AImageReader_delete(reader);
    Some(())
}

pub fn thumbnail(path: &Path, max: u32) -> Option<ColorImage> {
    let mut out = None;
    unsafe {
        decode_video(path, max as usize, |_| true, |f| {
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
                decode_video(&file, 720, wait, |f| {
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
