// Windows only: put the app icon and the version information into the exe.
// GPUI loads the window icon from icon resource 1.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    // Windows gives the main thread 1 MB of stack. GPUI renders on the
    // main thread, and a debug build of the Downloads page needs more.
    // Zed uses 8 MB too.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=romfetcher=/STACK:8388608");
    }
    let manifest_dir = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let icon = manifest_dir.join("../../assets/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let numbers: Vec<u16> = version
        .split(['.', '-'])
        .take(3)
        .map(|n| n.parse().unwrap_or(0))
        .collect();
    let (major, minor, patch) = (numbers[0], numbers[1], numbers[2]);
    let icon_path = icon
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let rc = format!(
        r#"1 ICON "{icon_path}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "ROMFetcher"
      VALUE "FileDescription", "ROMFetcher"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "romfetcher"
      VALUE "OriginalFilename", "romfetcher.exe"
      VALUE "ProductName", "ROMFetcher"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("app.rc");
    std::fs::write(&path, rc).unwrap();
    embed_resource::compile_for(&path, ["romfetcher"], embed_resource::NONE)
        .manifest_optional()
        .unwrap();
}
