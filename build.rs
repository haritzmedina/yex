fn main() {
    println!("cargo:rerun-if-changed=assets/yex.ico");
    println!("cargo:rerun-if-changed=assets/yex.svg");
    println!("cargo:rerun-if-changed=build.rs");

    #[cfg(windows)]
    {
        let icon = std::path::Path::new("assets/yex.ico");
        assert!(
            icon.is_file(),
            "falta assets/yex.ico; genera un icono antes de compilar"
        );

        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/yex.ico");
        resource.set("ProductName", "yex");
        resource.set(
            "FileDescription",
            "Explorador de archivos ligero y ultrarrápido para Windows",
        );
        resource.set("CompanyName", "yex");
        resource.set("LegalCopyright", "Copyright © 2026 yex");
        resource.set("OriginalFilename", "yex.exe");
        resource.set("FileVersion", "0.9.0.0");
        resource.set("ProductVersion", "0.9.0.0");
        // 0.9.0.0: versión mayor 0, menor 9, revisión 0 y build 0.
        let version = 0x0000_0009_0000_0000;
        resource.set_version_info(winresource::VersionInfo::FILEVERSION, version);
        resource.set_version_info(winresource::VersionInfo::PRODUCTVERSION, version);

        resource.compile().unwrap_or_else(|err| {
            panic!("no se pudieron incrustar los recursos de Windows: {err}")
        });
    }
}
