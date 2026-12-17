use chrono::{DateTime, Local};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect, Sense};
use image::{DynamicImage, ImageDecoder};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use crate::video::{self, Player};

fn is_video(path: &Path) -> bool {
    let ext = path.extension().and_then(|x| x.to_str()).unwrap_or("").to_lowercase();
    ["mp4", "m4v", "mov", "3gp", "mkv", "webm"].contains(&ext.as_str())
}

const ACCENT: Color32 = Color32::from_rgb(0, 122, 110);

struct Photo {
    path: PathBuf,
    time: SystemTime,
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Library,
    Favorites,
    Albums,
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

fn decode(path: &Path, max: u32) -> Option<egui::ColorImage> {
    if is_video(path) {
        // Video thumbnails would open many decoders at once, so tiles show a play mark instead.
        let _ = max;
        return None;
    }
    let mut dec = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.into_decoder().ok()?;
    let orientation = dec.orientation().ok();
    let mut img = DynamicImage::from_decoder(dec).ok()?;
    if img.width() > max || img.height() > max {
        img = img.thumbnail(max, max);
    }
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}

type Job = (PathBuf, u32);
type Done = (Job, Option<egui::ColorImage>);

pub struct LamhaApp {
    photos: Vec<Photo>,
    scan_rx: Option<Receiver<Vec<Photo>>>,
    last_scan: Instant,
    jobs: Option<Sender<Job>>,
    done: Option<Receiver<Done>>,
    cache: HashMap<Job, Option<egui::TextureHandle>>,
    favorites: HashSet<PathBuf>,
    fav_file: Option<PathBuf>,
    tab: Tab,
    album: Option<PathBuf>,
    open: Option<usize>,
    shown: Vec<usize>,
    columns: usize,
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
        let fav_file = data_dir.map(|d| d.join("favorites.txt"));
        let favorites = fav_file
            .as_ref()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .map(|s| s.lines().map(PathBuf::from).collect())
            .unwrap_or_default();
        Self {
            photos: Vec::new(),
            scan_rx: None,
            last_scan: Instant::now() - Duration::from_secs(10),
            jobs: None,
            done: None,
            cache: HashMap::new(),
            favorites,
            fav_file,
            tab: Tab::Library,
            album: None,
            open: None,
            shown: Vec::new(),
            columns: 3,
            zoom: 1.0,
            pan: egui::Vec2::ZERO,
            last_log: video::read_log(),
            player: None,
            frame: None,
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
        let (jtx, jrx) = channel::<Job>();
        let (dtx, drx) = channel::<Done>();
        std::thread::spawn(move || {
            for job in jrx {
                let img = decode(&job.0, job.1);
                if dtx.send((job, img)).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        });
        self.jobs = Some(jtx);
        self.done = Some(drx);
    }

    fn texture(&mut self, index: usize, max: u32) -> Option<egui::TextureHandle> {
        let job = (self.photos[index].path.clone(), max);
        if let Some(t) = self.cache.get(&job) {
            return t.clone();
        }
        if let Some(tx) = &self.jobs {
            let _ = tx.send(job.clone());
        }
        self.cache.insert(job, None);
        None
    }

    fn toggle_favorite(&mut self, path: PathBuf) {
        if !self.favorites.remove(&path) {
            self.favorites.insert(path);
        }
        if let Some(f) = &self.fav_file {
            let text: Vec<_> = self.favorites.iter().map(|p| p.to_string_lossy()).collect();
            let _ = std::fs::write(f, text.join("\n"));
        }
    }

    /// Square thumbnail, cropped from the center.
    fn tile(&mut self, ui: &mut egui::Ui, index: usize, side: f32) -> egui::Response {
        let (rect, resp) = ui.allocate_exact_size(vec2(side, side), Sense::click());
        if ui.is_rect_visible(rect) {
            ui.painter().rect_filled(rect, 0.0, Color32::from_gray(230));
            if let Some(t) = self.texture(index, 240) {
                let s = t.size_vec2();
                let m = s.x.min(s.y);
                let half = vec2(m / s.x, m / s.y) * 0.5;
                let uv = Rect::from_min_max(pos2(0.5, 0.5) - half, pos2(0.5, 0.5) + half);
                ui.painter().image(t.id(), rect, uv, Color32::WHITE);
            }
            if is_video(&self.photos[index].path) {
                ui.painter().text(rect.left_bottom() + vec2(8.0, -6.0), Align2::LEFT_BOTTOM, "▶", FontId::proportional(20.0), Color32::WHITE);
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
            let month = DateTime::<Local>::from(self.photos[i].time).format("%B %Y").to_string();
            if groups.last().map_or(true, |(m, _)| *m != month) {
                groups.push((month, Vec::new()));
            }
            if let Some(group) = groups.last_mut() {
                group.1.push(i);
            }
        }
        for (month, items) in groups {
            ui.add_space(14.0);
            ui.label(egui::RichText::new(month).size(18.0).strong());
            ui.add_space(4.0);
            for row in items.chunks(n) {
                ui.horizontal(|ui| {
                    for &i in row {
                        if self.tile(ui, i, side).clicked() {
                            self.open = Some(i);
                            self.zoom = 1.0;
                            self.pan = egui::Vec2::ZERO;
                        }
                    }
                });
            }
        }
    }

    fn albums(&mut self, ui: &mut egui::Ui) {
        let mut folders: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
        for (i, p) in self.photos.iter().enumerate() {
            if let Some(dir) = p.path.parent() {
                folders.entry(dir.to_path_buf()).or_default().push(i);
            }
        }
        let side = (ui.available_width() - 12.0) / 2.0;
        let list: Vec<_> = folders.into_iter().collect();
        for row in list.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                for (dir, items) in row {
                    ui.vertical(|ui| {
                        ui.set_width(side);
                        if self.tile(ui, items[0], side).clicked() {
                            self.album = Some(dir.clone());
                        }
                        let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("Storage");
                        ui.strong(name);
                        ui.weak(items.len().to_string());
                    });
                }
            });
            ui.add_space(12.0);
        }
    }

    fn viewer(&mut self, ui: &mut egui::Ui, index: usize) {
        let pos = self.shown.iter().position(|&i| i == index).unwrap_or(0);
        let path = self.photos[index].path.clone();
        ui.horizontal(|ui| {
            if ui.button(egui::RichText::new("< Back").size(20.0)).clicked() {
                self.open = None;
            }
            let date = DateTime::<Local>::from(self.photos[index].time);
            ui.label(date.format("%d %b %Y  %H:%M").to_string());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let fav = self.favorites.contains(&path);
                let heart = egui::RichText::new(if fav { "♥" } else { "♡" }).size(28.0).color(ACCENT);
                if ui.button(heart).clicked() {
                    self.toggle_favorite(path.clone());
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
        } else {
            if resp.drag_stopped() {
                // self.pan.x holds the swipe distance while not zoomed.
                let next = if self.pan.x < -60.0 { pos + 1 } else if self.pan.x > 60.0 { pos.wrapping_sub(1) } else { pos };
                if let Some(&i) = self.shown.get(next) {
                    self.open = self.open.map(|_| i);
                }
                self.pan = egui::Vec2::ZERO;
            } else if resp.dragged() {
                self.pan.x += resp.drag_delta().x;
            } else {
                self.pan = egui::Vec2::ZERO;
            }
        }
        // Show the thumbnail until the large version is ready.
        let small = self.texture(index, 240);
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
            self.frame.clone()
        } else {
            self.player = None;
            self.texture(index, 2048)
        };
        if let Some(t) = large.or(small) {
            let s = t.size_vec2();
            let fit = (rect.width() / s.x).min(rect.height() / s.y) * self.zoom;
            let target = Rect::from_center_size(rect.center() + self.pan, s * fit);
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            ui.painter_at(rect).image(t.id(), target, uv, Color32::WHITE);
            if self.player.as_ref().is_some_and(|p| p.paused() || p.ended()) {
                ui.painter().text(rect.center(), Align2::CENTER_CENTER, "▶", FontId::proportional(64.0), Color32::from_black_alpha(160));
            }
        } else {
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, "Loading…", FontId::proportional(16.0), Color32::GRAY);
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
            self.photos = list;
            self.scan_rx = None;
            self.open = None;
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

        if self.open.is_none() {
            self.player = None;
            self.frame = None;
        }

        self.shown = (0..self.photos.len())
            .filter(|&i| {
                let p = &self.photos[i].path;
                match self.tab {
                    Tab::Library => true,
                    Tab::Favorites => self.favorites.contains(p),
                    Tab::Albums => self.album.as_deref() == p.parent(),
                }
            })
            .collect();

        // Keep clear of the phone's status and navigation bars.
        egui::TopBottomPanel::top("status").exact_height(34.0).show_separator_line(false).show(ctx, |_| {});
        egui::TopBottomPanel::bottom("tabs").show(ctx, |ui| {
            ui.add_space(8.0);
            ui.columns(3, |cols| {
                for (ui, (tab, name)) in cols.iter_mut().zip([(Tab::Library, "Library"), (Tab::Favorites, "Favorites"), (Tab::Albums, "Albums")]) {
                    ui.vertical_centered(|ui| {
                        let color = if self.tab == tab { ACCENT } else { Color32::GRAY };
                        let text = egui::RichText::new(name).size(17.0).color(color);
                        if ui.add(egui::Button::new(text).frame(false).min_size(vec2(90.0, 36.0))).clicked() {
                            self.tab = tab;
                            self.album = None;
                            self.open = None;
                        }
                    });
                }
            });
            ui.add_space(30.0);
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(i) = self.open {
                self.viewer(ui, i);
                return;
            }
            let title = match (self.tab, &self.album) {
                (Tab::Library, _) => "Library".to_string(),
                (Tab::Favorites, _) => "Favorites".to_string(),
                (_, Some(a)) => a.file_name().and_then(|n| n.to_str()).unwrap_or("Album").to_string(),
                _ => "Albums".to_string(),
            };
            ui.horizontal(|ui| {
                if self.album.is_some() && ui.button("<").clicked() {
                    self.album = None;
                }
                ui.label(egui::RichText::new(title).size(30.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("⟳").clicked() {
                        self.rescan();
                    }
                    if ui.button(format!("{} per row", self.columns)).clicked() {
                        self.columns = if self.columns >= 5 { 2 } else { self.columns + 1 };
                    }
                });
            });
            if !self.last_log.is_empty() {
                ui.collapsing("Last video log", |ui| {
                    ui.monospace(&self.last_log);
                });
            }
            egui::ScrollArea::vertical().id_salt((self.tab as u8, &self.album)).show(ui, |ui| {
                if self.tab == Tab::Albums && self.album.is_none() {
                    self.albums(ui);
                } else if self.shown.is_empty() {
                    ui.weak("No photos yet. Allow photo access, then tap ⟳.");
                } else {
                    self.grid(ui);
                }
            });
        });
    }
}
