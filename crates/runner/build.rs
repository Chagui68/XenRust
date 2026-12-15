use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(xenrust_linked_game)");
    println!("cargo:rerun-if-env-changed=XENRUST_LINK_OBJ");
    println!("cargo:rerun-if-changed=../../assets/logo.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        winresource::WindowsResource::new()
            .set_icon("../../assets/logo.ico")
            .compile()
            .expect("embed the executable's icon");
    }

    if let Ok(raw) = std::env::var("XENRUST_LINK_OBJ") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let path = PathBuf::from(trimmed);
            let abs = if path.is_absolute() {
                path
            } else {
                let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
                manifest.join("../..").join(path)
            };
            let abs = std::fs::canonicalize(&abs).unwrap_or_else(|e| {
                panic!(
                    "XENRUST_LINK_OBJ `{}` could not be resolved: {e}",
                    abs.display()
                )
            });
            let abs_str = abs.to_string_lossy();
            let clean = abs_str.strip_prefix(r"\\?\").unwrap_or(&abs_str);
            println!("cargo:rerun-if-changed={clean}");
            println!("cargo:rustc-link-arg={clean}");
            println!("cargo:rustc-cfg=xenrust_linked_game");
        }
    }
}
