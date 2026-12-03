fn main() {
    #[cfg(target_os = "windows")]
    {
        println!("cargo:rerun-if-changed=resources/app.rc");
        println!("cargo:rerun-if-changed=resources/icon.ico");
        if std::path::Path::new("resources/icon.ico").exists() {
            embed_resource::compile("resources/app.rc", embed_resource::NONE)
                .manifest_optional()
                .unwrap();
        }
    }
}
