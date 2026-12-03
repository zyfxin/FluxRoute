use anyhow::{Context, Result, anyhow};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use crate::models::{LiveConnectionInfo, MihomoStatus, ProxyNodeInfo};

const DELAY_TEST_URL: &str = "https://www.gstatic.com/generate_204";
const ERROR_PIPE_BUSY: i32 = 231;

#[derive(Debug, Clone)]
pub struct MihomoPipeClient {
    pipe_name: String,
    secret: Option<String>,
}

impl MihomoPipeClient {
    pub fn new(pipe_name: impl Into<String>, secret: Option<String>) -> Self {
        Self {
            pipe_name: pipe_name.into(),
            secret,
        }
    }

    pub fn ping(&self) -> bool {
        matches!(self.request("GET", "/version", None), Ok((200..=299, _)))
    }

    fn open_pipe_with_retry(&self) -> Result<File> {
        let pipe_path = format!(r"\\.\pipe\{}", self.pipe_name);
        let mut last_err = None;
        for attempt in 0..24 {
            match OpenOptions::new().read(true).write(true).open(&pipe_path) {
                Ok(file) => return Ok(file),
                Err(err) => {
                    let is_busy = err.raw_os_error() == Some(ERROR_PIPE_BUSY);
                    last_err = Some(err);
                    if is_busy {
                        thread::sleep(Duration::from_millis(12 + (attempt as u64).min(8) * 5));
                        continue;
                    }
                    break;
                }
            }
        }
        Err(last_err
            .map(anyhow::Error::from)
            .unwrap_or_else(|| anyhow!("管道不可用")))
        .with_context(|| format!("无法连接本地内核管道 ({pipe_path})"))
    }

    fn request(&self, method: &str, path: &str, body: Option<&str>) -> Result<(u16, String)> {
        let mut pipe = self.open_pipe_with_retry()?;

        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
        if let Some(secret) = &self.secret
            && !secret.is_empty()
        {
            req.push_str(&format!("Authorization: Bearer {secret}\r\n"));
        }

        if let Some(json) = body {
            req.push_str("Content-Type: application/json\r\n");
            req.push_str(&format!("Content-Length: {}\r\n", json.len()));
            req.push_str("\r\n");
            req.push_str(json);
        } else {
            req.push_str("\r\n");
        }

        pipe.write_all(req.as_bytes())?;
        pipe.flush()?;

        read_http_response(pipe)
    }

    pub fn get_standalone_status(
        &self,
        core_running: bool,
        is_admin: bool,
        core_path: Option<String>,
        system_proxy_enabled: bool,
        _active_subscription_name: Option<String>,
    ) -> MihomoStatus {
        let mut status = MihomoStatus {
            core_running,
            is_admin,
            core_path,
            system_proxy_enabled,
            mode: "rule".to_string(),
            ..Default::default()
        };

        if !core_running {
            status.error_message = Some("Mihomo 内核尚未启动".to_string());
            return status;
        }

        match self.request("GET", "/version", None) {
            Ok((code, body)) if (200..300).contains(&code) => {
                if let Ok(v) = serde_json::from_str::<Value>(&body) {
                    status.version = v.get("version").and_then(|x| x.as_str()).map(|s| s.to_string());
                }
            }
            Ok((code, body)) => {
                status.error_message = Some(format!("HTTP {code}: {body}"));
                return status;
            }
            Err(err) => {
                status.error_message = Some(err.to_string());
                return status;
            }
        }

        match self.request("GET", "/configs", None) {
            Ok((code, body)) if (200..300).contains(&code) => {
                if let Ok(cfg) = serde_json::from_str::<Value>(&body) {
                    if let Some(mode) = cfg.get("mode").and_then(|x| x.as_str()) {
                        status.mode = mode.to_string();
                    }
                    if let Some(port) = cfg.get("mixed-port").and_then(|x| x.as_u64()) {
                        status.mixed_port = port as u16;
                    }
                    if let Some(tun) = cfg.get("tun").and_then(|x| x.get("enable")).and_then(|x| x.as_bool()) {
                        status.tun_enabled = tun;
                    }
                }
                status.is_connected = true;
            }
            Ok((code, body)) => {
                status.error_message = Some(format!("读取配置失败 ({code}): {body}"));
                return status;
            }
            Err(err) => {
                status.error_message = Some(err.to_string());
                return status;
            }
        }

        if let Ok((200..=299, body)) = self.request("GET", "/connections", None)
            && let Ok(json) = serde_json::from_str::<Value>(&body)
        {
            status.upload_total = json.get("uploadTotal").and_then(|v| v.as_u64()).unwrap_or(0);
            status.download_total = json.get("downloadTotal").and_then(|v| v.as_u64()).unwrap_or(0);
        }

        status
    }

    pub fn get_proxies(&self) -> Result<Vec<ProxyNodeInfo>> {
        let (code, body) = self.request("GET", "/proxies", None)?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("读取节点列表失败 ({code}): {body}"));
        }

        let json: Value = serde_json::from_str(&body)?;
        let Some(proxies_obj) = json.get("proxies").and_then(|v| v.as_object()) else {
            return Ok(Vec::new());
        };

        let mut list = Vec::new();
        for (name, val) in proxies_obj {
            if matches!(
                name.as_str(),
                "COMPATIBLE" | "PASS" | "PASS-RULE" | "REJECT-DROP"
            ) {
                continue;
            }

            let node_type = val
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let now = val.get("now").and_then(|v| v.as_str()).map(|s| s.to_string());
            let all_members: Vec<String> = val
                .get("all")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            let latest_delay_ms = val
                .get("history")
                .and_then(|v| v.as_array())
                .and_then(|arr| arr.last())
                .and_then(|item| item.get("delay"))
                .and_then(|d| d.as_u64());

            let is_builtin = matches!(name.as_str(), "DIRECT" | "REJECT");
            let is_group = !is_builtin
                && (!all_members.is_empty()
                    || matches!(
                        node_type.as_str(),
                        "Selector" | "URLTest" | "Fallback" | "LoadBalance" | "Relay"
                    ));

            list.push(ProxyNodeInfo {
                name: name.clone(),
                original_name: name.clone(),
                subscription_name: None,
                node_type,
                is_group,
                is_builtin,
                is_active_profile: true,
                now,
                latest_delay_ms,
                all_members,
            });
        }

        list.sort_by(|a, b| {
            let rank = |p: &ProxyNodeInfo| -> u8 {
                if p.is_builtin {
                    0
                } else if p.is_group {
                    1
                } else {
                    2
                }
            };
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });

        Ok(list)
    }

    pub fn select_group_proxy(&self, group_name: &str, proxy_name: &str) -> Result<()> {
        let encoded_group = percent_encode(group_name);
        let payload = serde_json::json!({ "name": proxy_name }).to_string();
        let (code, body) = self.request("PUT", &format!("/proxies/{encoded_group}"), Some(&payload))?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("切换节点失败 ({code}): {body}"));
        }
        Ok(())
    }

    pub fn test_proxy_delay(&self, proxy_name: &str, timeout_ms: u32) -> Result<Option<u64>> {
        let encoded_name = percent_encode(proxy_name);
        let encoded_url = percent_encode(DELAY_TEST_URL);
        let path = format!("/proxies/{encoded_name}/delay?timeout={timeout_ms}&url={encoded_url}");
        let (code, body) = self.request("GET", &path, None)?;
        if !(200..300).contains(&code) {
            return Ok(None);
        }

        let json: Value = serde_json::from_str(&body)?;
        Ok(json
            .get("delay")
            .and_then(|d| d.as_u64())
            .filter(|&ms| ms > 0))
    }

    /// Uses Mihomo's native concurrent `/group/{name}/delay` endpoint to test every node in a
    /// policy group in parallel inside the core. Returns a map of reachable `node -> delay_ms`.
    pub fn test_group_delay(&self, group_name: &str, timeout_ms: u32) -> Result<HashMap<String, u64>> {
        let encoded_group = percent_encode(group_name);
        let encoded_url = percent_encode(DELAY_TEST_URL);
        let path = format!("/group/{encoded_group}/delay?timeout={timeout_ms}&url={encoded_url}");
        let (code, body) = self.request("GET", &path, None)?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("分组测速接口返回 {code}: {body}"));
        }
        let json: Value = serde_json::from_str(&body)?;
        let mut out = HashMap::new();
        if let Some(obj) = json.as_object() {
            for (k, v) in obj {
                if let Some(ms) = v.as_u64().filter(|&d| d > 0) {
                    out.insert(k.clone(), ms);
                }
            }
        }
        Ok(out)
    }

    /// Tests a list of proxy names concurrently using a bounded worker pool.
    /// Returns `Some(ms)` for reachable nodes and `None` for timeouts / unreachable nodes.
    pub fn test_proxies_delay_concurrent(
        &self,
        names: &[String],
        timeout_ms: u32,
        concurrency: usize,
    ) -> HashMap<String, Option<u64>> {
        if names.is_empty() {
            return HashMap::new();
        }
        let workers = concurrency.max(1).min(names.len());
        let cursor = AtomicUsize::new(0);
        let results: Mutex<HashMap<String, Option<u64>>> =
            Mutex::new(HashMap::with_capacity(names.len()));

        thread::scope(|s| {
            for _ in 0..workers {
                let cursor_ref = &cursor;
                let results_ref = &results;
                s.spawn(move || {
                    loop {
                        let idx = cursor_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= names.len() {
                            break;
                        }
                        let name = &names[idx];
                        let delay = self.test_proxy_delay(name, timeout_ms).ok().flatten();
                        if let Ok(mut guard) = results_ref.lock() {
                            guard.insert(name.clone(), delay);
                        }
                    }
                });
            }
        });

        results.into_inner().unwrap_or_default()
    }

    pub fn set_tun_enabled(&self, enabled: bool) -> Result<()> {
        let payload = serde_json::json!({ "tun": { "enable": enabled } }).to_string();
        let (code, body) = self.request("PATCH", "/configs", Some(&payload))?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("切换 TUN 模式失败 ({code}): {body}"));
        }
        Ok(())
    }

    pub fn is_tun_enabled(&self) -> Option<bool> {
        let (code, body) = self.request("GET", "/configs", None).ok()?;
        if !(200..300).contains(&code) {
            return None;
        }
        let cfg: Value = serde_json::from_str(&body).ok()?;
        cfg.get("tun")?.get("enable")?.as_bool()
    }

    pub fn put_configs_file(&self, yaml_path: &Path, force: bool) -> Result<()> {
        let payload = serde_json::json!({ "path": yaml_path.display().to_string() }).to_string();
        let uri = if force { "/configs?force=true" } else { "/configs" };
        let (code, body) = self.request("PUT", uri, Some(&payload))?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("Mihomo 重载配置失败 ({code}): {body}"));
        }
        Ok(())
    }

    pub fn flush_fakeip_cache(&self) -> Result<()> {
        let (code, body) = self.request("POST", "/cache/fakeip/flush", None)?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("清理 FakeIP 缓存失败 ({code}): {body}"));
        }
        Ok(())
    }

    pub fn get_connections(&self) -> Result<(u64, u64, Vec<LiveConnectionInfo>)> {
        let (code, body) = self.request("GET", "/connections", None)?;
        if !(200..300).contains(&code) {
            return Err(anyhow!("读取实时连接失败 ({code}): {body}"));
        }

        let json: Value = serde_json::from_str(&body)?;
        let up_total = json.get("uploadTotal").and_then(|v| v.as_u64()).unwrap_or(0);
        let down_total = json.get("downloadTotal").and_then(|v| v.as_u64()).unwrap_or(0);
        let Some(conns) = json.get("connections").and_then(|v| v.as_array()) else {
            return Ok((up_total, down_total, Vec::new()));
        };

        let mut out = Vec::with_capacity(conns.len());
        for c in conns {
            let id = c.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let upload_bytes = c.get("upload").and_then(|v| v.as_u64()).unwrap_or(0);
            let download_bytes = c.get("download").and_then(|v| v.as_u64()).unwrap_or(0);
            let rule_type = c.get("rule").and_then(|v| v.as_str()).unwrap_or("");
            let rule_payload = c.get("rulePayload").and_then(|v| v.as_str()).unwrap_or("");
            let rule = if rule_payload.is_empty() {
                rule_type.to_string()
            } else {
                format!("{rule_type}:{rule_payload}")
            };

            let chains = c
                .get("chains")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();

            let meta = c.get("metadata");
            let process_name = meta
                .and_then(|m| m.get("process"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let process_path = meta
                .and_then(|m| m.get("processPath"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let host = meta
                .and_then(|m| m.get("host"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let destination_ip = meta
                .and_then(|m| m.get("destinationIP"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let destination_port = meta
                .and_then(|m| m.get("destinationPort"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let network = meta
                .and_then(|m| m.get("network"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();

            out.push(LiveConnectionInfo {
                id,
                process_name,
                process_path,
                host,
                destination_ip,
                destination_port,
                network,
                rule,
                chains,
                upload_bytes,
                download_bytes,
            });
        }

        Ok((up_total, down_total, out))
    }

    pub fn close_connection(&self, id: &str) -> Result<()> {
        if id.is_empty() {
            return Ok(());
        }
        let encoded = percent_encode(id);
        let _ = self.request("DELETE", &format!("/connections/{encoded}"), None)?;
        Ok(())
    }

    pub fn close_all_connections(&self) -> Result<()> {
        let _ = self.request("DELETE", "/connections", None)?;
        Ok(())
    }

    pub fn close_connections_for_processes(&self, process_names: &[String]) -> Result<usize> {
        let targets: HashSet<String> = process_names
            .iter()
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_lowercase())
            .collect();
        if targets.is_empty() {
            return Ok(0);
        }

        let (_, _, conns) = self.get_connections()?;
        let mut closed = 0;
        for c in conns {
            if targets.contains(&c.process_name.to_ascii_lowercase()) {
                let _ = self.close_connection(&c.id);
                closed += 1;
            }
        }
        Ok(closed)
    }
}

fn read_http_response<R: Read>(stream: R) -> Result<(u16, String)> {
    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    reader.read_line(&mut status_line)?;
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| anyhow!("无效 HTTP 状态行: {status_line}"))?;

    let mut headers: HashMap<String, String> = HashMap::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));

    let body_bytes = if is_chunked {
        read_chunked_body(&mut reader)?
    } else if let Some(len) = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
    {
        let mut buf = vec![0u8; len];
        reader.read_exact(&mut buf)?;
        buf
    } else {
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf)?;
        buf
    };

    Ok((status_code, String::from_utf8_lossy(&body_bytes).to_string()))
}

fn read_chunked_body<R: BufRead>(reader: &mut R) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let mut size_line = String::new();
        let n = reader.read_line(&mut size_line)?;
        if n == 0 {
            break;
        }
        let hex = size_line.split(';').next().unwrap_or("").trim();
        if hex.is_empty() {
            continue;
        }
        let chunk_size = usize::from_str_radix(hex, 16)
            .with_context(|| format!("无效 chunk 长度: {hex}"))?;
        if chunk_size == 0 {
            break;
        }
        let mut chunk = vec![0u8; chunk_size];
        reader.read_exact(&mut chunk)?;
        out.extend_from_slice(&chunk);

        let mut crlf = String::new();
        let _ = reader.read_line(&mut crlf);
    }
    Ok(out)
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for byte in input.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    out
}
