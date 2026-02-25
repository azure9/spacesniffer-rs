use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug)]
pub struct FileNode {
    pub name: String,
    pub size: u64,
    pub is_dir: bool,
    pub children: Vec<FileNode>,
}

impl FileNode {
    pub fn new_file(name: String, size: u64) -> Self {
        Self { name, size, is_dir: false, children: vec![] }
    }

    pub fn new_dir(name: String) -> Self {
        Self { name, size: 0, is_dir: true, children: vec![] }
    }

    pub fn compute_size(&mut self) {
        if self.is_dir {
            for child in &mut self.children {
                child.compute_size();
            }
            self.size = self.children.iter().map(|c| c.size).sum();
        }
    }

    pub fn sort_by_size(&mut self) {
        self.children.sort_by(|a, b| b.size.cmp(&a.size));
        for child in &mut self.children {
            if child.is_dir {
                child.sort_by_size();
            }
        }
    }
}

#[derive(Clone)]
pub struct ScanProgress {
    pub files_scanned: usize,
    pub dirs_scanned: usize,
    pub total_size: u64,
    pub current_path: String,
    pub done: bool,
}

impl Default for ScanProgress {
    fn default() -> Self {
        Self {
            files_scanned: 0,
            dirs_scanned: 0,
            total_size: 0,
            current_path: String::new(),
            done: false,
        }
    }
}

pub fn scan_directory(
    root: &Path,
    progress: Arc<Mutex<ScanProgress>>,
    result: Arc<Mutex<Option<FileNode>>>,
    cancel: Arc<AtomicBool>,
) {
    let root = root.to_path_buf();
    thread::spawn(move || {
        // Try MFT-based fast scan for drive roots on Windows
        let mft_result = try_mft_for_path(&root, &progress, &cancel);

        if cancel.load(Ordering::Relaxed) { return; }

        if let Some(root_node) = mft_result {
            if let Ok(mut prog) = progress.lock() {
                prog.done = true;
                prog.total_size = root_node.size;
                prog.current_path = "MFT scan complete".to_string();
            }
            if let Ok(mut res) = result.lock() {
                *res = Some(root_node);
            }
            return;
        }

        // Fallback: regular recursive scan
        let root_name = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| root.to_string_lossy().to_string());

        let mut root_node = FileNode::new_dir(root_name);
        scan_recursive(&root, &mut root_node, &progress, &cancel);
        if cancel.load(Ordering::Relaxed) { return; }
        root_node.compute_size();
        root_node.sort_by_size();

        if let Ok(mut prog) = progress.lock() {
            prog.done = true;
            prog.total_size = root_node.size;
        }
        if let Ok(mut res) = result.lock() {
            *res = Some(root_node);
        }
    });
}

fn try_mft_for_path(root: &Path, progress: &Arc<Mutex<ScanProgress>>, cancel: &Arc<AtomicBool>) -> Option<FileNode> {
    let path_str = root.to_string_lossy();

    // Standard drive letter: C:\
    if path_str.len() >= 2 && path_str.as_bytes()[1] == b':' {
        let drive_letter = path_str.chars().next()?;
        if drive_letter.is_ascii_alphabetic() {
            if let Ok(mut prog) = progress.lock() {
                prog.current_path = format!("Attempting fast scan on {}:\\...", drive_letter);
            }

            // Try MFT scan first (for NTFS)
            if let Some(result) = crate::mft_scanner::try_mft_scan(drive_letter, progress.clone(), cancel.clone()) {
                return Some(result);
            }

            // Try FAT scan (for FAT16/FAT32/exFAT)
            if let Some(result) = crate::fat_scanner::try_fat_scan(drive_letter, progress.clone(), cancel.clone()) {
                return Some(result);
            }
        }
    }

    // Volume GUID path: \\?\Volume{GUID}\ or \\?\Volume{GUID}
    #[cfg(windows)]
    if path_str.starts_with("\\\\?\\Volume{") || path_str.starts_with(r"\\?\\Volume{") {
        let guid_with_slash = if path_str.ends_with('\\') {
            path_str.to_string()
        } else {
            format!("{}\\", path_str)
        };
        let device_path = guid_with_slash.trim_end_matches('\\').to_string();
        let display = guid_with_slash.clone();
        if let Ok(mut prog) = progress.lock() {
            prog.current_path = format!("Fast scan on {}...", &display);
        }

        // Try MFT scan first
        if let Some(result) = crate::mft_scanner::try_mft_scan_volume(
            &device_path,
            &guid_with_slash,
            &display,
            progress.clone(),
            cancel.clone(),
        ) {
            return Some(result);
        }

        // Try FAT scan
        if let Some(result) = crate::fat_scanner::try_fat_scan_volume(
            &device_path,
            &display,
            0,
            progress.clone(),
            cancel.clone(),
        ) {
            return Some(result);
        }
    }

    None
}

fn scan_recursive(path: &Path, node: &mut FileNode, progress: &Arc<Mutex<ScanProgress>>, cancel: &Arc<AtomicBool>) {
    if cancel.load(Ordering::Relaxed) { return; }
    let entries = match std::fs::read_dir(path) {
        Ok(e) => e,
        Err(_) => return,
    };

    for entry in entries.flatten() {
        if cancel.load(Ordering::Relaxed) { return; }
        let entry_path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();

        if entry_path.is_dir() {
            if let Ok(mut prog) = progress.lock() {
                prog.dirs_scanned += 1;
                prog.current_path = entry_path.to_string_lossy().to_string();
            }
            let mut child = FileNode::new_dir(name);
            scan_recursive(&entry_path, &mut child, progress, cancel);
            node.children.push(child);
        } else {
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            if let Ok(mut prog) = progress.lock() {
                prog.files_scanned += 1;
                prog.total_size += size;
            }
            node.children.push(FileNode::new_file(name, size));
        }
    }
}
