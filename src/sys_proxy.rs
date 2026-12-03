use anyhow::{Context, Result};
use std::path::Path;
use std::ptr;

use crate::models::{DEFAULT_PROXY_BYPASS, SystemHostInfo};

#[cfg(target_os = "windows")]
use windows::Win32::Networking::WinInet::{
    INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED, InternetSetOptionW,
};
#[cfg(target_os = "windows")]
use windows::Win32::UI::Shell::{IsUserAnAdmin, ShellExecuteW};
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
#[cfg(target_os = "windows")]
use windows::core::PCWSTR;
#[cfg(target_os = "windows")]
use winreg::RegKey;
#[cfg(target_os = "windows")]
use winreg::enums::*;

const INTERNET_SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
const RUN_AUTOSTART_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const AUTOSTART_VALUE_NAME: &str = "FluxRoute";
const LEGACY_AUTOSTART_VALUE_NAME: &str = "VergeAppRouter";

pub fn is_user_admin() -> bool {
    #[cfg(target_os = "windows")]
    unsafe {
        IsUserAnAdmin().as_bool()
    }
    #[cfg(not(target_os = "windows"))]
    false
}

pub fn relaunch_as_admin() -> Result<()> {
    #[cfg(target_os = "windows")]
    unsafe {
        let exe = std::env::current_exe().context("无法获取当前程序路径")?;
        let exe_w: Vec<u16> = exe
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let verb_w: Vec<u16> = "runas\0".encode_utf16().collect();
        let ret = ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(exe_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if (ret.0 as isize) <= 32 {
            anyhow::bail!("请求管理员权限被取消或失败 (code={})", ret.0 as isize);
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    anyhow::bail!("仅支持 Windows")
}

pub fn is_system_proxy_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey(INTERNET_SETTINGS_KEY)
            && let Ok(val) = key.get_value::<u32, _>("ProxyEnable")
        {
            return val != 0;
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    false
}

pub fn set_windows_system_proxy(enable: bool, port: u16) -> Result<()> {
    set_windows_system_proxy_with_bypass(enable, port, DEFAULT_PROXY_BYPASS)
}

pub fn set_windows_system_proxy_with_bypass(
    enable: bool,
    port: u16,
    bypass: &str,
) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey(INTERNET_SETTINGS_KEY)
            .context("无法打开 Windows Internet Settings 注册表")?;

        let effective_bypass = if bypass.trim().is_empty() {
            DEFAULT_PROXY_BYPASS
        } else {
            bypass.trim()
        };

        if enable {
            key.set_value("ProxyEnable", &1u32)?;
            key.set_value("ProxyServer", &format!("127.0.0.1:{port}"))?;
            key.set_value("ProxyOverride", &effective_bypass)?;
        } else {
            key.set_value("ProxyEnable", &0u32)?;
        }

        unsafe {
            let _ = InternetSetOptionW(None, INTERNET_OPTION_SETTINGS_CHANGED, Some(ptr::null()), 0);
            let _ = InternetSetOptionW(None, INTERNET_OPTION_REFRESH, Some(ptr::null()), 0);
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (enable, port, bypass);
        Ok(())
    }
}

pub fn is_auto_launch_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        if let Ok(key) = hkcu.open_subkey(RUN_AUTOSTART_KEY)
            && let Ok(val) = key.get_value::<String, _>(AUTOSTART_VALUE_NAME)
        {
            return !val.trim().is_empty();
        }
        false
    }
    #[cfg(not(target_os = "windows"))]
    false
}

pub fn set_auto_launch(enable: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey(RUN_AUTOSTART_KEY)
            .context("无法访问 Windows 开机启动注册表")?;
        if enable {
            let exe = std::env::current_exe().context("无法获取当前程序路径")?;
            let quoted = format!("\"{}\"", exe.display());
            key.set_value(AUTOSTART_VALUE_NAME, &quoted)?;
            let _ = key.delete_value(LEGACY_AUTOSTART_VALUE_NAME);
        } else {
            let _ = key.delete_value(AUTOSTART_VALUE_NAME);
            let _ = key.delete_value(LEGACY_AUTOSTART_VALUE_NAME);
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enable;
        Ok(())
    }
}

pub fn open_url_in_browser(url: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    unsafe {
        let url_w: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        let verb_w: Vec<u16> = "open\0".encode_utf16().collect();
        let ret = ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(url_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if (ret.0 as isize) <= 32 {
            anyhow::bail!("无法打开链接: {url}");
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = url;
        Ok(())
    }
}

pub fn open_in_explorer(path: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .arg(path)
            .spawn()
            .with_context(|| format!("无法在资源管理器中打开: {}", path.display()))?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Ok(())
    }
}

/// Opens a config/YAML file in the user's default associated editor, falling back to Notepad if unassociated.
pub fn open_file_in_editor(path: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    unsafe {
        let path_str = path.display().to_string();
        let path_w: Vec<u16> = path_str.encode_utf16().chain(std::iter::once(0)).collect();
        let verb_w: Vec<u16> = "open\0".encode_utf16().collect();
        let ret = ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if (ret.0 as isize) <= 32 {
            std::process::Command::new("notepad.exe")
                .arg(path)
                .spawn()
                .with_context(|| format!("无法打开配置文件: {}", path.display()))?;
        }
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        Ok(())
    }
}

pub fn collect_system_host_info() -> SystemHostInfo {
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let arch = std::env::consts::ARCH.to_string();
    let computer_name = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Windows-PC".to_string());

    #[cfg(target_os = "windows")]
    let (os_display, mica_supported) = {
        let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
        if let Ok(key) = hklm.open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion") {
            let build_str: String = key.get_value("CurrentBuildNumber").unwrap_or_default();
            let build: u32 = build_str.trim().parse().unwrap_or(0);
            let display_ver: String = key.get_value("DisplayVersion").unwrap_or_default();
            let edition: String = key.get_value("EditionID").unwrap_or_default();
            let win_ver = if build >= 22000 {
                "Windows 11"
            } else {
                "Windows 10"
            };
            let ver_tag = if !display_ver.is_empty() {
                format!("{win_ver} {display_ver}")
            } else {
                win_ver.to_string()
            };
            let suffix = if !edition.is_empty() {
                format!("{ver_tag} {edition} (Build {build})")
            } else {
                format!("{ver_tag} (Build {build})")
            };
            (suffix, build >= 22621)
        } else {
            ("Windows (64-bit)".to_string(), false)
        }
    };

    #[cfg(not(target_os = "windows"))]
    let (os_display, mica_supported) = (std::env::consts::OS.to_string(), false);

    SystemHostInfo {
        os_display,
        computer_name,
        cpu_cores,
        arch,
        mica_supported,
    }
}
