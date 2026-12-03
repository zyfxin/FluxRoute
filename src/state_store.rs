use anyhow::Result;
use std::fs;
use std::path::PathBuf;

use crate::core_manager::{CoreProcessManager, pipe_client};
use crate::models::RouterProfileState;
use crate::rule_engine::build_standalone_config_yaml;
use crate::sub_manager::{
    load_aggregated_proxies, load_subscriptions, profile_yaml_path,
};
use crate::sys_proxy::set_windows_system_proxy_with_bypass;

pub fn app_data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let current = base.join("FluxRoute");
    if !current.exists() {
        let legacy = base.join("VergeAppRouter");
        if legacy.is_dir() {
            let _ = copy_dir_recursive(&legacy, &current);
        }
    }
    current
}

fn copy_dir_recursive(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            let _ = copy_dir_recursive(&entry.path(), &to);
        } else if ty.is_file() && !to.exists() {
            let _ = fs::copy(entry.path(), to);
        }
    }
    Ok(())
}

pub fn find_clash_verge_data_dir() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(app_data) = std::env::var_os("APPDATA") {
        let p = PathBuf::from(app_data);
        candidates.push(p.join("io.github.clash-verge-rev.clash-verge-rev"));
        candidates.push(p.join("clash-verge"));
    }
    if let Some(user_profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(user_profile).join(".config");
        candidates.push(p.join("clash-verge-rev"));
        candidates.push(p.join("clash-verge"));
    }
    candidates.into_iter().find(|p| p.is_dir())
}

pub fn state_file_path() -> PathBuf {
    app_data_dir().join("state.json")
}

pub fn load_state() -> RouterProfileState {
    let path = state_file_path();
    let Ok(content) = fs::read_to_string(path) else {
        return RouterProfileState::default();
    };
    serde_json::from_str(&content).unwrap_or_default()
}

pub fn save_state(state: &RouterProfileState) -> Result<()> {
    let dir = app_data_dir();
    fs::create_dir_all(&dir)?;
    let json = serde_json::to_string_pretty(state)?;
    fs::write(state_file_path(), json)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ApplyOutcome {
    pub active_rules_count: usize,
    pub closed_connections_count: usize,
    pub total_aggregated_nodes: usize,
}

pub fn generate_config_from_state(state: &RouterProfileState) -> Result<(String, usize, usize)> {
    let subs = load_subscriptions();
    let active_sub = state
        .active_subscription_id
        .as_deref()
        .and_then(|id| subs.iter().find(|s| s.id == id))
        .or_else(|| subs.first());

    let active_yaml = active_sub.and_then(|s| fs::read_to_string(profile_yaml_path(s)).ok());
    let loaded = load_aggregated_proxies(&subs, active_sub.map(|s| s.id.as_str()));
    let total_nodes = loaded.active_profile_node_names.len() + loaded.extra_proxies.len();

    let yaml = build_standalone_config_yaml(
        active_yaml.as_deref(),
        state,
        &loaded.extra_proxies,
    )?;

    let enabled_rules = state
        .rules
        .iter()
        .filter(|r| r.enabled && !r.target_proxy.trim().is_empty())
        .count();

    Ok((yaml, enabled_rules, total_nodes))
}

pub fn apply_standalone_config(
    state: &RouterProfileState,
    core: &CoreProcessManager,
) -> Result<ApplyOutcome> {
    core.set_custom_core_path(state.custom_core_path.as_deref().map(PathBuf::from));
    let (yaml, enabled_rules, total_nodes) = generate_config_from_state(state)?;
    core.reload_or_start(&yaml)?;
    let _ = set_windows_system_proxy_with_bypass(
        state.system_proxy_enabled,
        state.mixed_port,
        &state.system_proxy_bypass,
    );
    save_state(state)?;

    let mut closed_connections_count = 0;
    if state.auto_reset_connections {
        let client = pipe_client();
        let target_procs: Vec<String> = state
            .rules
            .iter()
            .filter(|r| !r.process_name.trim().is_empty())
            .map(|r| r.process_name.trim().to_string())
            .collect();
        if let Ok(closed) = client.close_connections_for_processes(&target_procs) {
            closed_connections_count = closed;
        }
    }

    Ok(ApplyOutcome {
        active_rules_count: enabled_rules,
        closed_connections_count,
        total_aggregated_nodes: total_nodes,
    })
}
