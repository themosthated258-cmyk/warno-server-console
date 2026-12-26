fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        let icon_path = std::path::Path::new("../../../assets/icon.ico");
        if icon_path.exists() {
            println!("cargo:rerun-if-changed={}", icon_path.display());
            res.set_icon(icon_path.to_str().unwrap_or("../../../assets/icon.ico"));
        }
        res.set("ProductName", "WARNO Server Console Tools");
        res.set(
            "FileDescription",
            "WARNO Game Data Extractor & Publisher (warno-tools)",
        );
        res.set("CompanyName", "WARNO Server Console Contributors");
        res.set(
            "LegalCopyright",
            "Copyright (c) 2026 WARNO Server Console Contributors (MIT License)",
        );
        res.set("OriginalFilename", "warno-tools.exe");
        res.set("InternalName", "warno-tools");
        res.set(
            "Comments",
            "Open-source WARNO game data extraction and publishing utility.",
        );
        if let Err(err) = res.compile() {
            println!("cargo:warning=failed to embed Windows PE resources: {err}");
        }
    }
}
