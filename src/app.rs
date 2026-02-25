use crate::disk_info::{DiskInfo, FsType, enumerate_disks};
use crate::scanner::{FileNode, ScanProgress, scan_directory};
use crate::treemap::layout_squarified;
use eframe::egui;
use egui::{Color32, CornerRadius, FontId, Rect, Sense, Stroke, StrokeKind};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Treemap,
    TreeView,
    FileView,
}

const PADDING: f32 = 2.0;
const LABEL_MIN_WIDTH: f32 = 40.0;
const LABEL_MIN_HEIGHT: f32 = 18.0;
const MAX_DEPTH: usize = 3;
const MAX_RECTS_PER_FRAME: usize = 2000;

const DEPTH_COLORS: &[(u8, u8, u8)] = &[
    (180, 140, 100),
    (160, 120, 80),
    (140, 105, 70),
    (120, 90, 60),
];

const FILE_COLORS: &[(u8, u8, u8)] = &[
    (100, 140, 180),
    (100, 160, 120),
    (180, 140, 100),
    (160, 100, 140),
    (180, 160, 100),
];

struct CopyState {
    src_name: String,
    bytes_done: Arc<AtomicU64>,
    bytes_total: u64,
    result: Arc<Mutex<Option<Result<(), String>>>>,
}

pub struct SpaceSnifferApp {
    root_path: Option<PathBuf>,
    scan_progress: Arc<Mutex<ScanProgress>>,
    scan_result: Arc<Mutex<Option<FileNode>>>,
    tree: Option<FileNode>,
    nav_stack: Vec<usize>,
    filter: String,
    scanning: bool,
    scan_cancel: Arc<AtomicBool>,
    hovered_info: String,
    active_tab: Tab,
    tree_view_expanded: HashMap<Vec<usize>, bool>,
    disks: Vec<DiskInfo>,
    disks_loading: bool,
    disk_result: Arc<Mutex<Option<Vec<DiskInfo>>>>,
    selected_partition: Option<(u32, u32)>,
    // Cached file view data — rebuilt only when tree/nav changes
    file_view_cache: Option<(Vec<usize>, Vec<(String, u64, u64)>)>,
    file_view_sort: (u8, bool), // (column: 0=ext 1=size 2=pct 3=count, ascending)
    tree_view_sort: (u8, bool),
    confirm_delete: Option<(String, Vec<usize>)>, // (fs_path, tree path_key)
    file_op_error: Option<String>,
    pending_copy: Option<(String, bool)>, // (path, is_dir)
    pending_hex_open: Option<String>,
    hex_view: Option<(String, Vec<u8>)>, // (path, data)
    copy_state: Option<CopyState>,
    show_about: bool,
}

impl Default for SpaceSnifferApp {
    fn default() -> Self {
        let disk_result: Arc<Mutex<Option<Vec<DiskInfo>>>> = Arc::new(Mutex::new(None));
        let disk_result_clone = disk_result.clone();
        std::thread::spawn(move || {
            let disks = enumerate_disks();
            if let Ok(mut r) = disk_result_clone.lock() {
                *r = Some(disks);
            }
        });
        Self {
            root_path: None,
            scan_progress: Arc::new(Mutex::new(ScanProgress::default())),
            scan_result: Arc::new(Mutex::new(None)),
            tree: None,
            nav_stack: vec![],
            filter: String::new(),
            scanning: false,
            scan_cancel: Arc::new(AtomicBool::new(false)),
            hovered_info: String::new(),
            active_tab: Tab::Treemap,
            tree_view_expanded: HashMap::new(),
            disks: vec![],
            disks_loading: true,
            disk_result,
            selected_partition: None,
            file_view_cache: None,
            file_view_sort: (1, false), // default: size descending
            tree_view_sort: (1, false),
            confirm_delete: None,
            file_op_error: None,
            pending_copy: None,
            pending_hex_open: None,
            hex_view: None,
            copy_state: None,
            show_about: false,
        }
    }
}

impl SpaceSnifferApp {
    fn start_scan(&mut self, path: PathBuf) {
        self.scan_cancel.store(true, Ordering::Relaxed); // cancel any previous scan
        self.root_path = Some(path.clone());
        self.tree = None;
        self.nav_stack.clear();
        self.scanning = true;
        self.scan_progress = Arc::new(Mutex::new(ScanProgress::default()));
        self.scan_result = Arc::new(Mutex::new(None));
        self.scan_cancel = Arc::new(AtomicBool::new(false));
        scan_directory(&path, self.scan_progress.clone(), self.scan_result.clone(), self.scan_cancel.clone());
    }

    fn go_home(&mut self) {
        self.scan_cancel.store(true, Ordering::Relaxed);
        self.tree = None;
        self.nav_stack.clear();
        self.scanning = false;
    }

    fn current_node(&self) -> Option<&FileNode> {
        let mut node = self.tree.as_ref()?;
        for &idx in &self.nav_stack {
            if idx < node.children.len() {
                node = &node.children[idx];
            } else {
                return None;
            }
        }
        Some(node)
    }

    fn current_path_display(&self) -> String {
        let root = match &self.root_path {
            Some(p) => p.to_string_lossy().to_string(),
            None => return String::new(),
        };
        if self.nav_stack.is_empty() {
            return root;
        }
        let mut node = match self.tree.as_ref() {
            Some(n) => n,
            None => return root,
        };
        let mut path = root;
        for &idx in &self.nav_stack {
            if idx < node.children.len() {
                node = &node.children[idx];
                path.push(std::path::MAIN_SEPARATOR);
                path.push_str(&node.name);
            }
        }
        path
    }

    fn breadcrumb_names(&self) -> Vec<String> {
        let mut names = vec![];
        if let Some(tree) = &self.tree {
            names.push(tree.name.clone());
            let mut node = tree;
            for &idx in &self.nav_stack {
                if idx < node.children.len() {
                    node = &node.children[idx];
                    names.push(node.name.clone());
                }
            }
        }
        names
    }
}

impl eframe::App for SpaceSnifferApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Check scan completion — take() instead of clone()
        if self.scanning {
            if let Ok(mut res) = self.scan_result.lock() {
                if res.is_some() {
                    self.tree = res.take();
                    self.scanning = false;
                }
            }
            // Poll at 10 Hz while scanning — no need to burn CPU faster
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Check disk enumeration completion
        if self.disks_loading {
            if let Ok(mut res) = self.disk_result.lock() {
                if res.is_some() {
                    self.disks = res.take().unwrap_or_default();
                    self.disks_loading = false;
                }
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Top panel - toolbar
        egui::TopBottomPanel::top("toolbar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                // Click heading to go back to disk manager
                if ui.heading("SpaceSniffer-rs").clicked() {
                    self.go_home();
                }
                ui.separator();

                // Disk summary buttons
                if !self.disks_loading {
                    let disks = self.disks.clone();
                    for disk in &disks {
                        let used = disk.partitions.iter()
                            .filter_map(|p| p.free_bytes.zip(Some(p.size_bytes)))
                            .fold((0u64, 0u64), |(used, total), (free, size)| {
                                (used + size.saturating_sub(free), total + size)
                            });
                        let pct = if used.1 > 0 { used.0 * 100 / used.1 } else { 0 };
                        let parts = disk.partitions.len();
                        let label = format!(
                            "Disk {} ({}, {}% used, {} part{})",
                            disk.index,
                            format_size(disk.size_bytes),
                            pct,
                            parts,
                            if parts == 1 { "" } else { "s" }
                        );
                        if ui.button(&label).clicked() {
                            self.go_home();
                        }
                    }
                }

                ui.separator();

                if ui.button("Browse...").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        self.start_scan(path);
                    }
                }

                ui.separator();
                ui.label("Filter:");
                ui.text_edit_singleline(&mut self.filter);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("About").clicked() {
                        self.show_about = true;
                    }
                });
            });
        });

        // Bottom panel - status bar
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.scanning {
                    if let Ok(prog) = self.scan_progress.lock() {
                        ui.label(format!(
                            "Scanning... Files: {} | Dirs: {} | Size: {} | {}",
                            prog.files_scanned,
                            prog.dirs_scanned,
                            format_size(prog.total_size),
                            truncate_path(&prog.current_path, 60),
                        ));
                    }
                    ui.spinner();
                } else if !self.hovered_info.is_empty() {
                    ui.label(&self.hovered_info);
                } else if let Some(node) = self.current_node() {
                    ui.label(format!(
                        "{} - Total: {}",
                        self.current_path_display(),
                        format_size(node.size)
                    ));
                }
            });
        });

        // Breadcrumb panel
        if self.tree.is_some() {
            egui::TopBottomPanel::top("breadcrumb").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let crumbs = self.breadcrumb_names();
                    for (i, crumb) in crumbs.iter().enumerate() {
                        if i > 0 {
                            ui.label(">");
                        }
                        if i < crumbs.len() - 1 {
                            if ui.link(crumb).clicked() {
                                self.nav_stack.truncate(i);
                            }
                        } else {
                            ui.strong(crumb);
                        }
                    }
                    if !self.nav_stack.is_empty() {
                        ui.separator();
                        if ui.button("< Back").clicked() {
                            self.nav_stack.pop();
                        }
                    }
                });
            });
        }

        // Tab bar
        if self.tree.is_some() {
            egui::TopBottomPanel::top("tab_bar").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.active_tab, Tab::Treemap, "Treemap");
                    ui.selectable_value(&mut self.active_tab, Tab::TreeView, "Tree View");
                    ui.selectable_value(&mut self.active_tab, Tab::FileView, "File View");
                });
            });
        }

        // Central panel
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.tree.is_none() && !self.scanning {
                self.draw_disk_manager(ui);
                return;
            }

            if self.scanning {
                ui.vertical_centered(|ui| {
                    ui.add_space(100.0);
                    ui.heading("Scanning...");
                    ui.spinner();
                    if let Ok(prog) = self.scan_progress.lock() {
                        ui.label(format!("Files: {}", prog.files_scanned));
                        ui.label(format!("Directories: {}", prog.dirs_scanned));
                        ui.label(format!("Size: {}", format_size(prog.total_size)));
                    }
                });
                return;
            }

            match self.active_tab {
                Tab::Treemap => self.draw_treemap_tab(ui),
                Tab::TreeView => self.draw_tree_view_tab(ui),
                Tab::FileView => self.draw_file_view_tab(ui),
            }
        });

        // Handle pending hex open
        if let Some(path) = self.pending_hex_open.take() {
            match std::fs::read(&path) {
                Ok(data) => {
                    let preview = data.into_iter().take(65536).collect();
                    self.hex_view = Some((path, preview));
                }
                Err(e) => self.file_op_error = Some(format!("Cannot read file: {}", e)),
            }
        }

        // Hex viewer window
        if let Some((path, data)) = &self.hex_view {
            let path = path.clone();
            let data = data.clone();
            let mut open = true;
            egui::Window::new(format!("Hex: {}", std::path::Path::new(&path).file_name()
                .map(|n| n.to_string_lossy().to_string()).unwrap_or_default()))
                .open(&mut open)
                .resizable(true)
                .default_size([720.0, 480.0])
                .show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        for (row, chunk) in data.chunks(16).enumerate() {
                            let offset = row * 16;
                            let mut hex = String::with_capacity(50);
                            for (i, b) in chunk.iter().enumerate() {
                                if i == 8 { hex.push(' '); }
                                hex.push_str(&format!("{:02X} ", b));
                            }
                            let ascii: String = chunk.iter().map(|&b| {
                                if b >= 0x20 && b < 0x7F { b as char } else { '.' }
                            }).collect();
                            ui.label(egui::RichText::new(
                                format!("{:08X}  {:<49} |{}|", offset, hex, ascii)
                            ).font(egui::FontId::monospace(12.0)));
                        }
                    });
                });
            if !open { self.hex_view = None; }
        }

        // Handle pending copy (opens folder picker, then copies in background)
        if let Some((src, is_dir)) = self.pending_copy.take() {
            if let Some(dst_dir) = rfd::FileDialog::new().set_title("Copy to...").pick_folder() {
                let src_path = std::path::Path::new(&src);
                let src_name = src_path.file_name().unwrap_or_default().to_string_lossy().to_string();
                let dst = dst_dir.join(&src_name);
                // Calculate total size for progress
                let total = if is_dir {
                    dir_total_size(std::path::Path::new(&src))
                } else {
                    std::fs::metadata(&src).map(|m| m.len()).unwrap_or(0)
                };
                let bytes_done = Arc::new(AtomicU64::new(0));
                let result: Arc<Mutex<Option<Result<(), String>>>> = Arc::new(Mutex::new(None));
                let bd = bytes_done.clone();
                let res = result.clone();
                let src_c = src.clone();
                let dst_c = dst.to_string_lossy().to_string();
                std::thread::spawn(move || {
                    let r = copy_item_with_progress(&src_c, &dst_c, is_dir, &bd);
                    if let Ok(mut lock) = res.lock() {
                        *lock = Some(r);
                    }
                });
                self.copy_state = Some(CopyState {
                    src_name,
                    bytes_done,
                    bytes_total: total,
                    result,
                });
            }
        }

        // Copy progress dialog
        if let Some(state) = &self.copy_state {
            let done = state.bytes_done.load(Ordering::Relaxed);
            let finished = state.result.lock().ok().and_then(|r| r.clone());
            let mut close = false;
            egui::Window::new("Copying...")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!("Copying: {}", state.src_name));
                    let pct = if state.bytes_total > 0 {
                        done as f32 / state.bytes_total as f32
                    } else { 0.0 };
                    ui.add(egui::ProgressBar::new(pct).text(
                        format!("{} / {}", format_size(done), format_size(state.bytes_total))
                    ));
                    if let Some(result) = &finished {
                        match result {
                            Ok(()) => ui.label("Done!"),
                            Err(e) => ui.colored_label(Color32::from_rgb(255, 100, 100), format!("Error: {}", e)),
                        };
                        if ui.button("OK").clicked() {
                            close = true;
                        }
                    }
                });
            if finished.is_none() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            if close {
                self.copy_state = None;
            }
        }

        // Delete confirmation dialog
        if let Some((path, path_key)) = self.confirm_delete.clone() {
            let is_guid = is_volume_guid_path(&path);
            let mut do_delete = false;
            let mut cancel = false;
            egui::Window::new("Confirm Delete")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("⚠").size(48.0).color(Color32::from_rgb(255, 200, 0)));
                        ui.vertical(|ui| {
                            if is_guid {
                                ui.colored_label(Color32::from_rgb(255, 120, 60),
                                    "Unmounted volume - PERMANENT delete (no Recycle Bin)");
                            } else {
                                ui.label("Move to Recycle Bin?");
                            }
                            ui.add_space(4.0);
                            ui.label(&path);
                        });
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Delete").clicked() { do_delete = true; }
                        if ui.button("Cancel").clicked() { cancel = true; }
                    });
                });
            if do_delete {
                let result: Result<(), String> = if is_guid {
                    let p = std::path::Path::new(&path);
                    if p.is_file() { std::fs::remove_file(&path).map_err(|e| e.to_string()) }
                    else { std::fs::remove_dir_all(&path).map_err(|e| e.to_string()) }
                } else {
                    trash::delete(&path).map_err(|e| e.to_string())
                };
                if let Err(e) = result {
                    self.file_op_error = Some(format!("Delete failed: {}", e));
                } else {
                    // Remove from in-memory tree and update ancestor sizes
                    if let Some(tree) = &mut self.tree {
                        tree_remove_node(tree, &path_key);
                    }
                    self.file_view_cache = None; // invalidate file view cache
                }
                self.confirm_delete = None;
            } else if cancel {
                self.confirm_delete = None;
            }
        }

        // Error dialog
        if let Some(err) = self.file_op_error.clone() {
            let mut close = false;
            egui::Window::new("Error")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(&err);
                    ui.add_space(4.0);
                    if ui.button("OK").clicked() { close = true; }
                });
            if close { self.file_op_error = None; }
        }

        // About dialog
        if self.show_about {
            egui::Window::new("About SpaceSniffer-rs")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.add_space(8.0);

                        // Load and display logo using manual texture loading
                        let logo_bytes = include_bytes!("../res/logo.png");
                        let image = image::load_from_memory(logo_bytes)
                            .expect("Failed to load logo")
                            .to_rgba8();
                        let size = [image.width() as usize, image.height() as usize];
                        let pixels = image.as_flat_samples();
                        let color_image = egui::ColorImage::from_rgba_unmultiplied(size, pixels.as_slice());

                        let texture = ctx.load_texture(
                            "about_logo",
                            color_image,
                            egui::TextureOptions::LINEAR
                        );

                        let img = egui::Image::new(&texture).max_width(120.0);
                        ui.add(img);

                        ui.add_space(8.0);
                        ui.heading("SpaceSniffer-rs");
                        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
                        ui.add_space(8.0);
                    });

                    ui.label("A fast, modern disk space analyzer for Windows");
                    ui.label("written in Rust.");
                    ui.add_space(8.0);

                    ui.label("Features:");
                    ui.label("• Fast MFT scanning for NTFS volumes");
                    ui.label("• Interactive treemap visualization");
                    ui.label("• Unmounted volume support");
                    ui.label("• File operations (copy, delete, hex view)");
                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        ui.label("Inspired by");
                        ui.hyperlink_to("SpaceSniffer", "http://www.uderzo.it/main_products/space_sniffer/");
                        ui.label("and");
                        ui.hyperlink_to("WizTree", "https://www.diskanalyzer.com/");
                    });
                    ui.add_space(8.0);

                    ui.label("Licensed under the MIT License");
                    ui.hyperlink_to("View on GitHub", "https://github.com/azure9/spacesniffer-rs");
                    ui.add_space(8.0);

                    ui.vertical_centered(|ui| {
                        if ui.button("Close").clicked() {
                            self.show_about = false;
                        }
                    });
                });
        }
    }
}

impl SpaceSnifferApp {
    fn draw_disk_manager(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.heading("Disk Management");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Refresh").clicked() {
                    let disk_result: Arc<Mutex<Option<Vec<DiskInfo>>>> = Arc::new(Mutex::new(None));
                    let clone = disk_result.clone();
                    std::thread::spawn(move || {
                        let disks = enumerate_disks();
                        if let Ok(mut r) = clone.lock() { *r = Some(disks); }
                    });
                    self.disk_result = disk_result;
                    self.disks_loading = true;
                }
                if ui.button("Browse...").clicked() {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        self.start_scan(path);
                    }
                }
            });
        });
        ui.separator();

        // Legend
        ui.horizontal(|ui| {
            for (fs, color) in &[
                ("NTFS", (70u8, 130u8, 180u8)),
                ("ext2/3/4", (80u8, 160u8, 80u8)),
                ("FAT32/16", (180u8, 140u8, 60u8)),
                ("exFAT", (140u8, 100u8, 180u8)),
                ("EFI", (200u8, 160u8, 60u8)),
                ("MSR", (80u8, 80u8, 120u8)),
                ("Unknown", (100u8, 100u8, 100u8)),
            ] {
                let (r, g, b) = color;
                let rect_size = egui::vec2(14.0, 14.0);
                let (resp, painter) = ui.allocate_painter(rect_size, Sense::hover());
                painter.rect_filled(resp.rect, CornerRadius::same(2), Color32::from_rgb(*r, *g, *b));
                ui.label(*fs);
                ui.add_space(8.0);
            }
        });
        ui.add_space(4.0);

        let disks = self.disks.clone();
        if self.disks_loading {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.spinner();
                ui.label("Enumerating disks...");
            });
            return;
        }
        if disks.is_empty() {
            ui.centered_and_justified(|ui| {
                ui.label("No physical disks found (requires admin privileges).");
            });
            return;
        }

        egui::ScrollArea::vertical().show(ui, |ui| {
            for disk in &disks {
                let disk_label = if disk.model.is_empty() {
                    format!("Disk {} — {}", disk.index, format_size(disk.size_bytes))
                } else {
                    format!("Disk {} — {} ({})", disk.index, disk.model, format_size(disk.size_bytes))
                };

                egui::Frame::new()
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(8))
                    .stroke(Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color))
                    .show(ui, |ui| {
                        ui.strong(&disk_label);
                        ui.add_space(6.0);

                        // Partition bar
                        let bar_height = 40.0;
                        let available_w = ui.available_width();
                        let (bar_resp, painter) = ui.allocate_painter(
                            egui::vec2(available_w, bar_height),
                            Sense::click(),
                        );
                        let bar_rect = bar_resp.rect;

                        if disk.size_bytes > 0 {
                            let mut x = bar_rect.min.x;
                            for part in &disk.partitions {
                                let frac = part.size_bytes as f32 / disk.size_bytes as f32;
                                let w = (frac * available_w).max(2.0);
                                let prect = Rect::from_min_size(
                                    egui::pos2(x, bar_rect.min.y),
                                    egui::vec2(w, bar_height),
                                );
                                let (r, g, b) = part.fs_type.color();
                                let selected = self.selected_partition == Some((disk.index, part.index));

                                // Draw used/free portions if free_bytes is available
                                if let Some(free) = part.free_bytes {
                                    let used = part.size_bytes.saturating_sub(free);
                                    let used_frac = if part.size_bytes > 0 {
                                        used as f32 / part.size_bytes as f32
                                    } else { 0.0 };
                                    let used_w = w * used_frac;
                                    let free_w = w - used_w;

                                    // Used portion (full color)
                                    if used_w > 0.5 {
                                        let used_rect = Rect::from_min_size(
                                            egui::pos2(x, bar_rect.min.y),
                                            egui::vec2(used_w, bar_height),
                                        );
                                        let used_fill = if selected {
                                            Color32::from_rgb(
                                                (r as u16 + 60).min(255) as u8,
                                                (g as u16 + 60).min(255) as u8,
                                                (b as u16 + 60).min(255) as u8,
                                            )
                                        } else {
                                            Color32::from_rgb(r, g, b)
                                        };
                                        painter.rect_filled(used_rect, CornerRadius::same(2), used_fill);
                                    }

                                    // Free portion (darker)
                                    if free_w > 0.5 {
                                        let free_rect = Rect::from_min_size(
                                            egui::pos2(x + used_w, bar_rect.min.y),
                                            egui::vec2(free_w, bar_height),
                                        );
                                        let free_fill = if selected {
                                            Color32::from_rgb(
                                                ((r as u16 + 60) / 2).min(255) as u8,
                                                ((g as u16 + 60) / 2).min(255) as u8,
                                                ((b as u16 + 60) / 2).min(255) as u8,
                                            )
                                        } else {
                                            Color32::from_rgb(r / 2, g / 2, b / 2)
                                        };
                                        painter.rect_filled(free_rect, CornerRadius::same(2), free_fill);
                                    }
                                } else {
                                    // No free_bytes info, draw as single color
                                    let fill = if selected {
                                        Color32::from_rgb(
                                            (r as u16 + 60).min(255) as u8,
                                            (g as u16 + 60).min(255) as u8,
                                            (b as u16 + 60).min(255) as u8,
                                        )
                                    } else {
                                        Color32::from_rgb(r, g, b)
                                    };
                                    painter.rect_filled(prect, CornerRadius::same(2), fill);
                                }

                                painter.rect_stroke(
                                    prect, CornerRadius::same(2),
                                    Stroke::new(1.0, Color32::from_rgb(20, 20, 20)),
                                    StrokeKind::Outside,
                                );
                                // Label inside bar
                                if w > 30.0 {
                                    let lbl = if let Some(mp) = &part.mount_point {
                                        format!("{} {} {}", mp.trim_end_matches('\\'), part.fs_type.label(), format_size(part.size_bytes))
                                    } else {
                                        format!("{} {}", part.fs_type.label(), format_size(part.size_bytes))
                                    };
                                    painter.text(
                                        prect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        &lbl,
                                        FontId::proportional(11.0),
                                        Color32::WHITE,
                                    );
                                }
                                // Click detection
                                if bar_resp.clicked() {
                                    if let Some(pos) = bar_resp.interact_pointer_pos() {
                                        if prect.contains(pos) {
                                            self.selected_partition = Some((disk.index, part.index));
                                        }
                                    }
                                }
                                x += w;
                            }
                        } else {
                            painter.rect_filled(bar_rect, CornerRadius::same(2), Color32::from_rgb(50, 50, 50));
                            painter.text(bar_rect.center(), egui::Align2::CENTER_CENTER,
                                "No partition data", FontId::proportional(11.0), Color32::GRAY);
                        }

                        ui.add_space(6.0);

                        // Partition table
                        egui::Grid::new(format!("disk_{}_parts", disk.index))
                            .num_columns(6)
                            .min_col_width(60.0)
                            .striped(true)
                            .show(ui, |ui| {
                                ui.strong("Partition");
                                ui.strong("Filesystem");
                                ui.strong("Size");
                                ui.strong("Free");
                                ui.strong("Mount");
                                ui.strong("Action");
                                ui.end_row();

                                for part in &disk.partitions {
                                    let selected = self.selected_partition == Some((disk.index, part.index));
                                    let name = format!("Part {}", part.index + 1);
                                    if selected {
                                        ui.strong(&name);
                                    } else {
                                        ui.label(&name);
                                    }
                                    let (r, g, b) = part.fs_type.color();
                                    ui.colored_label(Color32::from_rgb(r, g, b), part.fs_type.label());
                                    ui.label(format_size(part.size_bytes));
                                    ui.label(match part.free_bytes {
                                        Some(f) => format_size(f),
                                        None => "-".to_string(),
                                    });
                                    ui.label(match &part.mount_point {
                                        Some(mp) => mp.trim_end_matches('\\').to_string(),
                                        None => "(not mounted)".to_string(),
                                    });
                                    if let Some(mp) = &part.mount_point {
                                        let mp = mp.clone();
                                        if ui.button("Scan").clicked() {
                                            self.start_scan(PathBuf::from(&mp));
                                        }
                                    } else if let Some(guid) = &part.volume_guid_path {
                                        if part.fs_type.scannable() {
                                            let guid = guid.clone();
                                            if ui.button("Scan").clicked() {
                                                self.start_scan(PathBuf::from(&guid));
                                            }
                                        } else {
                                            ui.label("");
                                        }
                                    } else if part.fs_type.scannable() {
                                        ui.colored_label(Color32::GRAY, "Not mounted");
                                    } else {
                                        ui.label("");
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.add_space(8.0);
            }
        });
    }

    fn draw_treemap_tab(&mut self, ui: &mut egui::Ui) {        let available = ui.available_rect_before_wrap();
        if available.width() < 10.0 || available.height() < 10.0 {
            return;
        }

        let nav = self.nav_stack.clone();
        let filter = self.filter.clone();
        let tree = self.tree.as_ref().unwrap();
        let mut node = tree;
        for &idx in &nav {
            if idx < node.children.len() {
                node = &node.children[idx];
            }
        }

        self.hovered_info.clear();
        let mut rect_count = 0usize;
        let mut clicked_nav: Option<usize> = None;

        draw_treemap(
            ui,
            node,
            available,
            0,
            &filter,
            &mut self.hovered_info,
            &mut rect_count,
            &mut clicked_nav,
        );

        if let Some(child_idx) = clicked_nav {
            self.nav_stack.push(child_idx);
        }
    }

    fn draw_tree_view_tab(&mut self, ui: &mut egui::Ui) {
        let tree = match &self.tree {
            Some(t) => t,
            None => return,
        };

        let mut node = tree;
        for &idx in &self.nav_stack {
            if idx < node.children.len() {
                node = &node.children[idx];
            }
        }
        let total_size = node.size as f64;
        let current_fs_path = self.current_path_display();

        // Collect all visible rows (depth, path_key, name, full_path, size, files, dirs, is_dir)
        let mut rows: Vec<(usize, Vec<usize>, String, String, u64, u64, u64, bool)> = vec![];
        collect_tree_rows(node, &self.nav_stack, &current_fs_path, 0, &self.tree_view_expanded, &mut rows);

        // Header
        egui::Grid::new("tree_view_header")
            .num_columns(5)
            .min_col_width(60.0)
            .show(ui, |ui| {
                ui.strong("Name");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.strong("Size"); });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.strong("%"); });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.strong("Files"); });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| { ui.strong("Folders"); });
                ui.end_row();
            });
        ui.separator();

        let mut toggle_path: Option<Vec<usize>> = None;
        let mut pending_copy: Option<(String, bool)> = None;
        let mut confirm_delete: Option<(String, Vec<usize>)> = None;
        let mut pending_hex_open: Option<String> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("tree_view_grid")
                .num_columns(5)
                .min_col_width(60.0)
                .striped(true)
                .show(ui, |ui| {
                    for (depth, path_key, name, full_path, size, files, dirs, is_dir) in &rows {
                        let pct = if total_size > 0.0 { *size as f64 / total_size * 100.0 } else { 0.0 };
                        let expanded = self.tree_view_expanded.get(path_key).copied().unwrap_or(false);

                        // Name cell with indent + expand toggle + context menu
                        let name_resp = ui.horizontal(|ui| {
                            if *depth > 0 { ui.add_space(*depth as f32 * 14.0); }
                            if *is_dir {
                                let icon = if expanded { "▼" } else { "▶" };
                                ui.link(format!("{} {}", icon, name))
                            } else {
                                ui.label(name)
                            }
                        }).inner;

                        if name_resp.clicked() && *is_dir {
                            toggle_path = Some(path_key.clone());
                        }

                        let fp = full_path.clone();
                        let is_d = *is_dir;
                        let is_guid = is_volume_guid_path(&fp);
                        let pk = path_key.clone();
                        name_resp.context_menu(|ui| {
                            if !is_d {
                                if ui.button("Open (Hex View)").clicked() {
                                    pending_hex_open = Some(fp.clone());
                                    ui.close_menu();
                                }
                            }
                            if !is_guid {
                                if ui.button("Show in Explorer").clicked() {
                                    show_in_explorer(&fp, is_d);
                                    ui.close_menu();
                                }
                            }
                            if ui.button("Copy path").clicked() {
                                ui.ctx().copy_text(fp.clone());
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button("Copy to...").clicked() {
                                pending_copy = Some((fp.clone(), is_d));
                                ui.close_menu();
                            }
                            ui.separator();
                            let del_label = if is_guid { "Delete (Permanent)" } else { "Delete (Recycle Bin)" };
                            if ui.button(del_label).clicked() {
                                confirm_delete = Some((fp.clone(), pk.clone()));
                                ui.close_menu();
                            }
                        });

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format_size(*size));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("{:.1}%", pct));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("{}", files));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("{}", dirs));
                        });
                        ui.end_row();
                    }
                });
        });

        if let Some(path) = toggle_path {
            if self.tree_view_expanded.get(&path).copied().unwrap_or(false) {
                self.tree_view_expanded.remove(&path);
            } else {
                self.tree_view_expanded.insert(path, true);
            }
        }
        if pending_copy.is_some() { self.pending_copy = pending_copy; }
        if confirm_delete.is_some() { self.confirm_delete = confirm_delete; }
        if pending_hex_open.is_some() { self.pending_hex_open = pending_hex_open; }
    }

    fn draw_file_view_tab(&mut self, ui: &mut egui::Ui) {
        let tree = match &self.tree {
            Some(t) => t,
            None => return,
        };

        let mut node = tree;
        for &idx in &self.nav_stack {
            if idx < node.children.len() {
                node = &node.children[idx];
            }
        }
        let total_size = node.size as f64;

        // Rebuild cache only when nav changes (not on every mouse move)
        let cache_key = self.nav_stack.clone();
        if self.file_view_cache.as_ref().map(|(k, _)| k) != Some(&cache_key) {
            let mut ext_stats: HashMap<String, (u64, u64)> = HashMap::new();
            collect_ext_stats(node, &mut ext_stats);
            let mut sorted: Vec<(String, u64, u64)> = ext_stats
                .into_iter()
                .map(|(ext, (size, count))| (ext, size, count))
                .collect();
            apply_file_sort(&mut sorted, self.file_view_sort);
            self.file_view_cache = Some((cache_key, sorted));
        }

        let sorted = match &self.file_view_cache {
            Some((_, s)) => s.clone(),
            None => return,
        };

        let (sort_col, sort_asc) = self.file_view_sort;

        // Header with clickable sort columns
        let mut new_sort: Option<(u8, bool)> = None;
        egui::Grid::new("file_view_header")
            .num_columns(4)
            .min_col_width(80.0)
            .show(ui, |ui| {
                let col_label = |ui: &mut egui::Ui, col: u8, label: &str| {
                    let arrow = if sort_col == col { if sort_asc { " ▲" } else { " ▼" } } else { "" };
                    ui.strong(format!("{}{}", label, arrow))
                };
                if col_label(ui, 0, "Extension").clicked() {
                    new_sort = Some((0, if sort_col == 0 { !sort_asc } else { true }));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if col_label(ui, 1, "Size").clicked() {
                        new_sort = Some((1, if sort_col == 1 { !sort_asc } else { false }));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if col_label(ui, 2, "%").clicked() {
                        new_sort = Some((2, if sort_col == 2 { !sort_asc } else { false }));
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if col_label(ui, 3, "Files").clicked() {
                        new_sort = Some((3, if sort_col == 3 { !sort_asc } else { false }));
                    }
                });
                ui.end_row();
            });

        // Apply sort if column was clicked
        if let Some(new) = new_sort {
            self.file_view_sort = new;
            if let Some((_, ref mut s)) = self.file_view_cache {
                apply_file_sort(s, new);
            }
        }

        ui.separator();

        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("file_view_grid")
                .num_columns(4)
                .min_col_width(80.0)
                .striped(true)
                .show(ui, |ui| {
                    for (ext, size, count) in &sorted {
                        let pct = if total_size > 0.0 { *size as f64 / total_size * 100.0 } else { 0.0 };
                        ui.label(ext);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format_size(*size));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("{:.1}%", pct));
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(format!("{}", count));
                        });
                        ui.end_row();
                    }
                });
        });
    }
}

fn draw_treemap(
    ui: &mut egui::Ui,
    node: &FileNode,
    bounds: Rect,
    depth: usize,
    filter: &str,
    hovered_info: &mut String,
    rect_count: &mut usize,
    clicked_nav: &mut Option<usize>,
) {
    if *rect_count >= MAX_RECTS_PER_FRAME {
        return;
    }

    let children: Vec<(usize, &FileNode)> = if filter.is_empty() {
        node.children.iter().enumerate().collect()
    } else {
        node.children
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.name.to_lowercase().contains(&filter.to_lowercase())
                    || (c.is_dir && has_matching_child(c, filter))
            })
            .collect()
    };

    if children.is_empty() {
        return;
    }

    let items: Vec<(usize, u64)> = children
        .iter()
        .enumerate()
        .filter(|(_, (_, c))| c.size > 0)
        .map(|(local_i, (_, c))| (local_i, c.size))
        .collect();

    let layout = layout_squarified(&items, bounds, depth);

    for item in &layout {
        if *rect_count >= MAX_RECTS_PER_FRAME {
            return;
        }

        let (original_index, child) = children[item.index];
        let rect = item.rect;
        if rect.width() < 2.0 || rect.height() < 2.0 {
            continue;
        }

        let padded = Rect::from_min_max(
            egui::pos2(rect.min.x + PADDING, rect.min.y + PADDING),
            egui::pos2(rect.max.x - PADDING, rect.max.y - PADDING),
        );
        if padded.width() < 1.0 || padded.height() < 1.0 {
            continue;
        }

        *rect_count += 1;

        let bg_color = if child.is_dir {
            let (r, g, b) = DEPTH_COLORS[depth % DEPTH_COLORS.len()];
            Color32::from_rgb(r, g, b)
        } else {
            let hash = child.name.bytes().fold(0usize, |acc, b| acc.wrapping_add(b as usize));
            let (r, g, b) = FILE_COLORS[hash % FILE_COLORS.len()];
            Color32::from_rgb(r, g, b)
        };

        let border_color = Color32::from_rgb(60, 50, 40);
        let response = ui.allocate_rect(padded, Sense::click());

        let final_color = if response.hovered() {
            *hovered_info = format!("{} ({})", child.name, format_size(child.size));
            lighten(bg_color, 30)
        } else {
            bg_color
        };

        ui.painter().rect_filled(padded, CornerRadius::same(2), final_color);
        ui.painter().rect_stroke(
            padded,
            CornerRadius::same(2),
            Stroke::new(1.0, border_color),
            StrokeKind::Outside,
        );

        // Click to navigate — only at depth 0 (top-level children)
        if response.clicked() && child.is_dir && !child.children.is_empty() && depth == 0 {
            *clicked_nav = Some(original_index);
        }

        // Label
        if padded.width() > LABEL_MIN_WIDTH && padded.height() > LABEL_MIN_HEIGHT {
            let size_str = format_size(child.size);
            let label = if padded.width() > 120.0 {
                format!("{}  {}", child.name, size_str)
            } else if padded.height() > 32.0 {
                format!("{}\n{}", child.name, size_str)
            } else {
                child.name.clone()
            };

            let font = if depth == 0 && padded.width() > 100.0 {
                FontId::proportional(13.0)
            } else {
                FontId::proportional(11.0)
            };

            let pos = egui::pos2(padded.min.x + 4.0, padded.min.y + 2.0);

            // Shadow
            ui.painter().text(
                egui::pos2(pos.x + 1.0, pos.y + 1.0),
                egui::Align2::LEFT_TOP,
                &label,
                font.clone(),
                Color32::from_rgba_premultiplied(0, 0, 0, 180),
            );
            ui.painter().text(
                pos,
                egui::Align2::LEFT_TOP,
                &label,
                font,
                Color32::WHITE,
            );
        }

        // Recurse into directories
        if child.is_dir && depth < MAX_DEPTH && padded.width() > 60.0 && padded.height() > 40.0 {
            let inner = Rect::from_min_max(
                egui::pos2(padded.min.x + 2.0, padded.min.y + 16.0),
                egui::pos2(padded.max.x - 2.0, padded.max.y - 2.0),
            );
            if inner.width() > 20.0 && inner.height() > 20.0 {
                draw_treemap(ui, child, inner, depth + 1, filter, hovered_info, rect_count, clicked_nav);
            }
        }

        // Tooltip
        if response.hovered() {
            egui::show_tooltip_at_pointer(
                ui.ctx(),
                ui.layer_id(),
                egui::Id::new("treemap_tooltip"),
                |ui| {
                    ui.set_max_width(f32::INFINITY);
                    ui.label(format!("Name: {}", child.name));
                    ui.label(format!("Size: {}", format_size(child.size)));
                    if child.is_dir {
                        ui.label(format!("Items: {}", child.children.len()));
                    }
                },
            );
        }
    }
}

fn collect_tree_rows(
    node: &FileNode,
    base_path: &[usize],
    parent_fs_path: &str,
    depth: usize,
    expanded: &HashMap<Vec<usize>, bool>,
    rows: &mut Vec<(usize, Vec<usize>, String, String, u64, u64, u64, bool)>,
) {
    let mut sorted: Vec<(usize, &FileNode)> = node.children.iter().enumerate().collect();
    sorted.sort_by(|a, b| b.1.size.cmp(&a.1.size).then(a.1.name.cmp(&b.1.name)));
    for (idx, child) in sorted {
        let mut path_key = base_path.to_vec();
        path_key.push(idx);
        let sep = if parent_fs_path.ends_with('\\') || parent_fs_path.ends_with('/') { "" } else { "\\" };
        let child_fs_path = format!("{}{}{}", parent_fs_path, sep, child.name);
        let (files, dirs) = count_items(child);
        rows.push((depth, path_key.clone(), child.name.clone(), child_fs_path.clone(), child.size, files, dirs, child.is_dir));
        if child.is_dir && expanded.get(&path_key).copied().unwrap_or(false) {
            collect_tree_rows(child, &path_key, &child_fs_path, depth + 1, expanded, rows);
        }
    }
}

fn count_items(node: &FileNode) -> (u64, u64) {
    // returns (files, folders)
    let mut files = 0u64;
    let mut folders = 0u64;
    for c in &node.children {
        if c.is_dir {
            folders += 1;
            let (f, d) = count_items(c);
            files += f;
            folders += d;
        } else {
            files += 1;
        }
    }
    (files, folders)
}

fn collect_ext_stats(node: &FileNode, stats: &mut HashMap<String, (u64, u64)>) {
    for c in &node.children {
        if c.is_dir {
            collect_ext_stats(c, stats);
        } else {
            let ext = match c.name.rsplit_once('.') {
                Some((_, e)) => format!(".{}", e.to_lowercase()),
                None => "(no ext)".to_string(),
            };
            let entry = stats.entry(ext).or_insert((0, 0));
            entry.0 += c.size;
            entry.1 += 1;
        }
    }
}

fn apply_file_sort(sorted: &mut Vec<(String, u64, u64)>, sort: (u8, bool)) {
    let (col, asc) = sort;
    sorted.sort_by(|a, b| {
        let ord = match col {
            0 => a.0.cmp(&b.0),
            1 | 2 => a.1.cmp(&b.1),
            3 => a.2.cmp(&b.2),
            _ => std::cmp::Ordering::Equal,
        }
        .then(a.0.cmp(&b.0)); // stable tiebreaker
        if asc { ord } else { ord.reverse() }
    });
}

fn has_matching_child(node: &FileNode, filter: &str) -> bool {
    let filter_lower = filter.to_lowercase();
    node.children.iter().any(|c| {
        c.name.to_lowercase().contains(&filter_lower)
            || (c.is_dir && has_matching_child(c, filter))
    })
}

pub fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = 1024 * KB;
    const GB: u64 = 1024 * MB;
    const TB: u64 = 1024 * GB;

    if bytes >= TB {
        format!("{:.2} TB", bytes as f64 / TB as f64)
    } else if bytes >= GB {
        format!("{:.2} GB", bytes as f64 / GB as f64)
    } else if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}

fn truncate_path(path: &str, max_len: usize) -> String {
    if path.len() <= max_len {
        path.to_string()
    } else {
        format!("...{}", &path[path.len() - max_len + 3..])
    }
}

fn lighten(color: Color32, amount: u8) -> Color32 {
    Color32::from_rgb(
        color.r().saturating_add(amount),
        color.g().saturating_add(amount),
        color.b().saturating_add(amount),
    )
}

fn is_volume_guid_path(path: &str) -> bool {
    path.starts_with(r"\\?\Volume{") || path.starts_with("\\\\?\\Volume{")
}

/// Remove the node at path_key from the tree, returning its size so callers can update ancestors.
fn tree_remove_node(node: &mut FileNode, path_key: &[usize]) -> u64 {
    if path_key.len() == 1 {
        let idx = path_key[0];
        if idx < node.children.len() {
            let removed_size = node.children[idx].size;
            node.children.remove(idx);
            node.size = node.size.saturating_sub(removed_size);
            return removed_size;
        }
    } else if path_key.len() > 1 {
        let idx = path_key[0];
        if idx < node.children.len() {
            let removed = tree_remove_node(&mut node.children[idx], &path_key[1..]);
            node.size = node.size.saturating_sub(removed);
            return removed;
        }
    }
    0
}

fn show_in_explorer(path: &str, is_dir: bool) {
    #[cfg(windows)]
    if is_dir {
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    } else {
        let _ = std::process::Command::new("explorer")
            .arg(format!("/select,{}", path))
            .spawn();
    }
}

fn copy_item_with_progress(src: &str, dst: &str, is_dir: bool, progress: &AtomicU64) -> Result<(), String> {
    if is_dir {
        copy_dir_with_progress(std::path::Path::new(src), std::path::Path::new(dst), progress)
    } else {
        copy_file_chunked(std::path::Path::new(src), std::path::Path::new(dst), progress)
    }
}

fn copy_file_chunked(src: &std::path::Path, dst: &std::path::Path, progress: &AtomicU64) -> Result<(), String> {
    use std::io::{Read, Write};
    let mut reader = std::fs::File::open(src).map_err(|e| format!("{}: {}", src.display(), e))?;
    let mut writer = std::fs::File::create(dst).map_err(|e| format!("{}: {}", dst.display(), e))?;
    let mut buf = vec![0u8; 256 * 1024]; // 256KB chunks
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Read {}: {}", src.display(), e))?;
        if n == 0 { break; }
        writer.write_all(&buf[..n]).map_err(|e| format!("Write {}: {}", dst.display(), e))?;
        progress.fetch_add(n as u64, Ordering::Relaxed);
    }
    Ok(())
}

fn copy_dir_with_progress(src: &std::path::Path, dst: &std::path::Path, progress: &AtomicU64) -> Result<(), String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("mkdir {}: {}", dst.display(), e))?;
    let entries = std::fs::read_dir(src).map_err(|e| format!("readdir {}: {}", src.display(), e))?;
    for entry in entries {
        let entry = entry.map_err(|e| e.to_string())?;
        let dst_path = dst.join(entry.file_name());
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            copy_dir_with_progress(&entry.path(), &dst_path, progress)?;
        } else {
            copy_file_chunked(&entry.path(), &dst_path, progress)?;
        }
    }
    Ok(())
}

fn dir_total_size(path: &std::path::Path) -> u64 {
    let mut total = 0u64;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                total += dir_total_size(&entry.path());
            } else {
                total += entry.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    total
}
