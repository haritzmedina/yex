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
        resource.set("FileVersion", "1.4.2.0");
        resource.set("ProductVersion", "1.4.2.0");
        // 1.4.2.0: versión mayor 1, menor 4, revisión 2 y build 0.
        let version = 0x0001_0004_0002_0000;
        resource.set_version_info(winresource::VersionInfo::FILEVERSION, version);
        resource.set_version_info(winresource::VersionInfo::PRODUCTVERSION, version);
        resource.set_manifest(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#,
        );

        resource.compile().unwrap_or_else(|err| {
            panic!("no se pudieron incrustar los recursos de Windows: {err}")
        });
    }
}
