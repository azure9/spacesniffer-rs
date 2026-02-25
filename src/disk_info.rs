/// Physical disk and partition enumeration for Windows.
/// Detects NTFS, ext2/3/4, FAT32, FAT16 by reading boot sectors directly.

#[derive(Debug, Clone, PartialEq)]
pub enum FsType {
    Ntfs,
    Ext2,
    Ext3,
    Ext4,
    Fat32,
    Fat16,
    ExFat,
    Efi,
    Msr,
    Unknown,
    Unallocated,
}

impl FsType {
    pub fn label(&self) -> &'static str {
        match self {
            FsType::Ntfs => "NTFS",
            FsType::Ext2 => "ext2",
            FsType::Ext3 => "ext3",
            FsType::Ext4 => "ext4",
            FsType::Fat32 => "FAT32",
            FsType::Fat16 => "FAT16",
            FsType::ExFat => "exFAT",
            FsType::Efi => "EFI",
            FsType::Msr => "MSR",
            FsType::Unknown => "Unknown",
            FsType::Unallocated => "Unallocated",
        }
    }

    pub fn color(&self) -> (u8, u8, u8) {
        match self {
            FsType::Ntfs => (70, 130, 180),
            FsType::Ext2 | FsType::Ext3 | FsType::Ext4 => (80, 160, 80),
            FsType::Fat32 | FsType::Fat16 => (180, 140, 60),
            FsType::ExFat => (140, 100, 180),
            FsType::Efi => (200, 160, 60),
            FsType::Msr => (80, 80, 120),
            FsType::Unknown => (100, 100, 100),
            FsType::Unallocated => (50, 50, 50),
        }
    }

    pub fn scannable(&self) -> bool {
        matches!(
            self,
            FsType::Ntfs | FsType::Ext2 | FsType::Ext3 | FsType::Ext4 | FsType::Fat16 | FsType::Fat32 | FsType::ExFat | FsType::Efi
        )
    }
}

#[derive(Debug, Clone)]
pub struct PartitionInfo {
    pub index: u32,
    pub offset_bytes: u64,
    pub size_bytes: u64,
    pub fs_type: FsType,
    /// Drive letter if mounted, e.g. "C:\\"
    pub mount_point: Option<String>,
    pub label: String,
    pub free_bytes: Option<u64>,
    pub is_system: bool,
    /// Volume GUID path for unmounted NTFS, e.g. "\\?\Volume{GUID}\"
    pub volume_guid_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DiskInfo {
    pub index: u32,
    pub size_bytes: u64,
    pub model: String,
    pub partitions: Vec<PartitionInfo>,
}

#[cfg(windows)]
mod win_impl {
    use super::*;
    use std::collections::HashMap;
    use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, HANDLE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose,
        GetDiskFreeSpaceExW, GetLogicalDriveStringsW, GetVolumeInformationW,
        GetVolumePathNamesForVolumeNameW,
        ReadFile, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows::Win32::System::IO::DeviceIoControl;
    use windows::Win32::System::Ioctl::{
        DRIVE_LAYOUT_INFORMATION_EX, IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
        IOCTL_STORAGE_QUERY_PROPERTY, PARTITION_INFORMATION_EX, STORAGE_DEVICE_DESCRIPTOR,
        STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
    };
    use windows::core::PCWSTR;

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn open_disk(path: &str) -> Option<HANDLE> {
        let wide = to_wide(path);
        let h = CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?;
        if h.is_invalid() { None } else { Some(h) }
    }

    unsafe fn read_bytes_at(path: &str, offset: u64, buf: &mut [u8]) -> bool {
        use windows::Win32::System::IO::OVERLAPPED;
        let wide = to_wide(path);
        let h = match CreateFileW(
            PCWSTR(wide.as_ptr()),
            GENERIC_READ.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        ) {
            Ok(h) if !h.is_invalid() => h,
            _ => return false,
        };
        let mut overlapped: OVERLAPPED = std::mem::zeroed();
        overlapped.Anonymous.Anonymous.Offset = offset as u32;
        overlapped.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
        let mut bytes_read = 0u32;
        let ok = ReadFile(
            h, Some(buf), Some(&mut bytes_read), Some(&mut overlapped),
        );
        let _ = CloseHandle(h);
        ok.is_ok() && bytes_read as usize == buf.len()
    }

    fn detect_fs(sector: &[u8]) -> FsType {
        if sector.len() < 512 { return FsType::Unknown; }
        if &sector[3..11] == b"NTFS    " { return FsType::Ntfs; }
        if &sector[3..11] == b"EXFAT   " { return FsType::ExFat; }
        if sector.len() >= 90 && &sector[82..90] == b"FAT32   " { return FsType::Fat32; }
        if sector.len() >= 62 && &sector[54..62] == b"FAT16   " { return FsType::Fat16; }
        FsType::Unknown
    }

    fn detect_ext(sb: &[u8]) -> FsType {
        if sb.len() < 0x40 { return FsType::Unknown; }
        let magic = u16::from_le_bytes([sb[0x38], sb[0x39]]);
        if magic != 0xEF53 { return FsType::Unknown; }
        if sb.len() >= 0x64 {
            let incompat = u32::from_le_bytes([sb[0x60], sb[0x61], sb[0x62], sb[0x63]]);
            if incompat & 0xC0 != 0 { return FsType::Ext4; }
            let compat = u32::from_le_bytes([sb[0x5C], sb[0x5D], sb[0x5E], sb[0x5F]]);
            if compat & 0x4 != 0 { return FsType::Ext3; }
        }
        FsType::Ext2
    }

    fn get_mounted_volumes() -> HashMap<u64, (String, String, u64, u64)> {
        let mut map = HashMap::new();
        unsafe {
            let mut buf = vec![0u16; 512];
            let len = GetLogicalDriveStringsW(Some(&mut buf));
            if len == 0 { return map; }
            let mut pos = 0usize;
            while pos < len as usize {
                let end = buf[pos..].iter().position(|&c| c == 0).unwrap_or(0);
                if end == 0 { break; }
                let drive = String::from_utf16_lossy(&buf[pos..pos + end]).to_string();
                pos += end + 1;
                let wide = to_wide(&drive);
                let mut vol_name = vec![0u16; 256];
                let mut _fs_name = vec![0u16; 32];
                let _ = GetVolumeInformationW(
                    PCWSTR(wide.as_ptr()), Some(&mut vol_name),
                    None, None, None, Some(&mut _fs_name),
                );
                let label = String::from_utf16_lossy(
                    &vol_name[..vol_name.iter().position(|&c| c == 0).unwrap_or(0)]
                ).to_string();
                let mut free = 0u64;
                let mut total = 0u64;
                let _ = GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), None, Some(&mut total), Some(&mut free));
                let vol_path = format!("\\\\.\\{}:", drive.chars().next().unwrap_or('?'));
                if let Some(h) = open_disk(&vol_path) {
                    let mut pinfo: PARTITION_INFORMATION_EX = std::mem::zeroed();
                    let mut bytes = 0u32;
                    let ok = DeviceIoControl(
                        h,
                        windows::Win32::System::Ioctl::IOCTL_DISK_GET_PARTITION_INFO_EX,
                        None, 0,
                        Some(&mut pinfo as *mut _ as *mut _),
                        std::mem::size_of_val(&pinfo) as u32,
                        Some(&mut bytes), None,
                    );
                    let _ = CloseHandle(h);
                    if ok.is_ok() {
                        map.insert(pinfo.StartingOffset as u64, (drive, label, total, free));
                    }
                }
            }
        }
        map
    }

    /// Returns map: partition_offset -> volume_guid_path (e.g. "\\?\Volume{...}\")
    fn get_all_volume_guids() -> HashMap<u64, String> {
        let mut map = HashMap::new();
        unsafe {
            let mut name_buf = vec![0u16; 260];
            let h = match FindFirstVolumeW(&mut name_buf).ok() {
                Some(h) if !h.is_invalid() => h,
                _ => return map,
            };
            loop {
                let end = name_buf.iter().position(|&c| c == 0).unwrap_or(0);
                let guid_path = String::from_utf16_lossy(&name_buf[..end]).to_string();
                // Open the volume to get its partition offset
                // Strip trailing backslash for CreateFile
                let open_path = guid_path.trim_end_matches('\\').to_string();
                if let Some(vh) = open_disk(&open_path) {
                    let mut pinfo: PARTITION_INFORMATION_EX = std::mem::zeroed();
                    let mut bytes = 0u32;
                    let ok = DeviceIoControl(
                        vh,
                        windows::Win32::System::Ioctl::IOCTL_DISK_GET_PARTITION_INFO_EX,
                        None, 0,
                        Some(&mut pinfo as *mut _ as *mut _),
                        std::mem::size_of_val(&pinfo) as u32,
                        Some(&mut bytes), None,
                    );
                    let _ = CloseHandle(vh);
                    if ok.is_ok() {
                        map.insert(pinfo.StartingOffset as u64, guid_path);
                    }
                }
                name_buf = vec![0u16; 260];
                if FindNextVolumeW(h, &mut name_buf).is_err() { break; }
            }
            let _ = FindVolumeClose(h);
        }
        map
    }

    fn get_disk_model(disk_path: &str) -> String {
        unsafe {
            let h = match open_disk(disk_path) { Some(h) => h, None => return String::new() };
            let mut query: STORAGE_PROPERTY_QUERY = std::mem::zeroed();
            query.PropertyId = StorageDeviceProperty;
            let mut buf = vec![0u8; 512];
            let mut bytes = 0u32;
            let ok = DeviceIoControl(
                h, IOCTL_STORAGE_QUERY_PROPERTY,
                Some(&query as *const _ as *const _), std::mem::size_of_val(&query) as u32,
                Some(buf.as_mut_ptr() as *mut _), buf.len() as u32,
                Some(&mut bytes), None,
            );
            let _ = CloseHandle(h);
            if ok.is_err() { return String::new(); }
            let desc = &*(buf.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR);
            let off = desc.ProductIdOffset as usize;
            if off == 0 || off >= buf.len() { return String::new(); }
            let end = buf[off..].iter().position(|&b| b == 0).unwrap_or(20).min(buf.len() - off);
            String::from_utf8_lossy(&buf[off..off + end]).trim().to_string()
        }
    }

    pub fn enumerate_disks() -> Vec<DiskInfo> {
        let mounted = get_mounted_volumes();
        let all_guids = get_all_volume_guids();
        let mut disks = Vec::new();
        for disk_idx in 0..16u32 {
            let disk_path = format!("\\\\.\\PhysicalDrive{}", disk_idx);
            let h = unsafe { match open_disk(&disk_path) { Some(h) => h, None => break } };
            let mut disk_size = 0u64;
            unsafe {
                let mut bytes = 0u32;
                let _ = DeviceIoControl(
                    h, windows::Win32::System::Ioctl::IOCTL_DISK_GET_LENGTH_INFO,
                    None, 0, Some(&mut disk_size as *mut _ as *mut _), 8, Some(&mut bytes), None,
                );
                let _ = CloseHandle(h);
            }
            let model = get_disk_model(&disk_path);
            let mut partitions = Vec::new();
            let h2 = unsafe { match open_disk(&disk_path) { Some(h) => h, None => continue } };
            let mut layout_buf = vec![0u8; 4096];
            let mut bytes_ret = 0u32;
            let layout_ok = unsafe {
                DeviceIoControl(
                    h2, IOCTL_DISK_GET_DRIVE_LAYOUT_EX,
                    None, 0,
                    Some(layout_buf.as_mut_ptr() as *mut _), layout_buf.len() as u32,
                    Some(&mut bytes_ret), None,
                )
            };
            unsafe { let _ = CloseHandle(h2); }
            if layout_ok.is_ok() {
                let layout = unsafe { &*(layout_buf.as_ptr() as *const DRIVE_LAYOUT_INFORMATION_EX) };
                let count = layout.PartitionCount.min(128);
                for i in 0..count as usize {
                    let part = unsafe {
                        &*(&layout.PartitionEntry[0] as *const PARTITION_INFORMATION_EX).add(i)
                    };
                    let offset = part.StartingOffset as u64;
                    let size = part.PartitionLength as u64;
                    if size == 0 { continue; }

                    // Check GPT partition type GUID first (most reliable)
                    use windows::Win32::System::Ioctl::PARTITION_STYLE_GPT;
                    let gpt_fs = if part.PartitionStyle == PARTITION_STYLE_GPT {
                        let gpt = unsafe { &part.Anonymous.Gpt };
                        let g = &gpt.PartitionType;
                        // EFI System Partition: C12A7328-F81F-11D2-BA4B-00A0C93EC93B
                        if g.data1 == 0xC12A7328 && g.data2 == 0xF81F && g.data3 == 0x11D2 {
                            Some(FsType::Efi)
                        // Microsoft Reserved: E3C9E316-0B5C-4DB8-817D-F92DF00215AE
                        } else if g.data1 == 0xE3C9E316 && g.data2 == 0x0B5C && g.data3 == 0x4DB8 {
                            Some(FsType::Msr)
                        } else {
                            None
                        }
                    } else {
                        None
                    };

                    let fs = if let Some(f) = gpt_fs {
                        f
                    } else {
                        unsafe {
                            let mut sector = vec![0u8; 512];
                            let mut fs = if read_bytes_at(&disk_path, offset, &mut sector) {
                                detect_fs(&sector)
                            } else { FsType::Unknown };
                            if fs == FsType::Unknown {
                                let mut sb = vec![0u8; 1024];
                                if read_bytes_at(&disk_path, offset + 1024, &mut sb) {
                                    fs = detect_ext(&sb);
                                }
                            }
                            fs
                        }
                    };
                    let (mount_point, label, mut free_bytes, is_system) =
                        if let Some((mp, lbl, _total, free)) = mounted.get(&offset) {
                            let sys = mp.starts_with('C') || mp.starts_with('c');
                            (Some(mp.clone()), lbl.clone(), Some(*free), sys)
                        } else {
                            (None, String::new(), None, false)
                        };
                    let volume_guid_path = all_guids.get(&offset).cloned();

                    // For unmounted volumes, try to get free space via GUID path
                    if free_bytes.is_none() && volume_guid_path.is_some() {
                        let guid = volume_guid_path.as_ref().unwrap();
                        let wide = to_wide(guid);
                        let mut free = 0u64;
                        let mut total = 0u64;
                        unsafe {
                            if GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), None, Some(&mut total), Some(&mut free)).is_ok() {
                                free_bytes = Some(free);
                            }
                        }
                    }
                    partitions.push(PartitionInfo {
                        index: i as u32, offset_bytes: offset, size_bytes: size,
                        fs_type: fs, mount_point, label, free_bytes, is_system,
                        volume_guid_path,
                    });
                }
            }
            disks.push(DiskInfo { index: disk_idx, size_bytes: disk_size, model, partitions });
        }
        disks
    }
}

#[cfg(windows)]
pub use win_impl::enumerate_disks;

#[cfg(not(windows))]
pub fn enumerate_disks() -> Vec<DiskInfo> { vec![] }

