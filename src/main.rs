#![windows_subsystem = "windows"]
//! WSL Task Manager: what actually lives inside VmmemWSL, in a native Windows window.

mod collector;
mod i18n;
mod json;
mod win;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontFamily, FontId, Key, Margin, Pos2, Rect, RichText, Sense, Shape, Stroke,
    pos2, vec2,
};

use collector::{Collector, CollectorError, Frame, Group, Notice, ProcRow};
use i18n::{Lang, LangPref, Noun};

const TITLE: &str = "WSL Task Manager";
const ROW_H: f32 = 32.0;
const HEADER_H: f32 = 38.0;
const CARD_H: f32 = 132.0;
const THRESHOLDS_GB: [u32; 4] = [1, 2, 4, 8];

mod pal {
    use eframe::egui::Color32;
    pub const BG: Color32 = Color32::from_rgb(0x1c, 0x1c, 0x1c);
    pub const CARD: Color32 = Color32::from_rgb(0x27, 0x27, 0x27);
    pub const TABLE: Color32 = Color32::from_rgb(0x23, 0x23, 0x23);
    pub const HOVER: Color32 = Color32::from_rgb(0x2e, 0x2e, 0x2e);
    pub const SEL: Color32 = Color32::from_rgb(0x2b, 0x37, 0x55);
    pub const LINE: Color32 = Color32::from_rgb(0x34, 0x34, 0x34);
    pub const INPUT: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x2c);
    pub const TEXT: Color32 = Color32::from_rgb(0xec, 0xec, 0xec);
    pub const DIM: Color32 = Color32::from_rgb(0x9c, 0x9c, 0x9c);
    pub const ACCENT: Color32 = Color32::from_rgb(0x4f, 0x8c, 0xf7);
    pub const CACHE: Color32 = Color32::from_rgb(0x96, 0x78, 0xe0);
    pub const FREE: Color32 = Color32::from_rgb(0x44, 0x44, 0x44);
    pub const CPU: Color32 = Color32::from_rgb(0x3f, 0xb6, 0x8b);
    pub const HEAT: Color32 = Color32::from_rgb(0xd6, 0x9a, 0x1e);
    pub const DANGER: Color32 = Color32::from_rgb(0xc4, 0x3d, 0x3d);
    pub const DOCKER: Color32 = Color32::from_rgb(0x2c, 0x96, 0xed);
    pub const DOTS: [Color32; 8] = [
        Color32::from_rgb(0x4f, 0x8c, 0xf7),
        Color32::from_rgb(0x96, 0x78, 0xe0),
        Color32::from_rgb(0x3f, 0xb6, 0x8b),
        Color32::from_rgb(0xe0, 0xa4, 0x3a),
        Color32::from_rgb(0xe0, 0x6c, 0x75),
        Color32::from_rgb(0x56, 0xb6, 0xc2),
        Color32::from_rgb(0xc6, 0x78, 0xdd),
        Color32::from_rgb(0xd1, 0x9a, 0x66),
    ];
}

/// Command line:
/// - `--minimized`             start minimized (used by the "start with Windows" entry)
/// - `--lang en|ru`            override the language for this run
/// - `--show-settings`         open the Settings dialog right away
/// - `--screenshot out.bmp`    render once with live data, save the frame and exit (`--expand` opens the biggest group)
struct Args {
    screenshot: Option<std::path::PathBuf>,
    expand: bool,
    minimized: bool,
    show_settings: bool,
    lang: Option<LangPref>,
}

impl Args {
    fn parse() -> Self {
        let args: Vec<String> = std::env::args().collect();
        let value = |flag: &str| args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned();
        Self {
            screenshot: value("--screenshot").map(std::path::PathBuf::from),
            expand: args.iter().any(|a| a == "--expand"),
            minimized: args.iter().any(|a| a == "--minimized"),
            show_settings: args.iter().any(|a| a == "--show-settings"),
            lang: value("--lang").map(|v| LangPref::from_key(&v)),
        }
    }
}

fn main() -> eframe::Result {
    let args = Args::parse();
    if args.screenshot.is_none() && win::focus_existing_instance(TITLE) {
        return Ok(());
    }
    let viewport = egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_inner_size([1140.0, 780.0])
        .with_min_inner_size([800.0, 500.0])
        .with_icon(app_icon());
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(TITLE, options, Box::new(move |cc| Ok(Box::new(App::new(cc, args)))))
}

// ---------------------------------------------------------------------------------------------
// settings: %APPDATA%\WslTaskManager\settings.ini

#[derive(Clone, PartialEq)]
struct Settings {
    lang: LangPref,
    auto_reclaim: bool,
    threshold_gb: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self { lang: LangPref::System, auto_reclaim: true, threshold_gb: 2 }
    }
}

impl Settings {
    fn path() -> Option<std::path::PathBuf> {
        std::env::var_os("APPDATA").map(|d| std::path::PathBuf::from(d).join("WslTaskManager").join("settings.ini"))
    }

    fn load() -> Self {
        let mut s = Settings::default();
        let Some(text) = Self::path().and_then(|p| std::fs::read_to_string(p).ok()) else { return s };
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k.trim() {
                "lang" => s.lang = LangPref::from_key(v.trim()),
                "auto_reclaim" => s.auto_reclaim = v.trim() != "0",
                "reclaim_threshold_gb" => {
                    if let Ok(gb) = v.trim().parse::<u32>() {
                        if THRESHOLDS_GB.contains(&gb) {
                            s.threshold_gb = gb;
                        }
                    }
                }
                _ => {}
            }
        }
        s
    }

    fn save(&self) {
        let Some(p) = Self::path() else { return };
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let text = format!(
            "lang={}\nauto_reclaim={}\nreclaim_threshold_gb={}\n",
            self.lang.key(),
            if self.auto_reclaim { 1 } else { 0 },
            self.threshold_gb
        );
        let _ = std::fs::write(p, text);
    }

    /// Push the parts the collector thread needs.
    fn apply(&self, collector: &Collector) {
        let mut sh = collector.shared.lock().unwrap();
        sh.auto_reclaim = self.auto_reclaim;
        sh.reclaim_threshold_mb = self.threshold_gb as f64 * 1024.0;
    }
}

// ---------------------------------------------------------------------------------------------

#[derive(Clone, PartialEq)]
enum Sel {
    Group(String),
    Proc(i32),
    /// the details line under an expanded container
    Detail(String),
}

enum Confirm {
    Kill { what: String, pids: Vec<i32>, mem_mb: f64 },
    Docker { name: String, id: String, restart: bool },
    Shutdown,
}

#[derive(Clone, Copy, PartialEq)]
enum SortBy {
    Name,
    Folder,
    Count,
    Mem,
    Cpu,
}

enum RowEvent {
    Select(Sel),
    Toggle(String),
    Kill(Confirm),
    OpenFolder(String),
    Copy(String),
}

enum Item<'a> {
    Group(&'a Group),
    Proc(&'a ProcRow),
    Docker(&'a Group),
}

type Toast = Arc<Mutex<Option<(String, Instant)>>>;

struct App {
    collector: Collector,
    settings: Settings,
    /// language override from the command line (not saved)
    lang_override: Option<LangPref>,
    lang: Lang,
    show_settings: bool,
    autostart: bool,
    start_minimized: bool,
    sort: SortBy,
    desc: bool,
    filter: String,
    expanded: HashSet<String>,
    selected: Option<Sel>,
    confirm: Option<Confirm>,
    toast: Toast,
    dark_title: bool,
    frames: u32,
    focus_search: bool,
    order: Vec<Sel>,
    scroll_to: Option<usize>,
    scroll_y: f32,
    view_h: f32,
    screenshot: Option<std::path::PathBuf>,
    screenshot_expand: bool,
    frames_with_data: u32,
    docker: Arc<Vec<Group>>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, args: Args) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_style(&cc.egui_ctx);
        let collector = Collector::start(cc.egui_ctx.clone());
        let settings = Settings::load();
        settings.apply(&collector);
        let lang = args.lang.unwrap_or(settings.lang).resolve();
        Self {
            collector,
            settings,
            lang_override: args.lang,
            lang,
            show_settings: args.show_settings,
            autostart: win::autostart_enabled(),
            start_minimized: args.minimized,
            sort: SortBy::Mem,
            desc: true,
            filter: String::new(),
            expanded: HashSet::new(),
            selected: None,
            confirm: None,
            toast: Arc::new(Mutex::new(None)),
            dark_title: false,
            frames: 0,
            focus_search: false,
            order: Vec::new(),
            scroll_to: None,
            scroll_y: 0.0,
            view_h: 0.0,
            screenshot: args.screenshot,
            screenshot_expand: args.expand,
            frames_with_data: 0,
            docker: Arc::new(Vec::new()),
        }
    }

    fn set_toast(toast: &Toast, text: impl Into<String>) {
        *toast.lock().unwrap() = Some((text.into(), Instant::now()));
    }

    fn update_settings(&mut self, new: Settings) {
        if new != self.settings {
            self.settings = new;
            self.settings.save();
            self.settings.apply(&self.collector);
            self.lang = self.lang_override.unwrap_or(self.settings.lang).resolve();
        }
    }

    fn kill_request(&self, frame: &Frame, sel: &Sel) -> Option<Confirm> {
        match sel {
            Sel::Group(key) | Sel::Detail(key) => {
                if let Some(g) = self.docker.iter().find(|g| &g.key == key) {
                    return g.docker.as_ref().map(|d| Confirm::Docker { name: g.app.clone(), id: d.id.clone(), restart: false });
                }
                frame.groups.iter().find(|g| &g.key == key).map(|g| Confirm::Kill {
                    what: g.app.clone(),
                    pids: g.procs.iter().map(|p| p.pid).collect(),
                    mem_mb: g.mem_mb,
                })
            }
            Sel::Proc(pid) => frame.groups.iter().flat_map(|g| g.procs.iter().map(move |p| (g, p))).find(|(_, p)| p.pid == *pid).map(
                |(g, p)| Confirm::Kill { what: format!("{} (PID {})", g.app, p.pid), pids: vec![p.pid], mem_mb: p.mem_mb },
            ),
        }
    }

    fn handle_keys(&mut self, ctx: &egui::Context, frame: Option<&Frame>) {
        if self.confirm.is_some() || self.show_settings {
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        let (del, f5, find, up, down, left, right, enter, esc) = ctx.input(|i| {
            (
                i.key_pressed(Key::Delete),
                i.key_pressed(Key::F5),
                i.modifiers.command && i.key_pressed(Key::F),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::Enter),
                i.key_pressed(Key::Escape),
            )
        });
        if f5 {
            self.collector.refresh_now();
        }
        if find {
            self.focus_search = true;
        }
        if typing {
            if esc {
                self.filter.clear();
                ctx.memory_mut(|m| m.stop_text_input());
            }
            return;
        }
        if esc && !self.filter.is_empty() {
            self.filter.clear();
        }
        if up || down {
            let idx = self.selected.as_ref().and_then(|s| self.order.iter().position(|o| o == s));
            let next = match (idx, down) {
                (None, _) => 0,
                (Some(i), true) => (i + 1).min(self.order.len().saturating_sub(1)),
                (Some(i), false) => i.saturating_sub(1),
            };
            if let Some(s) = self.order.get(next) {
                self.selected = Some(s.clone());
                self.scroll_to = Some(next);
            }
        }
        if let Some(Sel::Group(key)) = self.selected.clone() {
            if right || (enter && !self.expanded.contains(&key)) {
                self.expanded.insert(key);
            } else if left || enter {
                self.expanded.remove(&key);
            }
        }
        if del {
            if let (Some(f), Some(sel)) = (frame, self.selected.clone()) {
                self.confirm = self.kill_request(f, &sel);
            }
        }
    }

    // -- cards ------------------------------------------------------------------------------------

    fn cards(&self, ui: &mut egui::Ui, f: Option<&Frame>, h_vm: &[f32], h_cpu: &[f32]) {
        let l = self.lang;
        let full = ui.available_rect_before_wrap();
        let area = Rect::from_min_size(full.min, vec2(full.width(), CARD_H));
        ui.allocate_rect(area, Sense::hover());
        let gap = 12.0;
        let w = (area.width() - 2.0 * gap) / 3.0;
        let card = |i: usize| Rect::from_min_size(pos2(area.left() + i as f32 * (w + gap), area.top()), vec2(w, CARD_H));
        let p = ui.painter();
        for i in 0..3 {
            p.rect_filled(card(i), 12.0, pal::CARD);
        }
        let small = FontId::proportional(12.5);
        let big = FontId::new(28.0, semibold());
        let Some(f) = f else {
            p.text(card(0).left_center() + vec2(18.0, 0.0), Align2::LEFT_CENTER, l.connecting(), FontId::proportional(15.0), pal::DIM);
            return;
        };

        // 1. VmmemWSL as Windows sees it
        let c = card(0).shrink2(vec2(18.0, 16.0));
        p.text(c.left_top(), Align2::LEFT_TOP, l.vmmem_title(), small.clone(), pal::DIM);
        p.text(c.left_top() + vec2(0.0, 22.0), Align2::LEFT_TOP, f.vmmem_mb.map(|v| l.gb(v)).unwrap_or_else(|| "—".into()), big.clone(), pal::TEXT);
        if let Some((used, total)) = f.host_mb {
            p.text(c.left_bottom(), Align2::LEFT_BOTTOM, l.host_line(used, total, used / total * 100.0), small.clone(), pal::DIM);
        }
        let graph = Rect::from_min_max(pos2(c.left() + c.width() * 0.48, c.top() + 4.0), pos2(c.right(), c.bottom() - 22.0));
        sparkline(p, graph, h_vm, f.mem.total.max(1.0) as f32, pal::ACCENT);

        // 2. what VmmemWSL is made of: programs + droppable cache + memory Linux freed but Windows hasn't taken back
        let c = card(1).shrink2(vec2(18.0, 16.0));
        let (used, cache) = (f.mem.used, f.mem.cache);
        let held = f.vmmem_mb.map(|v| (v - used - cache).max(0.0)).unwrap_or(0.0);
        let whole = f.vmmem_mb.unwrap_or(used + cache).max(used + cache + held).max(1.0);
        let title = match f.vmmem_mb {
            Some(v) => l.made_of(v),
            None => l.inside_wsl().to_string(),
        };
        p.text(c.left_top(), Align2::LEFT_TOP, title, small.clone(), pal::DIM);
        let (big_value, big_color, caption) = if cache >= 1024.0 {
            (cache, pal::CACHE, l.cache_caption())
        } else {
            (used, pal::TEXT, l.programs_caption())
        };
        let galley = p.layout_no_wrap(l.gb(big_value), big.clone(), big_color);
        let (big_w, big_h) = (galley.size().x, galley.size().y);
        p.galley(c.left_top() + vec2(0.0, 22.0), galley, big_color);
        p.text(c.left_top() + vec2(big_w + 8.0, 22.0 + big_h - 7.0), Align2::LEFT_BOTTOM, caption, FontId::proportional(14.0), pal::DIM);
        let bar = Rect::from_min_size(pos2(c.left(), c.top() + 66.0), vec2(c.width(), 12.0));
        p.rect_filled(bar, 6.0, pal::FREE);
        let w = |v: f64| (bar.width() as f64 * v / whole) as f32;
        p.rect_filled(Rect::from_min_size(bar.min, vec2(w(used) + w(cache), bar.height())), 6.0, pal::CACHE);
        p.rect_filled(Rect::from_min_size(bar.min, vec2(w(used), bar.height())), CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, pal::ACCENT);
        let mut legend = vec![(pal::ACCENT, l.legend_programs(), used), (pal::CACHE, l.legend_cache(), cache)];
        if held >= 200.0 {
            legend.push((pal::FREE, l.legend_held(), held));
        }
        let mut x = c.left();
        for (color, name, v) in legend {
            let y = c.bottom() - 7.0;
            p.rect_filled(Rect::from_center_size(pos2(x + 5.0, y), vec2(10.0, 10.0)), 3.0, color);
            let g = p.layout_no_wrap(format!("{name} {}", l.gb(v)), small.clone(), pal::DIM);
            let gw = g.size().x;
            p.galley(pos2(x + 15.0, y - g.size().y / 2.0), g, pal::DIM);
            x += gw + 26.0;
        }
        ui.interact(card(1), ui.scope_id().with("mem-card"), Sense::hover()).on_hover_text(l.mem_tooltip(f.mem.total, f.mem.free));

        // 3. CPU of the whole VM
        let c = card(2).shrink2(vec2(18.0, 16.0));
        p.text(c.left_top(), Align2::LEFT_TOP, l.cpu_title(), small.clone(), pal::DIM);
        p.text(c.left_top() + vec2(0.0, 22.0), Align2::LEFT_TOP, format!("{:.0}%", f.cpu_total), big, pal::TEXT);
        p.text(c.left_bottom(), Align2::LEFT_BOTTOM, l.count(f.ncpu as usize, Noun::Thread), small, pal::DIM);
        let graph = Rect::from_min_max(pos2(c.left() + c.width() * 0.48, c.top() + 4.0), pos2(c.right(), c.bottom() - 22.0));
        // auto-scale so a quiet VM still shows its shape; never below 10%
        let cpu_max = h_cpu.iter().copied().fold(10.0f32, f32::max).min(100.0) * 1.15;
        sparkline(p, graph, h_cpu, cpu_max, pal::CPU);
    }

    // -- toolbar ----------------------------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui, frame: Option<&Frame>) {
        let l = self.lang;
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.filter).hint_text(l.search_hint()).desired_width(380.0).margin(Margin::symmetric(10, 7));
            let resp = ui.add(edit);
            if self.focus_search {
                resp.request_focus();
                self.focus_search = false;
            }
            if !self.filter.is_empty() && ui.add(flat_button("✕")).on_hover_text(l.clear_search()).clicked() {
                self.filter.clear();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(flat_button(l.settings())).clicked() {
                    self.show_settings = true;
                }
                if ui.add(flat_button(l.shutdown_btn())).on_hover_text(l.shutdown_tip()).clicked() {
                    self.confirm = Some(Confirm::Shutdown);
                }
                let cache_mb = frame.map(|f| f.mem.cache).unwrap_or(0.0);
                let cache_btn = ui.add(flat_button(&l.reclaim_btn(cache_mb))).on_hover_text(l.reclaim_tip());
                let mut auto = self.settings.auto_reclaim;
                let auto_resp = ui.checkbox(&mut auto, RichText::new(l.auto()).size(14.0).color(pal::TEXT)).on_hover_text(l.auto_tip(self.settings.threshold_gb));
                if auto_resp.changed() {
                    let new = Settings { auto_reclaim: auto, ..self.settings.clone() };
                    self.update_settings(new);
                    App::set_toast(&self.toast, if auto { l.auto_on() } else { l.auto_off() });
                }
                ui.add_space(4.0);
                if cache_btn.clicked() {
                    let before = frame.and_then(|f| f.vmmem_mb);
                    let toast = self.toast.clone();
                    let ctx = ui.ctx().clone();
                    App::set_toast(&toast, l.dropping());
                    collector::run_action(collector::drop_cache_args(), move |ok| {
                        let msg = match (ok, before) {
                            (false, _) => l.drop_failed().to_string(),
                            (true, Some(b)) => l.dropped_from(b),
                            (true, None) => l.dropped().to_string(),
                        };
                        App::set_toast(&toast, msg);
                        ctx.request_repaint();
                    });
                }
                let any = frame.map(|f| !f.groups.is_empty()).unwrap_or(false);
                let all_open = any && frame.is_some_and(|f| f.groups.iter().all(|g| self.expanded.contains(&g.key)));
                if any && ui.add(flat_button(if all_open { l.collapse_all() } else { l.expand_all() })).clicked() {
                    if all_open {
                        self.expanded.clear();
                    } else if let Some(f) = frame {
                        self.expanded.extend(f.groups.iter().map(|g| g.key.clone()));
                    }
                }
            });
        });
    }

    // -- table ------------------------------------------------------------------------------------

    fn table(&mut self, ui: &mut egui::Ui, f: &Frame) {
        let l = self.lang;
        let outer = ui.available_rect_before_wrap();
        ui.painter().rect_filled(outer, 12.0, pal::TABLE);
        let inner = outer.shrink2(vec2(6.0, 4.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
            self.header(ui);

            let needle = self.filter.to_lowercase();
            let docker = self.docker.clone();
            let mut groups: Vec<&Group> = f
                .groups
                .iter()
                .chain(docker.iter())
                .filter(|g| {
                    needle.is_empty()
                        || g.app.to_lowercase().contains(&needle)
                        || g.project.to_lowercase().contains(&needle)
                        || g.procs.iter().any(|p| p.args.to_lowercase().contains(&needle) || p.pid.to_string() == needle)
                        || g.docker.as_ref().is_some_and(|d| "docker".contains(&needle) || d.image.to_lowercase().contains(&needle) || d.id.starts_with(&needle))
                })
                .collect();
            let (sort, desc) = (self.sort, self.desc);
            groups.sort_by(|a, b| {
                let o = match sort {
                    SortBy::Name => a.app.to_lowercase().cmp(&b.app.to_lowercase()),
                    SortBy::Folder => a.project.cmp(&b.project),
                    SortBy::Count => a.procs.len().cmp(&b.procs.len()),
                    SortBy::Mem => a.mem_mb.total_cmp(&b.mem_mb),
                    SortBy::Cpu => a.cpu.total_cmp(&b.cpu).then(a.mem_mb.total_cmp(&b.mem_mb)),
                };
                if desc { o.reverse() } else { o }
            });

            let mut items: Vec<Item> = Vec::new();
            for g in &groups {
                items.push(Item::Group(g));
                if g.docker.is_some() {
                    if self.expanded.contains(&g.key) {
                        items.push(Item::Docker(g));
                    }
                } else if self.expanded.contains(&g.key) {
                    let mut procs: Vec<&ProcRow> = g.procs.iter().collect();
                    if sort == SortBy::Cpu {
                        procs.sort_by(|a, b| b.cpu.total_cmp(&a.cpu));
                    }
                    items.extend(procs.into_iter().map(Item::Proc));
                }
            }
            self.order = items
                .iter()
                .map(|it| match it {
                    Item::Group(g) => Sel::Group(g.key.clone()),
                    Item::Proc(p) => Sel::Proc(p.pid),
                    Item::Docker(g) => Sel::Detail(g.key.clone()),
                })
                .collect();

            if items.is_empty() {
                let r = ui.available_rect_before_wrap();
                let msg = if self.filter.is_empty() { l.no_data() } else { l.nothing_found() };
                ui.painter().text(r.center_top() + vec2(0.0, 40.0), Align2::CENTER_TOP, msg, FontId::proportional(15.0), pal::DIM);
                return;
            }

            let max_mem = f.mem.total.max(1.0);
            let mut events: Vec<RowEvent> = Vec::new();
            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]);
            if let Some(idx) = self.scroll_to.take() {
                let top = idx as f32 * ROW_H;
                let mut off = self.scroll_y;
                if top < off {
                    off = top;
                } else if top + ROW_H > off + self.view_h {
                    off = top + ROW_H - self.view_h;
                }
                area = area.vertical_scroll_offset(off);
            }
            let out = area.show_rows(ui, ROW_H, items.len(), |ui, range| {
                for i in range {
                    match &items[i] {
                        Item::Group(g) => self.group_row(ui, g, max_mem, &mut events),
                        Item::Proc(p) => self.proc_row(ui, p, max_mem, &mut events),
                        Item::Docker(g) => self.docker_detail_row(ui, g, &mut events),
                    }
                }
            });
            self.scroll_y = out.state.clamped_offset().y;
            self.view_h = out.inner_rect.height();

            for ev in events {
                match ev {
                    RowEvent::Select(s) => self.selected = Some(s),
                    RowEvent::Toggle(k) => {
                        if !self.expanded.remove(&k) {
                            self.expanded.insert(k);
                        }
                    }
                    RowEvent::Kill(c) => self.confirm = Some(c),
                    RowEvent::OpenFolder(path) => {
                        if let Some(p) = collector::explorer_path(&path, &f.distro) {
                            let _ = std::process::Command::new("explorer.exe").arg(p).spawn();
                        }
                    }
                    RowEvent::Copy(text) => {
                        ui.ctx().copy_text(text);
                        App::set_toast(&self.toast, l.copied());
                    }
                }
            }
        });
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let l = self.lang;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), HEADER_H), Sense::hover());
        let c = cells(rect);
        let cols = [
            (1, l.col_program(), SortBy::Name, false),
            (2, l.col_folder(), SortBy::Folder, false),
            (3, l.col_processes(), SortBy::Count, true),
            (4, l.col_memory(), SortBy::Mem, true),
            (5, l.col_cpu(), SortBy::Cpu, true),
        ];
        let font = FontId::new(13.0, semibold());
        for (i, title, sort, right) in cols {
            let cell = if i == 1 { Rect::from_min_max(c[0].min, c[1].max) } else { c[i] };
            let resp = ui.interact(cell, ui.scope_id().with(("hdr", i)), Sense::click());
            if resp.clicked() {
                if self.sort == sort {
                    self.desc = !self.desc;
                } else {
                    self.sort = sort;
                    self.desc = matches!(sort, SortBy::Mem | SortBy::Cpu | SortBy::Count);
                }
            }
            let active = self.sort == sort;
            let color = if active || resp.hovered() { pal::TEXT } else { pal::DIM };
            let text_rect = if i == 1 { Rect::from_min_max(pos2(c[1].left(), cell.top()), cell.max) } else { cell };
            let g = ui.painter().layout_no_wrap(title.to_string(), font.clone(), color);
            let pad = 12.0;
            let (tx, arrow_x) = if right {
                let tx = text_rect.right() - pad - g.size().x;
                (tx, tx - 12.0)
            } else {
                let tx = text_rect.left() + pad;
                (tx, tx + g.size().x + 8.0)
            };
            let gh = g.size().y;
            ui.painter().galley(pos2(tx, rect.center().y - gh / 2.0), g, color);
            if active {
                triangle(ui.painter(), pos2(arrow_x + 3.0, rect.center().y), 4.0, if self.desc { Dir::Down } else { Dir::Up }, pal::ACCENT);
            }
        }
        ui.painter().line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, pal::LINE));
    }

    fn row_bg(&self, ui: &egui::Ui, rect: Rect, resp: &egui::Response, selected: bool) {
        let p = ui.painter();
        if selected {
            p.rect_filled(rect, 6.0, pal::SEL);
            p.rect_filled(Rect::from_min_size(rect.min + vec2(0.0, 7.0), vec2(3.0, rect.height() - 14.0)), 2.0, pal::ACCENT);
        } else if resp.hovered() {
            p.rect_filled(rect, 6.0, pal::HOVER);
        }
    }

    fn group_row(&self, ui: &mut egui::Ui, g: &Group, max_mem: f64, events: &mut Vec<RowEvent>) {
        let l = self.lang;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        let selected = self.selected.as_ref() == Some(&Sel::Group(g.key.clone()));
        self.row_bg(ui, rect, &resp, selected);
        let c = cells(rect);
        let p = ui.painter();
        let open = self.expanded.contains(&g.key);
        triangle(p, c[0].center(), 4.5, if open { Dir::Down } else { Dir::Right }, pal::DIM);
        let body = FontId::proportional(14.0);
        let mut name_x = c[1].left() + 20.0;
        if g.docker.is_some() {
            p.circle_filled(pos2(c[1].left() + 6.0, rect.center().y), 4.5, pal::DOCKER);
            name_x += pill(p, pos2(name_x, rect.center().y), "Docker", pal::DOCKER) + 8.0;
        } else {
            p.circle_filled(pos2(c[1].left() + 6.0, rect.center().y), 4.5, dot_color(&g.app));
        }
        text_in(p, c[1].with_min_x(name_x), &g.app, body.clone(), pal::TEXT, false);
        text_in(p, c[2], &g.project, body.clone(), pal::DIM, false);
        let count = match &g.docker {
            Some(d) => d.pids as usize,
            None => g.procs.len(),
        };
        text_in(p, c[3], &count.to_string(), body.clone(), pal::TEXT, true);
        heat(p, c[4], g.mem_mb / (max_mem * 0.15));
        text_in(p, c[4], &l.mb(g.mem_mb), body.clone(), pal::TEXT, true);
        heat(p, c[5], g.cpu / 25.0);
        text_in(p, c[5], &l.pct(g.cpu), body, pal::TEXT, true);

        if resp.clicked() {
            events.push(RowEvent::Select(Sel::Group(g.key.clone())));
            if resp.interact_pointer_pos().is_some_and(|pos| pos.x < c[1].left()) {
                events.push(RowEvent::Toggle(g.key.clone()));
            }
        }
        if resp.double_clicked() {
            events.push(RowEvent::Toggle(g.key.clone()));
        }
        if resp.secondary_clicked() {
            events.push(RowEvent::Select(Sel::Group(g.key.clone())));
        }
        if let Some(d) = &g.docker {
            resp.context_menu(|ui| {
                ui.set_min_width(220.0);
                if ui.button(l.stop_item(&g.app)).clicked() {
                    events.push(RowEvent::Kill(Confirm::Docker { name: g.app.clone(), id: d.id.clone(), restart: false }));
                    ui.close();
                }
                if ui.button(l.restart()).clicked() {
                    events.push(RowEvent::Kill(Confirm::Docker { name: g.app.clone(), id: d.id.clone(), restart: true }));
                    ui.close();
                }
                if !g.cwd.is_empty() && ui.button(l.open_project_folder()).clicked() {
                    events.push(RowEvent::OpenFolder(g.cwd.clone()));
                    ui.close();
                }
                if ui.button(if open { l.hide_details() } else { l.details() }).clicked() {
                    events.push(RowEvent::Toggle(g.key.clone()));
                    ui.close();
                }
                if ui.button(l.copy_container_id()).clicked() {
                    events.push(RowEvent::Copy(d.id.clone()));
                    ui.close();
                }
            });
            return;
        }
        resp.context_menu(|ui| {
            ui.set_min_width(220.0);
            if ui.button(l.end_item(&g.app)).clicked() {
                events.push(RowEvent::Kill(Confirm::Kill { what: g.app.clone(), pids: g.procs.iter().map(|p| p.pid).collect(), mem_mb: g.mem_mb }));
                ui.close();
            }
            if !g.cwd.is_empty() && ui.button(l.open_in_explorer()).clicked() {
                events.push(RowEvent::OpenFolder(g.cwd.clone()));
                ui.close();
            }
            if ui.button(if open { l.hide_processes() } else { l.show_processes() }).clicked() {
                events.push(RowEvent::Toggle(g.key.clone()));
                ui.close();
            }
            if ui.button(l.copy_pid()).clicked() {
                events.push(RowEvent::Copy(g.procs.iter().map(|p| p.pid.to_string()).collect::<Vec<_>>().join(" ")));
                ui.close();
            }
        });
    }

    fn docker_detail_row(&self, ui: &mut egui::Ui, g: &Group, events: &mut Vec<RowEvent>) {
        let Some(d) = &g.docker else { return };
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        let selected = self.selected.as_ref() == Some(&Sel::Detail(g.key.clone()));
        self.row_bg(ui, rect, &resp, selected);
        let c = cells(rect);
        let p = ui.painter();
        p.line_segment([pos2(c[1].left() + 6.0, rect.top()), pos2(c[1].left() + 6.0, rect.bottom())], Stroke::new(1.0, pal::LINE));
        let mut parts = vec![d.image.clone(), d.status.clone()];
        if !d.ports.is_empty() {
            parts.push(d.ports.clone());
        }
        parts.push(format!("ID {}", d.id));
        let text = parts.join("   ·   ");
        let resp = resp.on_hover_text_at_pointer(&text);
        text_in(p, Rect::from_min_max(pos2(c[1].left() + 20.0, rect.top()), pos2(c[5].right(), rect.bottom())), &text, FontId::monospace(12.5), pal::DIM, false);
        if resp.clicked() || resp.secondary_clicked() {
            events.push(RowEvent::Select(Sel::Detail(g.key.clone())));
        }
        let l = self.lang;
        resp.context_menu(|ui| {
            if ui.button(l.copy()).clicked() {
                events.push(RowEvent::Copy(text.clone()));
                ui.close();
            }
        });
    }

    fn proc_row(&self, ui: &mut egui::Ui, pr: &ProcRow, max_mem: f64, events: &mut Vec<RowEvent>) {
        let l = self.lang;
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_H), Sense::click());
        let selected = self.selected.as_ref() == Some(&Sel::Proc(pr.pid));
        self.row_bg(ui, rect, &resp, selected);
        let c = cells(rect);
        let p = ui.painter();
        let mono = FontId::monospace(12.5);
        let x0 = c[1].left() + 20.0;
        p.line_segment([pos2(c[1].left() + 6.0, rect.top()), pos2(c[1].left() + 6.0, rect.bottom())], Stroke::new(1.0, pal::LINE));
        text_in(p, Rect::from_min_max(pos2(x0, rect.top()), pos2(x0 + 62.0, rect.bottom())), &pr.pid.to_string(), mono.clone(), pal::DIM, false);
        let resp = resp.on_hover_text_at_pointer(&pr.args);
        text_in(p, Rect::from_min_max(pos2(x0 + 66.0, rect.top()), pos2(c[2].right(), rect.bottom())), &pr.args, mono, pal::DIM, false);
        let body = FontId::proportional(13.5);
        heat(p, c[4], pr.mem_mb / (max_mem * 0.15));
        text_in(p, c[4], &l.mb(pr.mem_mb), body.clone(), pal::DIM, true);
        heat(p, c[5], pr.cpu / 25.0);
        text_in(p, c[5], &l.pct(pr.cpu), body, pal::DIM, true);

        if resp.clicked() || resp.secondary_clicked() {
            events.push(RowEvent::Select(Sel::Proc(pr.pid)));
        }
        resp.context_menu(|ui| {
            ui.set_min_width(220.0);
            if ui.button(l.end_pid(pr.pid)).clicked() {
                events.push(RowEvent::Kill(Confirm::Kill { what: format!("PID {}", pr.pid), pids: vec![pr.pid], mem_mb: pr.mem_mb }));
                ui.close();
            }
            if ui.button(l.copy_command()).clicked() {
                events.push(RowEvent::Copy(pr.args.clone()));
                ui.close();
            }
            if ui.button(l.copy_pid()).clicked() {
                events.push(RowEvent::Copy(pr.pid.to_string()));
                ui.close();
            }
        });
    }

    // -- dialogs ----------------------------------------------------------------------------------

    fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let l = self.lang;
        let Some(confirm) = &self.confirm else { return };
        let (title, body, ok) = match confirm {
            Confirm::Kill { what, pids, mem_mb } => (l.kill_title(what), l.kill_body(pids.len(), *mem_mb), l.end_ok()),
            Confirm::Docker { name, restart: true, .. } => (l.restart_title(name), l.restart_body().to_string(), l.restart()),
            Confirm::Docker { name, restart: false, .. } => (l.stop_title(name), l.stop_body().to_string(), l.stop_ok()),
            Confirm::Shutdown => (l.shutdown_title().to_string(), l.shutdown_body().to_string(), l.shutdown_ok()),
        };
        let mut decision: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("wtm-confirm")).frame(dialog_frame()).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(RichText::new(title).size(18.0).family(semibold()).color(pal::TEXT));
            ui.add_space(10.0);
            ui.label(RichText::new(body).size(14.0).color(pal::DIM));
            ui.add_space(20.0);
            ui.horizontal(|ui| {
                let ok_btn = egui::Button::new(RichText::new(ok).color(Color32::WHITE).size(14.0)).fill(pal::DANGER).corner_radius(7).min_size(vec2(110.0, 34.0));
                if ui.add(ok_btn).clicked() {
                    decision = Some(true);
                }
                ui.add_space(8.0);
                if ui.add(flat_button(l.cancel()).min_size(vec2(100.0, 34.0))).clicked() {
                    decision = Some(false);
                }
            });
        });
        if ctx.input(|i| i.key_pressed(Key::Enter)) {
            decision = Some(true);
        }
        if decision.is_none() && modal.should_close() {
            decision = Some(false);
        }
        match decision {
            Some(true) => match self.confirm.take() {
                Some(Confirm::Kill { what, pids, .. }) => {
                    let toast = self.toast.clone();
                    let ctx2 = ctx.clone();
                    App::set_toast(&toast, l.ending(&what));
                    let refresher = self.collector.refresher();
                    collector::run_action(collector::kill_args(&pids), move |ok| {
                        App::set_toast(&toast, if ok { l.ended(&what) } else { l.end_failed(&what) });
                        std::thread::sleep(Duration::from_millis(400));
                        refresher.refresh_now();
                        ctx2.request_repaint();
                    });
                    self.selected = None;
                }
                Some(Confirm::Docker { name, id, restart }) => {
                    let toast = self.toast.clone();
                    let ctx2 = ctx.clone();
                    App::set_toast(&toast, l.docker_progress(&name, restart));
                    let verb = if restart { "restart" } else { "stop" };
                    collector::run_docker_action(vec![verb.to_string(), id], move |ok| {
                        App::set_toast(&toast, l.docker_done(&name, restart, ok));
                        ctx2.request_repaint();
                    });
                    self.selected = None;
                }
                Some(Confirm::Shutdown) => {
                    App::set_toast(&self.toast, l.shutting_down());
                    let ctx2 = ctx.clone();
                    std::thread::spawn(move || {
                        collector::shutdown_wsl();
                        ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                    });
                }
                None => {}
            },
            Some(false) => self.confirm = None,
            None => {}
        }
    }

    fn settings_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_settings {
            return;
        }
        let l = self.lang;
        let mut s = self.settings.clone();
        let mut autostart = self.autostart;
        let mut done = false;
        let modal = egui::Modal::new(egui::Id::unique("wtm-settings")).frame(dialog_frame()).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            ui.label(RichText::new(l.settings()).size(18.0).family(semibold()).color(pal::TEXT));
            ui.add_space(8.0);

            ui.label(RichText::new(l.set_language()).family(semibold()).color(pal::TEXT));
            ui.horizontal(|ui| {
                ui.radio_value(&mut s.lang, LangPref::System, l.set_lang_system());
                ui.radio_value(&mut s.lang, LangPref::En, "English");
                ui.radio_value(&mut s.lang, LangPref::Ru, "Русский");
            });
            ui.add_space(10.0);

            ui.checkbox(&mut s.auto_reclaim, RichText::new(l.set_auto_title()).family(semibold()).color(pal::TEXT));
            ui.add_enabled_ui(s.auto_reclaim, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add_space(26.0);
                    ui.label(RichText::new(l.set_threshold()).color(pal::DIM));
                    for gb in THRESHOLDS_GB {
                        ui.selectable_value(&mut s.threshold_gb, gb, l.threshold_value(gb));
                    }
                });
            });
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                ui.label(RichText::new(l.set_auto_note()).size(12.5).color(pal::DIM));
            });
            ui.add_space(10.0);

            ui.checkbox(&mut autostart, RichText::new(l.set_autostart()).family(semibold()).color(pal::TEXT));
            ui.horizontal(|ui| {
                ui.add_space(26.0);
                ui.label(RichText::new(l.set_autostart_note()).size(12.5).color(pal::DIM));
            });
            ui.add_space(16.0);
            if ui.add(flat_button(l.set_done()).min_size(vec2(110.0, 34.0))).clicked() {
                done = true;
            }
        });
        if autostart != self.autostart && win::set_autostart(autostart) {
            self.autostart = autostart;
        }
        self.update_settings(s);
        if done || modal.should_close() {
            self.show_settings = false;
        }
    }

    fn status(&self, ui: &mut egui::Ui, frame: Option<&Frame>, error: Option<&CollectorError>) {
        let l = self.lang;
        let toast = self.toast.lock().unwrap().clone().filter(|(_, at)| at.elapsed() < Duration::from_secs(6));
        if let Some((_, at)) = &toast {
            ui.ctx().request_repaint_after(Duration::from_secs(6).saturating_sub(at.elapsed()));
        }
        ui.horizontal(|ui| {
            let (text, color) = if let Some((t, _)) = toast {
                (t, pal::TEXT)
            } else if let Some(e) = error {
                let msg = match e {
                    CollectorError::Spawn(err) => l.spawn_failed(err),
                    CollectorError::Reconnecting => l.reconnecting().to_string(),
                };
                (msg, pal::HEAT)
            } else if let Some(f) = frame {
                (l.status_line(&f.time, f.process_count, f.groups.len(), self.docker.len()), pal::DIM)
            } else {
                (l.connecting().to_string(), pal::DIM)
            };
            ui.label(RichText::new(text).size(12.5).color(color));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(RichText::new(l.hotkeys()).size(12.0).color(pal::DIM));
            });
        });
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.dark_title && self.frames < 240 {
            self.dark_title = win::set_dark_title_bar(TITLE);
        }
        if self.frames == 0 && self.start_minimized {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        self.frames = self.frames.saturating_add(1);

        let (frame, error, h_vm, h_cpu) = {
            let mut sh = self.collector.shared.lock().unwrap();
            self.docker = sh.docker.clone();
            if let Some(Notice::AutoReclaimed { cache_mb }) = sh.notice.take() {
                App::set_toast(&self.toast, self.lang.auto_reclaimed(cache_mb));
            }
            (sh.frame.clone(), sh.error.clone(), sh.history.vmmem.iter().copied().collect::<Vec<_>>(), sh.history.cpu.iter().copied().collect::<Vec<_>>())
        };
        let f = frame.as_deref();
        self.handle_keys(&ctx, f);

        let bg = egui::Frame::new().fill(pal::BG);
        egui::Panel::top("cards")
            .frame(bg.inner_margin(Margin { left: 16, right: 16, top: 16, bottom: 12 }))
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| self.cards(ui, f, &h_vm, &h_cpu));
        egui::Panel::top("toolbar")
            .frame(bg.inner_margin(Margin { left: 16, right: 16, top: 0, bottom: 12 }))
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| self.toolbar(ui, f));
        egui::Panel::bottom("status")
            .frame(bg.inner_margin(Margin { left: 18, right: 18, top: 8, bottom: 10 }))
            .show_separator_line(false)
            .resizable(false)
            .show(ui, |ui| self.status(ui, f, error.as_ref()));
        egui::CentralPanel::default().frame(bg.inner_margin(Margin { left: 16, right: 16, top: 0, bottom: 0 })).show(ui, |ui| {
            if let Some(f) = &frame {
                self.table(ui, f);
            }
        });
        self.confirm_dialog(&ctx);
        self.settings_dialog(&ctx);
        self.self_check(&ctx, f);
    }
}

impl App {
    fn self_check(&mut self, ctx: &egui::Context, f: Option<&Frame>) {
        let Some(path) = self.screenshot.clone() else { return };
        let Some(f) = f else { return };
        self.frames_with_data += 1;
        if self.frames_with_data == 1 && self.screenshot_expand {
            if let Some(g) = f.groups.iter().max_by(|a, b| a.mem_mb.total_cmp(&b.mem_mb)) {
                self.expanded.insert(g.key.clone());
                self.selected = Some(Sel::Group(g.key.clone()));
            }
        }
        if self.screenshot_expand {
            self.expanded.extend(self.docker.iter().map(|g| g.key.clone()));
        }
        // wait for a second sample so CPU numbers and graphs are real
        let ready = self.collector.shared.lock().unwrap().history.cpu.len() >= 3;
        if !ready {
            ctx.request_repaint_after(Duration::from_millis(200));
            return;
        }
        self.screenshot = None;
        let ctx2 = ctx.clone();
        ctx.request_screenshot(move |img| {
            let _ = save_bmp(&path, &img);
            ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
        });
        ctx.request_repaint();
    }
}

fn save_bmp(path: &std::path::Path, img: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = img.size;
    let row = (w * 3).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&[0; 24]);
    for y in (0..h).rev() {
        let start = out.len();
        for x in 0..w {
            let c = img.pixels[y * w + x];
            out.extend_from_slice(&[c.b(), c.g(), c.r()]);
        }
        out.resize(start + row, 0);
    }
    std::fs::write(path, out)
}

// ---------------------------------------------------------------------------------------------
// drawing helpers

fn dialog_frame() -> egui::Frame {
    egui::Frame::new().fill(pal::CARD).corner_radius(14).inner_margin(Margin::same(22)).stroke(Stroke::new(1.0, pal::LINE))
}

/// [chevron, name, folder, count, memory, cpu]
fn cells(r: Rect) -> [Rect; 6] {
    // leave room for the floating scrollbar on the right
    let r = r.with_max_x(r.right() - 12.0);
    let widths_right = [104.0, 130.0, 86.0];
    let chev = 28.0;
    let flex = (r.width() - chev - widths_right.iter().sum::<f32>()).max(120.0);
    let name_w = (flex * 0.42).clamp(160.0, 360.0);
    let folder_w = flex - name_w;
    let ws = [chev, name_w, folder_w, widths_right[0], widths_right[1], widths_right[2]];
    let mut x = r.left();
    let mut out = [Rect::NOTHING; 6];
    for (i, w) in ws.iter().enumerate() {
        out[i] = Rect::from_min_max(pos2(x, r.top()), pos2(x + w, r.bottom()));
        x += w;
    }
    out
}

fn text_in(p: &egui::Painter, cell: Rect, text: &str, font: FontId, color: Color32, right: bool) {
    let pad = 12.0;
    let max_w = (cell.width() - if right { pad } else { 0.0 } - 4.0).max(10.0);
    let mut job = egui::text::LayoutJob::single_section(text.to_owned(), egui::TextFormat { font_id: font, color, ..Default::default() });
    job.wrap = egui::text::TextWrapping { max_width: max_w, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
    let g = p.layout_job(job);
    let y = cell.center().y - g.size().y / 2.0;
    let x = if right { cell.right() - pad - g.size().x } else { cell.left() };
    p.galley(pos2(x, y), g, color);
}

fn heat(p: &egui::Painter, cell: Rect, t: f64) {
    let t = t.clamp(0.0, 1.0) as f32;
    if t < 0.04 {
        return;
    }
    let r = cell.shrink2(vec2(4.0, 4.0));
    p.rect_filled(r, 5.0, pal::HEAT.gamma_multiply(0.10 + 0.42 * t));
}

#[derive(Clone, Copy)]
enum Dir {
    Up,
    Down,
    Right,
}

fn triangle(p: &egui::Painter, c: Pos2, s: f32, dir: Dir, color: Color32) {
    let pts = match dir {
        Dir::Down => vec![pos2(c.x - s, c.y - s * 0.55), pos2(c.x + s, c.y - s * 0.55), pos2(c.x, c.y + s * 0.65)],
        Dir::Up => vec![pos2(c.x - s, c.y + s * 0.55), pos2(c.x + s, c.y + s * 0.55), pos2(c.x, c.y - s * 0.65)],
        Dir::Right => vec![pos2(c.x - s * 0.55, c.y - s), pos2(c.x - s * 0.55, c.y + s), pos2(c.x + s * 0.65, c.y)],
    };
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn sparkline(p: &egui::Painter, rect: Rect, data: &[f32], max: f32, color: Color32) {
    p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0, pal::LINE));
    if data.len() < 2 {
        return;
    }
    let step = rect.width() / (collector::HISTORY_LEN - 1) as f32;
    let start = collector::HISTORY_LEN - data.len();
    let pts: Vec<Pos2> = data
        .iter()
        .enumerate()
        .map(|(i, v)| pos2(rect.left() + (start + i) as f32 * step, rect.bottom() - (v / max).clamp(0.0, 1.0) * rect.height()))
        .collect();
    let mut mesh = egui::epaint::Mesh::default();
    let fill = color.gamma_multiply(0.22);
    for (i, pt) in pts.iter().enumerate() {
        mesh.colored_vertex(*pt, fill);
        mesh.colored_vertex(pos2(pt.x, rect.bottom()), fill.gamma_multiply(0.15));
        if i > 0 {
            let b = i as u32 * 2;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b + 1, b);
        }
    }
    p.add(Shape::mesh(mesh));
    p.add(Shape::line(pts, Stroke::new(1.8, color)));
}

fn flat_button(text: &str) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).size(14.0).color(pal::TEXT))
        .fill(pal::CARD)
        .stroke(Stroke::new(1.0, pal::LINE))
        .corner_radius(7)
        .min_size(vec2(0.0, 34.0))
}

/// Small rounded tag; returns its width.
fn pill(p: &egui::Painter, left_center: Pos2, text: &str, color: Color32) -> f32 {
    let g = p.layout_no_wrap(text.to_owned(), FontId::new(11.5, semibold()), color);
    let size = vec2(g.size().x + 14.0, 19.0);
    let rect = Rect::from_min_size(pos2(left_center.x, left_center.y - size.y / 2.0), size);
    p.rect_filled(rect, 9.5, color.gamma_multiply(0.18));
    let gh = g.size().y;
    p.galley(pos2(rect.left() + 7.0, rect.center().y - gh / 2.0), g, color);
    size.x
}

fn dot_color(name: &str) -> Color32 {
    let h = name.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    pal::DOTS[h as usize % pal::DOTS.len()]
}

fn semibold() -> FontFamily {
    FontFamily::Name("semibold".into())
}

// ---------------------------------------------------------------------------------------------
// setup

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut load = |key: &str, files: &[&str]| -> bool {
        for file in files {
            if let Ok(bytes) = std::fs::read(format!(r"C:\Windows\Fonts\{file}")) {
                fonts.font_data.insert(key.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
                return true;
            }
        }
        false
    };
    let regular = load("ui", &["segoeui.ttf"]);
    let semi = load("ui-semibold", &["seguisb.ttf", "segoeuib.ttf"]);
    let mono = load("mono", &["CascadiaMono.ttf", "consola.ttf"]);

    let defaults = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    if regular {
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "ui".into());
    }
    let mut semi_family = Vec::new();
    if semi {
        semi_family.push("ui-semibold".to_string());
    }
    if regular {
        semi_family.push("ui".to_string());
    }
    semi_family.extend(defaults);
    fonts.families.insert(semibold(), semi_family);
    if mono {
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    ctx.set_fonts(fonts);
}

fn setup_style(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|s| {
        let v = &mut s.visuals;
        v.panel_fill = pal::BG;
        v.window_fill = pal::CARD;
        v.extreme_bg_color = pal::INPUT;
        v.faint_bg_color = pal::TABLE;
        v.window_stroke = Stroke::new(1.0, pal::LINE);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.selection.bg_fill = pal::ACCENT.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, pal::ACCENT);
        v.override_text_color = None;
        for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(7);
        }
        v.widgets.noninteractive.fg_stroke.color = pal::TEXT;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, pal::LINE);
        v.widgets.inactive.fg_stroke.color = pal::TEXT;
        v.widgets.inactive.bg_fill = pal::INPUT;
        v.widgets.inactive.weak_bg_fill = pal::CARD;
        v.widgets.inactive.bg_stroke = Stroke::new(1.0, pal::LINE);
        v.widgets.hovered.weak_bg_fill = pal::HOVER;
        v.widgets.hovered.bg_fill = pal::HOVER;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x4a, 0x4a, 0x4a));
        v.widgets.active.weak_bg_fill = pal::SEL;
        v.widgets.active.bg_fill = pal::SEL;
        s.spacing.button_padding = vec2(14.0, 6.0);
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.menu_margin = Margin::same(6);
        s.interaction.selectable_labels = false;
        use egui::TextStyle::*;
        s.text_styles.insert(Body, FontId::proportional(14.0));
        s.text_styles.insert(Button, FontId::proportional(14.0));
        s.text_styles.insert(Small, FontId::proportional(12.5));
        s.text_styles.insert(Monospace, FontId::monospace(13.0));
        s.text_styles.insert(Heading, FontId::new(18.0, semibold()));
    });
}

/// 64×64 app icon drawn in code: blue rounded square with three white bars.
fn app_icon() -> egui::IconData {
    let n = 64usize;
    let mut rgba = vec![0u8; n * n * 4];
    let radius = 14.0f32;
    let bars = [(16, 26, 44), (28, 38, 30), (40, 50, 20)]; // (x0, x1, top y)
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            let cx = fx.clamp(radius, n as f32 - radius);
            let cy = fy.clamp(radius, n as f32 - radius);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            let alpha = (radius + 0.5 - d).clamp(0.0, 1.0);
            if alpha <= 0.0 {
                continue;
            }
            let on_bar = bars.iter().any(|&(x0, x1, top)| x >= x0 && x < x1 && y >= top && y < 50);
            let (r, g, b) = if on_bar { (255, 255, 255) } else { (0x4f, 0x8c, 0xf7) };
            let i = (y * n + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[r, g, b, (alpha * 255.0) as u8]);
        }
    }
    egui::IconData { rgba, width: n as u32, height: n as u32 }
}
