use anyhow::{Context, Result, anyhow};
use serde_yaml::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::models::{ProxyNodeInfo, SubscriptionRecord};
use crate::state_store::{app_data_dir, find_clash_verge_data_dir};

#[derive(Debug, Clone)]
pub struct ExtraSubscriptionProxy {
    pub unique_name: String,
    pub original_name: String,
    pub subscription_name: String,
    pub node_type: String,
    pub raw_proxy: Value,
}

#[derive(Debug, Clone)]
pub struct LoadedSubscriptions {
    pub extra_proxies: Vec<ExtraSubscriptionProxy>,
    pub active_profile_node_names: HashSet<String>,
}

pub fn profiles_dir() -> PathBuf {
    app_data_dir().join("profiles")
}

pub fn subscriptions_file_path() -> PathBuf {
    app_data_dir().join("subscriptions.json")
}

pub fn load_subscriptions() -> Vec<SubscriptionRecord> {
    let Ok(content) = fs::read_to_string(subscriptions_file_path()) else {
        return Vec::new();
    };
    serde_json::from_str(&content).unwrap_or_default()
}

pub fn save_subscriptions(subs: &[SubscriptionRecord]) -> Result<()> {
    fs::create_dir_all(app_data_dir())?;
    let json = serde_json::to_string_pretty(subs)?;
    fs::write(subscriptions_file_path(), json)?;
    Ok(())
}

pub fn profile_yaml_path(sub: &SubscriptionRecord) -> PathBuf {
    profiles_dir().join(&sub.file_name)
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn fetch_subscription_yaml(
    url: &str,
) -> Result<(String, usize, u64, u64, u64, u64)> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(20)))
        .build();
    let agent: ureq::Agent = config.into();

    let mut resp = agent
        .get(url)
        .header("User-Agent", "clash-verge/v2.2.3 mihomo/1.19.33")
        .call()
        .with_context(|| format!("下载订阅失败: {url}"))?;

    let userinfo = resp
        .headers()
        .get("subscription-userinfo")
        .and_then(|v| v.to_str().ok())
        .map(parse_subscription_userinfo)
        .unwrap_or((0, 0, 0, 0));

    let body = resp
        .body_mut()
        .read_to_string()
        .context("读取订阅响应内容失败")?;

    let node_count = count_valid_proxies(&body)?;
    Ok((body, node_count, userinfo.0, userinfo.1, userinfo.2, userinfo.3))
}

fn count_valid_proxies(yaml_str: &str) -> Result<usize> {
    let doc: Value = serde_yaml::from_str(yaml_str)
        .context("订阅内容不是有效的 Clash/Mihomo YAML 格式")?;
    let count = doc
        .get("proxies")
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter(|p| {
                    p.get("name").and_then(|v| v.as_str()).is_some()
                        && p.get("type").and_then(|v| v.as_str()).is_some()
                })
                .count()
        })
        .unwrap_or(0);

    if count == 0 {
        return Err(anyhow!("订阅 YAML 中未解析到任何有效节点 (proxies 为空)"));
    }
    Ok(count)
}

fn parse_subscription_userinfo(header: &str) -> (u64, u64, u64, u64) {
    let mut upload = 0u64;
    let mut download = 0u64;
    let mut total = 0u64;
    let mut expire = 0u64;

    for part in header.split(';') {
        if let Some((k, v)) = part.trim().split_once('=') {
            let val = v.trim().parse::<u64>().unwrap_or(0);
            match k.trim().to_ascii_lowercase().as_str() {
                "upload" => upload = val,
                "download" => download = val,
                "total" => total = val,
                "expire" => expire = val,
                _ => {}
            }
        }
    }
    (upload, download, total, expire)
}

pub fn add_subscription_from_url(name: &str, url: &str) -> Result<SubscriptionRecord> {
    let clean_url = url.trim();
    if clean_url.is_empty() {
        return Err(anyhow!("订阅链接不能为空"));
    }

    let (body, node_count, upload, download, total, expire) = fetch_subscription_yaml(clean_url)?;
    let id = uuid::Uuid::new_v4().to_string();
    let file_name = format!("{id}.yaml");
    let clean_name = if name.trim().is_empty() {
        "未命名订阅".to_string()
    } else {
        name.trim().to_string()
    };

    fs::create_dir_all(profiles_dir())?;
    fs::write(profiles_dir().join(&file_name), body)?;

    let mut subs = load_subscriptions();
    let record = SubscriptionRecord {
        id,
        name: clean_name,
        url: clean_url.to_string(),
        file_name,
        include_in_aggregation: true,
        node_count,
        upload_bytes: upload,
        download_bytes: download,
        total_bytes: total,
        expire_ts: expire,
        updated_at: now_unix(),
    };
    subs.push(record.clone());
    save_subscriptions(&subs)?;
    Ok(record)
}

pub fn update_subscription_by_id(id: &str) -> Result<SubscriptionRecord> {
    let mut subs = load_subscriptions();
    let idx = subs
        .iter()
        .position(|s| s.id == id)
        .ok_or_else(|| anyhow!("未找到订阅记录"))?;

    let url = subs[idx].url.clone();
    if url.trim().is_empty() {
        return Err(anyhow!("该订阅为本地导入且无远程 URL"));
    }

    let (body, node_count, upload, download, total, expire) = fetch_subscription_yaml(&url)?;
    fs::create_dir_all(profiles_dir())?;
    fs::write(profile_yaml_path(&subs[idx]), body)?;

    subs[idx].node_count = node_count;
    subs[idx].upload_bytes = upload;
    subs[idx].download_bytes = download;
    subs[idx].total_bytes = total;
    subs[idx].expire_ts = expire;
    subs[idx].updated_at = now_unix();
    let updated = subs[idx].clone();
    save_subscriptions(&subs)?;
    Ok(updated)
}

pub fn import_from_clash_verge() -> Result<(usize, Option<String>)> {
    let cv_dir = find_clash_verge_data_dir()
        .ok_or_else(|| anyhow!("未在本机找到 Clash Verge 数据目录"))?;
    let profiles_yaml = cv_dir.join("profiles.yaml");
    let content = fs::read_to_string(&profiles_yaml)
        .with_context(|| format!("无法读取 {}", profiles_yaml.display()))?;
    let doc: Value = serde_yaml::from_str(&content)?;

    let current_uid = doc.get("current").and_then(|v| v.as_str()).unwrap_or("");
    let items = doc
        .get("items")
        .and_then(|v| v.as_sequence())
        .ok_or_else(|| anyhow!("profiles.yaml 中未找到订阅列表"))?;

    fs::create_dir_all(profiles_dir())?;
    let mut existing = load_subscriptions();
    let mut imported_count = 0usize;
    let mut suggested_active_id: Option<String> = None;

    for item in items {
        let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if kind != "remote" && kind != "local" {
            continue;
        }
        let uid = item.get("uid").and_then(|v| v.as_str()).unwrap_or("");
        let src_file = match item.get("file").and_then(|v| v.as_str()) {
            Some(f) if !f.is_empty() => f,
            _ => continue,
        };
        let src_path = cv_dir.join("profiles").join(src_file);
        if !src_path.is_file() {
            continue;
        }
        let Ok(yaml_body) = fs::read_to_string(&src_path) else {
            continue;
        };
        let Ok(node_count) = count_valid_proxies(&yaml_body) else {
            continue;
        };

        let raw_name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(uid)
            .trim()
            .to_string();
        let url = item
            .get("url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let extra = item.get("extra");
        let upload = extra.and_then(|e| e.get("upload")).and_then(|v| v.as_u64()).unwrap_or(0);
        let download = extra.and_then(|e| e.get("download")).and_then(|v| v.as_u64()).unwrap_or(0);
        let total = extra.and_then(|e| e.get("total")).and_then(|v| v.as_u64()).unwrap_or(0);
        let expire = extra.and_then(|e| e.get("expire")).and_then(|v| v.as_u64()).unwrap_or(0);

        let already = existing.iter().find(|s| {
            (!url.is_empty() && s.url == url) || s.id == uid
        });

        if let Some(found) = already {
            if uid == current_uid {
                suggested_active_id = Some(found.id.clone());
            }
            continue;
        }

        let id = if uid.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            uid.to_string()
        };
        let file_name = format!("{id}.yaml");
        fs::write(profiles_dir().join(&file_name), &yaml_body)?;

        let rec = SubscriptionRecord {
            id: id.clone(),
            name: raw_name,
            url,
            file_name,
            include_in_aggregation: true,
            node_count,
            upload_bytes: upload,
            download_bytes: download,
            total_bytes: total,
            expire_ts: expire,
            updated_at: now_unix(),
        };
        if uid == current_uid {
            suggested_active_id = Some(id);
        }
        existing.push(rec);
        imported_count += 1;
    }

    if suggested_active_id.is_none() {
        suggested_active_id = existing.first().map(|s| s.id.clone());
    }

    save_subscriptions(&existing)?;
    Ok((imported_count, suggested_active_id))
}

pub fn load_aggregated_proxies(
    subs: &[SubscriptionRecord],
    active_sub_id: Option<&str>,
) -> LoadedSubscriptions {
    let mut extra_proxies = Vec::new();
    let mut active_profile_node_names = HashSet::new();
    let mut sub_name_counts: HashMap<String, usize> = HashMap::new();
    let mut used_unique_names: HashSet<String> = HashSet::new();

    if let Some(active_id) = active_sub_id
        && let Some(active_sub) = subs.iter().find(|s| s.id == active_id)
        && let Ok(yaml_str) = fs::read_to_string(profile_yaml_path(active_sub))
        && let Ok(doc) = serde_yaml::from_str::<Value>(&yaml_str)
        && let Some(proxies) = doc.get("proxies").and_then(|v| v.as_sequence())
    {
        for p in proxies {
            if let Some(name) = p.get("name").and_then(|v| v.as_str()) {
                active_profile_node_names.insert(name.to_string());
                used_unique_names.insert(name.to_string());
            }
        }
    }

    for sub in subs {
        let count = sub_name_counts.entry(sub.name.clone()).or_insert(0);
        *count += 1;
        let sub_display = if *count == 1 {
            sub.name.clone()
        } else {
            format!("{} ({})", sub.name, *count)
        };

        let is_active = active_sub_id == Some(sub.id.as_str());
        if is_active || !sub.include_in_aggregation {
            continue;
        }

        let Ok(yaml_str) = fs::read_to_string(profile_yaml_path(sub)) else {
            continue;
        };
        let Ok(doc) = serde_yaml::from_str::<Value>(&yaml_str) else {
            continue;
        };
        let Some(proxies) = doc.get("proxies").and_then(|v| v.as_sequence()) else {
            continue;
        };

        for proxy_val in proxies {
            let Some(mut mapping) = proxy_val.as_mapping().cloned() else {
                continue;
            };
            let Some(orig_name) = mapping
                .get(&Value::String("name".to_string()))
                .and_then(|v| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(node_type) = mapping
                .get(&Value::String("type".to_string()))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
            else {
                continue;
            };
            // Ensure required server/port exist for standard nodes to avoid Mihomo boot errors
            if mapping.get(&Value::String("server".to_string())).is_none() {
                continue;
            }

            let base_unique = format!("[{sub_display}] {orig_name}");
            let mut unique_name = base_unique.clone();
            let mut suffix = 2usize;
            while used_unique_names.contains(&unique_name) {
                unique_name = format!("{base_unique} #{suffix}");
                suffix += 1;
            }
            used_unique_names.insert(unique_name.clone());

            mapping.insert(
                Value::String("name".to_string()),
                Value::String(unique_name.clone()),
            );

            extra_proxies.push(ExtraSubscriptionProxy {
                unique_name,
                original_name: orig_name,
                subscription_name: sub_display.clone(),
                node_type,
                raw_proxy: Value::Mapping(mapping),
            });
        }
    }

    LoadedSubscriptions {
        extra_proxies,
        active_profile_node_names,
    }
}

pub fn merge_proxies_with_subscriptions(
    live_proxies: Vec<ProxyNodeInfo>,
    active_sub_name: Option<&str>,
    loaded: &LoadedSubscriptions,
) -> Vec<ProxyNodeInfo> {
    let mut live_by_name: HashMap<String, ProxyNodeInfo> = live_proxies
        .into_iter()
        .map(|mut p| {
            if !p.is_builtin && !p.is_group && loaded.active_profile_node_names.contains(&p.name) {
                p.subscription_name = active_sub_name.map(|s| s.to_string());
            }
            (p.name.clone(), p)
        })
        .collect();

    for extra in &loaded.extra_proxies {
        if let Some(existing) = live_by_name.get_mut(&extra.unique_name) {
            existing.subscription_name = Some(extra.subscription_name.clone());
            existing.original_name = extra.original_name.clone();
            existing.is_active_profile = false;
        } else {
            live_by_name.insert(
                extra.unique_name.clone(),
                ProxyNodeInfo {
                    name: extra.unique_name.clone(),
                    original_name: extra.original_name.clone(),
                    subscription_name: Some(extra.subscription_name.clone()),
                    node_type: extra.node_type.clone(),
                    is_group: false,
                    is_builtin: false,
                    is_active_profile: false,
                    now: None,
                    latest_delay_ms: None,
                    all_members: Vec::new(),
                },
            );
        }
    }

    let mut result: Vec<ProxyNodeInfo> = live_by_name.into_values().collect();
    result.sort_by(|a, b| {
        let rank = |p: &ProxyNodeInfo| -> u8 {
            if p.is_builtin {
                0
            } else if p.is_group {
                1
            } else if p.is_active_profile {
                2
            } else {
                3
            }
        };
        rank(a)
            .cmp(&rank(b))
            .then_with(|| a.subscription_name.cmp(&b.subscription_name))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    result
}
