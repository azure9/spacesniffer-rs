fn main() {
    #[cfg(windows)]
    {
        let mut res = winres::WindowsResource::new();
        // Only set icon if file exists
        if std::path::Path::new("res/logo.ico").exists() {
            res.set_icon("res/logo.ico");
        }
        res.set("ProductName", "SpaceSniffer-rs");
        res.set("FileDescription", "Disk Space Analyzer");
        res.set("LegalCopyright", "MIT License");
        res.compile().unwrap();
    }
}
