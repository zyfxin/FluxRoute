use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ProcessMatchMode {
    #[default]
    ProcessName,
    ProcessPath,
    DirectoryRegex,
}

impl ProcessMatchMode {
    pub fn label(self) -> &'static str {
        match self {
            Self::ProcessName => "进程名 (推荐)",
            Self::ProcessPath => "完整路径",
            Self::DirectoryRegex => "所在目录",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::ProcessName => Self::ProcessPath,
            Self::ProcessPath => Self::DirectoryRegex,
            Self::DirectoryRegex => Self::ProcessName,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GatewayMode {
    /// Standard rule routing + pinned per-process overrides at the top.
    #[default]
    Rule,
    /// All traffic uses the selected GLOBAL proxy/group.
    Global,
    /// Only configured applications use their assigned fixed nodes; everything else goes DIRECT.
    OnlyConfiguredApps,
    /// All traffic goes DIRECT.
    Direct,
}

impl GatewayMode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Rule => "规则分流",
            Self::Global => "全局代理",
            Self::OnlyConfiguredApps => "仅指定进程",
            Self::Direct => "全部直连",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Rule => "常规网关分流：日常按订阅规则走，同时优先锁定指定进程的固定节点",
            Self::Global => "常规全局模式：除内网外全部走选定的全局出口节点",
            Self::OnlyConfiguredApps => "指定进程分流：仅「进程分流」列表里的软件走各自固定节点，其余全部直连",
            Self::Direct => "直连放行模式：所有流量直接连接，不经过代理节点",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppRuleEntry {
    pub id: String,
    pub enabled: bool,
    pub display_name: String,
    pub process_name: String,
    pub executable_path: String,
    pub match_mode: ProcessMatchMode,
    pub target_proxy: String,
    #[serde(default)]
    pub note: String,
}

impl AppRuleEntry {
    pub fn new(
        display_name: impl Into<String>,
        process_name: impl Into<String>,
        executable_path: impl Into<String>,
        target_proxy: impl Into<String>,
    ) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            enabled: true,
            display_name: display_name.into(),
            process_name: process_name.into(),
            executable_path: executable_path.into(),
            match_mode: ProcessMatchMode::ProcessName,
            target_proxy: target_proxy.into(),
            note: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriptionRecord {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub user_agent: String,
    #[serde(default = "default_sub_timeout")]
    pub timeout_secs: u64,
    #[serde(default = "default_sub_interval")]
    pub update_interval_mins: u64,
    #[serde(default)]
    pub use_proxy_for_update: bool,
    pub file_name: String,
    #[serde(default = "default_true")]
    pub include_in_aggregation: bool,
    #[serde(default)]
    pub node_count: usize,
    #[serde(default)]
    pub upload_bytes: u64,
    #[serde(default)]
    pub download_bytes: u64,
    #[serde(default)]
    pub total_bytes: u64,
    #[serde(default)]
    pub expire_ts: u64,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_sub_timeout() -> u64 {
    20
}

fn default_sub_interval() -> u64 {
    1440
}

pub const DEFAULT_PROXY_BYPASS: &str = "localhost;127.*;10.*;172.16.*;172.17.*;172.18.*;172.19.*;172.20.*;172.21.*;172.22.*;172.23.*;172.24.*;172.25.*;172.26.*;172.27.*;172.28.*;172.29.*;172.30.*;172.31.*;192.168.*;<local>";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouterProfileState {
    #[serde(default)]
    pub gateway_mode: GatewayMode,
    #[serde(default = "default_mixed_port")]
    pub mixed_port: u16,
    #[serde(default)]
    pub allow_lan: bool,
    #[serde(default = "default_true")]
    pub ipv6: bool,
    #[serde(default = "default_true")]
    pub tcp_concurrent: bool,
    #[serde(default = "default_true")]
    pub unified_delay: bool,
    #[serde(default = "default_log_level")]
    pub log_level: String,
    #[serde(default)]
    pub system_proxy_enabled: bool,
    #[serde(default = "default_proxy_bypass")]
    pub system_proxy_bypass: String,
    #[serde(default)]
    pub tun_enabled: bool,
    #[serde(default = "default_tun_stack")]
    pub tun_stack: String,
    #[serde(default)]
    pub tun_strict_route: bool,
    #[serde(default = "default_true")]
    pub tun_dns_hijack: bool,
    #[serde(default = "default_dns_enhanced_mode")]
    pub dns_enhanced_mode: String,
    #[serde(default = "default_true")]
    pub auto_reset_connections: bool,
    #[serde(default)]
    pub auto_launch: bool,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default)]
    pub custom_core_path: Option<String>,
    #[serde(default)]
    pub active_subscription_id: Option<String>,
    #[serde(default)]
    pub rules: Vec<AppRuleEntry>,
}

fn default_true() -> bool {
    true
}

fn default_mixed_port() -> u16 {
    17890
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_tun_stack() -> String {
    "gvisor".to_string()
}

fn default_dns_enhanced_mode() -> String {
    "fake-ip".to_string()
}

fn default_proxy_bypass() -> String {
    DEFAULT_PROXY_BYPASS.to_string()
}

impl Default for RouterProfileState {
    fn default() -> Self {
        Self {
            gateway_mode: GatewayMode::Rule,
            mixed_port: default_mixed_port(),
            allow_lan: false,
            ipv6: true,
            tcp_concurrent: true,
            unified_delay: true,
            log_level: default_log_level(),
            system_proxy_enabled: false,
            system_proxy_bypass: default_proxy_bypass(),
            tun_enabled: false,
            tun_stack: default_tun_stack(),
            tun_strict_route: false,
            tun_dns_hijack: true,
            dns_enhanced_mode: default_dns_enhanced_mode(),
            auto_reset_connections: true,
            auto_launch: false,
            close_to_tray: true,
            custom_core_path: None,
            active_subscription_id: None,
            rules: Vec::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SystemHostInfo {
    pub os_display: String,
    pub computer_name: String,
    pub cpu_cores: usize,
    pub arch: String,
    pub mica_supported: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyNodeInfo {
    pub name: String,
    pub original_name: String,
    pub subscription_name: Option<String>,
    pub node_type: String,
    pub is_group: bool,
    pub is_builtin: bool,
    pub is_active_profile: bool,
    pub now: Option<String>,
    pub latest_delay_ms: Option<u64>,
    pub all_members: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MihomoStatus {
    pub core_running: bool,
    pub is_connected: bool,
    pub is_admin: bool,
    pub version: Option<String>,
    pub core_path: Option<String>,
    pub mode: String,
    pub tun_enabled: bool,
    pub system_proxy_enabled: bool,
    pub mixed_port: u16,
    pub upload_total: u64,
    pub download_total: u64,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LiveConnectionInfo {
    pub id: String,
    pub process_name: String,
    pub process_path: String,
    pub host: String,
    pub destination_ip: String,
    pub destination_port: String,
    pub network: String,
    pub rule: String,
    pub chains: Vec<String>,
    pub upload_bytes: u64,
    pub download_bytes: u64,
}

impl LiveConnectionInfo {
    pub fn endpoint(&self) -> String {
        if !self.host.is_empty() {
            format!("{}:{}", self.host, self.destination_port)
        } else {
            format!("{}:{}", self.destination_ip, self.destination_port)
        }
    }

    pub fn chain_summary(&self) -> String {
        if self.chains.is_empty() {
            return "-".to_string();
        }
        let mut rev = self.chains.clone();
        rev.reverse();
        rev.join(" → ")
    }
}

#[derive(Debug, Clone)]
pub struct DiscoveredProcessInfo {
    pub process_name: String,
    pub display_name: String,
    pub executable_path: String,
    pub pid: u32,
    pub active_connections: usize,
    pub current_node: Option<String>,
    pub is_system: bool,
}
