//! Gives the Windows executable its icon and its version.

use std::env;
use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icons/icon.ico");
    if env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let read = |name| env::var(name).expect("Cargo sets this");
    let folder = read("CARGO_MANIFEST_DIR").replace('\\', "/");
    let version = read("CARGO_PKG_VERSION");
    let numbers = version.replace('.', ",");
    let resource = format!(
        r#"1 ICON "{folder}/assets/icons/icon.ico"
1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "Magpie"
      VALUE "FileVersion", "{version}"
      VALUE "ProductName", "Magpie"
      VALUE "ProductVersion", "{version}"
      VALUE "LegalCopyright", "Kirk Lin"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = Path::new(&read("OUT_DIR")).join("magpie.rc");
    std::fs::write(&path, resource).expect("the output folder is writable");
    embed_resource::compile(&path, embed_resource::NONE)
        .manifest_optional()
        .expect("the resource compiler works");
}
