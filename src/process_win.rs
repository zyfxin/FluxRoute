use std::collections::HashMap;
use std::path::Path;

use crate::models::{DiscoveredProcessInfo, LiveConnectionInfo};

#[cfg(target_os = "windows")]
use windows::Win32::Foundation::{CloseHandle, HANDLE};
#[cfg(target_os = "windows")]
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
#[cfg(target_os = "windows")]
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
#[cfg(target_os = "windows")]
use windows::core::PWSTR;

pub fn discover_running_processes(
    connections: &[LiveConnectionInfo],
) -> Vec<DiscoveredProcessInfo> {
    let mut conn_stats: HashMap<String, (usize, Option<String>)> = HashMap::new();
    for conn in connections {
        if conn.process_name.is_empty() {
            continue;
        }
        let key = conn.process_name.to_ascii_lowercase();
        let entry = conn_stats.entry(key).or_insert((0, None));
        entry.0 += 1;
        if entry.1.is_none() && !conn.chains.is_empty() {
            entry.1 = Some(conn.chain_summary());
        }
    }

    #[cfg(target_os = "windows")]
    let raw = enumerate_windows_processes();
    #[cfg(not(target_os = "windows"))]
    let raw: Vec<(u32, String, String)> = Vec::new();

    let mut dedup: HashMap<String, DiscoveredProcessInfo> = HashMap::new();
    for (pid, exe_name, exe_path) in raw {
        if exe_name.is_empty() {
            continue;
        }

        let key = if !exe_path.is_empty() {
            exe_path.to_ascii_lowercase()
        } else {
            exe_name.to_ascii_lowercase()
        };

        let is_system = is_likely_system_process(&exe_name, &exe_path);
        let display_name = exe_name
            .strip_suffix(".exe")
            .or_else(|| exe_name.strip_suffix(".EXE"))
            .unwrap_or(&exe_name)
            .to_string();

        let (active_connections, current_node) = conn_stats
            .get(&exe_name.to_ascii_lowercase())
            .cloned()
            .unwrap_or((0, None));

        dedup.entry(key).or_insert(DiscoveredProcessInfo {
            process_name: exe_name,
            display_name,
            executable_path: exe_path,
            pid,
            active_connections,
            current_node,
            is_system,
        });
    }

    // Also include processes seen in live Clash Verge connections if they just exited or weren't matched
    for conn in connections {
        if conn.process_name.is_empty() {
            continue;
        }
        let key = if !conn.process_path.is_empty() {
            conn.process_path.to_ascii_lowercase()
        } else {
            conn.process_name.to_ascii_lowercase()
        };

        if !dedup.values().any(|p| p.process_name.eq_ignore_ascii_case(&conn.process_name)) {
            let (active_connections, current_node) = conn_stats
                .get(&conn.process_name.to_ascii_lowercase())
                .cloned()
                .unwrap_or((0, None));
            let display_name = Path::new(&conn.process_name)
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| conn.process_name.clone());

            dedup.entry(key).or_insert(DiscoveredProcessInfo {
                process_name: conn.process_name.clone(),
                display_name,
                executable_path: conn.process_path.clone(),
                pid: 0,
                active_connections,
                current_node,
                is_system: is_likely_system_process(&conn.process_name, &conn.process_path),
            });
        }
    }

    let mut list: Vec<DiscoveredProcessInfo> = dedup.into_values().collect();
    list.sort_by(|a, b| {
        b.active_connections
            .cmp(&a.active_connections)
            .then_with(|| a.is_system.cmp(&b.is_system))
            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
    });
    list
}

fn is_likely_system_process(exe_name: &str, exe_path: &str) -> bool {
    let lower_name = exe_name.to_ascii_lowercase();
    if matches!(
        lower_name.as_str(),
        "system"
            | "registry"
            | "smss.exe"
            | "csrss.exe"
            | "wininit.exe"
            | "services.exe"
            | "lsass.exe"
            | "svchost.exe"
            | "fontdrvhost.exe"
            | "dwm.exe"
            | "conhost.exe"
            | "dllhost.exe"
            | "taskhostw.exe"
            | "sihost.exe"
            | "ctfmon.exe"
            | "runtimebroker.exe"
            | "searchindexer.exe"
            | "spoolsv.exe"
            | "audiodg.exe"
            | "msmpeng.exe"
            | "nissrv.exe"
            | "securityhealthservice.exe"
            | "clash-verge.exe"
            | "clash-verge-service.exe"
            | "verge-mihomo.exe"
            | "mihomo.exe"
            | "verge-app-router.exe"
            | "fluxroute.exe"
    ) {
        return true;
    }

    if exe_path.is_empty() {
        return true;
    }

    let lower_path = exe_path.to_ascii_lowercase();
    lower_path.starts_with(r"c:\windows\system32\")
        || lower_path.starts_with(r"c:\windows\syswow64\")
        || lower_path.starts_with(r"c:\windows\winsxs\")
}

#[cfg(target_os = "windows")]
fn enumerate_windows_processes() -> Vec<(u32, String, String)> {
    let mut results = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return results;
        };

        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _snap_guard = HandleGuard(snapshot);

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..end]);
                let exe_path = query_process_image_path(pid).unwrap_or_default();

                if pid > 4 {
                    results.push((pid, exe_name, exe_path));
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }
    }
    results
}

#[cfg(target_os = "windows")]
fn query_process_image_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);

        if ok && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}
