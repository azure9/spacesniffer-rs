# SpaceSniffer-rs

<p align="center">
  <img src="res/logo.png" alt="SpaceSniffer-rs Logo" width="200"/>
</p>

A fast, modern disk space analyzer for Windows written in Rust. Visualize disk usage with an intuitive treemap interface and explore your storage with ease.

## Features

- **Fast MFT Scanning** - Direct NTFS Master File Table scanning for instant results on unmounted volumes
- **Interactive Treemap Visualization** - Visual representation of disk space usage with color-coded file types
- **Tree View Explorer** - Hierarchical file browser with infinite depth navigation
- **Unmounted Volume Support** - Scan and analyze drives without mount points using Volume GUID paths
- **File Operations**
  - Hex preview for any file
  - Copy files and directories from unmounted volumes
  - Delete files and folders
- **File System Support** - NTFS, FAT32, FAT16, exFAT, EFI partitions

## Planned Features

- ext2/3/4 file system support (currently detected but not scannable)

## Screenshots

### Main Interface
![Main Interface](res/screenshot/main.png)

### Treemap Visualization
![Treemap View](res/screenshot/treemap.png)

### File View
![File View](res/screenshot/fileview.png)

### Hex Viewer
![Hex Viewer](res/screenshot/hexview.png)

### Copy Progress
![Copy Progress 1](res/screenshot/copy1.png)
![Copy Progress 2](res/screenshot/copy2.png)

## Requirements

- Windows 10/11
- Administrator privileges (required for MFT scanning and unmounted volume access)

## Building

```bash
# Clone the repository
git clone https://github.com/azure9/spacesniffer-rs.git
cd spacesniffer-rs

# Build release version
cargo build --release

# Run
cargo run --release
```

## Usage

1. Launch the application with administrator privileges
2. Select a disk or partition from the disk manager
3. Click "Scan" to analyze the volume
4. Explore the treemap visualization or tree view
5. Right-click files/folders for operations (copy, delete, hex view)

## Technical Details

- Built with [egui](https://github.com/emilk/egui) for the GUI
- Uses Windows MFT (Master File Table) scanning via `FSCTL_ENUM_USN_DATA` for NTFS
- Supports NTFS, FAT32, FAT16, exFAT, and EFI partitions
- Direct disk I/O for unmounted volumes using Volume GUID paths
- Detects ext2/3/4 partitions (scanning support planned)

## License

This project is licensed under the MIT License - see the [LICENSE](LICENSE) file for details.

## Contributing

Contributions are welcome! Please feel free to submit a Pull Request.

## Acknowledgments

- Inspired by [SpaceSniffer](http://www.uderzo.it/main_products/space_sniffer/) by Uderzo Software and [WizTree](https://www.diskanalyzer.com/)
- Built with Rust and egui framework
