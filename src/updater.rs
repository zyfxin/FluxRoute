//! GitHub Releases update checker and Windows self-updater for FluxRoute.
//! Supports direct connection and automatic fallback via the local Mihomo proxy port.

use anyhow::{Context, Result, anyhow};
use serde::Deserialize;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::state_store::app_data_dir;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;

pub const GITHUB_REPO: &str = "zyfxin/FluxRoute";
pub const GITHUB_REPO_URL: &str = "https://github.com/zyfxin/FluxRoute";
pub const GITHUB_RELEASES_URL: &str = "https://github.com/zyfxin/FluxRoute/releases";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub release_notes: String,
    pub html_url: String,
    pub asset_name: Option<String>,
    pub asset_download_url: Option<String>,
    pub asset_size: u64,
    pub no_release_yet: bool,
}

#[derive(Debug, Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

fn build_agent(proxy_port: Option<u16>, timeout_secs: u64) -> Result<ureq::Agent> {
    let mut cfg = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .http_status_as_error(false);
    if let Some(port) = proxy_port {
        let proxy = ureq::Proxy::new(&format!("http://127.0.0.1:{port}"))
            .context("构造本地代理配置失败")?;
        cfg = cfg.proxy(Some(proxy));
    }
    Ok(cfg.build().new_agent())
}

fn http_get_with_fallback(
    url: &str,
    accept: &str,
    proxy_port: Option<u16>,
    timeout_secs: u64,
) -> Result<ureq::http::Response<ureq::Body>> {
    let ua = format!("FluxRoute/{CURRENT_VERSION}");
    // Try direct first (works when TUN is on or GitHub is directly reachable),
    // then transparently retry through local Mihomo mixed-port if available.
    let direct_agent = build_agent(None, timeout_secs)?;
    let direct_res = direct_agent
        .get(url)
        .header("User-Agent", &ua)
        .header("Accept", accept)
        .call();

    match direct_res {
        Ok(resp) => Ok(resp),
        Err(direct_err) => {
            if let Some(port) = proxy_port {
                let proxied_agent = build_agent(Some(port), timeout_secs)?;
                proxied_agent
                    .get(url)
                    .header("User-Agent", &ua)
                    .header("Accept", accept)
                    .call()
                    .map_err(|proxy_err| {
                        anyhow!(
                            "直连与本地代理(127.0.0.1:{port})均无法访问 GitHub：{direct_err} / {proxy_err}"
                        )
                    })
            } else {
                Err(anyhow!("无法连接 GitHub：{direct_err}"))
            }
        }
    }
}

pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches(['v', 'V']);
    let main_part = trimmed.split(['-', '+']).next()?;
    let mut parts = main_part.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer_version(current: &str, latest: &str) -> bool {
    match (parse_semver(current), parse_semver(latest)) {
        (Some(c), Some(l)) => l > c,
        _ => {
            let c = current.trim().trim_start_matches(['v', 'V']);
            let l = latest.trim().trim_start_matches(['v', 'V']);
            !l.is_empty() && l != c
        }
    }
}

fn pick_best_windows_asset(assets: &[GhAsset]) -> Option<&GhAsset> {
    // 1. Direct Windows executable for seamless 1-click self-update
    if let Some(exe) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".exe")
            && (lower.contains("fluxroute") || lower.contains("win") || lower.contains("x64"))
    }) {
        return Some(exe);
    }
    if let Some(exe) = assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".exe"))
    {
        return Some(exe);
    }
    // 2. Portable Windows zip bundle
    if let Some(zip) = assets.iter().find(|a| {
        let lower = a.name.to_ascii_lowercase();
        lower.ends_with(".zip") && (lower.contains("win") || lower.contains("x64") || lower.contains("x86_64"))
    }) {
        return Some(zip);
    }
    assets
        .iter()
        .find(|a| a.name.to_ascii_lowercase().ends_with(".zip"))
}

pub fn check_github_update(proxy_port: Option<u16>) -> Result<UpdateInfo> {
    let api_url = format!("https://api.github.com/repos/{GITHUB_REPO}/releases/latest");
    let mut resp = http_get_with_fallback(
        &api_url,
        "application/vnd.github+json",
        proxy_port,
        15,
    )?;

    let status = resp.status().as_u16();
    if status == 404 {
        return Ok(UpdateInfo {
            current_version: CURRENT_VERSION.to_string(),
            latest_version: CURRENT_VERSION.to_string(),
            has_update: false,
            release_notes: "GitHub 仓库尚未发布正式 Release 版本".to_string(),
            html_url: GITHUB_RELEASES_URL.to_string(),
            asset_name: None,
            asset_download_url: None,
            asset_size: 0,
            no_release_yet: true,
        });
    }
    if status >= 400 {
        return Err(anyhow!("GitHub API 返回状态码 HTTP {status}"));
    }

    let body = resp
        .body_mut()
        .read_to_string()
        .context("读取 GitHub Release 响应失败")?;
    let release: GhRelease =
        serde_json::from_str(&body).context("解析 GitHub Release JSON 失败")?;

    let latest_clean = release.tag_name.trim().trim_start_matches(['v', 'V']).to_string();
    let has_update = is_newer_version(CURRENT_VERSION, &latest_clean);
    let best_asset = pick_best_windows_asset(&release.assets);

    Ok(UpdateInfo {
        current_version: CURRENT_VERSION.to_string(),
        latest_version: latest_clean,
        has_update,
        release_notes: release.body.trim().to_string(),
        html_url: if release.html_url.trim().is_empty() {
            GITHUB_RELEASES_URL.to_string()
        } else {
            release.html_url
        },
        asset_name: best_asset.map(|a| a.name.clone()),
        asset_download_url: best_asset.map(|a| a.browser_download_url.clone()),
        asset_size: best_asset.map(|a| a.size).unwrap_or(0),
        no_release_yet: false,
    })
}

fn find_exe_recursive(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if let Some(found) = find_exe_recursive(&p) {
                return Some(found);
            }
        } else if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            let lower = name.to_ascii_lowercase();
            if lower == "fluxroute.exe"
                || (lower.ends_with(".exe") && !lower.contains("mihomo"))
            {
                return Some(p);
            }
        }
    }
    None
}

pub fn download_and_stage_update(
    download_url: &str,
    asset_name: &str,
    proxy_port: Option<u16>,
) -> Result<PathBuf> {
    let updates_dir = app_data_dir().join("updates");
    fs::create_dir_all(&updates_dir).context("创建更新缓存目录失败")?;

    let safe_name: String = asset_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let dst_path = updates_dir.join(&safe_name);

    let mut resp = http_get_with_fallback(
        download_url,
        "application/octet-stream",
        proxy_port,
        180,
    )?;
    let status = resp.status().as_u16();
    if status >= 400 {
        return Err(anyhow!("下载更新包失败，HTTP {status}"));
    }

    let mut reader = resp.body_mut().as_reader();
    let mut out = File::create(&dst_path).context("创建本地更新文件失败")?;
    io::copy(&mut reader, &mut out).context("写入更新文件失败")?;

    if safe_name.to_ascii_lowercase().ends_with(".exe") {
        return Ok(dst_path);
    }

    if safe_name.to_ascii_lowercase().ends_with(".zip") {
        let extract_dir = updates_dir.join("extracted");
        let _ = fs::remove_dir_all(&extract_dir);
        fs::create_dir_all(&extract_dir).context("创建解压目录失败")?;

        let mut cmd = Command::new("tar");
        cmd.arg("-xf").arg(&dst_path).arg("-C").arg(&extract_dir);
        #[cfg(target_os = "windows")]
        cmd.creation_flags(CREATE_NO_WINDOW);
        let status = cmd.status().context("调用系统 tar 解压更新包失败")?;
        if !status.success() {
            return Err(anyhow!("解压更新包失败，退出码 {:?}", status.code()));
        }

        return find_exe_recursive(&extract_dir)
            .ok_or_else(|| anyhow!("更新压缩包中未找到 fluxroute.exe"));
    }

    Err(anyhow!("不支持的更新包格式：{asset_name}"))
}

pub fn launch_windows_self_update(staged_exe: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let current_exe = std::env::current_exe().context("无法获取当前程序路径")?;
        let updates_dir = app_data_dir().join("updates");
        fs::create_dir_all(&updates_dir)?;
        let script_path = updates_dir.join("apply_update.cmd");

        let src = staged_exe.display().to_string();
        let dst = current_exe.display().to_string();
        let script = format!(
            "@echo off\r\n\
            chcp 65001 >nul\r\n\
            set \"SRC={src}\"\r\n\
            set \"DST={dst}\"\r\n\
            set /a tries=0\r\n\
            :retry\r\n\
            timeout /t 1 /nobreak >nul\r\n\
            copy /Y \"%SRC%\" \"%DST%\" >nul 2>&1\r\n\
            if errorlevel 1 (\r\n\
                set /a tries+=1\r\n\
                if %tries% LSS 15 goto retry\r\n\
                exit /b 1\r\n\
            )\r\n\
            start \"\" \"%DST%\"\r\n\
            del /F /Q \"%SRC%\" >nul 2>&1\r\n\
            exit /b 0\r\n"
        );
        fs::write(&script_path, script).context("写入自动更新脚本失败")?;

        Command::new("cmd.exe")
            .args(["/C", &script_path.display().to_string()])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .context("启动自动更新替换进程失败")?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = staged_exe;
        Err(anyhow!("仅支持 Windows 平台自动替换更新"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_semver_versions_accurately() {
        assert!(is_newer_version("0.2.0", "v0.2.1"));
        assert!(is_newer_version("0.2.0", "0.10.0"));
        assert!(is_newer_version("0.2.0", "1.0.0"));
        assert!(!is_newer_version("0.2.0", "v0.2.0"));
        assert!(!is_newer_version("0.2.1", "v0.2.0"));
    }
}
