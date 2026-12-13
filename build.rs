fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        let icon = std::path::Path::new("assets/icon.ico");
        assert!(
            icon.is_file(),
            "falta assets/icon.ico; genera un icono antes de compilar"
        );

        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico");
        resource.set("ProductName", "hexplorer");
        resource.set(
            "FileDescription",
            "Explorador de archivos ligero y ultrarrápido para Windows",
        );
        resource.set("CompanyName", "hexplorer");
        resource.set("LegalCopyright", "Copyright © 2026 hexplorer");
        resource.set("OriginalFilename", "hexplorer.exe");
        resource.set("FileVersion", "0.6.0.0");
        resource.set("ProductVersion", "0.6.0.0");
        // 0.6.0.0: versión mayor 0, menor 6, revisión 0 y build 0.
        let version = 0x0000_0006_0000_0000;
        resource.set_version_info(winresource::VersionInfo::FILEVERSION, version);
        resource.set_version_info(winresource::VersionInfo::PRODUCTVERSION, version);

        resource.compile().unwrap_or_else(|err| {
            panic!("no se pudieron incrustar los recursos de Windows: {err}")
        });
    }
}
