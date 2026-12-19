use crate::android;
use crate::arabic::shape;
use crate::video::{self, Player};
use chrono::{DateTime, Datelike, Local};
use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, FontId, Layout, Rect, RichText, Sense};
use image::{DynamicImage, ImageDecoder};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

const ACCENT: Color32 = Color32::from_rgb(20, 160, 150);

const TEXTS: &[(&str, &str, &str)] = &[
    ("library", "Library", "الصور"),
    ("favorites", "Favorites", "المفضلة"),
    ("albums", "Albums", "الألبومات"),
    ("settings", "Settings", "الإعدادات"),
    ("all", "All", "الكل"),
    ("photos", "Photos", "صور"),
    ("videos", "Videos", "فيديو"),
    ("select", "Select", "تحديد"),
    ("cancel", "Cancel", "إلغاء"),
    ("add_fav", "♥ Favorite", "♥ مفضلة"),
    ("selected", "selected", "محدد"),
    ("language", "Language", "اللغة"),
    ("theme", "Theme", "المظهر"),
    ("dark", "Dark", "داكن"),
    ("light", "Light", "فاتح"),
    ("sort", "Sort", "الترتيب"),
    ("newest", "Newest first", "الأحدث أولاً"),
    ("oldest", "Oldest first", "الأقدم أولاً"),
    ("per_row", "Photos per row", "عدد الصور في الصف"),
    ("empty", "Nothing here yet. Allow photo access, then tap ⟳", "لا يوجد شيء هنا. اسمح بالوصول إلى الصور ثم اضغط ⟳"),
    ("loading", "Loading…", "جارٍ التحميل…"),
    ("name", "Name", "الاسم"),
    ("size", "Size", "الحجم"),
    ("date", "Date", "التاريخ"),
    ("dims", "Dimensions", "الأبعاد"),
    ("log", "Video log", "سجل الفيديو"),
    ("text", "Text rendering (try A, B, C if letters show lines)", "عرض النص (جرّب A و B و C إذا ظهرت خطوط بين الحروف)"),
    ("delete", "Delete", "حذف"),
    ("delete_q", "Delete the selected items?", "حذف العناصر المحددة؟"),
    ("items", "item(s)", "عنصر"),
    ("irreversible", "This cannot be undone.", "لا يمكن التراجع عن الحذف."),
    ("select_all", "Select all", "تحديد الكل"),
    ("need_access", "Allow All files access for Lamha on the screen that just opened, then try again.", "اسمح بالوصول إلى كل الملفات لتطبيق لمحة في الشاشة التي فُتحت ثم أعد المحاولة."),
    ("tip", "Tip: pinch the grid to change the size of the photos", "نصيحة: قرّب بإصبعين على الشبكة لتغيير حجم الصور"),
];

const MONTHS_AR: [&str; 12] = [
    "كانون الثاني", "شباط", "آذار", "نيسان", "أيار", "حزيران", "تموز", "آب", "أيلول", "تشرين الأول", "تشرين الثاني", "كانون الأول",
];

#[derive(Clone, Copy, PartialEq)]
enum Lang {
    En,
    Ar,
}
#[derive(Clone, Copy, PartialEq)]
enum Theme {
    Dark,
    Light,
}
#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Library,
    Favorites,
    Albums,
    Settings,
}
#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Photos,
    Videos,
}

struct Photo {
    path: PathBuf,
    time: SystemTime,
}

pub fn is_video(path: &Path) -> bool {
    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
    ["mp4", "m4v", "mov", "3gp", "mkv", "webm"].contains(&ext.as_str())
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert("dejavu".to_owned(), egui::FontData::from_static(include_bytes!("../assets/DejaVuSans.ttf")));
    let mut order = vec!["dejavu".to_owned()];
    // Android ships good Arabic fonts; use one when it is there.
    for p in [
        "/system/fonts/NotoNaskhArabic-Regular.ttf",
        "/system/fonts/NotoNaskhArabicUI-Regular.ttf",
        "/system/fonts/NotoSansArabic-Regular.ttf",
        "/system/fonts/NotoSansArabicUI-Regular.ttf",
    ] {
        if let Ok(bytes) = std::fs::read(p) {
            fonts.font_data.insert("arabic".to_owned(), egui::FontData::from_owned(bytes));
            order.insert(0, "arabic".to_owned());
            break;
        }
    }
    if let Some(list) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
        for (i, name) in order.into_iter().enumerate() {
            list.insert(i, name);
        }
    }
    ctx.set_fonts(fonts);
}

fn scan(dir: &Path, depth: u8, out: &mut Vec<Photo>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "Android" {
            continue;
        }
        if path.is_dir() {
            if depth < 5 {
                scan(&path, depth + 1, out);
            }
            continue;
        }
        let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
        if ["jpg", "jpeg", "png", "webp", "gif", "bmp"].contains(&ext.as_str()) || is_video(&path) {
            let time = e.metadata().and_then(|m| m.modified()).unwrap_or(SystemTime::UNIX_EPOCH);
            out.push(Photo { path, time });
        }
    }
}

static VLOCK: Mutex<()> = Mutex::new(());

struct Queue {
    stack: Mutex<Vec<Job>>,
    wake: Condvar,
}

struct Env {
    cache: Option<PathBuf>,
    marker: Option<PathBuf>,
    bad: Mutex<HashSet<PathBuf>>,
}

fn to_color(img: &DynamicImage) -> egui::ColorImage {
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw())
}

/// Loads a picture at the wanted size. Small thumbnails are kept on disk so the next start is instant.
fn load(env: &Env, path: &Path, max: u32) -> Option<egui::ColorImage> {
    let file = if max <= 256 {
        let stamp = std::fs::metadata(path).ok().and_then(|m| m.modified().ok());
        let mut h = std::collections::hash_map::DefaultHasher::new();
        std::hash::Hash::hash(&(path, stamp), &mut h);
        env.cache.as_ref().map(|d| d.join(format!("{:x}.jpg", std::hash::Hasher::finish(&h))))
    } else {
        None
    };
    if let Some(f) = &file {
        if let Ok(img) = image::open(f) {
            return Some(to_color(&img));
        }
    }
    let img = if is_video(path) {
        if env.bad.lock().unwrap().contains(path) {
            return None;
        }
        let _one_at_a_time = VLOCK.lock().unwrap();
        // If the app dies while decoding, the marker tells the next start to skip this video.
        if let Some(m) = &env.marker {
            let _ = std::fs::write(m, path.to_string_lossy().as_bytes());
        }
        let frame = video::thumbnail(path, max);
        if let Some(m) = &env.marker {
            let _ = std::fs::remove_file(m);
        }
        let f = frame?;
        let bytes: Vec<u8> = f.pixels.iter().flat_map(|c| c.to_array()).collect();
        DynamicImage::ImageRgba8(image::RgbaImage::from_raw(f.size[0] as u32, f.size[1] as u32, bytes)?)
    } else {
        let mut dec = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
        let orientation = dec.orientation().ok();
        let mut img = DynamicImage::from_decoder(dec).ok()?;
        if img.width() > max || img.height() > max {
            img = img.thumbnail(max, max);
        }
        if let Some(o) = orientation {
            img.apply_orientation(o);
        }
        img
    };
    if let Some(f) = &file {
        let _ = img.to_rgb8().save_with_format(f, image::ImageFormat::Jpeg);
    }
    Some(to_color(&img))
}

fn chip(ui: &mut egui::Ui, text: &str, on: bool) -> bool {
    let fill = if on { ACCENT } else { ui.visuals().widgets.inactive.weak_bg_fill };
    let color = if on { Color32::WHITE } else { ui.visuals().text_color() };
    ui.add(egui::Button::new(RichText::new(text).color(color).size(15.0)).fill(fill).rounding(16.0)).clicked()
}

fn danger(ui: &mut egui::Ui, text: &str) -> bool {
    let fill = Color32::from_rgb(200, 50, 60);
    ui.add(egui::Button::new(RichText::new(text).color(Color32::WHITE).size(15.0)).fill(fill).rounding(16.0)).clicked()
}

fn icon(ui: &mut egui::Ui, text: &str, color: Color32) -> bool {
    ui.add(egui::Button::new(RichText::new(text).size(24.0).color(color)).frame(false)).clicked()
}

fn dir(rtl: bool) -> Layout {
    if rtl { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) }
}

fn line(rtl: bool, ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), dir(rtl), add);
}

/// `first` sits at the start of the row, `second` at the end.
fn split(rtl: bool, ui: &mut egui::Ui, first: impl FnOnce(&mut egui::Ui), second: impl FnOnce(&mut egui::Ui)) {
    ui.allocate_ui_with_layout(vec2(ui.available_width(), 38.0), dir(rtl), |ui| {
        first(ui);
        ui.with_layout(dir(!rtl), second);
    });
}

fn clock(micros: i64) -> String {
    let s = micros.max(0) / 1_000_000;
    format!("{}:{:02}", s / 60, s % 60)
}

type Job = (PathBuf, u32);
type Done = (Job, Option<egui::ColorImage>);

pub struct LamhaApp {
    photos: Vec<Photo>,
    scan_rx: Option<Receiver<Vec<Photo>>>,
    last_scan: Instant,
    jobs: Option<Arc<Queue>>,
    done: Option<Receiver<Done>>,
    cache: HashMap<Job, Option<egui::TextureHandle>>,
    favorites: HashSet<PathBuf>,
    fav_file: Option<PathBuf>,
    data_dir: Option<PathBuf>,
    lang: Lang,
    theme: Theme,
    applied: Option<Theme>,
    newest_first: bool,
    text_mode: u8,
    tab: Tab,
    filter: Filter,
    album: Option<PathBuf>,
    select_mode: bool,
    selected: HashSet<PathBuf>,
    open: Option<usize>,
    info: bool,
    confirm: Option<Vec<PathBuf>>,
    notice: Option<(String, Instant)>,
    info_cache: Option<(PathBuf, Vec<String>)>,
    shown: Vec<usize>,
    columns: usize,
    pinch: f32,
    zoom: f32,
    pan: egui::Vec2,
    last_log: String,
    player: Option<Player>,
    frame: Option<egui::TextureHandle>,
}

impl Default for LamhaApp {
    fn default() -> Self {
        Self::new(None)
    }
}

impl LamhaApp {
    pub fn new(data_dir: Option<PathBuf>) -> Self {
        let fav_file = data_dir.as_ref().map(|d| d.join("favorites.txt"));
        let favorites = fav_file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|s| s.lines().map(PathBuf::from).collect())
            .unwrap_or_default();
        let mut app = Self {
            photos: Vec::new(),
            scan_rx: None,
            last_scan: Instant::now() - Duration::from_secs(10),
            jobs: None,
            done: None,
            cache: HashMap::new(),
            favorites,
            fav_file,
            data_dir,
            lang: Lang::Ar,
            theme: Theme::Dark,
            applied: None,
            newest_first: true,
            text_mode: 0,
            tab: Tab::Library,
            filter: Filter::All,
            album: None,
            select_mode: false,
            selected: HashSet::new(),
            open: None,
            info: false,
            confirm: None,
            notice: None,
            info_cache: None,
            shown: Vec::new(),
            columns: 3,
            pinch: 1.0,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            last_log: video::read_log(),
            player: None,
            frame: None,
        };
        let text = app.data_dir.as_ref().and_then(|d| std::fs::read_to_string(d.join("settings.txt")).ok()).unwrap_or_default();
        for l in text.lines() {
            match l.split_once('=') {
                Some(("lang", "en")) => app.lang = Lang::En,
                Some(("theme", "light")) => app.theme = Theme::Light,
                Some(("sort", "old")) => app.newest_first = false,
                Some(("text", n)) => app.text_mode = n.parse().unwrap_or(0).min(2),
                Some(("cols", n)) => app.columns = n.parse().unwrap_or(3).clamp(2, 6),
                _ => {}
            }
        }
        app
    }

    fn save_settings(&self) {
        if let Some(d) = &self.data_dir {
            let text = format!(
                "lang={}\ntheme={}\ncols={}\nsort={}\ntext={}\n",
                if self.lang == Lang::Ar { "ar" } else { "en" },
                if self.theme == Theme::Dark { "dark" } else { "light" },
                self.columns,
                if self.newest_first { "new" } else { "old" },
                self.text_mode
            );
            let _ = std::fs::write(d.join("settings.txt"), text);
        }
    }

    fn save_favorites(&self) {
        if let Some(f) = &self.fav_file {
            let text: Vec<_> = self.favorites.iter().map(|p| p.to_string_lossy()).collect();
            let _ = std::fs::write(f, text.join("\n"));
        }
    }

    fn tr(&self, key: &str) -> String {
        let Some((_, en, ar)) = TEXTS.iter().find(|t| t.0 == key) else { return key.to_string() };
        if self.lang == Lang::Ar { shape(ar) } else { en.to_string() }
    }

    fn month_label(&self, t: SystemTime) -> String {
        let d = DateTime::<Local>::from(t);
        if self.lang == Lang::Ar {
            shape(&format!("{} {}", MONTHS_AR[d.month0() as usize], d.year()))
        } else {
            d.format("%B %Y").to_string()
        }
    }

    fn rescan(&mut self) {
        let (tx, rx) = channel();
        self.scan_rx = Some(rx);
        self.last_scan = Instant::now();
        std::thread::spawn(move || {
            let root = if cfg!(target_os = "android") { "/sdcard" } else { "." };
            let mut out = Vec::new();
            scan(Path::new(root), 0, &mut out);
            out.sort_by(|a, b| b.time.cmp(&a.time));
            let _ = tx.send(out);
        });
    }

    fn start_worker(&mut self, ctx: egui::Context) {
        let queue = Arc::new(Queue { stack: Mutex::new(Vec::new()), wake: Condvar::new() });
        let (dtx, drx) = channel::<Done>();
        let cache = self.data_dir.as_ref().map(|d| d.join("thumbs"));
        if let Some(c) = &cache {
            let _ = std::fs::create_dir_all(c);
        }
        let marker = self.data_dir.as_ref().map(|d| d.join("busy.txt"));
        let mut bad = HashSet::new();
        if let (Some(d), Some(m)) = (&self.data_dir, &marker) {
            let list = d.join("bad_videos.txt");
            if let Ok(p) = std::fs::read_to_string(m) {
                use std::io::Write;
                let _ = std::fs::remove_file(m);
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&list) {
                    let _ = writeln!(f, "{p}");
                }
            }
            if let Ok(t) = std::fs::read_to_string(&list) {
                bad.extend(t.lines().map(PathBuf::from));
            }
        }
        let env = Arc::new(Env { cache, marker, bad: Mutex::new(bad) });
        for _ in 0..3 {
            let (q, tx, ctx, env) = (queue.clone(), dtx.clone(), ctx.clone(), env.clone());
            std::thread::spawn(move || loop {
                let job = {
                    let mut stack = q.stack.lock().unwrap();
                    loop {
                        if let Some(j) = stack.pop() {
                            break j;
                        }
                        stack = q.wake.wait(stack).unwrap();
                    }
                };
                let img = load(&env, &job.0, job.1);
                if tx.send((job, img)).is_err() {
                    break;
                }
                ctx.request_repaint();
            });
        }
        self.jobs = Some(queue);
        self.done = Some(drx);
    }

    /// Newest requests are decoded first (last in, first out), so what is on screen wins.
    fn texture(&mut self, index: usize, max: u32) -> Option<egui::TextureHandle> {
        let job = (self.photos[index].path.clone(), max);
        if let Some(t) = self.cache.get(&job) {
            return t.clone();
        }
        let mut dropped = None;
        if let Some(q) = &self.jobs {
            let mut stack = q.stack.lock().unwrap();
            if stack.len() > 150 {
                dropped = Some(stack.remove(0));
            }
            stack.push(job.clone());
            q.wake.notify_one();
        }
        if let Some(d) = dropped {
            self.cache.remove(&d);
        }
        self.cache.insert(job, None);
        None
    }

    fn best(&self, path: &Path) -> Option<egui::TextureHandle> {
        for size in [2048u32, 720, 240] {
            if let Some(Some(t)) = self.cache.get(&(path.to_path_buf(), size)) {
                return Some(t.clone());
            }
        }
        None
    }

    fn delete_files(&mut self, paths: Vec<PathBuf>) {
        self.confirm = None;
        self.player = None;
        self.frame = None;
        self.open = None;
        if !android::is_manager() {
            android::request_manager();
            self.notice = Some((self.tr("need_access"), Instant::now()));
            return;
        }
        let mut gone = HashSet::new();
        for p in &paths {
            if std::fs::remove_file(p).is_ok() {
                gone.insert(p.clone());
            }
        }
        self.photos.retain(|p| !gone.contains(&p.path));
        self.favorites.retain(|p| !gone.contains(p));
        self.save_favorites();
        self.select_mode = false;
        self.selected.clear();
    }

    fn toggle_favorite(&mut self, path: PathBuf) {
        if !self.favorites.remove(&path) {
            self.favorites.insert(path);
        }
        self.save_favorites();
    }

    fn tile(&mut self, ui: &mut egui::Ui, index: usize, side: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
        if ui.is_rect_visible(rect) {
            let base = if self.theme == Theme::Dark { Color32::from_gray(45) } else { Color32::from_gray(228) };
            ui.painter().rect_filled(rect, 3.0, base);
            if let Some(t) = self.texture(index, 240) {
                let s = t.size_vec2();
                let m = s.x.min(s.y);
                let half = vec2(m / s.x, m / s.y) * 0.5;
                let uv = Rect::from_min_max(pos2(0.5, 0.5) - half, pos2(0.5, 0.5) + half);
                ui.painter().image(t.id(), rect, uv, Color32::WHITE);
            }
            let path = self.photos[index].path.clone();
            if is_video(&path) {
                ui.painter().text(rect.left_bottom() + vec2(8.0, -6.0), Align2::LEFT_BOTTOM, "▶", FontId::proportional(20.0), Color32::WHITE);
            }
            if self.favorites.contains(&path) {
                ui.painter().text(rect.right_bottom() + vec2(-8.0, -6.0), Align2::RIGHT_BOTTOM, "♥", FontId::proportional(16.0), Color32::WHITE);
            }
            if self.select_mode {
                let c = rect.right_top() + vec2(-16.0, 16.0);
                if self.selected.contains(&path) {
                    ui.painter().circle_filled(c, 11.0, ACCENT);
                    ui.painter().text(c, Align2::CENTER_CENTER, "✓", FontId::proportional(15.0), Color32::WHITE);
                } else {
                    ui.painter().circle_stroke(c, 10.0, egui::Stroke::new(2.0, Color32::WHITE));
                }
            }
        }
        resp
    }

    fn grid(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().item_spacing = vec2(2.0, 2.0);
        let n = self.columns;
        let side = (ui.available_width() - 2.0 * (n as f32 - 1.0)) / n as f32;
        let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
        for &i in &self.shown {
            let month = self.month_label(self.photos[i].time);
            if groups.last().map_or(true, |(m, _)| *m != month) {
                groups.push((month, Vec::new()));
            }
            if let Some(g) = groups.last_mut() {
                g.1.push(i);
            }
        }
        let rtl = self.lang == Lang::Ar;
        for (month, items) in groups {
            ui.add_space(14.0);
            ui.with_layout(Layout::top_down(if rtl { Align::Max } else { Align::Min }), |ui| {
                ui.label(RichText::new(month).size(18.0).strong());
            });
            ui.add_space(4.0);
            for row in items.chunks(n) {
                ui.horizontal(|ui| {
                    for &i in row {
                        if self.tile(ui, i, side).clicked() {
                            let path = self.photos[i].path.clone();
                            if self.select_mode {
                                if !self.selected.remove(&path) {
                                    self.selected.insert(path);
                                }
                            } else {
                                self.open = Some(i);
                                self.zoom = 1.0;
                                self.pan = egui::Vec2::ZERO;
                                self.info = false;
                            }
                        }
                    }
                });
            }
        }
        ui.add_space(20.0);
    }

    fn albums(&mut self, ui: &mut egui::Ui) {
        let mut folders: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
        for (i, p) in self.photos.iter().enumerate() {
            if let Some(d) = p.path.parent() {
                folders.entry(d.to_path_buf()).or_default().push(i);
            }
        }
        let side = (ui.available_width() - 12.0) / 2.0;
        let list: Vec<_> = folders.into_iter().collect();
        for row in list.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for (d, items) in row {
                    ui.vertical(|ui| {
                        ui.set_width(side);
                        if self.tile(ui, items[0], side).clicked() {
                            self.album = Some(d.clone());
                        }
                        let name = d.file_name().and_then(|n| n.to_str()).unwrap_or("Storage");
                        ui.label(RichText::new(shape(name)).strong());
                        ui.weak(items.len().to_string());
                    });
                }
            });
            ui.add_space(12.0);
        }
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        let rtl = self.lang == Lang::Ar;
        let mut changed = false;
        let (t_lang, t_theme, t_sort, t_cols) = (self.tr("language"), self.tr("theme"), self.tr("sort"), self.tr("per_row"));
        let t_text = self.tr("text");
        let (t_dark, t_light, t_new, t_old, t_log, t_tip) =
            (self.tr("dark"), self.tr("light"), self.tr("newest"), self.tr("oldest"), self.tr("log"), self.tr("tip"));
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(10.0);
            line(rtl, ui, |ui| { ui.label(RichText::new(&t_lang).size(20.0).strong()); });
            line(rtl, ui, |ui| {
                if chip(ui, "English", self.lang == Lang::En) { self.lang = Lang::En; changed = true; }
                if chip(ui, &shape("العربية"), self.lang == Lang::Ar) { self.lang = Lang::Ar; changed = true; }
            });
            ui.add_space(18.0);
            line(rtl, ui, |ui| { ui.label(RichText::new(&t_theme).size(20.0).strong()); });
            line(rtl, ui, |ui| {
                if chip(ui, &t_dark, self.theme == Theme::Dark) { self.theme = Theme::Dark; changed = true; }
                if chip(ui, &t_light, self.theme == Theme::Light) { self.theme = Theme::Light; changed = true; }
            });
            ui.add_space(18.0);
            line(rtl, ui, |ui| { ui.label(RichText::new(&t_sort).size(20.0).strong()); });
            line(rtl, ui, |ui| {
                if chip(ui, &t_new, self.newest_first) { self.newest_first = true; changed = true; }
                if chip(ui, &t_old, !self.newest_first) { self.newest_first = false; changed = true; }
            });
            ui.add_space(18.0);
            line(rtl, ui, |ui| { ui.label(RichText::new(&t_cols).size(20.0).strong()); });
            line(rtl, ui, |ui| {
                for n in 2..=5 {
                    if chip(ui, &n.to_string(), self.columns == n) { self.columns = n; changed = true; }
                }
            });
            ui.add_space(18.0);
            line(rtl, ui, |ui| { ui.label(RichText::new(&t_text).size(20.0).strong()); });
            line(rtl, ui, |ui| {
                for (n, name) in ["A", "B", "C"].iter().enumerate() {
                    if chip(ui, name, self.text_mode as usize == n) { self.text_mode = n as u8; changed = true; }
                }
            });
            ui.add_space(18.0);
            line(rtl, ui, |ui| { ui.weak(&t_tip); });
            if !self.last_log.is_empty() {
                ui.add_space(18.0);
                ui.collapsing(&t_log, |ui| { ui.monospace(&self.last_log); });
            }
            ui.add_space(24.0);
            line(rtl, ui, |ui| { ui.weak("Lamha 1.0"); });
        });
        if changed {
            self.applied = None;
            self.save_settings();
        }
    }

    fn info_lines(&mut self, index: usize) -> Vec<String> {
        let path = self.photos[index].path.clone();
        if let Some((p, lines)) = &self.info_cache {
            if *p == path {
                return lines.clone();
            }
        }
        let mut lines = vec![format!("{}: {}", self.tr("name"), path.file_name().and_then(|n| n.to_str()).unwrap_or(""))];
        lines.push(format!("{}: {}", self.tr("date"), DateTime::<Local>::from(self.photos[index].time).format("%d/%m/%Y %H:%M")));
        if let Ok(m) = std::fs::metadata(&path) {
            lines.push(format!("{}: {:.1} MB", self.tr("size"), m.len() as f64 / 1_048_576.0));
        }
        if let Ok((w, h)) = image::image_dimensions(&path) {
            lines.push(format!("{}: {} × {}", self.tr("dims"), w, h));
        }
        if self.lang == Lang::Ar {
            lines = lines.iter().map(|l| shape(l)).collect();
        }
        self.info_cache = Some((path, lines.clone()));
        lines
    }

    fn viewer(&mut self, ui: &mut egui::Ui, index: usize) {
        let pos = self.shown.iter().position(|&i| i == index).unwrap_or(0);
        let path = self.photos[index].path.clone();
        let rtl = self.lang == Lang::Ar;
        let t_delete = self.tr("delete");
        ui.horizontal(|ui| {
            if icon(ui, "‹", Color32::WHITE) {
                self.open = None;
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if danger(ui, &t_delete) {
                    self.confirm = Some(vec![path.clone()]);
                }
                let fav = self.favorites.contains(&path);
                if icon(ui, if fav { "♥" } else { "♡" }, if fav { Color32::from_rgb(255, 90, 110) } else { Color32::WHITE }) {
                    self.toggle_favorite(path.clone());
                }
                if icon(ui, "⚙", Color32::WHITE) {
                    self.info = !self.info;
                }
            });
        });
        let (rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        self.zoom = (self.zoom * ui.input(|i| i.zoom_delta())).clamp(1.0, 5.0);
        if resp.double_clicked() {
            self.zoom = if self.zoom > 1.0 { 1.0 } else { 2.5 };
        }
        if self.zoom > 1.0 {
            self.pan += resp.drag_delta();
        } else if resp.drag_stopped() {
            let (dx, dy) = (self.pan.x, self.pan.y);
            if dy > 140.0 && dy > dx.abs() {
                self.open = None; // swipe down closes the picture
            } else {
                let next = if dx < -60.0 { pos + 1 } else if dx > 60.0 { pos.wrapping_sub(1) } else { pos };
                if let Some(&i) = self.shown.get(next) {
                    self.open = self.open.map(|_| i);
                }
            }
            self.pan = egui::Vec2::ZERO;
        } else if resp.dragged() {
            let d = resp.drag_delta();
            self.pan.x += d.x;
            self.pan.y = (self.pan.y + d.y).max(0.0);
        } else {
            self.pan = egui::Vec2::ZERO;
        }
        let large = if is_video(&path) {
            if self.player.as_ref().map_or(true, |p| p.path != path) {
                self.player = Some(Player::start(path.clone(), ui.ctx().clone()));
                self.frame = None;
            }
            if let Some(p) = &self.player {
                if let Some(img) = p.frame() {
                    match &mut self.frame {
                        Some(t) => t.set(img, egui::TextureOptions::LINEAR),
                        None => self.frame = Some(ui.ctx().load_texture("video", img, egui::TextureOptions::LINEAR)),
                    }
                }
            }
            if resp.clicked() {
                let ended = self.player.as_ref().map_or(false, |p| p.ended());
                if ended {
                    self.player = None;
                } else if let Some(p) = &self.player {
                    p.toggle();
                }
            }
            ui.ctx().request_repaint_after(Duration::from_millis(100));
            self.zoom = 1.0;
            let cover = self.texture(index, 240);
            self.frame.clone().or(cover)
        } else {
            self.player = None;
            // Neighbours first, then this picture (full size, then a fast medium size that is decoded first).
            for n in [pos + 1, pos.wrapping_sub(1)] {
                if let Some(&j) = self.shown.get(n) {
                    if !is_video(&self.photos[j].path) {
                        self.texture(j, 720);
                    }
                }
            }
            self.texture(index, 240);
            self.texture(index, 2048);
            self.texture(index, 720);
            self.best(&path)
        };
        if let Some(t) = large {
            let s = t.size_vec2();
            let fit = (rect.width() / s.x).min(rect.height() / s.y) * self.zoom;
            let target = Rect::from_center_size(rect.center() + self.pan, s * fit);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter_at(rect).image(t.id(), target, uv, Color32::WHITE);
        } else {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, self.tr("loading"), FontId::proportional(16.0), Color32::GRAY);
        }
        if let Some(p) = &self.player {
            if p.paused() || p.ended() {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "▶", FontId::proportional(72.0), Color32::from_white_alpha(200));
            }
            let (now, total) = p.progress();
            let y = rect.bottom() - 36.0;
            let bar = Rect::from_min_max(pos2(rect.left() + 12.0, y), pos2(rect.right() - 12.0, y + 4.0));
            ui.painter().rect_filled(bar, 2.0, Color32::from_white_alpha(70));
            if total > 0 {
                let w = bar.width() * (now as f32 / total as f32).clamp(0.0, 1.0);
                ui.painter().rect_filled(Rect::from_min_size(bar.min, vec2(w, 4.0)), 2.0, ACCENT);
            }
            let label = if total > 0 { format!("{} / {}", clock(now), clock(total)) } else { clock(now) };
            ui.painter().text(pos2(rect.left() + 12.0, y + 10.0), Align2::LEFT_TOP, label, FontId::proportional(14.0), Color32::WHITE);
        }
        if self.info {
            let lines = self.info_lines(index);
            let h = 26.0 * lines.len() as f32 + 20.0;
            let r = Rect::from_min_max(pos2(rect.left(), rect.bottom() - h), rect.right_bottom());
            ui.painter().rect_filled(r, 14.0, Color32::from_black_alpha(215));
            for (k, l) in lines.iter().enumerate() {
                let (x, anchor) = if rtl { (r.right() - 18.0, Align2::RIGHT_TOP) } else { (r.left() + 18.0, Align2::LEFT_TOP) };
                ui.painter().text(pos2(x, r.top() + 12.0 + 26.0 * k as f32), anchor, l, FontId::proportional(16.0), Color32::WHITE);
            }
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, title: String) {
        let rtl = self.lang == Lang::Ar;
        let t_select = if self.select_mode { self.tr("cancel") } else { self.tr("select") };
        split(
            rtl,
            ui,
            |ui| {
                ui.label(RichText::new(title).size(30.0).strong());
            },
            |ui| {
                if chip(ui, &t_select, self.select_mode) {
                    self.select_mode = !self.select_mode;
                    self.selected.clear();
                }
            },
        );
        if self.tab != Tab::Albums || self.album.is_some() {
            let labels = [(Filter::All, self.tr("all")), (Filter::Photos, self.tr("photos")), (Filter::Videos, self.tr("videos"))];
            line(rtl, ui, |ui| {
                for (f, text) in &labels {
                    if chip(ui, text, self.filter == *f) {
                        self.filter = *f;
                    }
                }
            });
        }
    }
}

impl eframe::App for LamhaApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.jobs.is_none() {
            self.start_worker(ctx.clone());
            self.rescan();
        }
        if let Some(list) = self.scan_rx.as_ref().and_then(|r| r.try_recv().ok()) {
            let same = list.len() == self.photos.len()
                && list.first().map(|p| &p.path) == self.photos.first().map(|p| &p.path);
            self.scan_rx = None;
            if !same {
                self.photos = list;
                self.open = None;
            }
        }
        // New pictures show up on their own, without a refresh button.
        if self.open.is_none() && self.scan_rx.is_none() && self.last_scan.elapsed() > Duration::from_secs(20) {
            self.rescan();
        }
        ctx.request_repaint_after(Duration::from_secs(5));
        if self.notice.as_ref().map_or(false, |(_, t)| t.elapsed() > Duration::from_secs(8)) {
            self.notice = None;
        }
        // The phone's back gesture.
        let back = ctx.input(|i| {
            i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. }) && format!("{e:?}").contains("BrowserBack"))
        });
        if back {
            if self.confirm.is_some() {
                self.confirm = None;
            } else if self.open.is_some() {
                self.open = None;
            } else if self.select_mode {
                self.select_mode = false;
                self.selected.clear();
            } else if self.album.is_some() {
                self.album = None;
            }
        }
        // Retry while empty, so photos appear once permission is granted.
        if self.photos.is_empty() {
            if self.scan_rx.is_none() && self.last_scan.elapsed() > Duration::from_secs(2) {
                self.rescan();
            }
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        if self.cache.len() > 400 {
            self.cache.clear();
        }
        while let Some((job, img)) = self.done.as_ref().and_then(|r| r.try_recv().ok()) {
            if let Some(img) = img {
                let t = ctx.load_texture("photo", img, egui::TextureOptions::LINEAR);
                self.cache.insert(job, Some(t));
            }
        }
        if self.applied != Some(self.theme) {
            ctx.set_visuals(if self.theme == Theme::Dark { egui::Visuals::dark() } else { egui::Visuals::light() });
            self.applied = Some(self.theme);
            ctx.tessellation_options_mut(|o| o.round_text_to_pixels = self.text_mode != 1);
            let native = ctx.native_pixels_per_point().unwrap_or(1.0);
            ctx.set_zoom_factor(if self.text_mode == 2 { native.round().max(1.0) / native } else { 1.0 });
        }
        if self.open.is_none() {
            self.player = None;
            self.frame = None;
            // Pinch on the grid to change the photo size.
            let (z, touching) = ctx.input(|i| (i.zoom_delta(), i.multi_touch().is_some()));
            self.pinch = if touching { self.pinch * z } else { 1.0 };
            if self.pinch > 1.3 && self.columns > 2 {
                self.columns -= 1;
                self.pinch = 1.0;
                self.save_settings();
            } else if self.pinch < 0.77 && self.columns < 6 {
                self.columns += 1;
                self.pinch = 1.0;
                self.save_settings();
            }
        }

        let (tab, album, filter) = (self.tab, self.album.clone(), self.filter);
        let mut shown: Vec<usize> = (0..self.photos.len())
            .filter(|&i| {
                let p = &self.photos[i].path;
                let in_tab = match tab {
                    Tab::Library | Tab::Settings => true,
                    Tab::Favorites => self.favorites.contains(p),
                    Tab::Albums => album.as_deref() == p.parent(),
                };
                let kind = match filter {
                    Filter::All => true,
                    Filter::Photos => !is_video(p),
                    Filter::Videos => is_video(p),
                };
                in_tab && kind
            })
            .collect();
        if !self.newest_first {
            shown.reverse();
        }
        self.shown = shown;

        let dark = self.theme == Theme::Dark;
        let panel = if self.open.is_some() {
            Color32::BLACK
        } else if dark {
            Color32::from_rgb(18, 18, 20)
        } else {
            Color32::WHITE
        };
        let rtl = self.lang == Lang::Ar;

        egui::TopBottomPanel::top("status").exact_height(34.0).show_separator_line(false).frame(egui::Frame::none().fill(panel)).show(ctx, |_| {});

        if self.open.is_none() {
            let bar = egui::Frame::none().fill(panel).inner_margin(egui::Margin { left: 0.0, right: 0.0, top: 6.0, bottom: 26.0 });
            egui::TopBottomPanel::bottom("nav").frame(bar).show(ctx, |ui| {
                if self.select_mode {
                    let (t_all, t_del, t_fav, t_cancel) = (self.tr("select_all"), self.tr("delete"), self.tr("add_fav"), self.tr("cancel"));
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(8.0);
                        if chip(ui, &t_all, false) {
                            self.selected = self.shown.iter().map(|&i| self.photos[i].path.clone()).collect();
                        }
                        if danger(ui, &t_del) && !self.selected.is_empty() {
                            self.confirm = Some(self.selected.iter().cloned().collect());
                        }
                        if chip(ui, &t_fav, true) {
                            let picked: Vec<_> = self.selected.drain().collect();
                            self.favorites.extend(picked);
                            self.save_favorites();
                            self.select_mode = false;
                        }
                        if chip(ui, &t_cancel, false) {
                            self.select_mode = false;
                            self.selected.clear();
                        }
                    });
                    return;
                }
                let items = [
                    (Tab::Library, "▦", self.tr("library")),
                    (Tab::Favorites, "♥", self.tr("favorites")),
                    (Tab::Albums, "▣", self.tr("albums")),
                    (Tab::Settings, "⚙", self.tr("settings")),
                ];
                ui.columns(4, |cols| {
                    for (ui, (t, symbol, label)) in cols.iter_mut().zip(items) {
                        ui.vertical_centered(|ui| {
                            let color = if self.tab == t { ACCENT } else { Color32::GRAY };
                            let text = RichText::new(format!("{symbol}\n{label}")).size(14.0).color(color);
                            if ui.add(egui::Button::new(text).frame(false)).clicked() {
                                self.tab = t;
                                self.album = None;
                                self.select_mode = false;
                                self.selected.clear();
                            }
                        });
                    }
                });
            });
        }

        let central = egui::Frame::none().fill(panel).inner_margin(egui::Margin::symmetric(10.0, 0.0));
        egui::CentralPanel::default().frame(central).show(ctx, |ui| {
            if let Some(i) = self.open {
                self.viewer(ui, i);
                return;
            }
            if self.tab == Tab::Settings {
                let title = self.tr("settings");
                line(rtl, ui, |ui| { ui.label(RichText::new(title).size(30.0).strong()); });
                self.settings(ui);
                return;
            }
            if let Some((m, _)) = &self.notice {
                ui.add_space(6.0);
                ui.colored_label(ACCENT, m);
            }
            let title = if self.select_mode {
                format!("{} {}", self.selected.len(), self.tr("selected"))
            } else {
                match (self.tab, &self.album) {
                (Tab::Library, _) => self.tr("library"),
                (Tab::Favorites, _) => self.tr("favorites"),
                (_, Some(a)) => shape(a.file_name().and_then(|n| n.to_str()).unwrap_or("")),
                _ => self.tr("albums"),
                }
            };
            self.header(ui, title);
            let ink = ui.visuals().text_color();
            if self.album.is_some() && icon(ui, if rtl { "›" } else { "‹" }, ink) {
                self.album = None;
            }
            let salt = (self.tab as u8, self.album.clone());
            egui::ScrollArea::vertical().id_salt(salt).show(ui, |ui| {
                if self.tab == Tab::Albums && self.album.is_none() {
                    self.albums(ui);
                } else if self.shown.is_empty() {
                    ui.add_space(30.0);
                    ui.weak(self.tr("empty"));
                } else {
                    self.grid(ui);
                }
            });
        });

        if let Some(paths) = self.confirm.clone() {
            let message = format!("{}\n{} {}\n{}", self.tr("delete_q"), paths.len(), self.tr("items"), self.tr("irreversible"));
            let (t_del, t_cancel) = (self.tr("delete"), self.tr("cancel"));
            let mut action = 0;
            egui::Window::new("confirm")
                .title_bar(false)
                .collapsible(false)
                .resizable(false)
                .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(RichText::new(message).size(17.0));
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if danger(ui, &t_del) {
                            action = 1;
                        }
                        if chip(ui, &t_cancel, false) {
                            action = 2;
                        }
                    });
                });
            match action {
                1 => self.delete_files(paths),
                2 => self.confirm = None,
                _ => {}
            }
        }
    }
}
