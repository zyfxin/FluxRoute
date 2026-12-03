fn main() {
    println!("cargo:rustc-check-cfg=cfg(has_embedded_core)");

    #[cfg(target_os = "windows")]
    {
        use flate2::Compression;
        use flate2::write::GzEncoder;
        use std::fs::{self, File};
        use std::io::{self, Write};
        use std::path::{Path, PathBuf};

        println!("cargo:rerun-if-changed=resources/app.rc");
        println!("cargo:rerun-if-changed=resources/icon.ico");
        if Path::new("resources/icon.ico").exists() {
            embed_resource::compile("resources/app.rc", embed_resource::NONE)
                .manifest_optional()
                .unwrap();
        }

        // Embed a gzip-compressed copy of core/mihomo.exe when present so a single
        // fluxroute.exe works 100% offline on any fresh Windows PC without Clash Verge or GitHub.
        let core_src = Path::new("core/mihomo.exe");
        println!("cargo:rerun-if-changed=core/mihomo.exe");
        if core_src.is_file() {
            let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
            let gz_dst = out_dir.join("mihomo.exe.gz");
            let stamp_dst = out_dir.join("mihomo.exe.stamp");

            let meta = fs::metadata(core_src).expect("stat core/mihomo.exe");
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let stamp = format!("{}:{mtime}", meta.len());

            let needs_compress = !gz_dst.is_file()
                || fs::read_to_string(&stamp_dst).ok().as_deref() != Some(stamp.as_str());

            if needs_compress {
                let mut src = File::open(core_src).expect("open core/mihomo.exe");
                let dst = File::create(&gz_dst).expect("create mihomo.exe.gz");
                let mut enc = GzEncoder::new(dst, Compression::default());
                io::copy(&mut src, &mut enc).expect("compress core/mihomo.exe");
                enc.finish().expect("finish gzip").flush().ok();
                let _ = fs::write(&stamp_dst, &stamp);
            }

            println!("cargo:rustc-cfg=has_embedded_core");
        }
    }
}
