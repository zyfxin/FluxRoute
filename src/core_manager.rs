use anyhow::{Context, Result, anyhow};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::mihomo_pipe::MihomoPipeClient;
use crate::state_store::{app_data_dir, find_clash_verge_data_dir};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub const STANDALONE_PIPE_NAME: &str = "fluxroute-mihomo";

pub fn core_data_dir() -> PathBuf {
    app_data_dir().join("core")
}

pub fn core_config_path() -> PathBuf {
    core_data_dir().join("config.yaml")
}

pub fn find_mihomo_binary() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("core").join("mihomo.exe"));
        candidates.push(dir.join("mihomo.exe"));
        candidates.push(dir.join("verge-mihomo.exe"));
    }

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("core").join("mihomo.exe"));
        candidates.push(cwd.join("mihomo.exe"));
    }

    candidates.push(core_data_dir().join("mihomo.exe"));
    candidates.push(PathBuf::from(
        r"C:\ProgramData\clash-verge-service\cores\verge-mihomo.exe",
    ));

    candidates.into_iter().find(|p| p.is_file())
}

pub fn seed_geo_databases() {
    let target_dir = core_data_dir();
    let _ = fs::create_dir_all(&target_dir);

    let Some(cv_dir) = find_clash_verge_data_dir() else {
        return;
    };

    for file in ["Country.mmdb", "geoip.dat", "geosite.dat", "ASN.mmdb"] {
        let dst = target_dir.join(file);
        let src = cv_dir.join(file);
        if !dst.exists() && src.is_file() {
            let _ = fs::copy(&src, &dst);
        }
    }
}

pub struct CoreProcessManager {
    child: Mutex<Option<Child>>,
    logs: Arc<Mutex<VecDeque<String>>>,
    core_path: Mutex<Option<PathBuf>>,
}

impl CoreProcessManager {
    pub fn new() -> Self {
        Self {
            child: Mutex::new(None),
            logs: Arc::new(Mutex::new(VecDeque::with_capacity(400))),
            core_path: Mutex::new(find_mihomo_binary()),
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

        let bin = self
            .core_binary_path()
            .filter(|p| p.is_file())
            .or_else(find_mihomo_binary)
            .ok_or_else(|| {
                anyhow!("未找到 mihomo.exe 内核文件，请在「系统设置」指定或将其放到 core\\mihomo.exe")
            })?;
        if let Ok(mut cp) = self.core_path.lock() {
            *cp = Some(bin.clone());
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
        for _ in 0..25 {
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
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut ch) = guard.take()
        {
            let _ = ch.kill();
            let _ = ch.wait();
            self.push_log("[Core] 已停止 Mihomo 内核");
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

#[allow(dead_code)]
fn _unused(_: &Path) {}
