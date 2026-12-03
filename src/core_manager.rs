use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::mihomo_pipe::MihomoPipeClient;
use crate::state_store::{app_data_dir, find_clash_verge_data_dir};

#[cfg(target_os = "windows")]
use std::os::windows::io::AsRawHandle;
#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub const STANDALONE_PIPE_NAME: &str = "fluxroute-mihomo";

pub fn core_data_dir() -> PathBuf {
    app_data_dir().join("core")
}

pub fn managed_core_path() -> PathBuf {
    core_data_dir().join("mihomo.exe")
}

pub fn core_config_path() -> PathBuf {
    core_data_dir().join("config.yaml")
}

/// Unpacks the built-in gzip-compressed Mihomo core embedded at compile time (100% offline!).
#[cfg(has_embedded_core)]
pub fn extract_embedded_mihomo_core() -> Result<PathBuf> {
    use flate2::read::GzDecoder;
    const EMBEDDED_MIHOMO_GZ: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/mihomo.exe.gz"));

    let dir = core_data_dir();
    fs::create_dir_all(&dir)?;
    let target = managed_core_path();
    let tmp = dir.join("mihomo.exe.unpacking");

    let mut decoder = GzDecoder::new(EMBEDDED_MIHOMO_GZ);
    let mut out = File::create(&tmp).context("创建内置 Mihomo 解压文件失败")?;
    io::copy(&mut decoder, &mut out).context("解压内置 Mihomo 内核失败")?;
    drop(out);

    let _ = fs::remove_file(&target);
    fs::rename(&tmp, &target).or_else(|_| {
        fs::copy(&tmp, &target)?;
        let _ = fs::remove_file(&tmp);
        Ok::<(), io::Error>(())
    })?;
    Ok(target)
}

#[cfg(not(has_embedded_core))]
pub fn extract_embedded_mihomo_core() -> Result<PathBuf> {
    Err(anyhow!("当前构建未内嵌 Mihomo 内核"))
}

/// Finds FluxRoute's own Mihomo binary (never borrows Clash Verge's system service core).
pub fn find_mihomo_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("core").join("mihomo.exe"));
        candidates.push(dir.join("mihomo.exe"));
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("core").join("mihomo.exe"));
        candidates.push(cwd.join("mihomo.exe"));
    }

    candidates.push(managed_core_path());
    candidates.into_iter().find(|p| p.is_file())
}

#[derive(Debug, Deserialize)]
struct MihomoGhRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<MihomoGhAsset>,
}

#[derive(Debug, Deserialize)]
struct MihomoGhAsset {
    name: String,
    browser_download_url: String,
}

fn build_http_agent(proxy_port: Option<u16>, timeout_secs: u64) -> Result<ureq::Agent> {
    let mut cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .http_status_as_error(false);
    if let Some(port) = proxy_port {
        let proxy = ureq::Proxy::new(&format!("http://127.0.0.1:{port}"))?;
        cfg = cfg.proxy(Some(proxy));
    }
    Ok(cfg.build().new_agent())
}

fn get_with_optional_proxy(
    url: &str,
    accept: &str,
    proxy_port: Option<u16>,
    timeout_secs: u64,
) -> Result<ureq::http::Response<ureq::Body>> {
    let ua = format!("FluxRoute/{}", env!("CARGO_PKG_VERSION"));
    let direct = build_http_agent(None, timeout_secs)?
        .get(url)
        .header("User-Agent", &ua)
        .header("Accept", accept)
        .call();

    match direct {
        Ok(resp) => Ok(resp),
        Err(direct_err) => {
            if let Some(port) = proxy_port {
                build_http_agent(Some(port), timeout_secs)?
                    .get(url)
                    .header("User-Agent", &ua)
                    .header("Accept", accept)
                    .call()
                    .map_err(|proxy_err| {
                        anyhow!(
                            "直连与本地代理(127.0.0.1:{port})均无法下载 Mihomo 内核: {direct_err} / {proxy_err}"
                        )
                    })
            } else {
                Err(anyhow!("无法从 GitHub 下载 Mihomo 内核: {direct_err}"))
            }
        }
    }
}

/// Downloads and extracts the official MetaCubeX/mihomo Windows amd64 binary into `%LOCALAPPDATA%\FluxRoute\core\mihomo.exe`.
/// Calls `before_overwrite` right before replacing the target executable so a running core can release its file lock after download finishes.
pub fn download_official_mihomo_core_with_hook<F: FnOnce()>(
    proxy_port: Option<u16>,
    before_overwrite: F,
) -> Result<(PathBuf, String)> {
    let mut resp = get_with_optional_proxy(
        "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest",
        "application/vnd.github+json",
        proxy_port,
        20,
    )?;
    if resp.status().as_u16() >= 400 {
        return Err(anyhow!(
            "获取 Mihomo 官方 Release 失败，HTTP {}",
            resp.status().as_u16()
        ));
    }

    let body = resp.body_mut().read_to_string()?;
    let release: MihomoGhRelease =
        serde_json::from_str(&body).context("解析 Mihomo Release JSON 失败")?;

    let asset = release
        .assets
        .iter()
        .find(|a| {
            let l = a.name.to_ascii_lowercase();
            l.starts_with("mihomo-windows-amd64-v")
                && l.ends_with(".zip")
                && !l.contains("compatible")
                && !l.contains("go120")
                && !l.contains("go122")
                && !l.contains("alpha")
        })
        .or_else(|| {
            release.assets.iter().find(|a| {
                let l = a.name.to_ascii_lowercase();
                l.starts_with("mihomo-windows-amd64")
                    && l.ends_with(".zip")
                    && !l.contains("alpha")
            })
        })
        .ok_or_else(|| anyhow!("未在 Mihomo Release 中找到 Windows amd64 压缩包"))?;

    let dir = core_data_dir();
    fs::create_dir_all(&dir)?;
    let zip_path = dir.join("mihomo-download.zip");
    let extract_dir = dir.join("mihomo-extract");
    let _ = fs::remove_dir_all(&extract_dir);
    fs::create_dir_all(&extract_dir)?;

    let mut dl_resp = get_with_optional_proxy(
        &asset.browser_download_url,
        "application/octet-stream",
        proxy_port,
        180,
    )?;
    if dl_resp.status().as_u16() >= 400 {
        return Err(anyhow!(
            "下载 {} 失败，HTTP {}",
            asset.name,
            dl_resp.status().as_u16()
        ));
    }
    {
        let mut reader = dl_resp.body_mut().as_reader();
        let mut out = File::create(&zip_path)?;
        io::copy(&mut reader, &mut out)?;
    }

    let mut cmd = Command::new("tar");
    cmd.arg("-xf").arg(&zip_path).arg("-C").arg(&extract_dir);
    #[cfg(target_os = "windows")]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let status = cmd.status().context("调用系统 tar 解压 Mihomo 内核失败")?;
    if !status.success() {
        return Err(anyhow!("解压 Mihomo 压缩包失败"));
    }

    let extracted_exe = fs::read_dir(&extract_dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        })
        .ok_or_else(|| anyhow!("Mihomo 压缩包内未找到可执行文件"))?;

    before_overwrite();
    let target_exe = managed_core_path();
    let _ = cleanup_orphaned_fluxroute_cores(&target_exe);
    fs::copy(&extracted_exe, &target_exe).context("安装 mihomo.exe 到 FluxRoute 目录失败")?;
    let _ = fs::remove_file(&zip_path);
    let _ = fs::remove_dir_all(&extract_dir);

    Ok((target_exe, release.tag_name))
}

pub fn download_official_mihomo_core(proxy_port: Option<u16>) -> Result<(PathBuf, String)> {
    download_official_mihomo_core_with_hook(proxy_port, || {})
}

/// Optional speedup: if Geo files already exist locally on disk (e.g. bundled next to exe or from an existing Clash Verge dir),
/// copy them into `%LOCALAPPDATA%\FluxRoute\core\`. Otherwise Mihomo downloads them automatically via `geox-url`.
pub fn seed_geo_databases() {
    let target_dir = core_data_dir();
    let _ = fs::create_dir_all(&target_dir);

    let mut source_dirs = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        source_dirs.push(dir.join("core"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        source_dirs.push(cwd.join("core"));
    }
    if let Some(cv_dir) = find_clash_verge_data_dir() {
        source_dirs.push(cv_dir);
    }

    for file in ["Country.mmdb", "geoip.dat", "geosite.dat", "ASN.mmdb"] {
        let dst = target_dir.join(file);
        if dst.exists() {
            continue;
        }
        for src_dir in &source_dirs {
            let src = src_dir.join(file);
            if src.is_file() {
                let _ = fs::copy(&src, &dst);
                break;
            }
        }
    }
}

/// Windows Job Object wrapper configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
/// so the spawned Mihomo child process is ALWAYS terminated immediately when FluxRoute exits or is killed.
#[cfg(target_os = "windows")]
struct KillOnCloseJob(isize);

#[cfg(target_os = "windows")]
impl KillOnCloseJob {
    fn create() -> Option<Self> {
        use std::ffi::c_void;
        use windows::Win32::System::JobObjects::{
            CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        unsafe {
            let handle = CreateJobObjectW(None, None).ok()?;
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok.is_err() {
                let _ = windows::Win32::Foundation::CloseHandle(handle);
                return None;
            }
            Some(Self(handle.0 as isize))
        }
    }

    fn assign(&self, child: &Child) {
        use std::ffi::c_void;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::AssignProcessToJobObject;

        if self.0 == 0 {
            return;
        }
        let job = HANDLE(self.0 as *mut c_void);
        let proc = HANDLE(child.as_raw_handle() as *mut c_void);
        unsafe {
            let _ = AssignProcessToJobObject(job, proc);
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for KillOnCloseJob {
    fn drop(&mut self) {
        use std::ffi::c_void;
        use windows::Win32::Foundation::{CloseHandle, HANDLE};

        if self.0 != 0 {
            unsafe {
                let _ = CloseHandle(HANDLE(self.0 as *mut c_void));
            }
            self.0 = 0;
        }
    }
}

/// Terminates any orphaned `mihomo.exe` left behind by a previous crashed FluxRoute instance
/// (only matches executables inside FluxRoute's own directories — never touches other apps).
#[cfg(target_os = "windows")]
fn cleanup_orphaned_fluxroute_cores(target_bin: &Path) -> usize {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        QueryFullProcessImageNameW, TerminateProcess,
    };
    use windows::core::PWSTR;

    let mut owned_paths: Vec<String> = vec![
        target_bin.to_string_lossy().to_ascii_lowercase(),
        managed_core_path().to_string_lossy().to_ascii_lowercase(),
    ];
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        owned_paths.push(dir.join("core").join("mihomo.exe").to_string_lossy().to_ascii_lowercase());
    }
    if let Ok(cwd) = std::env::current_dir() {
        owned_paths.push(cwd.join("core").join("mihomo.exe").to_string_lossy().to_ascii_lowercase());
    }

    let mut killed = 0usize;
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return 0;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let name_len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
                if exe_name.eq_ignore_ascii_case("mihomo.exe") {
                    if let Ok(proc_h) = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                        false,
                        entry.th32ProcessID,
                    ) {
                        let mut buf = [0u16; 1024];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(
                            proc_h,
                            PROCESS_NAME_FORMAT(0),
                            PWSTR(buf.as_mut_ptr()),
                            &mut len,
                        )
                        .is_ok()
                        {
                            let full_path =
                                String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
                            if owned_paths.iter().any(|p| p == &full_path)
                                && TerminateProcess(proc_h, 0).is_ok()
                            {
                                killed += 1;
                            }
                        }
                        let _ = CloseHandle(proc_h);
                    }
                }
                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snapshot);
    }

    if killed > 0 {
        thread::sleep(Duration::from_millis(250));
    }
    killed
}

#[cfg(not(target_os = "windows"))]
fn cleanup_orphaned_fluxroute_cores(_target_bin: &Path) -> usize {
    0
}

pub struct CoreProcessManager {
    child: Mutex<Option<Child>>,
    logs: Arc<Mutex<VecDeque<String>>>,
    core_path: Mutex<Option<PathBuf>>,
    #[cfg(target_os = "windows")]
    job: Option<KillOnCloseJob>,
}

impl CoreProcessManager {
    pub fn new() -> Self {
        Self {
            child: Mutex::new(None),
            logs: Arc::new(Mutex::new(VecDeque::with_capacity(400))),
            core_path: Mutex::new(find_mihomo_binary()),
            #[cfg(target_os = "windows")]
            job: KillOnCloseJob::create(),
        }
    }

    pub fn push_log(&self, line: impl Into<String>) {
        if let Ok(mut guard) = self.logs.lock() {
            if guard.len() >= 400 {
                guard.pop_front();
            }
            guard.push_back(line.into());
        }
    }

    pub fn recent_logs(&self) -> Vec<String> {
        self.logs
            .lock()
            .map(|g| g.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn clear_logs(&self) {
        if let Ok(mut guard) = self.logs.lock() {
            guard.clear();
        }
    }

    pub fn set_custom_core_path(&self, path: Option<PathBuf>) {
        if let Ok(mut cp) = self.core_path.lock() {
            *cp = path.filter(|p| p.is_file()).or_else(find_mihomo_binary);
        }
    }

    pub fn core_binary_path(&self) -> Option<PathBuf> {
        self.core_path.lock().ok().and_then(|g| g.clone())
    }

    pub fn is_running(&self) -> bool {
        if let Ok(mut guard) = self.child.lock()
            && let Some(ref mut ch) = *guard
        {
            match ch.try_wait() {
                Ok(None) => return true,
                _ => {
                    *guard = None;
                }
            }
        }
        false
    }

    pub fn ensure_started(&self, config_yaml: &str) -> Result<()> {
        seed_geo_databases();
        let cfg_path = core_config_path();
        fs::write(&cfg_path, config_yaml)?;

        if self.is_running() {
            return Ok(());
        }

        let bin = match self
            .core_binary_path()
            .filter(|p| p.is_file())
            .or_else(find_mihomo_binary)
        {
            Some(found) => found,
            None => match extract_embedded_mihomo_core() {
                Ok(unpacked) => {
                    self.push_log(format!(
                        "[Core] 已自动释放内置 Mihomo 内核: {}",
                        unpacked.display()
                    ));
                    unpacked
                }
                Err(_) => {
                    self.push_log("[Core] 未检测到本地 Mihomo 内核，正在从 GitHub 自动下载官方内核...");
                    let (downloaded, tag) =
                        download_official_mihomo_core(None).with_context(|| {
                            "未找到本地 mihomo.exe，且自动从 GitHub 下载失败；可在「系统设置」手动选择或重新下载内核"
                        })?;
                    self.push_log(format!(
                        "[Core] 已自动安装官方 Mihomo 内核 ({tag}): {}",
                        downloaded.display()
                    ));
                    downloaded
                }
            },
        };
        if let Ok(mut cp) = self.core_path.lock() {
            *cp = Some(bin.clone());
        }

        // Reclaim any orphaned FluxRoute mihomo.exe so ports, pipe, TUN, and cache.db are clean
        let cleaned = cleanup_orphaned_fluxroute_cores(&bin);
        if cleaned > 0 {
            self.push_log(format!("[Core] 已清理 {cleaned} 个残留的旧 Mihomo 进程"));
        }

        let data_dir = core_data_dir();
        let mut cmd = Command::new(&bin);
        cmd.arg("-d")
            .arg(&data_dir)
            .arg("-f")
            .arg(&cfg_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("启动 Mihomo 内核失败: {}", bin.display()))?;

        #[cfg(target_os = "windows")]
        if let Some(ref job) = self.job {
            job.assign(&child);
        }

        self.push_log(format!("[Core] 已启动 Mihomo 内核: {}", bin.display()));

        if let Some(stdout) = child.stdout.take() {
            let logs = self.logs.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut g) = logs.lock() {
                        if g.len() >= 400 {
                            g.pop_front();
                        }
                        g.push_back(line);
                    }
                }
            });
        }

        if let Some(stderr) = child.stderr.take() {
            let logs = self.logs.clone();
            thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    if let Ok(mut g) = logs.lock() {
                        if g.len() >= 400 {
                            g.pop_front();
                        }
                        g.push_back(format!("[ERR] {line}"));
                    }
                }
            });
        }

        if let Ok(mut guard) = self.child.lock() {
            *guard = Some(child);
        }

        // Wait briefly for the Named Pipe to become ready
        let client = MihomoPipeClient::new(STANDALONE_PIPE_NAME, None);
        for _ in 0..30 {
            if client.ping() {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(80));
        }

        Ok(())
    }

    pub fn reload_or_start(&self, config_yaml: &str) -> Result<()> {
        let was_running = self.is_running();
        if !was_running {
            return self.ensure_started(config_yaml);
        }

        let cfg_path = core_config_path();
        fs::write(&cfg_path, config_yaml)?;
        let client = MihomoPipeClient::new(STANDALONE_PIPE_NAME, None);
        if let Err(err) = client.put_configs_file(&cfg_path, true) {
            self.push_log(format!("[Core] 热重载失败，尝试重启内核: {err}"));
            self.stop();
            return self.ensure_started(config_yaml);
        }
        Ok(())
    }

    pub fn stop(&self) {
        // 1. Gracefully disable TUN first so Mihomo tears down the Wintun virtual NIC,
        //    removes auto-route entries, and restores Windows DNS cleanly before process exit.
        let client = MihomoPipeClient::new(STANDALONE_PIPE_NAME, None);
        if self.is_running() || client.ping() {
            if client.is_tun_enabled().unwrap_or(true) && client.set_tun_enabled(false).is_ok() {
                for _ in 0..20 {
                    if client.is_tun_enabled() == Some(false) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(60));
                }
                // Brief settle so Windows finishes destroying the Wintun device handle
                thread::sleep(Duration::from_millis(150));
            }
            let _ = client.close_all_connections();
        }

        // 2. Terminate our managed child process
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut ch) = guard.take()
        {
            let _ = ch.kill();
            let _ = ch.wait();
            self.push_log("[Core] 已关闭虚拟网卡并停止 Mihomo 内核");
        }

        // 3. Reclaim any orphaned FluxRoute mihomo.exe so nothing lingers after exit
        if let Some(bin) = self.core_binary_path().or_else(find_mihomo_binary) {
            let _ = cleanup_orphaned_fluxroute_cores(&bin);
        }
    }
}

impl Drop for CoreProcessManager {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn pipe_client() -> MihomoPipeClient {
    MihomoPipeClient::new(STANDALONE_PIPE_NAME, None)
}
