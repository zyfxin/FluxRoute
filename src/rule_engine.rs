use anyhow::{Context, Result};
use serde_yaml::{Mapping, Value};
use std::collections::HashSet;
use std::path::Path;

use crate::core_manager::STANDALONE_PIPE_NAME;
use crate::models::{AppRuleEntry, GatewayMode, ProcessMatchMode, RouterProfileState};
use crate::sub_manager::ExtraSubscriptionProxy;

pub const LAN_BYPASS_RULES: &[&str] = &[
    "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
    "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
    "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
    "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
    "IP-CIDR,169.254.0.0/16,DIRECT,no-resolve",
    "IP-CIDR6,::1/128,DIRECT,no-resolve",
    "IP-CIDR6,fe80::/10,DIRECT,no-resolve",
];

pub fn resolve_rule_target(
    target: &str,
    valid_targets: &HashSet<String>,
) -> Option<String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return None;
    }
    if valid_targets.contains(trimmed) {
        return Some(trimmed.to_string());
    }

    // Case 1: Rule pointed to unprefixed active node ("US ISP - Gbox"), which is now aggregated ("[Gbox Net] US ISP - Gbox")
    let suffix = format!("] {trimmed}");
    if let Some(found) = valid_targets.iter().find(|k| k.ends_with(&suffix)) {
        return Some(found.clone());
    }

    // Case 2: Rule pointed to prefixed aggregated node ("[Sub] NodeA"), and Sub is now the active profile ("NodeA")
    if let Some(rest) = trimmed.strip_prefix('[')
        && let Some((_, orig)) = rest.split_once("] ")
    {
        if valid_targets.contains(orig) {
            return Some(orig.to_string());
        }
        let orig_suffix = format!("] {orig}");
        if let Some(found) = valid_targets.iter().find(|k| k.ends_with(&orig_suffix)) {
            return Some(found.clone());
        }
    }

    None
}

pub fn build_resolved_app_rule_lines(
    rules: &[AppRuleEntry],
    valid_targets: &HashSet<String>,
) -> Vec<String> {
    rules
        .iter()
        .filter(|r| r.enabled)
        .filter_map(|r| {
            let resolved = resolve_rule_target(&r.target_proxy, valid_targets)?;
            let mut cloned = r.clone();
            cloned.target_proxy = resolved;
            build_mihomo_rule_line(&cloned)
        })
        .collect()
}

pub fn build_mihomo_rule_line(entry: &AppRuleEntry) -> Option<String> {
    let target = entry.target_proxy.trim();
    if target.is_empty() {
        return None;
    }

    match entry.match_mode {
        ProcessMatchMode::ProcessName => {
            let mut name = entry.process_name.trim().to_string();
            if name.is_empty() && !entry.executable_path.trim().is_empty() {
                name = Path::new(entry.executable_path.trim())
                    .file_name()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
            }
            if name.is_empty() {
                None
            } else {
                Some(format!("PROCESS-NAME,{name},{target}"))
            }
        }
        ProcessMatchMode::ProcessPath => {
            let path = entry.executable_path.trim();
            if path.is_empty() {
                None
            } else {
                Some(format!("PROCESS-PATH,{path},{target}"))
            }
        }
        ProcessMatchMode::DirectoryRegex => {
            let raw = entry.executable_path.trim();
            if raw.is_empty() {
                return None;
            }
            let p = Path::new(raw);
            let dir = if p.is_dir() {
                p.to_path_buf()
            } else {
                p.parent()?.to_path_buf()
            };
            let mut dir_str = dir.display().to_string();
            if !dir_str.ends_with('\\') && !dir_str.ends_with('/') {
                dir_str.push('\\');
            }
            let escaped = escape_go_regex(&dir_str);
            Some(format!("PROCESS-PATH-REGEX,(?i)^{escaped}.*,{target}"))
        }
    }
}

/// Escapes regex metacharacters for Go RE2 without escaping spaces.
pub fn escape_go_regex(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len() * 2);
    for ch in literal.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

pub fn build_standalone_config_yaml(
    active_profile_yaml: Option<&str>,
    state: &RouterProfileState,
    extra_proxies: &[ExtraSubscriptionProxy],
) -> Result<String> {
    let mut root_map = if let Some(yaml_str) = active_profile_yaml {
        let doc: Value = serde_yaml::from_str(yaml_str)
            .context("无法解析当前主订阅 YAML 配置")?;
        doc.as_mapping().cloned().unwrap_or_default()
    } else {
        Mapping::new()
    };

    // Core gateway runtime settings (driven by user settings)
    root_map.insert(
        Value::String("mixed-port".to_string()),
        Value::Number(serde_yaml::Number::from(state.mixed_port)),
    );
    root_map.insert(
        Value::String("allow-lan".to_string()),
        Value::Bool(state.allow_lan),
    );
    let log_level = match state.log_level.as_str() {
        "silent" | "error" | "warning" | "info" | "debug" => state.log_level.as_str(),
        _ => "info",
    };
    root_map.insert(
        Value::String("log-level".to_string()),
        Value::String(log_level.to_string()),
    );
    root_map.insert(Value::String("ipv6".to_string()), Value::Bool(state.ipv6));
    root_map.insert(
        Value::String("external-controller".to_string()),
        Value::String(String::new()),
    );
    root_map.insert(
        Value::String("external-controller-pipe".to_string()),
        Value::String(format!(r"\\.\pipe\{STANDALONE_PIPE_NAME}")),
    );
    root_map.insert(
        Value::String("unified-delay".to_string()),
        Value::Bool(state.unified_delay),
    );
    root_map.insert(
        Value::String("tcp-concurrent".to_string()),
        Value::Bool(state.tcp_concurrent),
    );

    let mut profile_cfg = Mapping::new();
    profile_cfg.insert(
        Value::String("store-selected".to_string()),
        Value::Bool(true),
    );
    root_map.insert(
        Value::String("profile".to_string()),
        Value::Mapping(profile_cfg),
    );

    // Ensure fresh installs automatically download GeoIP/GeoSite/MMDB/ASN via CDN accessible in China without needing Clash Verge
    let geox_key = Value::String("geox-url".to_string());
    if !root_map.contains_key(&geox_key) {
        let mut geox = Mapping::new();
        geox.insert(
            Value::String("geoip".to_string()),
            Value::String("https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geoip.dat".to_string()),
        );
        geox.insert(
            Value::String("geosite".to_string()),
            Value::String("https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/geosite.dat".to_string()),
        );
        geox.insert(
            Value::String("mmdb".to_string()),
            Value::String("https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/country.mmdb".to_string()),
        );
        geox.insert(
            Value::String("asn".to_string()),
            Value::String("https://testingcf.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/GeoLite2-ASN.mmdb".to_string()),
        );
        root_map.insert(geox_key, Value::Mapping(geox));
    }
    root_map
        .entry(Value::String("geo-auto-update".to_string()))
        .or_insert(Value::Bool(true));
    root_map
        .entry(Value::String("geo-update-interval".to_string()))
        .or_insert(Value::Number(168.into()));

    let tun_stack = match state.tun_stack.as_str() {
        "gvisor" | "system" | "mixed" => state.tun_stack.as_str(),
        _ => "gvisor",
    };
    let mut tun_cfg = Mapping::new();
    tun_cfg.insert(
        Value::String("enable".to_string()),
        Value::Bool(state.tun_enabled),
    );
    tun_cfg.insert(
        Value::String("device".to_string()),
        Value::String("FluxRoute".to_string()),
    );
    tun_cfg.insert(
        Value::String("stack".to_string()),
        Value::String(tun_stack.to_string()),
    );
    tun_cfg.insert(Value::String("auto-route".to_string()), Value::Bool(true));
    tun_cfg.insert(
        Value::String("strict-route".to_string()),
        Value::Bool(state.tun_strict_route),
    );
    tun_cfg.insert(
        Value::String("auto-detect-interface".to_string()),
        Value::Bool(true),
    );
    if state.tun_dns_hijack {
        tun_cfg.insert(
            Value::String("dns-hijack".to_string()),
            Value::Sequence(vec![Value::String("any:53".to_string())]),
        );
    }
    root_map.insert(Value::String("tun".to_string()), Value::Mapping(tun_cfg));

    let dns_mode = match state.dns_enhanced_mode.as_str() {
        "fake-ip" | "redir-host" => state.dns_enhanced_mode.as_str(),
        _ => "fake-ip",
    };
    let dns_key = Value::String("dns".to_string());
    if !root_map.contains_key(&dns_key) {
        let default_dns: Value = serde_yaml::from_str(
            r#"
enable: true
ipv6: true
default-nameserver:
  - 223.5.5.5
  - 119.29.29.29
enhanced-mode: fake-ip
fake-ip-range: 198.18.0.1/16
use-hosts: true
nameserver:
  - https://dns.alidns.com/dns-query
  - https://doh.pub/dns-query
"#,
        )?;
        root_map.insert(dns_key.clone(), default_dns);
    }
    if let Some(Value::Mapping(dns_map)) = root_map.get_mut(&dns_key) {
        dns_map.insert(Value::String("ipv6".to_string()), Value::Bool(state.ipv6));
        dns_map.insert(
            Value::String("enhanced-mode".to_string()),
            Value::String(dns_mode.to_string()),
        );
        // Strip deprecated `fallback-filter.geosite` from third-party subscriptions so Mihomo stays warning-free
        let ff_key = Value::String("fallback-filter".to_string());
        if let Some(Value::Mapping(ff_map)) = dns_map.get_mut(&ff_key) {
            ff_map.remove(&Value::String("geosite".to_string()));
        }
    }

    // Merge proxies from active profile + aggregated extra subscriptions
    let proxies_key = Value::String("proxies".to_string());
    let mut proxies_seq = root_map
        .get(&proxies_key)
        .and_then(|v| v.as_sequence())
        .cloned()
        .unwrap_or_default();

    let mut all_proxy_names: Vec<String> = Vec::new();
    let mut existing_names: HashSet<String> = HashSet::new();
    for p in &proxies_seq {
        if let Some(name) = p.get("name").and_then(|n| n.as_str()) {
            existing_names.insert(name.to_string());
            all_proxy_names.push(name.to_string());
        }
    }

    for extra in extra_proxies {
        if existing_names.insert(extra.unique_name.clone()) {
            proxies_seq.push(extra.raw_proxy.clone());
            all_proxy_names.push(extra.unique_name.clone());
        }
    }
    root_map.insert(proxies_key, Value::Sequence(proxies_seq));

    // Ensure proxy-groups exist and append "🌐 全部聚合节点" group when extra proxies exist
    let groups_key = Value::String("proxy-groups".to_string());
    let mut groups_seq = root_map
        .get(&groups_key)
        .and_then(|v| v.as_sequence())
        .cloned()
        .unwrap_or_default();

    // Upgrade legacy plain-HTTP health-check URLs inside subscriptions to HTTPS for reliability & zero warnings
    let url_key = Value::String("url".to_string());
    for g in &mut groups_seq {
        if let Some(Value::Mapping(gmap)) = Some(g)
            && let Some(Value::String(u)) = gmap.get_mut(&url_key)
            && u.starts_with("http://")
        {
            *u = "https://www.gstatic.com/generate_204".to_string();
        }
    }
    if let Some(Value::Mapping(providers_map)) =
        root_map.get_mut(&Value::String("proxy-providers".to_string()))
    {
        for (_, prov_val) in providers_map.iter_mut() {
            if let Value::Mapping(pmap) = prov_val
                && let Some(Value::Mapping(hc)) =
                    pmap.get_mut(&Value::String("health-check".to_string()))
                && let Some(Value::String(u)) = hc.get_mut(&url_key)
                && u.starts_with("http://")
            {
                *u = "https://www.gstatic.com/generate_204".to_string();
            }
        }
    }

    let has_agg_group = groups_seq.iter().any(|g| {
        g.get("name")
            .and_then(|n| n.as_str())
            .is_some_and(|s| s == "🌐 全部聚合节点")
    });
    if !has_agg_group && !all_proxy_names.is_empty() {
        let mut agg_proxies = all_proxy_names
            .iter()
            .cloned()
            .map(Value::String)
            .collect::<Vec<_>>();
        agg_proxies.push(Value::String("DIRECT".to_string()));

        let mut agg_group = Mapping::new();
        agg_group.insert(
            Value::String("name".to_string()),
            Value::String("🌐 全部聚合节点".to_string()),
        );
        agg_group.insert(
            Value::String("type".to_string()),
            Value::String("select".to_string()),
        );
        agg_group.insert(
            Value::String("proxies".to_string()),
            Value::Sequence(agg_proxies),
        );
        groups_seq.push(Value::Mapping(agg_group));
    }
    // Collect all valid outbound targets (builtins + proxies + proxy-groups) so missing nodes never break Mihomo boot
    let mut valid_targets: HashSet<String> = HashSet::from([
        "DIRECT".to_string(),
        "REJECT".to_string(),
        "PASS".to_string(),
    ]);
    for name in &all_proxy_names {
        valid_targets.insert(name.clone());
    }
    for g in &groups_seq {
        if let Some(name) = g.get("name").and_then(|n| n.as_str()) {
            valid_targets.insert(name.to_string());
        }
    }

    root_map.insert(groups_key, Value::Sequence(groups_seq));

    // Mode & Rules
    let mihomo_mode = match state.gateway_mode {
        GatewayMode::Rule | GatewayMode::OnlyConfiguredApps => "rule",
        GatewayMode::Global => "global",
        GatewayMode::Direct => "direct",
    };
    root_map.insert(
        Value::String("mode".to_string()),
        Value::String(mihomo_mode.to_string()),
    );

    let app_rules = build_resolved_app_rule_lines(&state.rules, &valid_targets);
    let profile_rules = root_map
        .get(&Value::String("rules".to_string()))
        .and_then(|v| v.as_sequence())
        .map(|seq| {
            seq.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    let mut final_rules = Vec::new();
    match state.gateway_mode {
        GatewayMode::OnlyConfiguredApps => {
            final_rules.extend(app_rules);
            for lan in LAN_BYPASS_RULES {
                final_rules.push((*lan).to_string());
            }
            final_rules.push("MATCH,DIRECT".to_string());
        }
        GatewayMode::Rule | GatewayMode::Global | GatewayMode::Direct => {
            final_rules.extend(app_rules);
            if profile_rules.is_empty() {
                for lan in LAN_BYPASS_RULES {
                    final_rules.push((*lan).to_string());
                }
                final_rules.push("MATCH,DIRECT".to_string());
            } else {
                final_rules.extend(profile_rules);
            }
        }
    }

    root_map.insert(
        Value::String("rules".to_string()),
        Value::Sequence(final_rules.into_iter().map(Value::String).collect()),
    );

    serde_yaml::to_string(&Value::Mapping(root_map)).context("序列化 Mihomo 配置失败")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_process_name_path_and_directory_rules() {
        let mut entry = AppRuleEntry::new(
            "Telegram",
            "Telegram.exe",
            r"D:\Apps\Telegram Desktop\Telegram.exe",
            "🇯🇵 日本-01",
        );
        assert_eq!(
            build_mihomo_rule_line(&entry).as_deref(),
            Some("PROCESS-NAME,Telegram.exe,🇯🇵 日本-01")
        );

        entry.match_mode = ProcessMatchMode::ProcessPath;
        assert_eq!(
            build_mihomo_rule_line(&entry).as_deref(),
            Some(r"PROCESS-PATH,D:\Apps\Telegram Desktop\Telegram.exe,🇯🇵 日本-01")
        );

        entry.match_mode = ProcessMatchMode::DirectoryRegex;
        assert_eq!(
            build_mihomo_rule_line(&entry).as_deref(),
            Some(r"PROCESS-PATH-REGEX,(?i)^D:\\Apps\\Telegram Desktop\\.*,🇯🇵 日本-01")
        );
    }

    #[test]
    fn standalone_config_supports_only_apps_and_standard_rule_mode() {
        let active_yaml = r#"
proxies:
  - name: Node-A
    type: ss
    server: 1.1.1.1
    port: 443
proxy-groups:
  - name: Proxy
    type: select
    proxies:
      - Node-A
rules:
  - DOMAIN-SUFFIX,google.com,Proxy
  - MATCH,Proxy
"#;
        let extra = ExtraSubscriptionProxy {
            unique_name: "[SubB] Node-B".to_string(),
            original_name: "Node-B".to_string(),
            subscription_name: "SubB".to_string(),
            node_type: "vmess".to_string(),
            raw_proxy: serde_yaml::from_str(
                "name: \"[SubB] Node-B\"\ntype: vmess\nserver: 2.2.2.2\nport: 443",
            )
            .unwrap(),
        };

        let mut state = RouterProfileState {
            gateway_mode: GatewayMode::OnlyConfiguredApps,
            mixed_port: 17890,
            rules: vec![AppRuleEntry::new(
                "Cursor",
                "Cursor.exe",
                "",
                "[SubB] Node-B",
            )],
            ..Default::default()
        };

        let out_only = build_standalone_config_yaml(Some(active_yaml), &state, &[extra.clone()]).unwrap();
        let doc_only: Value = serde_yaml::from_str(&out_only).unwrap();
        assert_eq!(doc_only["mode"].as_str(), Some("rule"));
        let rules_only: Vec<&str> = doc_only["rules"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(rules_only[0], "PROCESS-NAME,Cursor.exe,[SubB] Node-B");
        assert_eq!(rules_only.last().copied(), Some("MATCH,DIRECT"));
        assert!(!rules_only.iter().any(|r| r.contains("google.com")));

        state.gateway_mode = GatewayMode::Rule;
        let out_rule = build_standalone_config_yaml(Some(active_yaml), &state, &[extra]).unwrap();
        let doc_rule: Value = serde_yaml::from_str(&out_rule).unwrap();
        let rules_rule: Vec<&str> = doc_rule["rules"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(rules_rule[0], "PROCESS-NAME,Cursor.exe,[SubB] Node-B");
        assert!(rules_rule.contains(&"DOMAIN-SUFFIX,google.com,Proxy"));
        assert!(rules_rule.contains(&"MATCH,Proxy"));
    }

    #[test]
    fn resolves_rule_targets_across_subscription_switches() {
        let valid: HashSet<String> = [
            "DIRECT".to_string(),
            "Node-Active".to_string(),
            "[Gbox Net] US ISP - Gbox".to_string(),
        ]
        .into_iter()
        .collect();

        // Previously active node became prefixed after switching active subscription
        assert_eq!(
            resolve_rule_target("US ISP - Gbox", &valid).as_deref(),
            Some("[Gbox Net] US ISP - Gbox")
        );
        // Previously prefixed node became active unprefixed node
        assert_eq!(
            resolve_rule_target("[SubA] Node-Active", &valid).as_deref(),
            Some("Node-Active")
        );
        // Missing deleted node safely returns None instead of failing Mihomo boot
        assert_eq!(resolve_rule_target("Deleted-Node", &valid), None);
    }
}
