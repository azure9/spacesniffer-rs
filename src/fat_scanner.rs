//! FAT16/FAT32/exFAT scanner for unmounted volumes.
//! Reads filesystem structures directly from physical disk.

#[cfg(windows)]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(windows)]
use std::sync::{Arc, Mutex};

#[cfg(windows)]
use crate::scanner::{FileNode, ScanProgress};

#[cfg(windows)]
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
#[cfg(windows)]
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    ReadFile,
};
#[cfg(windows)]
use windows::core::PCWSTR;

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq)]
enum FatType {
    Fat16,
    Fat32,
    ExFat,
}

#[cfg(windows)]
#[derive(Debug)]
struct FatBootSector {
    bytes_per_sector: u16,
    sectors_per_cluster: u8,
    reserved_sectors: u16,
    num_fats: u8,
    root_entries: u16,        // FAT16 only
    total_sectors: u32,
    sectors_per_fat: u32,
    root_cluster: u32,        // FAT32 only
    fat_type: FatType,
}

#[cfg(windows)]
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
unsafe fn read_bytes_at(handle: HANDLE, offset: u64, buf: &mut [u8]) -> bool {
    use windows::Win32::System::IO::OVERLAPPED;
    let mut overlapped: OVERLAPPED = std::mem::zeroed();
    overlapped.Anonymous.Anonymous.Offset = offset as u32;
    overlapped.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let mut bytes_read = 0u32;
    let ok = ReadFile(
        handle,
        Some(buf),
        Some(&mut bytes_read),
        Some(&mut overlapped),
    );
    ok.is_ok() && bytes_read as usize == buf.len()
}

#[cfg(windows)]
fn parse_boot_sector(sector: &[u8], partition_offset: u64) -> Option<FatBootSector> {
    if sector.len() < 512 {
        return None;
    }

    // Check for exFAT signature
    if &sector[3..11] == b"EXFAT   " {
        return parse_exfat_boot(sector);
    }

    // Parse common FAT fields
    let bytes_per_sector = u16::from_le_bytes([sector[0x0B], sector[0x0C]]);
    let sectors_per_cluster = sector[0x0D];
    let reserved_sectors = u16::from_le_bytes([sector[0x0E], sector[0x0F]]);
    let num_fats = sector[0x10];
    let root_entries = u16::from_le_bytes([sector[0x11], sector[0x12]]);
    let total_sectors_16 = u16::from_le_bytes([sector[0x13], sector[0x14]]);
    let sectors_per_fat_16 = u16::from_le_bytes([sector[0x16], sector[0x17]]);
    let total_sectors_32 = u32::from_le_bytes([sector[0x20], sector[0x21], sector[0x22], sector[0x23]]);

    let total_sectors = if total_sectors_16 != 0 {
        total_sectors_16 as u32
    } else {
        total_sectors_32
    };

    // Determine FAT type
    if sectors_per_fat_16 == 0 {
        // FAT32
        let sectors_per_fat = u32::from_le_bytes([sector[0x24], sector[0x25], sector[0x26], sector[0x27]]);
        let root_cluster = u32::from_le_bytes([sector[0x2C], sector[0x2D], sector[0x2E], sector[0x2F]]);

        Some(FatBootSector {
            bytes_per_sector,
            sectors_per_cluster,
            reserved_sectors,
            num_fats,
            root_entries: 0,
            total_sectors,
            sectors_per_fat,
            root_cluster,
            fat_type: FatType::Fat32,
        })
    } else {
        // FAT16
        Some(FatBootSector {
            bytes_per_sector,
            sectors_per_cluster,
            reserved_sectors,
            num_fats,
            root_entries,
            total_sectors,
            sectors_per_fat: sectors_per_fat_16 as u32,
            root_cluster: 0,
            fat_type: FatType::Fat16,
        })
    }
}

#[cfg(windows)]
fn parse_exfat_boot(sector: &[u8]) -> Option<FatBootSector> {
    if sector.len() < 512 {
        return None;
    }

    let bytes_per_sector_shift = sector[0x6C];
    let sectors_per_cluster_shift = sector[0x6D];
    let bytes_per_sector = 1u16 << bytes_per_sector_shift;
    let sectors_per_cluster = 1u8 << sectors_per_cluster_shift;

    let fat_offset = u32::from_le_bytes([sector[0x50], sector[0x51], sector[0x52], sector[0x53]]);
    let fat_length = u32::from_le_bytes([sector[0x54], sector[0x55], sector[0x56], sector[0x57]]);
    let cluster_heap_offset = u32::from_le_bytes([sector[0x58], sector[0x59], sector[0x5A], sector[0x5B]]);
    let root_cluster = u32::from_le_bytes([sector[0x60], sector[0x61], sector[0x62], sector[0x63]]);

    Some(FatBootSector {
        bytes_per_sector,
        sectors_per_cluster,
        reserved_sectors: fat_offset as u16,
        num_fats: 1,
        root_entries: 0,
        total_sectors: 0,
        sectors_per_fat: fat_length,
        root_cluster,
        fat_type: FatType::ExFat,
    })
}

#[cfg(windows)]
struct FatReader {
    handle: HANDLE,
    partition_offset: u64,
    boot: FatBootSector,
    fat_cache: Vec<u8>,
    cluster_size: u64,
    data_start_sector: u64,
}

#[cfg(windows)]
impl FatReader {
    fn new(handle: HANDLE, partition_offset: u64, boot: FatBootSector) -> Option<Self> {
        let cluster_size = boot.bytes_per_sector as u64 * boot.sectors_per_cluster as u64;

        // Calculate data area start
        let fat_size = boot.sectors_per_fat as u64 * boot.num_fats as u64;
        let root_dir_sectors = if boot.fat_type == FatType::Fat16 {
            ((boot.root_entries as u64 * 32) + (boot.bytes_per_sector as u64 - 1)) / boot.bytes_per_sector as u64
        } else {
            0
        };
        let data_start_sector = boot.reserved_sectors as u64 + fat_size + root_dir_sectors;

        // Read first FAT into cache
        let fat_size_bytes = (boot.sectors_per_fat as u64 * boot.bytes_per_sector as u64) as usize;
        let mut fat_cache = vec![0u8; fat_size_bytes];
        let fat_offset = partition_offset + (boot.reserved_sectors as u64 * boot.bytes_per_sector as u64);

        unsafe {
            if !read_bytes_at(handle, fat_offset, &mut fat_cache) {
                return None;
            }
        }

        Some(Self {
            handle,
            partition_offset,
            boot,
            fat_cache,
            cluster_size,
            data_start_sector,
        })
    }

    fn get_next_cluster(&self, cluster: u32) -> Option<u32> {
        match self.boot.fat_type {
            FatType::Fat16 => {
                let offset = (cluster as usize) * 2;
                if offset + 2 > self.fat_cache.len() {
                    return None;
                }
                let entry = u16::from_le_bytes([self.fat_cache[offset], self.fat_cache[offset + 1]]);
                if entry >= 0xFFF8 {
                    None // End of chain
                } else if entry == 0 || entry == 1 {
                    None // Invalid
                } else {
                    Some(entry as u32)
                }
            }
            FatType::Fat32 | FatType::ExFat => {
                let offset = (cluster as usize) * 4;
                if offset + 4 > self.fat_cache.len() {
                    return None;
                }
                let entry = u32::from_le_bytes([
                    self.fat_cache[offset],
                    self.fat_cache[offset + 1],
                    self.fat_cache[offset + 2],
                    self.fat_cache[offset + 3],
                ]) & 0x0FFFFFFF;
                if entry >= 0x0FFFFFF8 {
                    None // End of chain
                } else if entry == 0 || entry == 1 {
                    None // Invalid
                } else {
                    Some(entry)
                }
            }
        }
    }

    fn cluster_to_offset(&self, cluster: u32) -> u64 {
        let cluster_offset = if self.boot.fat_type == FatType::Fat16 {
            cluster as u64
        } else {
            (cluster - 2) as u64
        };
        self.partition_offset
            + (self.data_start_sector * self.boot.bytes_per_sector as u64)
            + (cluster_offset * self.cluster_size)
    }

    fn read_cluster(&self, cluster: u32) -> Option<Vec<u8>> {
        let offset = self.cluster_to_offset(cluster);
        let mut buf = vec![0u8; self.cluster_size as usize];
        unsafe {
            if read_bytes_at(self.handle, offset, &mut buf) {
                Some(buf)
            } else {
                None
            }
        }
    }
}

#[cfg(windows)]
#[derive(Debug)]
struct DirEntry {
    name: String,
    is_dir: bool,
    size: u64,
    first_cluster: u32,
}

#[cfg(windows)]
fn parse_directory_entries(data: &[u8], fat_type: FatType) -> Vec<DirEntry> {
    let mut entries = Vec::new();
    let mut lfn_parts: Vec<String> = Vec::new();

    let mut i = 0;
    while i + 32 <= data.len() {
        let entry = &data[i..i + 32];

        // Check for end of directory
        if entry[0] == 0x00 {
            break;
        }

        // Skip deleted entries
        if entry[0] == 0xE5 {
            i += 32;
            continue;
        }

        let attr = entry[0x0B];

        // Long filename entry
        if attr == 0x0F {
            let seq = entry[0] & 0x1F;
            let is_last = (entry[0] & 0x40) != 0;

            if is_last {
                lfn_parts.clear();
            }

            // Extract Unicode characters from LFN entry
            let mut name_part = String::new();
            for &offset in &[1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30] {
                if i + offset + 1 < data.len() {
                    let c = u16::from_le_bytes([entry[offset], entry[offset + 1]]);
                    if c != 0 && c != 0xFFFF {
                        if let Some(ch) = char::from_u32(c as u32) {
                            name_part.push(ch);
                        }
                    }
                }
            }

            lfn_parts.push(name_part);
            i += 32;
            continue;
        }

        // Skip volume label and special entries
        if attr & 0x08 != 0 {
            i += 32;
            continue;
        }

        // Regular directory entry
        let is_dir = attr & 0x10 != 0;
        let first_cluster_low = u16::from_le_bytes([entry[0x1A], entry[0x1B]]) as u32;
        let first_cluster_high = u16::from_le_bytes([entry[0x14], entry[0x15]]) as u32;
        let first_cluster = (first_cluster_high << 16) | first_cluster_low;
        let size = u32::from_le_bytes([entry[0x1C], entry[0x1D], entry[0x1E], entry[0x1F]]) as u64;

        // Get filename
        let name = if !lfn_parts.is_empty() {
            lfn_parts.reverse();
            let long_name = lfn_parts.join("");
            lfn_parts.clear();
            long_name
        } else {
            // Parse 8.3 short name
            let name_part = String::from_utf8_lossy(&entry[0..8]).trim().to_string();
            let ext_part = String::from_utf8_lossy(&entry[8..11]).trim().to_string();
            if ext_part.is_empty() {
                name_part
            } else {
                format!("{}.{}", name_part, ext_part)
            }
        };

        if !name.is_empty() && name != "." && name != ".." {
            entries.push(DirEntry {
                name,
                is_dir,
                size,
                first_cluster,
            });
        }

        i += 32;
    }

    entries
}

#[cfg(windows)]
fn scan_directory(
    reader: &FatReader,
    cluster: u32,
    node: &mut FileNode,
    progress: &Arc<Mutex<ScanProgress>>,
    cancel: &Arc<AtomicBool>,
    dirs_scanned: &Arc<AtomicUsize>,
    files_scanned: &Arc<AtomicUsize>,
) {
    if cancel.load(Ordering::Relaxed) {
        return;
    }

    // Read all clusters in the directory chain
    let mut dir_data = Vec::new();
    let mut current_cluster = cluster;

    loop {
        if let Some(cluster_data) = reader.read_cluster(current_cluster) {
            dir_data.extend_from_slice(&cluster_data);
        } else {
            break;
        }

        if let Some(next) = reader.get_next_cluster(current_cluster) {
            current_cluster = next;
        } else {
            break;
        }
    }

    // Parse directory entries
    let entries = parse_directory_entries(&dir_data, reader.boot.fat_type);

    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return;
        }

        if entry.is_dir {
            let mut child = FileNode::new_dir(entry.name);
            dirs_scanned.fetch_add(1, Ordering::Relaxed);

            if entry.first_cluster >= 2 {
                scan_directory(
                    reader,
                    entry.first_cluster,
                    &mut child,
                    progress,
                    cancel,
                    dirs_scanned,
                    files_scanned,
                );
            }

            node.children.push(child);
        } else {
            files_scanned.fetch_add(1, Ordering::Relaxed);
            node.children.push(FileNode::new_file(entry.name, entry.size));
        }

        // Update progress periodically
        let total = files_scanned.load(Ordering::Relaxed) + dirs_scanned.load(Ordering::Relaxed);
        if total % 1000 == 0 {
            if let Ok(mut prog) = progress.lock() {
                prog.files_scanned = files_scanned.load(Ordering::Relaxed);
                prog.dirs_scanned = dirs_scanned.load(Ordering::Relaxed);
                prog.current_path = format!("FAT: {} files, {} dirs", prog.files_scanned, prog.dirs_scanned);
            }
        }
    }
}

#[cfg(windows)]
fn scan_fat16_root(
    reader: &FatReader,
    node: &mut FileNode,
    progress: &Arc<Mutex<ScanProgress>>,
    cancel: &Arc<AtomicBool>,
    files_scanned: &Arc<AtomicUsize>,
) {
    // FAT16 root directory is at a fixed location
    let root_dir_sectors = ((reader.boot.root_entries as u64 * 32) + (reader.boot.bytes_per_sector as u64 - 1))
        / reader.boot.bytes_per_sector as u64;
    let root_offset = reader.partition_offset
        + (reader.boot.reserved_sectors as u64 * reader.boot.bytes_per_sector as u64)
        + (reader.boot.sectors_per_fat as u64 * reader.boot.num_fats as u64 * reader.boot.bytes_per_sector as u64);

    let root_size = (root_dir_sectors * reader.boot.bytes_per_sector as u64) as usize;
    let mut root_data = vec![0u8; root_size];

    unsafe {
        if !read_bytes_at(reader.handle, root_offset, &mut root_data) {
            return;
        }
    }

    let entries = parse_directory_entries(&root_data, reader.boot.fat_type);

    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            return;
        }

        if entry.is_dir {
            let mut child = FileNode::new_dir(entry.name);
            if entry.first_cluster >= 2 {
                let dirs_scanned = Arc::new(AtomicUsize::new(0));
                scan_directory(
                    reader,
                    entry.first_cluster,
                    &mut child,
                    progress,
                    cancel,
                    &dirs_scanned,
                    files_scanned,
                );
            }
            node.children.push(child);
        } else {
            files_scanned.fetch_add(1, Ordering::Relaxed);
            node.children.push(FileNode::new_file(entry.name, entry.size));
        }
    }
}

/// Try to scan a FAT volume by drive letter (e.g., 'D')
#[cfg(windows)]
pub fn try_fat_scan(
    drive_letter: char,
    progress: Arc<Mutex<ScanProgress>>,
    cancel: Arc<AtomicBool>,
) -> Option<FileNode> {
    let volume_path = format!("\\\\.\\{}:", drive_letter);
    let display_name = format!("{}:\\", drive_letter);
    try_fat_scan_volume(&volume_path, &display_name, 0, progress, cancel)
}

/// Scan a FAT volume by device path with partition offset
#[cfg(windows)]
pub fn try_fat_scan_volume(
    volume_device: &str,
    display_name: &str,
    partition_offset: u64,
    progress: Arc<Mutex<ScanProgress>>,
    cancel: Arc<AtomicBool>,
) -> Option<FileNode> {
    if let Ok(mut prog) = progress.lock() {
        prog.current_path = format!("FAT: Opening {}...", display_name);
    }

    let volume_path_w = to_wide(volume_device);

    let handle = unsafe {
        CreateFileW(
            PCWSTR(volume_path_w.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?
    };

    // Read boot sector
    let mut boot_sector = vec![0u8; 512];
    unsafe {
        if !read_bytes_at(handle, partition_offset, &mut boot_sector) {
            let _ = CloseHandle(handle);
            return None;
        }
    }

    // Parse boot sector
    let boot = parse_boot_sector(&boot_sector, partition_offset)?;

    if let Ok(mut prog) = progress.lock() {
        prog.current_path = format!(
            "FAT: Detected {:?}, scanning...",
            boot.fat_type
        );
    }

    // Create FAT reader
    let reader = FatReader::new(handle, partition_offset, boot)?;

    // Build file tree
    let mut root = FileNode::new_dir(display_name.to_string());
    let files_scanned = Arc::new(AtomicUsize::new(0));
    let dirs_scanned = Arc::new(AtomicUsize::new(0));

    if reader.boot.fat_type == FatType::Fat16 {
        scan_fat16_root(&reader, &mut root, &progress, &cancel, &files_scanned);
    } else {
        scan_directory(
            &reader,
            reader.boot.root_cluster,
            &mut root,
            &progress,
            &cancel,
            &dirs_scanned,
            &files_scanned,
        );
    }

    unsafe {
        let _ = CloseHandle(handle);
    }

    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    root.compute_size();
    root.sort_by_size();

    if let Ok(mut prog) = progress.lock() {
        prog.done = true;
        prog.total_size = root.size;
        prog.files_scanned = files_scanned.load(Ordering::Relaxed);
        prog.dirs_scanned = dirs_scanned.load(Ordering::Relaxed);
        prog.current_path = "FAT scan complete".to_string();
    }

    Some(root)
}

// Non-Windows stubs
#[cfg(not(windows))]
pub fn try_fat_scan(
    _drive_letter: char,
    _progress: std::sync::Arc<std::sync::Mutex<crate::scanner::ScanProgress>>,
    _cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<crate::scanner::FileNode> {
    None
}

#[cfg(not(windows))]
pub fn try_fat_scan_volume(
    _volume_device: &str,
    _display_name: &str,
    _partition_offset: u64,
    _progress: std::sync::Arc<std::sync::Mutex<crate::scanner::ScanProgress>>,
    _cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Option<crate::scanner::FileNode> {
    None
}






