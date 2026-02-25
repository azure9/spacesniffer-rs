//! Ultra-fast NTFS scanner using MFT (Master File Table) enumeration.
//! Uses USN journal for structure, then parallel directory walks for sizes.
//! Requires administrator privileges for MFT access.

#[cfg(windows)]
use std::collections::HashMap;
#[cfg(windows)]
use std::path::PathBuf;
#[cfg(windows)]
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
#[cfg(windows)]
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use crate::scanner::{FileNode, ScanProgress};

#[cfg(windows)]
use windows::Win32::Foundation::HANDLE;
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
#[cfg(windows)]
use windows::Win32::System::Ioctl::{FSCTL_ENUM_USN_DATA, USN_RECORD_V2};
#[cfg(windows)]
use windows::Win32::System::IO::DeviceIoControl;

#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct MftEnumData {
    start_file_reference_number: u64,
    low_usn: i64,
    high_usn: i64,
}

#[cfg(windows)]
struct MftEntry {
    file_reference: u64,
    parent_reference: u64,
    name: String,
    is_dir: bool,
}

#[cfg(windows)]
pub fn try_mft_scan(
    drive_letter: char,
    progress: Arc<Mutex<ScanProgress>>,
    cancel: Arc<AtomicBool>,
) -> Option<FileNode> {
    let volume_path = format!("\\\\.\\{}:", drive_letter);
    let root_path = format!("{}:\\", drive_letter);
    let display_name = root_path.clone();
    try_mft_scan_volume(&volume_path, &root_path, &display_name, progress, cancel)
}

/// Scan any NTFS volume by its device path.
pub fn try_mft_scan_volume(
    volume_device: &str,
    root_path: &str,
    display_name: &str,
    progress: Arc<Mutex<ScanProgress>>,
    cancel: Arc<AtomicBool>,
) -> Option<FileNode> {
    let volume_path_w: Vec<u16> = volume_device
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let handle = unsafe {
        CreateFileW(
            windows::core::PCWSTR(volume_path_w.as_ptr()),
            windows::Win32::Storage::FileSystem::FILE_READ_DATA.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            Some(HANDLE::default()),
        )
        .ok()?
    };

    // Step 1: Enumerate all files via USN journal (fast - gets structure + parent refs)
    if let Ok(mut prog) = progress.lock() {
        prog.current_path = "MFT: Enumerating file entries...".to_string();
    }

    let mut entries: Vec<MftEntry> = Vec::with_capacity(500_000);
    let mut enum_data = MftEnumData::default();
    enum_data.high_usn = i64::MAX;
    let mut buffer = vec![0u8; 128 * 1024];
    let mut dir_count = 0usize;
    let mut file_count = 0usize;

    loop {
        if cancel.load(Ordering::Relaxed) {
            unsafe { windows::Win32::Foundation::CloseHandle(handle).ok() };
            return None;
        }
        let mut bytes_returned: u32 = 0;
        let success = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_ENUM_USN_DATA,
                Some(&enum_data as *const _ as *const std::ffi::c_void),
                std::mem::size_of::<MftEnumData>() as u32,
                Some(buffer.as_mut_ptr() as *mut std::ffi::c_void),
                buffer.len() as u32,
                Some(&mut bytes_returned),
                None,
            )
        };

        if success.is_err() || bytes_returned <= 8 {
            break;
        }

        let next_usn = unsafe { *(buffer.as_ptr() as *const u64) };
        enum_data.start_file_reference_number = next_usn;

        let mut offset = 8usize;
        while offset + std::mem::size_of::<USN_RECORD_V2>() <= bytes_returned as usize {
            let record =
                unsafe { &*(buffer.as_ptr().add(offset) as *const USN_RECORD_V2) };
            let record_len = record.RecordLength as usize;
            if record_len == 0 {
                break;
            }

            let name_offset = record.FileNameOffset as usize;
            let name_length = record.FileNameLength as usize;

            if offset + name_offset + name_length <= bytes_returned as usize {
                let name_ptr =
                    unsafe { buffer.as_ptr().add(offset + name_offset) as *const u16 };
                let name_slice =
                    unsafe { std::slice::from_raw_parts(name_ptr, name_length / 2) };
                let name = String::from_utf16_lossy(name_slice);

                let file_ref =
                    record.FileReferenceNumber as u64 & 0x0000_FFFF_FFFF_FFFF;
                let parent_ref =
                    record.ParentFileReferenceNumber as u64 & 0x0000_FFFF_FFFF_FFFF;
                let is_dir = (record.FileAttributes & 0x10) != 0;

                if is_dir { dir_count += 1; } else { file_count += 1; }

                entries.push(MftEntry {
                    file_reference: file_ref,
                    parent_reference: parent_ref,
                    name,
                    is_dir,
                });

                if entries.len() % 100000 == 0 {
                    if let Ok(mut prog) = progress.lock() {
                        prog.files_scanned = file_count;
                        prog.dirs_scanned = dir_count;
                        prog.current_path =
                            format!("MFT: {} entries enumerated", entries.len());
                    }
                }
            }

            offset += record_len;
        }
    }

    unsafe { windows::Win32::Foundation::CloseHandle(handle).ok() };

    if entries.is_empty() {
        return None;
    }

    if let Ok(mut prog) = progress.lock() {
        prog.files_scanned = file_count;
        prog.dirs_scanned = dir_count;
        prog.current_path = format!(
            "MFT: {} entries found. Building tree...",
            entries.len()
        );
    }

    // Step 2: Build tree structure from MFT entries (no sizes yet)
    let mut children_map: HashMap<u64, Vec<usize>> = HashMap::with_capacity(dir_count);
    for (i, entry) in entries.iter().enumerate() {
        children_map
            .entry(entry.parent_reference)
            .or_default()
            .push(i);
    }

    // Also build a ref->name map for path reconstruction
    let mut ref_to_idx: HashMap<u64, usize> = HashMap::with_capacity(entries.len());
    for (i, entry) in entries.iter().enumerate() {
        ref_to_idx.insert(entry.file_reference, i);
    }

    let mut root = FileNode::new_dir(display_name.to_string());
    let root_ref = 5u64;
    build_tree_from_mft(&entries, &children_map, root_ref, &mut root);

    // Step 3: Fill in file sizes using parallel directory walks
    if let Ok(mut prog) = progress.lock() {
        prog.current_path = "Reading file sizes (parallel)...".to_string();
    }

    let dirs_done = Arc::new(AtomicUsize::new(0));
    let total_size = Arc::new(AtomicU64::new(0));
    fill_sizes_parallel(
        &mut root,
        &PathBuf::from(root_path),
        &progress,
        &dirs_done,
        &total_size,
        dir_count,
        &cancel,
    );

    if cancel.load(Ordering::Relaxed) { return None; }
    root.compute_size();
    root.sort_by_size();

    if let Ok(mut prog) = progress.lock() {
        prog.done = true;
        prog.total_size = root.size;
    }

    Some(root)
}

/// Recursively fill file sizes by walking directories.
/// For top-level dirs, we spawn threads for parallelism.
#[cfg(windows)]
fn fill_sizes_parallel(
    node: &mut FileNode,
    path: &PathBuf,
    progress: &Arc<Mutex<ScanProgress>>,
    dirs_done: &Arc<AtomicUsize>,
    total_size: &Arc<AtomicU64>,
    total_dirs: usize,
    cancel: &Arc<AtomicBool>,
) {
    if !node.is_dir || cancel.load(Ordering::Relaxed) {
        return;
    }

    // Read this directory to get file sizes
    if let Ok(rd) = std::fs::read_dir(path) {
        // Build a name->size map from the actual directory listing
        let mut size_map: HashMap<String, u64> = HashMap::new();
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Ok(meta) = entry.metadata() {
                if !meta.is_dir() {
                    size_map.insert(name, meta.len());
                }
            }
        }

        // Apply sizes to our tree nodes
        for child in &mut node.children {
            if !child.is_dir {
                if let Some(&size) = size_map.get(&child.name) {
                    child.size = size;
                    total_size.fetch_add(size, Ordering::Relaxed);
                }
            }
        }
    }

    let done = dirs_done.fetch_add(1, Ordering::Relaxed);
    if done % 5000 == 0 {
        if let Ok(mut prog) = progress.lock() {
            prog.current_path = format!(
                "Reading sizes: {}/{} dirs, {} so far",
                done,
                total_dirs,
                crate::app::format_size(total_size.load(Ordering::Relaxed))
            );
            prog.total_size = total_size.load(Ordering::Relaxed);
        }
    }

    // Recurse into child directories
    for child in &mut node.children {
        if child.is_dir {
            let child_path = path.join(&child.name);
            fill_sizes_parallel(child, &child_path, progress, dirs_done, total_size, total_dirs, cancel);
        }
    }
}

#[cfg(windows)]
fn build_tree_from_mft(
    entries: &[MftEntry],
    children_map: &HashMap<u64, Vec<usize>>,
    parent_ref: u64,
    parent_node: &mut FileNode,
) {
    if let Some(child_indices) = children_map.get(&parent_ref) {
        parent_node.children.reserve(child_indices.len());
        for &idx in child_indices {
            let entry = &entries[idx];
            if entry.is_dir {
                let mut child = FileNode::new_dir(entry.name.clone());
                build_tree_from_mft(entries, children_map, entry.file_reference, &mut child);
                parent_node.children.push(child);
            } else {
                parent_node.children.push(FileNode::new_file(entry.name.clone(), 0));
            }
        }
    }
}

#[cfg(not(windows))]
pub fn try_mft_scan(
    _drive_letter: char,
    _progress: std::sync::Arc<std::sync::Mutex<crate::scanner::ScanProgress>>,
    _cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<crate::scanner::FileNode> {
    None
}

#[cfg(not(windows))]
pub fn try_mft_scan_volume(
    _volume_device: &str,
    _root_path: &str,
    _display_name: &str,
    _progress: std::sync::Arc<std::sync::Mutex<crate::scanner::ScanProgress>>,
    _cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<crate::scanner::FileNode> {
    None
}
