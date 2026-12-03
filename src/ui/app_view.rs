use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use gpui_kit::assets::IconName as CatalogIcon;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::searchable_list::{SearchableListItem, SearchableVec};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    Icon, IconName, IndexPath, Sizable as _, ThemeMode, TitleBar, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::core_manager::{
    CoreProcessManager, core_config_path, core_data_dir, download_official_mihomo_core_with_hook,
    pipe_client,
};
use crate::models::{
    AppRuleEntry, DEFAULT_PROXY_BYPASS, DiscoveredProcessInfo, GatewayMode, LiveConnectionInfo,
    MihomoStatus, ProxyNodeInfo, RouterProfileState, SubscriptionRecord, SystemHostInfo,
};
use crate::process_win::discover_running_processes;
use crate::state_store::{
    app_data_dir, apply_standalone_config, generate_config_from_state, load_state, save_state,
};
use crate::sub_manager::{
    DEFAULT_SUB_USER_AGENT, add_subscription_from_url, extract_url_host, import_from_clash_verge,
    load_aggregated_proxies, load_subscriptions, merge_proxies_with_subscriptions,
    profile_yaml_path, save_subscriptions, update_subscription_by_id_with_proxy,
};
use crate::sys_proxy::{
    collect_system_host_info, is_auto_launch_enabled, is_system_proxy_enabled, is_user_admin,
    open_file_in_editor, open_in_explorer, open_url_in_browser, relaunch_as_admin, set_auto_launch,
    set_windows_system_proxy_with_bypass,
};
use crate::tray_win::{
    TrayCommand, TrayController, TraySnapshot, hide_window_to_tray, release_single_instance_lock,
    restore_window_from_tray,
};
use crate::updater::{
    CURRENT_VERSION, GITHUB_RELEASES_URL, GITHUB_REPO_URL, UpdateInfo, check_github_update,
    download_and_stage_update, launch_windows_self_update,
};
use crate::ui::assets::{brand_logo, fluent_icon};
use crate::ui::theme::{
    self, ArgusPalette, LABEL_WEIGHT, NAV_COLLAPSED_WIDTH, NAV_EXPANDED_WIDTH, TOOLBAR_HEIGHT,
    control_edge, display_font, fluent_card, left_accent_bar, micro_badge, mono_font, status_pill,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavPage {
    Dashboard,
    Proxies,
    AppRules,
    Subscriptions,
    Processes,
    Connections,
    Logs,
    Settings,
}

impl NavPage {
    fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "概览",
            Self::Proxies => "代理节点",
            Self::AppRules => "进程分流",
            Self::Subscriptions => "订阅管理",
            Self::Processes => "运行中软件",
            Self::Connections => "实时连接",
            Self::Logs => "运行日志",
            Self::Settings => "系统设置",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Dashboard => "当前订阅与套餐、节点切换、网络接管与实时流量监控",
            Self::Proxies => "跨全部订阅节点浏览、并发延迟测速与策略组出口切换",
            Self::AppRules => "为指定进程锁定任意订阅的固定出口节点，优先级最高",
            Self::Subscriptions => "点击任意订阅卡片即可切换为主订阅，支持跨订阅节点聚合",
            Self::Processes => "实时检测本机运行进程，一键绑定到指定固定节点",
            Self::Connections => "实时观测各进程的流量去向、命中规则与代理链路",
            Self::Logs => "Mihomo 内核实时输出日志，支持关键字检索与级别过滤",
            Self::Settings => "Mihomo 内核参数、端口、IPv6、TUN 协议栈、DNS、系统代理与自启配置",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxyOption {
    pub name: String,
    pub original_name: String,
    pub subscription_name: Option<String>,
    pub node_type: String,
    pub is_group: bool,
    pub is_builtin: bool,
    pub now: Option<String>,
    pub delay_ms: Option<u64>,
    pub search_text: String,
}

impl From<&ProxyNodeInfo> for ProxyOption {
    fn from(p: &ProxyNodeInfo) -> Self {
        let search_text = format!(
            "{} {} {} {}",
            p.name,
            p.subscription_name.as_deref().unwrap_or(""),
            p.node_type,
            p.now.as_deref().unwrap_or("")
        );
        Self {
            name: p.name.clone(),
            original_name: p.original_name.clone(),
            subscription_name: p.subscription_name.clone(),
            node_type: p.node_type.clone(),
            is_group: p.is_group,
            is_builtin: p.is_builtin,
            now: p.now.clone(),
            delay_ms: p.latest_delay_ms,
            search_text,
        }
    }
}

impl SearchableListItem for ProxyOption {
    type Value = String;

    fn title(&self) -> SharedString {
        if self.is_builtin {
            return match self.name.as_str() {
                "DIRECT" => "DIRECT · 强制直连".into(),
                "REJECT" => "REJECT · 拦截联网".into(),
                _ => self.name.clone().into(),
            };
        }
        if self.is_group {
            return match &self.now {
                Some(now) if !now.is_empty() => format!("{} · {}", self.name, now).into(),
                _ => self.name.clone().into(),
            };
        }
        match self.delay_ms {
            Some(ms) if ms > 0 => format!("{} ({}ms)", self.name, ms).into(),
            _ => self.name.clone().into(),
        }
    }

    fn render(&self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let p = ArgusPalette::current(cx);
        let badge_text: SharedString = if self.is_builtin {
            "内置".into()
        } else if self.is_group {
            match self.node_type.as_str() {
                "Selector" => "手动".into(),
                "URLTest" => "测速".into(),
                "Fallback" => "容灾".into(),
                "LoadBalance" => "均衡".into(),
                _ => "分组".into(),
            }
        } else if let Some(sub) = &self.subscription_name {
            sub.clone().into()
        } else {
            self.node_type.clone().into()
        };

        let display_label = if self.is_builtin || self.is_group {
            self.name.clone()
        } else {
            self.original_name.clone()
        };

        let delay_elem = if let Some(ms) = self.delay_ms {
            let (label, fg, bg) = if ms > 0 {
                let c = delay_color(ms, &p);
                (format!("{ms} ms"), c, c.opacity(0.16))
            } else {
                ("超时".to_string(), p.danger, p.danger.opacity(0.16))
            };
            Some(
                div()
                    .flex_shrink_0()
                    .px(px(7.))
                    .py(px(1.5))
                    .rounded(px(99.))
                    .bg(bg)
                    .text_size(px(11.))
                    .font_weight(LABEL_WEIGHT)
                    .text_color(fg)
                    .child(label),
            )
        } else if !self.is_builtin && !self.is_group {
            Some(
                div()
                    .flex_shrink_0()
                    .px(px(7.))
                    .py(px(1.5))
                    .rounded(px(99.))
                    .bg(p.layer_strong)
                    .text_size(px(11.))
                    .text_color(p.faint)
                    .child("--"),
            )
        } else {
            None
        };

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(px(6.))
                    .child(micro_badge(
                        badge_text,
                        if self.subscription_name.is_some() && !self.is_group {
                            p.accent
                        } else if self.is_group {
                            p.group
                        } else {
                            p.muted
                        },
                        if self.subscription_name.is_some() && !self.is_group {
                            p.accent.opacity(0.14)
                        } else if self.is_group {
                            p.group.opacity(0.14)
                        } else {
                            p.layer_strong
                        },
                    ))
                    .when(
                        !self.is_builtin && !self.is_group && !self.node_type.is_empty(),
                        |this| this.child(micro_badge(self.node_type.clone(), p.faint, p.layer_strong)),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(p.ink).child(display_label)),
            )
            .when_some(delay_elem, |this, d| this.child(d))
    }

    fn value(&self) -> &Self::Value {
        &self.name
    }

    fn matches(&self, query: &str) -> bool {
        self.search_text
            .to_lowercase()
            .contains(&query.to_lowercase())
    }
}

#[derive(Debug, Clone)]
struct PrimaryRouteInfo {
    group_name: String,
    via_group: Option<String>,
    /// Exact Mihomo proxy name used for delay testing.
    node_name: String,
    /// Friendly display name (without `[Sub] ` prefix if applicable).
    display_name: String,
    node_type: String,
    delay_ms: Option<u64>,
    is_builtin: bool,
}

pub struct AppRouterView {
    core: Arc<CoreProcessManager>,
    status: MihomoStatus,
    state: RouterProfileState,
    subscriptions: Vec<SubscriptionRecord>,
    proxies: Vec<ProxyNodeInfo>,
    processes: Vec<DiscoveredProcessInfo>,
    connections: Vec<LiveConnectionInfo>,
    core_logs: Vec<String>,
    active_page: NavPage,
    nav_expanded: bool,
    selected_group_name: Option<String>,
    sort_nodes_by_delay: bool,
    show_system_processes: bool,
    proc_search_query: String,
    proxy_search_query: String,
    conn_search_query: String,
    log_search_query: String,
    log_level_filter: String,
    proc_search_input: Entity<InputState>,
    proxy_search_input: Entity<InputState>,
    conn_search_input: Entity<InputState>,
    log_search_input: Entity<InputState>,
    sub_name_input: Entity<InputState>,
    sub_url_input: Entity<InputState>,
    sub_edit_name_input: Entity<InputState>,
    sub_edit_desc_input: Entity<InputState>,
    sub_edit_url_input: Entity<InputState>,
    sub_edit_ua_input: Entity<InputState>,
    sub_edit_timeout_input: Entity<InputState>,
    sub_edit_interval_input: Entity<InputState>,
    editing_sub_id: Option<String>,
    sub_edit_use_proxy: bool,
    sub_edit_aggregate: bool,
    port_input: Entity<InputState>,
    bypass_input: Entity<InputState>,
    rule_selects: HashMap<String, Entity<SelectState<SearchableVec<ProxyOption>>>>,
    rule_select_subs: HashMap<String, Subscription>,
    quick_target_select: Entity<SelectState<SearchableVec<ProxyOption>>>,
    quick_target_proxy: String,
    dash_group_select: Entity<SelectState<SearchableVec<ProxyOption>>>,
    dash_node_select: Entity<SelectState<SearchableVec<ProxyOption>>>,
    has_unapplied_changes: bool,
    is_busy: bool,
    is_testing_delays: bool,
    is_checking_update: bool,
    is_downloading_update: bool,
    is_downloading_core: bool,
    update_info: Option<UpdateInfo>,
    show_bypass_modal: bool,
    show_tun_modal: bool,
    main_hwnd: isize,
    tray: Arc<TrayController>,
    close_to_tray_flag: Arc<AtomicBool>,
    allow_close_flag: Arc<AtomicBool>,
    testing_nodes: HashSet<String>,
    host_info: SystemHostInfo,
    started_at: Instant,
    // Live throughput telemetry (Argus-style vitals)
    last_sample_at: Instant,
    last_upload_total: u64,
    last_download_total: u64,
    upload_speed_bps: u64,
    download_speed_bps: u64,
    download_history: VecDeque<u64>,
    upload_history: VecDeque<u64>,
    _subscriptions: Vec<Subscription>,
}

impl AppRouterView {
    pub fn new(
        core: Arc<CoreProcessManager>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        theme::apply(ThemeMode::Dark, Some(window), cx);

        let mut state = load_state();
        let mut subscriptions = load_subscriptions();

        if subscriptions.is_empty()
            && let Ok((count, suggested_active)) = import_from_clash_verge()
            && count > 0
        {
            subscriptions = load_subscriptions();
            if state.active_subscription_id.is_none() {
                state.active_subscription_id = suggested_active;
                let _ = save_state(&state);
            }
        }

        state.auto_launch = is_auto_launch_enabled();
        core.set_custom_core_path(state.custom_core_path.as_deref().map(PathBuf::from));
        let host_info = collect_system_host_info();

        if state.system_proxy_enabled {
            let _ = set_windows_system_proxy_with_bypass(
                true,
                state.mixed_port,
                &state.system_proxy_bypass,
            );
        }

        let proc_search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索进程名或路径，例如 Telegram / Cursor / chrome ...")
        });
        let proxy_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索节点名称、地区、协议或订阅名...")
        });
        let conn_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索进程名、域名/IP、规则或出口节点...")
        });
        let log_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("过滤日志关键字、域名、规则或报错信息...")
        });
        let sub_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("订阅名称（留空则自动识别）")
        });
        let sub_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("粘贴 Clash / Mihomo 订阅链接 https://...")
        });
        let sub_edit_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("订阅名称")
        });
        let sub_edit_desc_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("可选备注或机场说明")
        });
        let sub_edit_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://...")
        });
        let sub_edit_ua_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("默认: {DEFAULT_SUB_USER_AGENT}"))
        });
        let sub_edit_timeout_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("20")
        });
        let sub_edit_interval_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("1440")
        });
        let port_input = cx.new(|cx| {
            InputState::new(window, cx).default_value(state.mixed_port.to_string())
        });
        let bypass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(state.system_proxy_bypass.clone())
                .placeholder("localhost;127.*;192.168.*;<local>")
        });

        let s1 = cx.subscribe_in(&proc_search_input, window, |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.proc_search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let s2 = cx.subscribe_in(&proxy_search_input, window, |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.proxy_search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let s4 = cx.subscribe_in(&conn_search_input, window, |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.conn_search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        let default_options = build_proxy_options(&[]);
        let quick_target_select = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(default_options),
                Some(IndexPath::default().row(0)),
                window,
                cx,
            )
            .searchable(true)
        });
        let s3 = cx.subscribe_in(
            &quick_target_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<ProxyOption>>, _, cx| {
                if let SelectEvent::Confirm(Some(val)) = ev {
                    this.quick_target_proxy = val.clone();
                    cx.notify();
                }
            },
        );

        let s5 = cx.observe_window_activation(window, |_, _, cx| {
            cx.notify();
        });

        let dash_group_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<ProxyOption>::new()), None, window, cx)
                .searchable(true)
        });
        let dash_node_select = cx.new(|cx| {
            SelectState::new(SearchableVec::new(Vec::<ProxyOption>::new()), None, window, cx)
                .searchable(true)
        });

        let s6 = cx.subscribe_in(
            &dash_group_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<ProxyOption>>, window, cx| {
                if let SelectEvent::Confirm(Some(gname)) = ev
                    && this.selected_group_name.as_deref() != Some(gname.as_str())
                {
                    this.selected_group_name = Some(gname.clone());
                    this.sync_dashboard_selects(window, cx);
                    this.maybe_auto_test_primary_node(window, cx);
                    cx.notify();
                }
            },
        );
        let s7 = cx.subscribe_in(
            &dash_node_select,
            window,
            |this, _, ev: &SelectEvent<SearchableVec<ProxyOption>>, window, cx| {
                if let SelectEvent::Confirm(Some(node_name)) = ev {
                    let active_group = this
                        .selected_group_name
                        .as_deref()
                        .and_then(|gn| this.proxies.iter().find(|p| p.is_group && p.name == gn))
                        .or_else(|| this.proxies.iter().find(|p| p.is_group && p.name != "GLOBAL"))
                        .cloned();
                    if let Some(group) = active_group {
                        if group.node_type.eq_ignore_ascii_case("Selector") {
                            if group.now.as_deref() != Some(node_name.as_str()) {
                                this.select_node_in_group(
                                    group.name.clone(),
                                    node_name.clone(),
                                    window,
                                    cx,
                                );
                            }
                        } else {
                            window.push_notification(
                                Notification::info(format!(
                                    "「{}」为自动策略组 ({})，请在代理组中切换到手动选择组后再指定节点",
                                    group.name, group.node_type
                                )),
                                cx,
                            );
                            this.sync_dashboard_selects(window, cx);
                        }
                    }
                }
            },
        );

        let s8 = cx.subscribe_in(&log_search_input, window, |this, input, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) {
                this.log_search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });
        let s9 = cx.subscribe_in(&bypass_input, window, |this, _, ev: &InputEvent, _, cx| {
            if matches!(ev, InputEvent::Change) && this.show_bypass_modal {
                cx.notify();
            }
        });

        let mut download_history = VecDeque::with_capacity(28);
        let mut upload_history = VecDeque::with_capacity(28);
        for _ in 0..24 {
            download_history.push_back(0);
            upload_history.push_back(0);
        }

        let main_hwnd = extract_window_hwnd(window);
        let (tray_ctrl, tray_rx) = TrayController::start(main_hwnd);
        let tray = Arc::new(tray_ctrl);
        let close_to_tray_flag = Arc::new(AtomicBool::new(state.close_to_tray));
        let allow_close_flag = Arc::new(AtomicBool::new(false));
        {
            let close_to_tray_for_hook = close_to_tray_flag.clone();
            let allow_close_for_hook = allow_close_flag.clone();
            let tray_for_hook = tray.clone();
            let core_for_hook = core.clone();
            window.on_window_should_close(cx, move |_window, _cx| {
                if allow_close_for_hook.load(Ordering::Acquire) {
                    tray_for_hook.shutdown();
                    return true;
                }
                if close_to_tray_for_hook.load(Ordering::Acquire) && main_hwnd != 0 {
                    hide_window_to_tray(main_hwnd);
                    return false;
                }
                // User is genuinely exiting the app: cleanly disable system proxy & tear down TUN + core first!
                tray_for_hook.shutdown();
                let st = load_state();
                if st.system_proxy_enabled {
                    let _ = crate::sys_proxy::set_windows_system_proxy(false, st.mixed_port);
                }
                core_for_hook.stop();
                release_single_instance_lock();
                true
            });
        }

        let mut view = Self {
            core,
            status: MihomoStatus {
                is_admin: is_user_admin(),
                mixed_port: state.mixed_port,
                system_proxy_enabled: state.system_proxy_enabled,
                ..Default::default()
            },
            state,
            subscriptions,
            proxies: Vec::new(),
            processes: Vec::new(),
            connections: Vec::new(),
            core_logs: Vec::new(),
            active_page: NavPage::Dashboard,
            nav_expanded: true,
            selected_group_name: None,
            sort_nodes_by_delay: false,
            show_system_processes: false,
            proc_search_query: String::new(),
            proxy_search_query: String::new(),
            conn_search_query: String::new(),
            log_search_query: String::new(),
            log_level_filter: "all".to_string(),
            proc_search_input,
            proxy_search_input,
            conn_search_input,
            log_search_input,
            sub_name_input,
            sub_url_input,
            sub_edit_name_input,
            sub_edit_desc_input,
            sub_edit_url_input,
            sub_edit_ua_input,
            sub_edit_timeout_input,
            sub_edit_interval_input,
            editing_sub_id: None,
            sub_edit_use_proxy: false,
            sub_edit_aggregate: true,
            port_input,
            bypass_input,
            rule_selects: HashMap::new(),
            rule_select_subs: HashMap::new(),
            quick_target_select,
            quick_target_proxy: "DIRECT".to_string(),
            dash_group_select,
            dash_node_select,
            has_unapplied_changes: false,
            is_busy: false,
            is_testing_delays: false,
            is_checking_update: false,
            is_downloading_update: false,
            is_downloading_core: false,
            update_info: None,
            show_bypass_modal: false,
            show_tun_modal: false,
            main_hwnd,
            tray,
            close_to_tray_flag,
            allow_close_flag,
            testing_nodes: HashSet::new(),
            host_info,
            started_at: Instant::now(),
            last_sample_at: Instant::now(),
            last_upload_total: 0,
            last_download_total: 0,
            upload_speed_bps: 0,
            download_speed_bps: 0,
            download_history,
            upload_history,
            _subscriptions: vec![s1, s2, s3, s4, s5, s6, s7, s8, s9],
        };

        view.sync_tray_state();
        view.sync_all_rule_selects(window, cx);
        view.boot_core_and_refresh(window, cx);
        view.start_background_poller(window, cx);
        view.start_tray_command_poller(tray_rx, window, cx);
        view.schedule_silent_update_check(window, cx);
        view
    }

    fn schedule_silent_update_check(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(4))
                .await;
            _ = this.update_in(cx, |this, window, cx| {
                this.check_update_async(true, window, cx);
            });
        })
        .detach();
    }

    fn check_update_async(&mut self, silent: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_checking_update {
            return;
        }
        self.is_checking_update = true;
        cx.notify();

        let proxy_port = if self.status.is_connected || self.core.is_running() {
            Some(self.state.mixed_port)
        } else {
            None
        };
        let task = cx
            .background_executor()
            .spawn(async move { check_github_update(proxy_port) });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_checking_update = false;
                match res {
                    Ok(info) => {
                        if !silent {
                            if info.has_update {
                                window.push_notification(
                                    Notification::success(format!(
                                        "发现新版本 v{}，可直接从 GitHub 下载更新",
                                        info.latest_version
                                    )),
                                    cx,
                                );
                            } else if info.no_release_yet {
                                window.push_notification(
                                    Notification::info("当前已是最新开发版，GitHub 尚未发布新 Release"),
                                    cx,
                                );
                            } else {
                                window.push_notification(
                                    Notification::info(format!(
                                        "当前已是最新版本 (v{})",
                                        info.current_version
                                    )),
                                    cx,
                                );
                            }
                        }
                        this.update_info = Some(info);
                    }
                    Err(err) => {
                        if !silent {
                            window.push_notification(
                                Notification::error(format!("检查更新失败：{err}")),
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn download_and_install_update_async(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_downloading_update {
            return;
        }
        let Some(info) = self.update_info.clone() else {
            return;
        };
        let (Some(url), Some(asset_name)) = (info.asset_download_url, info.asset_name) else {
            let _ = open_url_in_browser(&info.html_url);
            return;
        };

        self.is_downloading_update = true;
        window.push_notification(
            Notification::info(format!("正在从 GitHub 下载 {asset_name} ...")),
            cx,
        );
        cx.notify();

        let proxy_port = if self.status.is_connected || self.core.is_running() {
            Some(self.state.mixed_port)
        } else {
            None
        };
        let task = cx
            .background_executor()
            .spawn(async move { download_and_stage_update(&url, &asset_name, proxy_port) });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_downloading_update = false;
                match res {
                    Ok(staged_exe) => match launch_windows_self_update(&staged_exe) {
                        Ok(()) => {
                            window.push_notification(
                                Notification::success("更新包下载完成，正在自动替换并重启 FluxRoute..."),
                                cx,
                            );
                            this.quit_app(cx);
                        }
                        Err(err) => {
                            window.push_notification(
                                Notification::error(format!("启动自动更新失败：{err}")),
                                cx,
                            );
                        }
                    },
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("下载更新失败：{err}")),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_tray_state(&self) {
        let active_node_label = self
            .resolve_primary_route()
            .map(|r| r.display_name)
            .unwrap_or_default();
        self.tray.update_snapshot(TraySnapshot {
            mode: self.state.gateway_mode,
            system_proxy_enabled: self.state.system_proxy_enabled,
            tun_enabled: self.status.tun_enabled || self.state.tun_enabled,
            core_connected: self.status.is_connected,
            active_node_label,
        });
    }

    fn minimize_to_tray(&self) {
        hide_window_to_tray(self.main_hwnd);
    }

    fn quit_app(&mut self, cx: &mut Context<Self>) {
        self.allow_close_flag.store(true, Ordering::Release);
        self.tray.shutdown();
        if self.state.system_proxy_enabled {
            let _ = crate::sys_proxy::set_windows_system_proxy(false, self.state.mixed_port);
        }
        self.core.stop();
        release_single_instance_lock();
        cx.quit();
    }

    fn download_mihomo_core_async(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_downloading_core {
            return;
        }
        self.is_downloading_core = true;
        window.push_notification(
            Notification::info("正在从 MetaCubeX/mihomo 下载最新官方内核..."),
            cx,
        );
        cx.notify();

        let proxy_port = if self.status.is_connected || self.core.is_running() {
            Some(self.state.mixed_port)
        } else {
            None
        };
        let core = self.core.clone();
        let task = cx.background_executor().spawn(async move {
            download_official_mihomo_core_with_hook(proxy_port, || {
                core.stop();
            })
        });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_downloading_core = false;
                match res {
                    Ok((path, tag)) => {
                        this.state.custom_core_path = None;
                        let _ = save_state(&this.state);
                        this.core.set_custom_core_path(Some(path));
                        window.push_notification(
                            Notification::success(format!("已安装官方 Mihomo 内核 {tag}，正在重启生效")),
                            cx,
                        );
                        this.boot_core_and_refresh(window, cx);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("下载 Mihomo 内核失败：{err}")),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_tray_command_poller(
        &self,
        rx: mpsc::Receiver<TrayCommand>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;

                let mut cmds = Vec::new();
                while let Ok(cmd) = rx.try_recv() {
                    cmds.push(cmd);
                }
                if cmds.is_empty() {
                    continue;
                }

                let ok = this.update_in(cx, |this, window, cx| {
                    for cmd in cmds {
                        match cmd {
                            TrayCommand::ShowWindow => {
                                restore_window_from_tray(this.main_hwnd);
                                window.activate_window();
                                cx.notify();
                            }
                            TrayCommand::ToggleSystemProxy => {
                                let next = !this.state.system_proxy_enabled;
                                this.toggle_system_proxy(next, window, cx);
                                this.sync_tray_state();
                            }
                            TrayCommand::ToggleTun => {
                                let next = !(this.status.tun_enabled || this.state.tun_enabled);
                                this.toggle_tun_mode(next, window, cx);
                                this.sync_tray_state();
                            }
                            TrayCommand::SetMode(mode) => {
                                this.set_gateway_mode(mode, window, cx);
                                this.sync_tray_state();
                            }
                            TrayCommand::QuitApp => {
                                this.quit_app(cx);
                            }
                        }
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn start_background_poller(&self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(2))
                    .await;

                let ok = this.update_in(cx, |this, window, cx| {
                    this.poll_live_metrics(window, cx);
                });
                if ok.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn poll_live_metrics(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let core = self.core.clone();
        let active_sub_name = self.active_subscription_name();
        let sys_proxy = is_system_proxy_enabled();
        let admin = is_user_admin();
        let fetch_procs = self.active_page == NavPage::Processes;

        let task = cx.background_executor().spawn(async move {
            let running = core.is_running();
            let core_path = core.core_binary_path().map(|p| p.display().to_string());
            let logs = core.recent_logs();
            let client = pipe_client();
            let status = client.get_standalone_status(
                running,
                admin,
                core_path,
                sys_proxy,
                active_sub_name,
            );
            let conns = if status.is_connected {
                client.get_connections().ok().map(|(_, _, c)| c)
            } else {
                None
            };
            let procs = if fetch_procs {
                Some(discover_running_processes(conns.as_deref().unwrap_or(&[])))
            } else {
                None
            };
            (status, logs, conns, procs)
        });

        cx.spawn_in(window, async move |this, cx| {
            let (status, logs, conns, procs) = task.await;
            _ = this.update_in(cx, |this, _, cx| {
                let now = Instant::now();
                let dt = now.duration_since(this.last_sample_at).as_secs_f64().max(0.5);
                if status.upload_total >= this.last_upload_total && this.last_upload_total > 0 {
                    this.upload_speed_bps =
                        ((status.upload_total - this.last_upload_total) as f64 / dt) as u64;
                } else {
                    this.upload_speed_bps = 0;
                }
                if status.download_total >= this.last_download_total && this.last_download_total > 0 {
                    this.download_speed_bps =
                        ((status.download_total - this.last_download_total) as f64 / dt) as u64;
                } else {
                    this.download_speed_bps = 0;
                }
                this.last_upload_total = status.upload_total;
                this.last_download_total = status.download_total;
                this.last_sample_at = now;

                if this.download_history.len() >= 24 {
                    this.download_history.pop_front();
                }
                this.download_history.push_back(this.download_speed_bps);

                if this.upload_history.len() >= 24 {
                    this.upload_history.pop_front();
                }
                this.upload_history.push_back(this.upload_speed_bps);

                this.status = status;
                this.core_logs = logs;
                if let Some(c) = conns {
                    this.connections = c;
                }
                if let Some(p) = procs {
                    this.processes = p;
                }
                this.sync_tray_state();
                cx.notify();
            });
        })
        .detach();
    }

    fn active_subscription_record(&self) -> Option<&SubscriptionRecord> {
        let id = self.state.active_subscription_id.as_deref();
        self.subscriptions
            .iter()
            .find(|s| Some(s.id.as_str()) == id)
            .or_else(|| self.subscriptions.first())
    }

    fn active_subscription_name(&self) -> Option<String> {
        self.active_subscription_record().map(|s| s.name.clone())
    }

    fn switch_active_subscription(
        &mut self,
        sub_id: String,
        sub_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.active_subscription_id.as_deref() == Some(sub_id.as_str()) {
            return;
        }
        self.state.active_subscription_id = Some(sub_id);
        self.selected_group_name = None;
        let _ = save_state(&self.state);
        window.push_notification(
            Notification::info(format!("正在切换主订阅至「{sub_name}」...")),
            cx,
        );
        self.apply_config(window, cx);
    }

    fn boot_core_and_refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_busy = true;
        let core = self.core.clone();
        let state = self.state.clone();
        let subs = self.subscriptions.clone();
        let active_sub_name = self.active_subscription_name();
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let boot_res = match generate_config_from_state(&state) {
                Ok((yaml, _, _)) => core.ensure_started(&yaml),
                Err(e) => Err(e),
            };

            let active_sub = state
                .active_subscription_id
                .as_deref()
                .and_then(|id| subs.iter().find(|s| s.id == id))
                .or_else(|| subs.first());
            let loaded_subs = load_aggregated_proxies(&subs, active_sub.map(|s| s.id.as_str()));

            let client = pipe_client();
            let status = client.get_standalone_status(
                core.is_running(),
                is_user_admin(),
                core.core_binary_path().map(|p| p.display().to_string()),
                is_system_proxy_enabled(),
                active_sub_name.clone(),
            );
            let live_proxies = if status.is_connected {
                client.get_proxies().unwrap_or_default()
            } else {
                Vec::new()
            };
            let merged_proxies = merge_proxies_with_subscriptions(
                live_proxies,
                active_sub_name.as_deref(),
                &loaded_subs,
            );
            let conns = if status.is_connected {
                client
                    .get_connections()
                    .map(|(_, _, c)| c)
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let procs = discover_running_processes(&conns);
            let logs = core.recent_logs();
            (boot_res, status, merged_proxies, conns, procs, logs)
        });

        cx.spawn_in(window, async move |this, cx| {
            let (boot_res, status, proxies, conns, procs, logs) = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                this.status = status;
                this.proxies = proxies;
                this.connections = conns;
                this.processes = procs;
                this.core_logs = logs;
                this.ensure_valid_selected_group();
                if let Err(err) = boot_res {
                    window.push_notification(
                        Notification::error(format!("启动 Mihomo 内核失败: {err}")),
                        cx,
                    );
                }
                this.sync_all_rule_selects(window, cx);
                this.maybe_auto_test_primary_node(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn ensure_valid_selected_group(&mut self) {
        let valid = self
            .selected_group_name
            .as_deref()
            .is_some_and(|name| self.proxies.iter().any(|p| p.is_group && p.name == name));
        if !valid {
            let sub_name = self.active_subscription_name();
            self.selected_group_name = sub_name
                .as_deref()
                .and_then(|sn| {
                    self.proxies
                        .iter()
                        .find(|p| p.is_group && p.name == sn)
                })
                .or_else(|| {
                    self.proxies.iter().find(|p| {
                        p.is_group
                            && p.name != "GLOBAL"
                            && p.name != "🌐 全部聚合节点"
                            && p.node_type.eq_ignore_ascii_case("Selector")
                    })
                })
                .or_else(|| {
                    self.proxies
                        .iter()
                        .find(|p| p.is_group && p.name != "GLOBAL" && p.name != "🌐 全部聚合节点")
                })
                .or_else(|| self.proxies.iter().find(|p| p.is_group))
                .map(|p| p.name.clone());
        }
    }

    /// Resolves a policy group (or the primary group if `preferred_group` is `None`) and follows
    /// nested group selections down to the active leaf proxy node + its latest delay.
    fn resolve_route_for_group(&self, preferred_group: Option<&str>) -> Option<PrimaryRouteInfo> {
        let proxy_map: HashMap<&str, &ProxyNodeInfo> = self
            .proxies
            .iter()
            .map(|p| (p.name.as_str(), p))
            .collect();

        let sub_name = self.active_subscription_name();
        let primary_group = preferred_group
            .and_then(|gn| proxy_map.get(gn).copied().filter(|p| p.is_group))
            .or_else(|| {
                if self.state.gateway_mode == GatewayMode::Global {
                    proxy_map.get("GLOBAL").copied()
                } else {
                    sub_name
                        .as_deref()
                        .and_then(|sn| proxy_map.get(sn).copied().filter(|p| p.is_group))
                        .or_else(|| {
                            self.selected_group_name
                                .as_deref()
                                .filter(|&n| n != "GLOBAL" && n != "🌐 全部聚合节点")
                                .and_then(|n| proxy_map.get(n).copied().filter(|p| p.is_group))
                        })
                        .or_else(|| {
                            self.proxies.iter().find(|p| {
                                p.is_group
                                    && p.name != "GLOBAL"
                                    && p.name != "🌐 全部聚合节点"
                                    && p.node_type.eq_ignore_ascii_case("Selector")
                            })
                        })
                        .or_else(|| {
                            self.proxies.iter().find(|p| {
                                p.is_group && p.name != "GLOBAL" && p.name != "🌐 全部聚合节点"
                            })
                        })
                        .or_else(|| proxy_map.get("GLOBAL").copied())
                }
            })?;

        let group_name = primary_group.name.clone();
        let mut cur_name = primary_group.now.as_deref()?.to_string();
        let mut via_group: Option<String> = None;
        let mut visited: HashSet<String> = HashSet::from([group_name.clone()]);

        for _ in 0..6 {
            let Some(info) = proxy_map.get(cur_name.as_str()).copied() else {
                break;
            };
            if info.is_group
                && let Some(next) = info.now.as_deref()
                && visited.insert(next.to_string())
            {
                if via_group.is_none() {
                    via_group = Some(info.name.clone());
                }
                cur_name = next.to_string();
                continue;
            }
            return Some(PrimaryRouteInfo {
                group_name,
                via_group,
                node_name: info.name.clone(),
                display_name: info.original_name.clone(),
                node_type: info.node_type.clone(),
                delay_ms: info.latest_delay_ms,
                is_builtin: info.is_builtin,
            });
        }

        Some(PrimaryRouteInfo {
            group_name,
            via_group,
            node_name: cur_name.clone(),
            display_name: cur_name,
            node_type: String::new(),
            delay_ms: None,
            is_builtin: false,
        })
    }

    fn resolve_primary_route(&self) -> Option<PrimaryRouteInfo> {
        self.resolve_route_for_group(None)
    }

    fn maybe_auto_test_primary_node(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.status.is_connected {
            return;
        }
        // Automatically run a silent concurrent group delay test for the selected group
        // if most of its nodes haven't been measured yet, so the Dashboard node dropdown
        // displays live latency pills for every node immediately.
        if !self.is_testing_delays
            && let Some(gname) = self.selected_group_name.clone()
            && let Some(group) = self.proxies.iter().find(|p| p.is_group && p.name == gname)
        {
            let member_set: HashSet<&str> =
                group.all_members.iter().map(|s| s.as_str()).collect();
            let real_nodes: Vec<&ProxyNodeInfo> = self
                .proxies
                .iter()
                .filter(|p| !p.is_builtin && !p.is_group && member_set.contains(p.name.as_str()))
                .collect();
            let tested_count = real_nodes
                .iter()
                .filter(|p| p.latest_delay_ms.is_some())
                .count();
            if !real_nodes.is_empty() && tested_count < (real_nodes.len().min(3)) {
                self.test_all_delays_impl(Some(gname), true, window, cx);
                return;
            }
        }
        if let Some(route) = self.resolve_route_for_group(self.selected_group_name.as_deref())
            && !route.is_builtin
            && route.delay_ms.is_none()
            && !route.node_name.is_empty()
        {
            self.test_single_node_delay_impl(route.node_name, true, window, cx);
        }
    }

    fn apply_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_busy = true;
        let core = self.core.clone();
        let state = self.state.clone();
        let subs = self.subscriptions.clone();
        let active_sub_name = self.active_subscription_name();
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let outcome = apply_standalone_config(&state, &core)?;
            let active_sub = state
                .active_subscription_id
                .as_deref()
                .and_then(|id| subs.iter().find(|s| s.id == id))
                .or_else(|| subs.first());
            let loaded_subs = load_aggregated_proxies(&subs, active_sub.map(|s| s.id.as_str()));
            let client = pipe_client();
            let status = client.get_standalone_status(
                core.is_running(),
                is_user_admin(),
                core.core_binary_path().map(|p| p.display().to_string()),
                is_system_proxy_enabled(),
                active_sub_name.clone(),
            );
            let live_proxies = client.get_proxies().unwrap_or_default();
            let merged_proxies = merge_proxies_with_subscriptions(
                live_proxies,
                active_sub_name.as_deref(),
                &loaded_subs,
            );
            let conns = client
                .get_connections()
                .map(|(_, _, c)| c)
                .unwrap_or_default();
            Ok::<_, anyhow::Error>((outcome, status, merged_proxies, conns, core.recent_logs()))
        });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match res {
                    Ok((outcome, status, proxies, conns, logs)) => {
                        this.has_unapplied_changes = false;
                        this.status = status;
                        this.proxies = proxies;
                        this.connections = conns;
                        this.core_logs = logs;
                        this.ensure_valid_selected_group();
                        this.sync_all_rule_selects(window, cx);
                        this.maybe_auto_test_primary_node(window, cx);
                        let msg = if outcome.closed_connections_count > 0 {
                            format!(
                                "已生效：{} 条进程规则 · {} 聚合节点（重置 {} 条旧连接）",
                                outcome.active_rules_count,
                                outcome.total_aggregated_nodes,
                                outcome.closed_connections_count
                            )
                        } else {
                            format!(
                                "已生效：{} 条进程规则 · {} 聚合节点",
                                outcome.active_rules_count, outcome.total_aggregated_nodes
                            )
                        };
                        window.push_notification(Notification::success(msg), cx);
                    }
                    Err(err) => {
                        window.push_notification(
                            Notification::error(format!("应用配置失败: {err}")),
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_gateway_mode(&mut self, mode: GatewayMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.state.gateway_mode == mode {
            return;
        }
        self.state.gateway_mode = mode;
        let _ = save_state(&self.state);
        self.apply_config(window, cx);
    }

    fn toggle_system_proxy(&mut self, enable: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.state.system_proxy_enabled = enable;
        let _ = save_state(&self.state);
        match set_windows_system_proxy_with_bypass(
            enable,
            self.state.mixed_port,
            &self.state.system_proxy_bypass,
        ) {
            Ok(()) => {
                self.status.system_proxy_enabled = enable;
                let msg = if enable {
                    format!("已开启 Windows 系统代理 (127.0.0.1:{})", self.state.mixed_port)
                } else {
                    "已关闭 Windows 系统代理".to_string()
                };
                window.push_notification(Notification::success(msg), cx);
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("设置系统代理失败: {err}")), cx);
            }
        }
        cx.notify();
    }

    fn toggle_auto_launch(&mut self, enable: bool, window: &mut Window, cx: &mut Context<Self>) {
        match set_auto_launch(enable) {
            Ok(()) => {
                self.state.auto_launch = enable;
                let _ = save_state(&self.state);
                window.push_notification(
                    Notification::success(if enable {
                        "已开启 Windows 开机自启动"
                    } else {
                        "已关闭 Windows 开机自启动"
                    }),
                    cx,
                );
            }
            Err(err) => {
                window.push_notification(Notification::error(format!("设置开机自启失败: {err}")), cx);
            }
        }
        cx.notify();
    }

    fn flush_fakeip_async(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx
            .background_executor()
            .spawn(async move { pipe_client().flush_fakeip_cache() });
        cx.spawn_in(window, async move |_, cx| {
            let res = task.await;
            _ = cx.update(|window, cx| match res {
                Ok(()) => window.push_notification(Notification::success("已清理 FakeIP 缓存"), cx),
                Err(err) => window.push_notification(Notification::error(err.to_string()), cx),
            });
        })
        .detach();
    }

    fn pick_custom_core_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .add_filter("Mihomo 内核可执行文件", &["exe"])
                .set_title("选择自定义 mihomo.exe / verge-mihomo.exe 内核")
                .pick_file()
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(path) = task.await {
                _ = this.update_in(cx, |this, window, cx| {
                    this.state.custom_core_path = Some(path.display().to_string());
                    let _ = save_state(&this.state);
                    this.core.set_custom_core_path(Some(path));
                    this.core.stop();
                    window.push_notification(
                        Notification::info("已切换内核文件，正在重启 Mihomo 内核..."),
                        cx,
                    );
                    this.boot_core_and_refresh(window, cx);
                });
            }
        })
        .detach();
    }

    fn reset_custom_core_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.custom_core_path = None;
        let _ = save_state(&self.state);
        self.core.set_custom_core_path(None);
        self.core.stop();
        window.push_notification(Notification::info("已恢复默认内置 Mihomo 内核，正在重启..."), cx);
        self.boot_core_and_refresh(window, cx);
    }

    fn toggle_tun_mode(&mut self, enable: bool, window: &mut Window, cx: &mut Context<Self>) {
        if enable && !self.status.is_admin {
            window.push_notification(
                Notification::warning("开启 TUN 虚拟网卡需要管理员权限，请点击「以管理员重启」"),
                cx,
            );
            return;
        }
        self.state.tun_enabled = enable;
        let _ = save_state(&self.state);
        let task = cx
            .background_executor()
            .spawn(async move { pipe_client().set_tun_enabled(enable) });
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| match res {
                Ok(()) => {
                    this.status.tun_enabled = enable;
                    window.push_notification(
                        Notification::success(if enable {
                            "已开启 TUN 虚拟网卡模式"
                        } else {
                            "已关闭 TUN 虚拟网卡模式"
                        }),
                        cx,
                    );
                    cx.notify();
                }
                Err(err) => {
                    window.push_notification(
                        Notification::error(format!("切换 TUN 失败: {err}")),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn select_node_in_group(
        &mut self,
        group_name: String,
        node_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let g = group_name.clone();
        let n = node_name.clone();
        let task = cx.background_executor().spawn(async move {
            let client = pipe_client();
            client.select_group_proxy(&g, &n)?;
            Ok::<_, anyhow::Error>(client.get_proxies()?)
        });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| match res {
                Ok(live) => {
                    let loaded = load_aggregated_proxies(
                        &this.subscriptions,
                        this.state.active_subscription_id.as_deref(),
                    );
                    this.proxies = merge_proxies_with_subscriptions(
                        live,
                        this.active_subscription_name().as_deref(),
                        &loaded,
                    );
                    this.sync_dashboard_selects(window, cx);
                    window.push_notification(
                        Notification::success(format!("{group_name} → {node_name}")),
                        cx,
                    );
                    this.maybe_auto_test_primary_node(window, cx);
                    cx.notify();
                }
                Err(err) => {
                    window.push_notification(
                        Notification::error(format!("切换节点失败: {err}")),
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    fn test_all_delays(&mut self, only_group: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.test_all_delays_impl(only_group, false, window, cx);
    }

    fn test_all_delays_impl(
        &mut self,
        only_group: Option<String>,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_testing_delays {
            if !silent {
                window.push_notification(Notification::info("正在测速中，请稍候..."), cx);
            }
            return;
        }
        if !self.status.is_connected {
            if !silent {
                window.push_notification(Notification::warning("内核尚未连接，无法测速"), cx);
            }
            return;
        }

        let group_members: Option<HashSet<String>> = only_group.as_deref().and_then(|gname| {
            self.proxies
                .iter()
                .find(|p| p.is_group && p.name == gname)
                .map(|p| p.all_members.iter().cloned().collect())
        });

        // Include every real node in the group (no arbitrary 60-node cap!).
        let targets: Vec<String> = self
            .proxies
            .iter()
            .filter(|p| !p.is_builtin && !p.is_group)
            .filter(|p| {
                group_members
                    .as_ref()
                    .is_none_or(|set| set.contains(&p.name))
            })
            .map(|p| p.name.clone())
            .collect();

        if targets.is_empty() {
            if !silent {
                window.push_notification(Notification::info("当前分组没有可测速的实体节点"), cx);
            }
            return;
        }

        self.is_testing_delays = true;
        for name in &targets {
            self.testing_nodes.insert(name.clone());
        }
        let subs = self.subscriptions.clone();
        let active_id = self.state.active_subscription_id.clone();
        let active_name = self.active_subscription_name();
        let targets_bg = targets.clone();
        let group_bg = only_group.clone();
        cx.notify();

        let task = cx.background_executor().spawn(async move {
            let client = pipe_client();
            let mut measured: HashMap<String, Option<u64>> = HashMap::with_capacity(targets_bg.len());

            // Fast path: Mihomo native concurrent `/group/{name}/delay` tests the entire group
            // concurrently inside Go in ~2-5s. Fall back to a 16-thread worker pool if needed.
            let mut used_group_api = false;
            if let Some(ref gname) = group_bg
                && let Ok(group_delays) = client.test_group_delay(gname, 5000)
                && !group_delays.is_empty()
            {
                for name in &targets_bg {
                    measured.insert(name.clone(), group_delays.get(name).copied());
                }
                used_group_api = true;
            }

            if !used_group_api {
                measured = client.test_proxies_delay_concurrent(&targets_bg, 4500, 16);
            }

            let live = client.get_proxies()?;
            let loaded = load_aggregated_proxies(&subs, active_id.as_deref());
            let mut merged =
                merge_proxies_with_subscriptions(live, active_name.as_deref(), &loaded);

            // Explicitly stamp every tested target so timeouts show as `Some(0)` ("超时")
            // instead of keeping stale delays or reverting to blank "测速".
            for proxy in &mut merged {
                if let Some(res) = measured.get(&proxy.name) {
                    proxy.latest_delay_ms = Some(res.unwrap_or(0));
                }
            }

            let ok_count = measured.values().filter(|v| v.is_some_and(|ms| ms > 0)).count();
            let total_count = measured.len();
            Ok::<_, anyhow::Error>((merged, ok_count, total_count))
        });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_testing_delays = false;
                for name in &targets {
                    this.testing_nodes.remove(name);
                }
                match res {
                    Ok((proxies, ok_count, total_count)) => {
                        this.proxies = proxies;
                        this.sync_all_rule_selects(window, cx);
                        if !silent {
                            let fail_count = total_count.saturating_sub(ok_count);
                            let msg = if fail_count > 0 {
                                format!("测速完成：{ok_count} / {total_count} 节点可用（{fail_count} 个超时）")
                            } else {
                                format!("测速完成：{ok_count} 个节点全部可用")
                            };
                            window.push_notification(Notification::success(msg), cx);
                        }
                    }
                    Err(err) => {
                        if !silent {
                            window.push_notification(
                                Notification::error(format!("批量测速失败: {err}")),
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn test_single_node_delay(&mut self, node_name: String, window: &mut Window, cx: &mut Context<Self>) {
        self.test_single_node_delay_impl(node_name, false, window, cx);
    }

    fn test_single_node_delay_impl(
        &mut self,
        node_name: String,
        silent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if node_name.is_empty() || matches!(node_name.as_str(), "DIRECT" | "REJECT") {
            return;
        }
        if !self.status.is_connected {
            if !silent {
                window.push_notification(Notification::warning("内核尚未连接，无法测速"), cx);
            }
            return;
        }
        if !self.testing_nodes.insert(node_name.clone()) {
            return;
        }
        cx.notify();

        let n = node_name.clone();
        let task = cx
            .background_executor()
            .spawn(async move { pipe_client().test_proxy_delay(&n, 5000) });
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.testing_nodes.remove(&node_name);
                match res {
                    Ok(Some(ms)) => {
                        if let Some(p) = this.proxies.iter_mut().find(|x| x.name == node_name) {
                            p.latest_delay_ms = Some(ms);
                        }
                        this.sync_all_rule_selects(window, cx);
                    }
                    Ok(None) => {
                        if let Some(p) = this.proxies.iter_mut().find(|x| x.name == node_name) {
                            p.latest_delay_ms = Some(0);
                        }
                        if !silent {
                            window.push_notification(
                                Notification::warning(format!("{node_name} 测速超时或不可达")),
                                cx,
                            );
                        }
                    }
                    Err(err) => {
                        if !silent {
                            window.push_notification(
                                Notification::error(format!("{node_name} 测速失败: {err}")),
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_subscription(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.sub_name_input.read(cx).value().to_string();
        let url = self.sub_url_input.read(cx).value().to_string();
        if url.trim().is_empty() {
            window.push_notification(Notification::warning("请粘贴订阅链接"), cx);
            return;
        }

        self.is_busy = true;
        cx.notify();

        let proxy_port = if self.status.is_connected || self.core.is_running() {
            Some(self.state.mixed_port)
        } else {
            None
        };
        let task = cx
            .background_executor()
            .spawn(async move { add_subscription_from_url(&name, &url, proxy_port) });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match res {
                    Ok(rec) => {
                        this.subscriptions = load_subscriptions();
                        if this.state.active_subscription_id.is_none() {
                            this.state.active_subscription_id = Some(rec.id.clone());
                            let _ = save_state(&this.state);
                        }
                        this.sub_name_input.update(cx, |i, cx| i.set_value("", window, cx));
                        this.sub_url_input.update(cx, |i, cx| i.set_value("", window, cx));
                        window.push_notification(
                            Notification::success(format!(
                                "已添加订阅「{}」({} 个节点)",
                                rec.name, rec.node_count
                            )),
                            cx,
                        );
                        this.apply_config(window, cx);
                    }
                    Err(err) => {
                        window.push_notification(Notification::error(format!("添加订阅失败: {err}")), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_clash_verge_subs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.is_busy = true;
        cx.notify();

        let task = cx
            .background_executor()
            .spawn(async move { import_from_clash_verge() });

        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match res {
                    Ok((count, suggested)) => {
                        this.subscriptions = load_subscriptions();
                        if this.state.active_subscription_id.is_none() {
                            this.state.active_subscription_id = suggested;
                            let _ = save_state(&this.state);
                        }
                        window.push_notification(
                            Notification::success(format!("已从 Clash Verge 导入 {count} 个新订阅")),
                            cx,
                        );
                        this.apply_config(window, cx);
                    }
                    Err(err) => {
                        window.push_notification(Notification::error(format!("导入失败: {err}")), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn update_subscription(&mut self, sub_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.update_subscription_mode(sub_id, false, window, cx);
    }

    fn update_subscription_mode(
        &mut self,
        sub_id: String,
        force_proxy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_busy = true;
        cx.notify();
        let proxy_port = if self.status.is_connected || self.core.is_running() {
            Some(self.state.mixed_port)
        } else {
            None
        };
        let task = cx.background_executor().spawn(async move {
            update_subscription_by_id_with_proxy(&sub_id, proxy_port, force_proxy)
        });
        cx.spawn_in(window, async move |this, cx| {
            let res = task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.is_busy = false;
                match res {
                    Ok(rec) => {
                        this.subscriptions = load_subscriptions();
                        window.push_notification(
                            Notification::success(format!("已更新「{}」({} 节点)", rec.name, rec.node_count)),
                            cx,
                        );
                        this.apply_config(window, cx);
                    }
                    Err(err) => {
                        window.push_notification(Notification::error(format!("更新订阅失败: {err}")), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_sub_edit_modal(&mut self, sub_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(sub) = self.subscriptions.iter().find(|s| s.id == sub_id).cloned() else {
            return;
        };
        self.sub_edit_name_input
            .update(cx, |i, cx| i.set_value(sub.name.clone(), window, cx));
        self.sub_edit_desc_input
            .update(cx, |i, cx| i.set_value(sub.description.clone(), window, cx));
        self.sub_edit_url_input
            .update(cx, |i, cx| i.set_value(sub.url.clone(), window, cx));
        self.sub_edit_ua_input
            .update(cx, |i, cx| i.set_value(sub.user_agent.clone(), window, cx));
        let timeout_str = if sub.timeout_secs == 0 {
            "20".to_string()
        } else {
            sub.timeout_secs.to_string()
        };
        let interval_str = if sub.update_interval_mins == 0 {
            "1440".to_string()
        } else {
            sub.update_interval_mins.to_string()
        };
        self.sub_edit_timeout_input
            .update(cx, |i, cx| i.set_value(timeout_str, window, cx));
        self.sub_edit_interval_input
            .update(cx, |i, cx| i.set_value(interval_str, window, cx));
        self.sub_edit_use_proxy = sub.use_proxy_for_update;
        self.sub_edit_aggregate = sub.include_in_aggregation;
        self.editing_sub_id = Some(sub.id);
        cx.notify();
    }

    fn save_sub_edit_modal(
        &mut self,
        trigger_update: bool,
        force_proxy: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sub_id) = self.editing_sub_id.clone() else {
            return;
        };
        let new_name = self.sub_edit_name_input.read(cx).value().trim().to_string();
        let new_desc = self.sub_edit_desc_input.read(cx).value().trim().to_string();
        let new_url = self.sub_edit_url_input.read(cx).value().trim().to_string();
        let new_ua = self.sub_edit_ua_input.read(cx).value().trim().to_string();
        let new_timeout = self
            .sub_edit_timeout_input
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .unwrap_or(20)
            .clamp(5, 120);
        let new_interval = self
            .sub_edit_interval_input
            .read(cx)
            .value()
            .trim()
            .parse::<u64>()
            .unwrap_or(1440);

        if new_name.is_empty() {
            window.push_notification(Notification::warning("订阅名称不能为空"), cx);
            return;
        }

        let mut agg_changed = false;
        if let Some(sub) = self.subscriptions.iter_mut().find(|s| s.id == sub_id) {
            sub.name = new_name.clone();
            sub.description = new_desc;
            sub.url = new_url;
            sub.user_agent = new_ua;
            sub.timeout_secs = new_timeout;
            sub.update_interval_mins = new_interval;
            sub.use_proxy_for_update = self.sub_edit_use_proxy;
            if sub.include_in_aggregation != self.sub_edit_aggregate {
                sub.include_in_aggregation = self.sub_edit_aggregate;
                agg_changed = true;
            }
        }
        if let Err(err) = save_subscriptions(&self.subscriptions) {
            window.push_notification(Notification::error(format!("保存订阅配置失败: {err}")), cx);
            return;
        }
        self.editing_sub_id = None;
        window.push_notification(Notification::success(format!("已保存「{new_name}」配置")), cx);
        if trigger_update {
            self.update_subscription_mode(sub_id, force_proxy, window, cx);
        } else if agg_changed {
            self.apply_config(window, cx);
        }
        cx.notify();
    }

    fn copy_text_to_clipboard(
        &self,
        text: &str,
        label: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if text.trim().is_empty() {
            window.push_notification(Notification::warning("该订阅没有可复制的链接"), cx);
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        window.push_notification(Notification::success(format!("已复制{label}")), cx);
    }

    fn sync_all_rule_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let options = build_proxy_options(&self.proxies);
        let valid_names: HashSet<String> = options.iter().map(|o| o.name.clone()).collect();
        let active_ids: HashSet<String> = self.state.rules.iter().map(|r| r.id.clone()).collect();
        self.rule_selects.retain(|id, _| active_ids.contains(id));
        self.rule_select_subs.retain(|id, _| active_ids.contains(id));

        for rule in &mut self.state.rules {
            if let Some(resolved) =
                crate::rule_engine::resolve_rule_target(&rule.target_proxy, &valid_names)
                && resolved != rule.target_proxy
            {
                rule.target_proxy = resolved;
            }
            let rule_id = rule.id.clone();
            let target = rule.target_proxy.clone();
            let selected_ix = options
                .iter()
                .position(|o| o.name == target)
                .map(|row| IndexPath::default().row(row));

            if let Some(existing) = self.rule_selects.get(&rule_id) {
                existing.update(cx, |sel, cx| {
                    sel.set_items(SearchableVec::new(options.clone()), window, cx);
                    sel.set_selected_value(&target, window, cx);
                });
            } else {
                let select_entity = cx.new(|cx| {
                    SelectState::new(SearchableVec::new(options.clone()), selected_ix, window, cx)
                        .searchable(true)
                });
                let rid = rule_id.clone();
                let sub = cx.subscribe_in(
                    &select_entity,
                    window,
                    move |this, _, event: &SelectEvent<SearchableVec<ProxyOption>>, _, cx| {
                        if let SelectEvent::Confirm(Some(chosen)) = event
                            && let Some(entry) = this.state.rules.iter_mut().find(|r| r.id == rid)
                            && entry.target_proxy != *chosen
                        {
                            entry.target_proxy = chosen.clone();
                            this.has_unapplied_changes = true;
                            let _ = save_state(&this.state);
                            cx.notify();
                        }
                    },
                );
                self.rule_selects.insert(rule_id.clone(), select_entity);
                self.rule_select_subs.insert(rule_id, sub);
            }
        }

        let preferred_quick = if options.iter().any(|o| o.name == self.quick_target_proxy) {
            self.quick_target_proxy.clone()
        } else {
            options
                .iter()
                .find(|o| !o.is_builtin)
                .or_else(|| options.first())
                .map(|o| o.name.clone())
                .unwrap_or_else(|| "DIRECT".to_string())
        };
        self.quick_target_proxy = preferred_quick.clone();
        self.quick_target_select.update(cx, |sel, cx| {
            sel.set_items(SearchableVec::new(options), window, cx);
            sel.set_selected_value(&preferred_quick, window, cx);
        });
        self.sync_dashboard_selects(window, cx);
    }

    fn sync_dashboard_selects(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_valid_selected_group();
        let sub_name = self.active_subscription_name();

        let mut group_refs: Vec<&ProxyNodeInfo> =
            self.proxies.iter().filter(|p| p.is_group).collect();
        group_refs.sort_by_key(|g| {
            let rank = if sub_name.as_deref() == Some(g.name.as_str()) {
                0u8
            } else if g.name == "GLOBAL" {
                4
            } else if g.name == "🌐 全部聚合节点" {
                3
            } else if g.node_type.eq_ignore_ascii_case("Selector") {
                1
            } else {
                2
            };
            (rank, g.name.to_lowercase())
        });

        let group_options: Vec<ProxyOption> = group_refs.iter().map(|g| ProxyOption::from(*g)).collect();
        let active_group = self
            .selected_group_name
            .as_deref()
            .and_then(|gn| group_refs.iter().find(|g| g.name == gn).copied())
            .or_else(|| group_refs.first().copied());

        let active_group_name = active_group.map(|g| g.name.clone()).unwrap_or_default();
        let current_now = active_group
            .and_then(|g| g.now.clone())
            .unwrap_or_default();

        let proxy_map: HashMap<&str, &ProxyNodeInfo> =
            self.proxies.iter().map(|p| (p.name.as_str(), p)).collect();

        let mut node_options: Vec<ProxyOption> = if let Some(g) = active_group {
            g.all_members
                .iter()
                .map(|member| {
                    if let Some(info) = proxy_map.get(member.as_str()) {
                        ProxyOption::from(*info)
                    } else {
                        ProxyOption {
                            name: member.clone(),
                            original_name: member.clone(),
                            subscription_name: None,
                            node_type: String::new(),
                            is_group: false,
                            is_builtin: matches!(member.as_str(), "DIRECT" | "REJECT"),
                            now: None,
                            delay_ms: None,
                            search_text: member.clone(),
                        }
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        if self.sort_nodes_by_delay {
            node_options.sort_by_key(|o| o.delay_ms.filter(|&d| d > 0).unwrap_or(u64::MAX));
        }

        self.dash_group_select.update(cx, |sel, cx| {
            sel.set_items(SearchableVec::new(group_options), window, cx);
            if !active_group_name.is_empty() {
                sel.set_selected_value(&active_group_name, window, cx);
            }
        });
        self.dash_node_select.update(cx, |sel, cx| {
            sel.set_items(SearchableVec::new(node_options), window, cx);
            if !current_now.is_empty() {
                sel.set_selected_value(&current_now, window, cx);
            }
        });
    }

    fn pick_exe_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let default_proxy = self.quick_target_proxy.clone();
        let task = cx.background_executor().spawn(async move {
            rfd::FileDialog::new()
                .add_filter("Windows 可执行文件", &["exe"])
                .set_title("选择需要指定固定节点的软件 (.exe)")
                .pick_file()
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Some(path) = task.await {
                _ = this.update_in(cx, |this, window, cx| {
                    let file_name = path
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| "app.exe".to_string());
                    let display_name = path
                        .file_stem()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| file_name.clone());
                    this.add_or_focus_rule(
                        display_name,
                        file_name,
                        path.display().to_string(),
                        default_proxy,
                        window,
                        cx,
                    );
                });
            }
        })
        .detach();
    }

    fn add_or_focus_rule(
        &mut self,
        display_name: String,
        process_name: String,
        executable_path: String,
        target_proxy: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.state.rules.iter_mut().find(|r| {
            r.process_name.eq_ignore_ascii_case(&process_name)
                || (!executable_path.is_empty()
                    && r.executable_path.eq_ignore_ascii_case(&executable_path))
        }) {
            existing.enabled = true;
            if !executable_path.is_empty() && existing.executable_path.is_empty() {
                existing.executable_path = executable_path;
            }
            window.push_notification(
                Notification::info(format!("{} 已在进程分流规则中", existing.display_name)),
                cx,
            );
            self.active_page = NavPage::AppRules;
            self.sync_all_rule_selects(window, cx);
            cx.notify();
            return;
        }

        let entry = AppRuleEntry::new(display_name.clone(), process_name, executable_path, target_proxy);
        self.state.rules.insert(0, entry);
        self.has_unapplied_changes = true;
        self.active_page = NavPage::AppRules;
        let _ = save_state(&self.state);
        self.sync_all_rule_selects(window, cx);
        window.push_notification(
            Notification::success(format!("已添加 {display_name}，点击「应用并生效」后立即路由")),
            cx,
        );
        cx.notify();
    }
}

#[cfg(target_os = "windows")]
fn extract_window_hwnd(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match <Window as HasWindowHandle>::window_handle(window) {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(win32) => win32.hwnd.get(),
            _ => 0,
        },
        Err(_) => 0,
    }
}

#[cfg(not(target_os = "windows"))]
fn extract_window_hwnd(_window: &Window) -> isize {
    0
}

fn delay_color(ms: u64, p: &ArgusPalette) -> Hsla {
    if ms < 150 {
        p.net
    } else if ms < 400 {
        p.upload
    } else {
        p.danger
    }
}

fn build_proxy_options(proxies: &[ProxyNodeInfo]) -> Vec<ProxyOption> {
    if proxies.is_empty() {
        return vec![
            ProxyOption {
                name: "DIRECT".to_string(),
                original_name: "DIRECT".to_string(),
                subscription_name: None,
                node_type: "Direct".to_string(),
                is_group: false,
                is_builtin: true,
                now: None,
                delay_ms: None,
                search_text: "DIRECT 直连".to_string(),
            },
            ProxyOption {
                name: "REJECT".to_string(),
                original_name: "REJECT".to_string(),
                subscription_name: None,
                node_type: "Reject".to_string(),
                is_group: false,
                is_builtin: true,
                now: None,
                delay_ms: None,
                search_text: "REJECT 拦截".to_string(),
            },
        ];
    }
    proxies.iter().map(ProxyOption::from).collect()
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_speed(bps: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let b = bps as f64;
    if b >= MB {
        format!("{:.2} MB/s", b / MB)
    } else if b >= KB {
        format!("{:.1} KB/s", b / KB)
    } else {
        format!("{bps} B/s")
    }
}

fn format_uptime(total_secs: u64) -> String {
    let days = total_secs / 86400;
    let hours = (total_secs % 86400) / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if days > 0 {
        format!("{days}天 {hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{hours:02}:{mins:02}:{secs:02}")
    }
}

/// Formats a Unix timestamp (seconds) as `到期 YYYY-MM-DD (剩 N 天)` without external date crates.
fn format_expire_summary(expire_ts: u64) -> (String, bool) {
    if expire_ts == 0 {
        return ("长期有效".to_string(), false);
    }
    // Convert Unix days (UTC+8) to Gregorian calendar date (Howard Hinnant's civil_from_days)
    let local_ts = expire_ts.saturating_add(8 * 3600);
    let z = (local_ts / 86400) as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    let date_str = format!("{y:04}-{m:02}-{d:02}");

    let now_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if expire_ts <= now_ts {
        (format!("已过期 ({date_str})"), true)
    } else {
        let rem_days = (expire_ts - now_ts) / 86400;
        if rem_days > 3650 {
            ("长期有效".to_string(), false)
        } else {
            (format!("{date_str} · 剩 {rem_days} 天"), rem_days <= 7)
        }
    }
}

fn format_relative_time(ts: u64) -> String {
    if ts == 0 {
        return "未知".to_string();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "刚刚更新".to_string()
    } else if diff < 3600 {
        format!("{} 分钟前", diff / 60)
    } else if diff < 86400 {
        format!("{} 小时前", diff / 3600)
    } else {
        format!("{} 天前", diff / 86400)
    }
}

fn render_sparkline(samples: &VecDeque<u64>, color: Hsla, p: &ArgusPalette) -> Div {
    let max_val = samples.iter().copied().max().unwrap_or(0).max(1024);
    h_flex()
        .w_full()
        .h(px(42.))
        .items_end()
        .gap(px(2.5))
        .px(px(8.))
        .py(px(5.))
        .rounded(px(5.))
        .border_1()
        .border_color(p.stroke)
        .bg(p.chart_surface)
        .children(samples.iter().map(|&v| {
            let ratio = ((v as f32) / (max_val as f32)).clamp(0.10, 1.0);
            div()
                .flex_1()
                .h(relative(ratio))
                .rounded_t(px(1.5))
                .bg(if v > 0 {
                    color.opacity(0.82)
                } else {
                    p.stroke_strong
                })
        }))
}

/// Argus-style Fluent toolbar button (`32px`, `control_face`, `stroke` border, `control_edge`).
fn fluent_tool_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: Option<CatalogIcon>,
    accent_active: bool,
    p: &ArgusPalette,
) -> Stateful<Div> {
    let id: SharedString = id.into();
    let label: SharedString = label.into();
    let fg = if accent_active { p.on_accent } else { p.ink };
    let bg = if accent_active { p.accent } else { p.control_face };
    let hover_bg = if accent_active {
        p.accent.opacity(0.9)
    } else {
        p.control_hover
    };
    let press_bg = if accent_active {
        p.accent.opacity(0.8)
    } else {
        p.press
    };
    let border = if accent_active {
        p.accent.opacity(0.25)
    } else {
        p.stroke
    };

    div()
        .id(id)
        .relative()
        .h(px(32.))
        .px(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .flex_shrink_0()
        .rounded(px(4.))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(13.))
        .font_weight(if accent_active {
            LABEL_WEIGHT
        } else {
            FontWeight::NORMAL
        })
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(press_bg))
        .when(!accent_active, |d| d.child(control_edge(p)))
        .when_some(icon, |d, ic| d.child(fluent_icon(ic, 14., fg)))
        .when(!label.is_empty(), |d| d.child(label))
}

impl Render for AppRouterView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ArgusPalette::current_for(window, cx);

        v_flex()
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(p.window_bg)
            .text_color(p.ink)
            .text_size(px(13.))
            .child(self.render_title_bar(&p, cx))
            .child(
                // IMPORTANT: Use `flex().flex_row().items_stretch()` instead of `h_flex()`!
                // `h_flex()` sets `items_center()`, which lets an oversized child column overflow
                // equally above and below — shoving page headers and scrolled cards up over TitleBar.
                div()
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(self.render_sidebar(&p, cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .h_full()
                            .min_w_0()
                            .min_h_0()
                            .overflow_hidden()
                            .child(self.render_page_header(&p, cx))
                            .child(
                                // Argus layout: cards float directly over live Windows 11 Mica so
                                // the native wallpaper gradient flows seamlessly across the shell.
                                v_flex()
                                    .flex_1()
                                    .w_full()
                                    .min_w_0()
                                    .min_h_0()
                                    .overflow_hidden()
                                    .bg(p.workspace_bg)
                                    .pl(px(16.))
                                    .pr(px(12.))
                                    .pt(px(4.))
                                    .pb(px(12.))
                                    .gap(px(12.))
                                    .child(match self.active_page {
                                        NavPage::Dashboard => self.render_dashboard_page(&p, cx).into_any_element(),
                                        NavPage::Proxies => self.render_proxies_page(&p, cx).into_any_element(),
                                        NavPage::AppRules => self.render_app_rules_page(&p, cx).into_any_element(),
                                        NavPage::Subscriptions => {
                                            self.render_subscriptions_page(&p, cx).into_any_element()
                                        }
                                        NavPage::Processes => self.render_processes_page(&p, cx).into_any_element(),
                                        NavPage::Connections => {
                                            self.render_connections_page(&p, cx).into_any_element()
                                        }
                                        NavPage::Logs => self.render_logs_page(&p, cx).into_any_element(),
                                        NavPage::Settings => {
                                            self.render_settings_page(&p, cx).into_any_element()
                                        }
                                    }),
                            ),
                    ),
            )
            .child(self.render_status_bar(&p, cx))
            .when(self.show_bypass_modal, |root| {
                root.child(self.render_bypass_modal(&p, cx))
            })
            .when(self.show_tun_modal, |root| {
                root.child(self.render_tun_modal(&p, cx))
            })
            .when(self.editing_sub_id.is_some(), |root| {
                root.child(self.render_sub_edit_modal(&p, cx))
            })
    }
}

impl AppRouterView {
    fn toggle_theme(&mut self, is_dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        let next = if is_dark {
            ThemeMode::Light
        } else {
            ThemeMode::Dark
        };
        theme::apply(next, Some(window), cx);
        cx.notify();
    }

    fn close_connection_async(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let _ = pipe_client().close_connection(&id);
        });
        cx.spawn_in(window, async move |this, cx| {
            task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.poll_live_metrics(window, cx);
            });
        })
        .detach();
    }

    fn close_all_connections_async(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.background_executor().spawn(async move {
            let _ = pipe_client().close_all_connections();
        });
        cx.spawn_in(window, async move |this, cx| {
            task.await;
            _ = this.update_in(cx, |this, window, cx| {
                this.poll_live_metrics(window, cx);
                window.push_notification(Notification::info("已断开全部活跃连接"), cx);
            });
        })
        .detach();
    }

    fn render_title_bar(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let is_dark = p.dark;
        TitleBar::new()
            .h(px(TOOLBAR_HEIGHT))
            .flex_shrink_0()
            .bg(transparent_black())
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .pr(px(6.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(10.))
                            .pl(px(2.))
                            .child(brand_logo(22.))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(LABEL_WEIGHT)
                                    .text_color(p.ink)
                                    .child("FluxRoute"),
                            )
                            .child(micro_badge(
                                "智能路由",
                                if p.active { p.accent } else { p.muted },
                                if p.active {
                                    p.accent.opacity(0.14)
                                } else {
                                    p.layer_strong
                                },
                            )),
                    )
                    .child(
                        // `.occlude()` prevents TitleBar's WindowControlArea::Drag from swallowing clicks on Windows.
                        h_flex()
                            .items_center()
                            .gap(px(8.))
                            .occlude()
                            .when(self.has_unapplied_changes, |this| {
                                this.child(
                                    Button::new("title-apply")
                                        .xsmall()
                                        .primary()
                                        .icon(Icon::new(IconName::Check))
                                        .label("应用更改")
                                        .loading(self.is_busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.apply_config(window, cx);
                                        })),
                                )
                            })
                            .when_some(
                                self.update_info.as_ref().filter(|u| u.has_update).map(|u| u.latest_version.clone()),
                                |this, ver| {
                                    this.child(
                                        fluent_tool_btn(
                                            "title-update-badge",
                                            format!("发现新版本 v{ver}"),
                                            Some(CatalogIcon::ArrowDown),
                                            true,
                                            p,
                                        )
                                        .h(px(26.))
                                        .px(px(9.))
                                        .text_size(px(11.5))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.active_page = NavPage::Settings;
                                            cx.notify();
                                        })),
                                    )
                                },
                            )
                            .child(status_pill(
                                if self.status.is_connected {
                                    format!(
                                        "{} · {}",
                                        self.state.gateway_mode.title(),
                                        self.status.version.as_deref().unwrap_or("Mihomo")
                                    )
                                } else {
                                    "内核未连接".to_string()
                                },
                                if self.status.is_connected {
                                    p.net
                                } else {
                                    p.danger
                                },
                                p,
                            ))
                            .child(
                                Button::new("theme-toggle-btn")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(if is_dark {
                                        IconName::Sun
                                    } else {
                                        IconName::Moon
                                    }))
                                    .tooltip(if is_dark {
                                        "切换浅色外观"
                                    } else {
                                        "切换深色外观"
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.toggle_theme(is_dark, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("title-tray-btn")
                                    .ghost()
                                    .small()
                                    .icon(Icon::new(IconName::PanelBottom))
                                    .tooltip("最小化到系统托盘（后台继续运行）")
                                    .on_click(cx.listener(|this, _, _, _| {
                                        this.minimize_to_tray();
                                    })),
                            ),
                    ),
            )
    }

    fn render_sidebar(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let node_count = self
            .proxies
            .iter()
            .filter(|x| !x.is_builtin && !x.is_group)
            .count();

        let primary_items = [
            (NavPage::Dashboard, CatalogIcon::LayoutDashboard, "概览", None),
            (NavPage::Proxies, CatalogIcon::Globe, "代理节点", Some(node_count)),
            (
                NavPage::AppRules,
                CatalogIcon::Cpu,
                "进程分流",
                Some(self.state.rules.len()),
            ),
            (
                NavPage::Subscriptions,
                CatalogIcon::FolderOpen,
                "订阅管理",
                Some(self.subscriptions.len()),
            ),
            (NavPage::Processes, CatalogIcon::Search, "运行中软件", None),
            (
                NavPage::Connections,
                CatalogIcon::Network,
                "实时连接",
                Some(self.connections.len()),
            ),
            (
                NavPage::Logs,
                CatalogIcon::SquareTerminal,
                "运行日志",
                None,
            ),
        ];

        let nav_width = if self.nav_expanded {
            NAV_EXPANDED_WIDTH
        } else {
            NAV_COLLAPSED_WIDTH
        };

        let render_nav_item = |page: NavPage,
                               icon: CatalogIcon,
                               label: &'static str,
                               count: Option<usize>,
                               cx: &mut Context<Self>| {
            let active = self.active_page == page;
            let hover = p.hover;
            let hover_strong = p.hover_strong;
            let press = p.press;
            let ink = p.ink;

            div()
                .id(SharedString::from(format!("nav-item-{page:?}")))
                .relative()
                .h(px(36.))
                .w_full()
                .px(px(12.))
                .flex()
                .items_center()
                .justify_between()
                .rounded(px(4.))
                .cursor_pointer()
                .bg(if active { hover_strong } else { transparent_black() })
                .text_color(if active { p.ink } else { p.muted })
                .hover(move |s| {
                    s.bg(if active { hover_strong } else { hover })
                        .text_color(ink)
                })
                .active(move |s| s.bg(if active { hover_strong } else { press }))
                .when(active, |d| d.child(left_accent_bar(p, 16.)))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.active_page = page;
                    if page == NavPage::Processes {
                        this.processes = discover_running_processes(&this.connections);
                    } else if page == NavPage::Connections {
                        this.poll_live_metrics(window, cx);
                    }
                    cx.notify();
                }))
                .child(
                    h_flex()
                        .items_center()
                        .gap(px(12.))
                        .min_w_0()
                        .child(fluent_icon(icon, 16., if active { p.accent } else { p.muted }))
                        .when(self.nav_expanded, |row| {
                            row.child(
                                div()
                                    .truncate()
                                    .text_size(px(13.))
                                    .when(active, |d| d.font_weight(LABEL_WEIGHT))
                                    .child(label),
                            )
                        }),
                )
                .when(self.nav_expanded, |item| {
                    item.when_some(count.filter(|&c| c > 0), |d, c| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .text_color(if active { p.ink } else { p.faint })
                                .child(c.to_string()),
                        )
                    })
                })
        };

        let mut nav_list = v_flex().flex_1().gap(px(4.));
        for (page, icon, label, count) in primary_items {
            nav_list = nav_list.child(render_nav_item(page, icon, label, count, cx));
        }

        let bottom_settings = render_nav_item(
            NavPage::Settings,
            CatalogIcon::Settings,
            "系统设置",
            None,
            cx,
        );

        v_flex()
            .w(px(nav_width))
            .h_full()
            .min_h_0()
            .flex_shrink_0()
            .overflow_hidden()
            .px(px(6.))
            .pb(px(10.))
            .gap(px(4.))
            .bg(transparent_black())
            // Argus-style collapse/expand hamburger button
            .child(
                div()
                    .id("nav-collapse-toggle")
                    .h(px(36.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .justify_start()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_color(p.muted)
                    .hover({
                        let hover = p.hover;
                        let ink = p.ink;
                        move |s| s.bg(hover).text_color(ink)
                    })
                    .child(fluent_icon(CatalogIcon::Menu, 16., p.muted))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.nav_expanded = !this.nav_expanded;
                        cx.notify();
                    })),
            )
            .child(nav_list)
            .child(div().flex_1())
            .child(div().h(px(1.)).mx(px(8.)).my(px(4.)).bg(p.stroke))
            .child(bottom_settings)
    }

    fn render_page_header(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.active_page;
        let controls: AnyElement = match page {
            NavPage::Dashboard => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn(
                        "hdr-reload",
                        if self.is_busy { "重载中..." } else { "重载内核配置" },
                        Some(CatalogIcon::RefreshCw),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.apply_config(window, cx);
                    })),
                )
                .into_any_element(),
            NavPage::Proxies => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn(
                        "hdr-sort-delay",
                        if self.sort_nodes_by_delay {
                            "延迟排序: 开"
                        } else {
                            "按延迟排序"
                        },
                        Some(CatalogIcon::ArrowUpDown),
                        self.sort_nodes_by_delay,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sort_nodes_by_delay = !this.sort_nodes_by_delay;
                        this.sync_dashboard_selects(window, cx);
                        cx.notify();
                    })),
                )
                .child(
                    fluent_tool_btn(
                        "hdr-test-group",
                        if self.is_testing_delays {
                            "并发测速中..."
                        } else {
                            "测速当前分组"
                        },
                        Some(CatalogIcon::Zap),
                        true,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let g = this.selected_group_name.clone();
                        this.test_all_delays(g, window, cx);
                    })),
                )
                .into_any_element(),
            NavPage::AppRules => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn(
                        "hdr-add-proc",
                        "从运行中软件添加",
                        Some(CatalogIcon::Plus),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_page = NavPage::Processes;
                        this.processes = discover_running_processes(&this.connections);
                        cx.notify();
                    })),
                )
                .child(
                    fluent_tool_btn(
                        "hdr-pick-exe",
                        "浏览 .exe",
                        Some(CatalogIcon::FolderOpen),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.pick_exe_file(window, cx);
                    })),
                )
                .child(
                    fluent_tool_btn(
                        "hdr-apply-rules",
                        if self.has_unapplied_changes {
                            "应用并生效 *"
                        } else {
                            "应用并生效"
                        },
                        Some(CatalogIcon::Check),
                        true,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.apply_config(window, cx);
                    })),
                )
                .into_any_element(),
            NavPage::Subscriptions => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn(
                        "hdr-import-cv",
                        "从 Clash Verge 导入",
                        Some(CatalogIcon::FolderOpen),
                        false,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.import_clash_verge_subs(window, cx);
                    })),
                )
                .into_any_element(),
            NavPage::Processes => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn("hdr-refresh-procs", "刷新进程列表", Some(CatalogIcon::RefreshCw), false, p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.processes = discover_running_processes(&this.connections);
                            cx.notify();
                        })),
                )
                .into_any_element(),
            NavPage::Connections => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn("hdr-kill-all", "全部断开", Some(CatalogIcon::CircleX), false, p)
                        .text_color(p.danger)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_all_connections_async(window, cx);
                        })),
                )
                .child(
                    fluent_tool_btn("hdr-refresh-conns", "刷新连接", Some(CatalogIcon::RefreshCw), false, p)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.poll_live_metrics(window, cx);
                        })),
                )
                .into_any_element(),
            NavPage::Logs => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn("hdr-clear-logs", "清空日志", Some(CatalogIcon::Trash), false, p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.core.clear_logs();
                            this.core_logs.clear();
                            cx.notify();
                        })),
                )
                .child(
                    fluent_tool_btn("hdr-restart-core", "重启内核", Some(CatalogIcon::Power), false, p)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.core.stop();
                            this.boot_core_and_refresh(window, cx);
                        })),
                )
                .into_any_element(),
            NavPage::Settings => h_flex()
                .gap(px(8.))
                .child(
                    fluent_tool_btn("hdr-open-data", "打开数据目录", Some(CatalogIcon::FolderOpen), false, p)
                        .on_click(cx.listener(|_, _, window, cx| {
                            if let Err(err) = open_in_explorer(&app_data_dir()) {
                                window.push_notification(Notification::error(err.to_string()), cx);
                            }
                        })),
                )
                .child(
                    fluent_tool_btn(
                        "hdr-settings-apply",
                        if self.is_busy { "重载中..." } else { "应用并重载内核" },
                        Some(CatalogIcon::Check),
                        true,
                        p,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.apply_config(window, cx);
                    })),
                )
                .into_any_element(),
        };

        h_flex()
            .w_full()
            .h(px(48.))
            .flex_shrink_0()
            .overflow_hidden()
            .px(px(16.))
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                h_flex()
                    .flex_1()
                    .items_baseline()
                    .gap(px(10.))
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .font_family(display_font(cx))
                            .text_size(px(20.))
                            .font_weight(LABEL_WEIGHT)
                            .text_color(p.ink)
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .child(page.title()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(p.faint)
                            .truncate()
                            .child(page.subtitle()),
                    ),
            )
            .child(div().flex_shrink_0().child(controls))
    }

    fn render_status_bar(&self, p: &ArgusPalette, _cx: &mut Context<Self>) -> impl IntoElement {
        let primary_route = self.resolve_primary_route();
        let route_summary = match &primary_route {
            Some(r) => {
                let delay_str = if self.testing_nodes.contains(&r.node_name) {
                    " · 测速中".to_string()
                } else {
                    match r.delay_ms {
                        Some(ms) if ms > 0 => format!(" · {ms}ms"),
                        Some(_) => " · 超时".to_string(),
                        None => String::new(),
                    }
                };
                format!("{}{}", r.display_name, delay_str)
            }
            None => "未选择".to_string(),
        };
        let route_delay_color = primary_route
            .as_ref()
            .and_then(|r| r.delay_ms)
            .map(|ms| if ms > 0 { delay_color(ms, p) } else { p.danger })
            .unwrap_or(p.accent);

        h_flex()
            .w_full()
            .h(px(30.))
            .flex_shrink_0()
            .overflow_hidden()
            .px(px(12.))
            .items_center()
            .justify_between()
            .gap(px(12.))
            .border_t_1()
            .border_color(p.stroke)
            .bg(transparent_black())
            .text_size(px(11.))
            .text_color(p.muted)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .px(px(7.))
                            .py(px(1.5))
                            .rounded_full()
                            .border_1()
                            .border_color(p.stroke)
                            .text_color(p.muted)
                            .flex_shrink_0()
                            .child(format!("v{}", env!("CARGO_PKG_VERSION"))),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .size(px(6.5))
                                    .rounded_full()
                                    .bg(if self.status.is_connected { p.net } else { p.danger }),
                            )
                            .child(if self.status.is_connected {
                                format!(
                                    "核心就绪 {}",
                                    self.status.version.as_deref().unwrap_or("")
                                )
                            } else {
                                "核心离线".to_string()
                            }),
                    )
                    .child(div().text_color(p.faint).child("·"))
                    .child(
                        div()
                            .flex_shrink_0()
                            .child(format!("127.0.0.1:{}", self.state.mixed_port)),
                    )
                    .child(div().text_color(p.faint).child("·"))
                    .child(
                        h_flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(4.))
                            .child(div().flex_shrink_0().child(format!(
                                "{}",
                                self.active_subscription_name().as_deref().unwrap_or("未选择")
                            )))
                            .child(div().flex_shrink_0().text_color(p.faint).child("→"))
                            .child(
                                div()
                                    .truncate()
                                    .text_color(route_delay_color)
                                    .font_weight(LABEL_WEIGHT)
                                    .child(route_summary),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .text_color(p.upload)
                            .child("↑")
                            .child(format_speed(self.upload_speed_bps)),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .text_color(p.download)
                            .child("↓")
                            .child(format_speed(self.download_speed_bps)),
                    )
                    .child(div().text_color(p.faint).child("·"))
                    .child(format!("连接 {}", self.connections.len()))
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(8.))
                            .py(px(1.5))
                            .rounded_full()
                            .border_1()
                            .border_color(if self.status.is_admin {
                                p.accent.opacity(0.45)
                            } else {
                                p.stroke
                            })
                            .bg(if self.status.is_admin {
                                p.accent.opacity(0.10)
                            } else {
                                transparent_black()
                            })
                            .text_color(if self.status.is_admin { p.accent } else { p.muted })
                            .child(fluent_icon(
                                CatalogIcon::Shield,
                                11.,
                                if self.status.is_admin { p.accent } else { p.muted },
                            ))
                            .child(if self.status.is_admin { "管理员" } else { "普通权限" }),
                    ),
            )
    }

    fn render_dashboard_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let node_count = self
            .proxies
            .iter()
            .filter(|x| !x.is_builtin && !x.is_group)
            .count();
        let enabled_rules = self.state.rules.iter().filter(|r| r.enabled).count();
        let modes = [
            (GatewayMode::Rule, CatalogIcon::SlidersHorizontal),
            (GatewayMode::Global, CatalogIcon::Globe),
            (GatewayMode::OnlyConfiguredApps, CatalogIcon::Cpu),
            (GatewayMode::Direct, CatalogIcon::Wifi),
        ];

        let active_sub_rec = self.active_subscription_record().cloned();
        let active_sub = active_sub_rec
            .as_ref()
            .map(|s| s.name.clone())
            .unwrap_or_else(|| "尚未添加订阅".to_string());
        let active_sub_id_for_update = active_sub_rec
            .as_ref()
            .filter(|s| !s.url.trim().is_empty())
            .map(|s| s.id.clone());
        let active_sub_nodes = active_sub_rec.as_ref().map(|s| s.node_count).unwrap_or(0);
        let sub_used = active_sub_rec
            .as_ref()
            .map(|s| s.upload_bytes.saturating_add(s.download_bytes))
            .unwrap_or(0);
        let sub_total = active_sub_rec.as_ref().map(|s| s.total_bytes).unwrap_or(0);
        let sub_used_pct = if sub_total > 0 {
            ((sub_used as f64 / sub_total as f64) as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let sub_bar_color = if sub_used_pct >= 0.90 {
            p.danger
        } else if sub_used_pct >= 0.75 {
            p.upload
        } else {
            p.accent
        };
        let (expire_text, expire_warn) = active_sub_rec
            .as_ref()
            .map(|s| format_expire_summary(s.expire_ts))
            .unwrap_or_else(|| ("未设置".to_string(), false));

        let primary_route = self.resolve_route_for_group(self.selected_group_name.as_deref());
        let active_group_for_test = primary_route
            .as_ref()
            .map(|r| r.group_name.clone())
            .or_else(|| self.selected_group_name.clone());
        let active_group_type = active_group_for_test
            .as_deref()
            .and_then(|gn| self.proxies.iter().find(|x| x.is_group && x.name == gn))
            .map(|g| g.node_type.clone())
            .unwrap_or_default();
        let active_node_display = primary_route
            .as_ref()
            .map(|r| r.display_name.clone())
            .unwrap_or_else(|| "未选择节点".to_string());
        let active_node_raw = primary_route
            .as_ref()
            .map(|r| r.node_name.clone())
            .unwrap_or_default();
        let active_node_proto = primary_route
            .as_ref()
            .map(|r| r.node_type.clone())
            .unwrap_or_default();
        let active_node_delay = primary_route.as_ref().and_then(|r| r.delay_ms);
        let active_node_testing =
            !active_node_raw.is_empty() && self.testing_nodes.contains(&active_node_raw);
        let active_node_testable = primary_route
            .as_ref()
            .is_some_and(|r| !r.is_builtin && !r.node_name.is_empty());

        let (delay_text, delay_fg) = if active_node_testing {
            ("测速中...".to_string(), p.accent)
        } else {
            match active_node_delay {
                Some(ms) if ms > 0 => (format!("{ms} ms"), delay_color(ms, p)),
                Some(_) => ("超时".to_string(), p.danger),
                None => ("测速".to_string(), p.muted),
            }
        };

        let route_chain_desc = match &primary_route {
            Some(r) => {
                if let Some(via) = &r.via_group {
                    format!("{} → {}", r.group_name, via)
                } else if !active_group_type.is_empty() {
                    format!("{} ({})", r.group_name, active_group_type)
                } else {
                    r.group_name.clone()
                }
            }
            None => format!("聚合 {node_count} 节点"),
        };

        let active_node_for_pill_test = active_node_raw.clone();
        let uptime_text = format_uptime(self.started_at.elapsed().as_secs());
        let core_dir = core_data_dir();
        let geo_ready = ["Country.mmdb", "geoip.dat", "geosite.dat"]
            .iter()
            .filter(|f| core_dir.join(f).is_file())
            .count();

        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                v_flex()
                    .id("dashboard-scroll")
                    .size_full()
                    .overflow_y_scrollbar()
                    .pr(px(12.))
                    .gap(px(12.))
                    .pb(px(10.))
                    // 1. Top Row: Current Subscription & Package Quota (Left) + Network Takeover & Proxy Mode (Right)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_stretch()
                            .w_full()
                            .flex_shrink_0()
                            .gap(px(12.))
                            // Left: Active Subscription & Package Traffic (roomy, comfortable padding)
                            .child(
                                fluent_card(p)
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(16.))
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        v_flex()
                                            .gap(px(12.))
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.))
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .min_w_0()
                                                            .child(fluent_icon(
                                                                CatalogIcon::FolderOpen,
                                                                15.,
                                                                p.accent,
                                                            ))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.muted)
                                                                    .child("当前订阅"),
                                                            ),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .flex_shrink_0()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .when_some(active_sub_id_for_update, |r, sid| {
                                                                r.child(
                                                                    fluent_tool_btn(
                                                                        "dash-sub-refresh",
                                                                        if self.is_busy { "更新中" } else { "更新" },
                                                                        Some(CatalogIcon::RefreshCw),
                                                                        false,
                                                                        p,
                                                                    )
                                                                    .h(px(26.))
                                                                    .px(px(9.))
                                                                    .text_size(px(11.5))
                                                                    .on_click(cx.listener(
                                                                        move |this, _, window, cx| {
                                                                            this.update_subscription(
                                                                                sid.clone(),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    )),
                                                                )
                                                            })
                                                            .child(
                                                                fluent_tool_btn(
                                                                    "dash-go-subs",
                                                                    "切换",
                                                                    Some(CatalogIcon::ChevronRight),
                                                                    false,
                                                                    p,
                                                                )
                                                                .h(px(26.))
                                                                .px(px(9.))
                                                                .text_size(px(11.5))
                                                                .on_click(cx.listener(|this, _, _, cx| {
                                                                    this.active_page = NavPage::Subscriptions;
                                                                    cx.notify();
                                                                })),
                                                            ),
                                                    ),
                                            )
                                            // Subscription Title + Node Count
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(8.))
                                                    .child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .font_family(display_font(cx))
                                                            .text_size(px(22.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .truncate()
                                                            .child(active_sub.clone()),
                                                    )
                                                    .child(micro_badge(
                                                        format!("{active_sub_nodes} 节点 · 聚合 {node_count}"),
                                                        p.accent,
                                                        p.accent.opacity(0.14),
                                                    )),
                                            )
                                            // Package Quota Progress Box
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .gap(px(8.))
                                                    .p(px(12.))
                                                    .rounded(px(6.))
                                                    .border_1()
                                                    .border_color(p.stroke)
                                                    .bg(p.chart_surface)
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(8.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .truncate()
                                                                    .child(if sub_total > 0 {
                                                                        format!(
                                                                            "已用 {} / {}",
                                                                            format_bytes(sub_used),
                                                                            format_bytes(sub_total)
                                                                        )
                                                                    } else {
                                                                        "未提供套餐流量配额 / 无限流量".to_string()
                                                                    }),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .text_size(px(12.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(if sub_total > 0 {
                                                                        sub_bar_color
                                                                    } else {
                                                                        p.net
                                                                    })
                                                                    .child(if sub_total > 0 {
                                                                        format!(
                                                                            "剩余 {}%",
                                                                            ((1.0 - sub_used_pct) * 100.0).round() as u32
                                                                        )
                                                                    } else {
                                                                        "不限量".to_string()
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .h(px(5.))
                                                            .rounded_full()
                                                            .bg(p.stroke_strong)
                                                            .overflow_hidden()
                                                            .child(
                                                                div()
                                                                    .h_full()
                                                                    .w(relative(if sub_total > 0 {
                                                                        sub_used_pct.clamp(0.03, 1.0)
                                                                    } else {
                                                                        1.0
                                                                    }))
                                                                    .rounded_full()
                                                                    .bg(if sub_total > 0 {
                                                                        sub_bar_color
                                                                    } else {
                                                                        p.net.opacity(0.65)
                                                                    }),
                                                            ),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(8.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(if expire_warn { p.upload } else { p.muted })
                                                                    .truncate()
                                                                    .child(format!("到期：{expire_text}")),
                                                            )
                                                            .child(
                                                                div()
                                                                    .flex_shrink_0()
                                                                    .text_size(px(11.5))
                                                                    .text_color(p.faint)
                                                                    .child(if sub_total > 0 {
                                                                        format!("剩余 {}", format_bytes(sub_total.saturating_sub(sub_used)))
                                                                    } else {
                                                                        format!("共 {} 个订阅", self.subscriptions.len())
                                                                    }),
                                                            ),
                                                    ),
                                            ),
                                    )
                                    // Quiet footer summary
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(p.muted)
                                                    .child(format!(
                                                        "已锁定 {enabled_rules} 个指定进程 · 共 {} 个订阅",
                                                        self.subscriptions.len()
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .id("dash-go-rules-link")
                                                    .text_size(px(12.))
                                                    .text_color(p.accent)
                                                    .cursor_pointer()
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.active_page = NavPage::AppRules;
                                                        cx.notify();
                                                    }))
                                                    .child("进程分流 →"),
                                            ),
                                    ),
                            )
                            // Right Column: Compact Network Takeover + Compact Segmented Proxy Mode
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(12.))
                                    .child(
                                        fluent_card(p)
                                            .w_full()
                                            .p(px(14.))
                                            .justify_center()
                                            .gap(px(10.))
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(10.))
                                                    .child(
                                                        h_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .items_center()
                                                            .gap(px(10.))
                                                            .child(fluent_icon(CatalogIcon::Shield, 16., p.accent))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .child("系统代理"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(p.faint)
                                                                    .truncate()
                                                                    .child(format!("127.0.0.1:{}", self.state.mixed_port)),
                                                            ),
                                                    )
                                                    .child(
                                                        div().flex_shrink_0().child(
                                                            Switch::new("dash-sys-proxy")
                                                                .small()
                                                                .checked(self.state.system_proxy_enabled)
                                                                .on_click(cx.listener(|this, checked, window, cx| {
                                                                    this.toggle_system_proxy(*checked, window, cx);
                                                                })),
                                                        ),
                                                    ),
                                            )
                                            .child(div().w_full().h(px(1.)).bg(p.stroke))
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(10.))
                                                    .child(
                                                        h_flex()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .items_center()
                                                            .gap(px(10.))
                                                            .child(fluent_icon(CatalogIcon::ShieldCheck, 16., p.net))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .child("TUN 虚拟网卡"),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.5))
                                                                    .text_color(p.faint)
                                                                    .truncate()
                                                                    .child(format!(
                                                                        "{} · 全机接管",
                                                                        self.state.tun_stack.to_uppercase()
                                                                    )),
                                                            ),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .flex_shrink_0()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .when(!self.status.is_admin, |this| {
                                                                this.child(
                                                                    fluent_tool_btn(
                                                                        "dash-elevate",
                                                                        "管理员重启",
                                                                        Some(CatalogIcon::Shield),
                                                                        false,
                                                                        p,
                                                                    )
                                                                    .h(px(24.))
                                                                    .px(px(8.))
                                                                    .text_size(px(11.))
                                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                                        release_single_instance_lock();
                                                                        this.core.stop();
                                                                        if let Err(err) = relaunch_as_admin() {
                                                                            window.push_notification(
                                                                                Notification::error(err.to_string()),
                                                                                cx,
                                                                            );
                                                                        } else {
                                                                            this.allow_close_flag.store(true, Ordering::Release);
                                                                            this.tray.shutdown();
                                                                            cx.quit();
                                                                        }
                                                                    })),
                                                                )
                                                            })
                                                            .child({
                                                                let hover_bg = p.hover_strong;
                                                                div()
                                                                    .id("dash-tun-settings-btn")
                                                                    .size(px(24.))
                                                                    .rounded(px(5.))
                                                                    .border_1()
                                                                    .border_color(p.stroke)
                                                                    .bg(p.control_face)
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .cursor_pointer()
                                                                    .hover(move |s| s.bg(hover_bg))
                                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                                        this.show_tun_modal = true;
                                                                        cx.notify();
                                                                    }))
                                                                    .child(fluent_icon(CatalogIcon::Settings, 13., p.muted))
                                                            })
                                                            .child(
                                                                Switch::new("dash-tun")
                                                                    .small()
                                                                    .checked(self.status.tun_enabled)
                                                                    .on_click(cx.listener(|this, checked, window, cx| {
                                                                        this.toggle_tun_mode(*checked, window, cx);
                                                                    })),
                                                            ),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        fluent_card(p)
                                            .flex_1()
                                            .w_full()
                                            .p(px(14.))
                                            .justify_between()
                                            .gap(px(10.))
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .items_center()
                                                    .justify_between()
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.muted)
                                                            .child("代理模式"),
                                                    )
                                                    .child(micro_badge(
                                                        self.state.gateway_mode.title(),
                                                        p.accent,
                                                        p.accent.opacity(0.14),
                                                    )),
                                            )
                                            .child(
                                                h_flex()
                                                    .w_full()
                                                    .gap(px(6.))
                                                    .children(modes.into_iter().map(|(mode, icon)| {
                                                        let selected = self.state.gateway_mode == mode;
                                                        let hover_bg = p.hover_strong;
                                                        div()
                                                            .id(SharedString::from(format!("dash-mode-{mode:?}")))
                                                            .flex_1()
                                                            .min_w_0()
                                                            .h(px(32.))
                                                            .px(px(8.))
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .gap(px(5.))
                                                            .rounded(px(5.))
                                                            .border_1()
                                                            .border_color(if selected {
                                                                p.accent.opacity(0.65)
                                                            } else {
                                                                p.stroke
                                                            })
                                                            .bg(if selected {
                                                                p.accent.opacity(0.16)
                                                            } else {
                                                                p.control_face
                                                            })
                                                            .cursor_pointer()
                                                            .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                                this.set_gateway_mode(mode, window, cx);
                                                            }))
                                                            .child(fluent_icon(
                                                                icon,
                                                                13.,
                                                                if selected { p.accent } else { p.muted },
                                                            ))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.))
                                                                    .font_weight(if selected {
                                                                        LABEL_WEIGHT
                                                                    } else {
                                                                        FontWeight::NORMAL
                                                                    })
                                                                    .text_color(if selected { p.accent } else { p.ink })
                                                                    .truncate()
                                                                    .child(mode.title()),
                                                            )
                                                    })),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(p.muted)
                                                    .truncate()
                                                    .child(self.state.gateway_mode.description()),
                                            ),
                                    ),
                            ),
                    )
                    // 2. Full-Width Active Node & Inline Selector Card (generous dropdown width so every group & node is 100% readable!)
                    .child(
                        fluent_card(p)
                            .w_full()
                            .flex_shrink_0()
                            .p(px(16.))
                            .gap(px(12.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .min_w_0()
                                            .child(fluent_icon(CatalogIcon::Wifi, 16., p.net))
                                            .child(
                                                div()
                                                    .text_size(px(14.))
                                                    .font_weight(LABEL_WEIGHT)
                                                    .text_color(p.ink)
                                                    .child("当前节点"),
                                            )
                                            .child(micro_badge(
                                                route_chain_desc.clone(),
                                                p.muted,
                                                p.layer_strong,
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .flex_shrink_0()
                                            .items_center()
                                            .gap(px(6.))
                                            .child(
                                                fluent_tool_btn(
                                                    "dash-sort-delay",
                                                    if self.sort_nodes_by_delay {
                                                        "按延迟排序: 开"
                                                    } else {
                                                        "按延迟排序"
                                                    },
                                                    Some(CatalogIcon::ArrowUpDown),
                                                    self.sort_nodes_by_delay,
                                                    p,
                                                )
                                                .h(px(28.))
                                                .px(px(10.))
                                                .text_size(px(12.))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.sort_nodes_by_delay = !this.sort_nodes_by_delay;
                                                    this.sync_dashboard_selects(window, cx);
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                fluent_tool_btn(
                                                    "dash-test-group",
                                                    if self.is_testing_delays {
                                                        "并发测速中..."
                                                    } else {
                                                        "测速本组"
                                                    },
                                                    Some(CatalogIcon::Zap),
                                                    false,
                                                    p,
                                                )
                                                .h(px(28.))
                                                .px(px(10.))
                                                .text_size(px(12.))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    this.test_all_delays(
                                                        active_group_for_test.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                })),
                                            )
                                            .child(
                                                fluent_tool_btn(
                                                    "dash-go-proxies",
                                                    "全部代理",
                                                    Some(CatalogIcon::ChevronRight),
                                                    false,
                                                    p,
                                                )
                                                .h(px(28.))
                                                .px(px(10.))
                                                .text_size(px(12.))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.active_page = NavPage::Proxies;
                                                    cx.notify();
                                                })),
                                            ),
                                    ),
                            )
                            // Highlighted Active Node Strip
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .px(px(12.))
                                    .py(px(10.))
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(p.accent.opacity(0.28))
                                    .bg(p.chart_surface)
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(
                                                div()
                                                    .text_size(px(15.))
                                                    .font_weight(LABEL_WEIGHT)
                                                    .text_color(p.ink)
                                                    .truncate()
                                                    .child(active_node_display),
                                            )
                                            .when(!active_node_proto.is_empty(), |r| {
                                                r.child(micro_badge(
                                                    active_node_proto.clone(),
                                                    p.accent,
                                                    p.accent.opacity(0.14),
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("dash-active-delay-pill")
                                            .flex_shrink_0()
                                            .px(px(11.))
                                            .py(px(4.))
                                            .rounded_full()
                                            .border_1()
                                            .border_color(delay_fg.opacity(0.45))
                                            .bg(delay_fg.opacity(0.16))
                                            .text_size(px(12.))
                                            .font_weight(LABEL_WEIGHT)
                                            .text_color(delay_fg)
                                            .when(active_node_testable, |d| {
                                                let hover_bg = delay_fg.opacity(0.28);
                                                d.cursor_pointer()
                                                    .hover(move |s| s.bg(hover_bg))
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.test_single_node_delay(
                                                                active_node_for_pill_test.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            })
                                            .child(delay_text),
                                    ),
                            )
                            // Spacious Full-Width Inline Selectors (280px Group + ~620px Node)
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .gap(px(12.))
                                    .child(
                                        v_flex()
                                            .w(px(280.))
                                            .flex_shrink_0()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(p.muted)
                                                    .child("代理组"),
                                            )
                                            .child(
                                                Select::new(&self.dash_group_select)
                                                    .placeholder("选择代理组..."),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(5.))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(p.muted)
                                                    .child("快速切换节点（支持搜索与延迟显示）"),
                                            )
                                            .child(
                                                Select::new(&self.dash_node_select)
                                                    .placeholder("搜索并切换当前代理组节点..."),
                                            ),
                                    ),
                            ),
                    )
                    // 3. Real-time Traffic Monitor Strip (Spacious comfortable height, placed below subscription & node)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_stretch()
                            .w_full()
                            .flex_shrink_0()
                            .gap(px(12.))
                            .child(
                                fluent_card(p)
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(130.))
                                    .p(px(16.))
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .child(fluent_icon(CatalogIcon::ArrowDown, 14., p.download))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .text_color(p.muted)
                                                                    .child("实时下载"),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(display_font(cx))
                                                            .text_size(px(22.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.download)
                                                            .child(format_speed(self.download_speed_bps)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(12.))
                                                    .text_color(p.faint)
                                                    .child(format!("累计 {}", format_bytes(self.status.download_total))),
                                            ),
                                    )
                                    .child(render_sparkline(&self.download_history, p.download, p)),
                            )
                            .child(
                                fluent_card(p)
                                    .flex_1()
                                    .min_w_0()
                                    .h(px(130.))
                                    .p(px(16.))
                                    .justify_between()
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(8.))
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(6.))
                                                            .child(fluent_icon(CatalogIcon::ArrowUp, 14., p.upload))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .text_color(p.muted)
                                                                    .child("实时上传"),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .font_family(display_font(cx))
                                                            .text_size(px(22.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.upload)
                                                            .child(format_speed(self.upload_speed_bps)),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(
                                                        div()
                                                            .text_size(px(12.))
                                                            .text_color(p.faint)
                                                            .child(format!("累计 {}", format_bytes(self.status.upload_total))),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("dash-go-conns-badge")
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.active_page = NavPage::Connections;
                                                                cx.notify();
                                                            }))
                                                            .child(micro_badge(
                                                                format!("{} 连接", self.connections.len()),
                                                                p.net,
                                                                p.net.opacity(0.14),
                                                            )),
                                                    ),
                                            ),
                                    )
                                    .child(render_sparkline(&self.upload_history, p.upload, p)),
                            ),
                    )
                    // 4. Minimalist Client & System Footer Row
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_stretch()
                            .w_full()
                            .flex_shrink_0()
                            .gap(px(12.))
                            .child(
                                fluent_card(p)
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(14.))
                                    .gap(px(8.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(brand_logo(18.))
                                                    .child(
                                                        div()
                                                            .text_size(px(12.5))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.muted)
                                                            .child("客户端与内核"),
                                                    ),
                                            )
                                            .child(
                                                fluent_tool_btn(
                                                    "dash-go-settings",
                                                    "设置",
                                                    Some(CatalogIcon::Settings),
                                                    false,
                                                    p,
                                                )
                                                .h(px(24.))
                                                .px(px(8.))
                                                .text_size(px(11.))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.active_page = NavPage::Settings;
                                                    cx.notify();
                                                })),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap(px(5.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(info_kv_row(
                                                "版本",
                                                format!("FluxRoute v{CURRENT_VERSION} · Mihomo {}", self.status.version.as_deref().unwrap_or("--")),
                                                p.ink,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "代理监听",
                                                format!(
                                                    "{}:{} · IPv6 {} · DNS {}",
                                                    if self.state.allow_lan { "0.0.0.0" } else { "127.0.0.1" },
                                                    self.state.mixed_port,
                                                    if self.state.ipv6 { "开" } else { "关" },
                                                    self.state.dns_enhanced_mode
                                                ),
                                                p.accent,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "运行时长",
                                                format!(
                                                    "{uptime_text} · {}",
                                                    if self.status.is_connected { "内核在线" } else { "内核离线" }
                                                ),
                                                if self.status.is_connected { p.net } else { p.danger },
                                                p,
                                            )),
                                    ),
                            )
                            .child(
                                fluent_card(p)
                                    .flex_1()
                                    .min_w_0()
                                    .p(px(14.))
                                    .gap(px(8.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(fluent_icon(CatalogIcon::Cpu, 15., p.accent))
                                                    .child(
                                                        div()
                                                            .text_size(px(12.5))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.muted)
                                                            .child("系统环境"),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap(px(6.))
                                                    .child(
                                                        fluent_tool_btn(
                                                            "dash-go-logs",
                                                            "日志",
                                                            Some(CatalogIcon::SquareTerminal),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(24.))
                                                        .px(px(8.))
                                                        .text_size(px(11.))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.active_page = NavPage::Logs;
                                                            cx.notify();
                                                        })),
                                                    )
                                                    .child(
                                                        fluent_tool_btn(
                                                            "dash-open-dir",
                                                            "目录",
                                                            Some(CatalogIcon::FolderOpen),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(24.))
                                                        .px(px(8.))
                                                        .text_size(px(11.))
                                                        .on_click(cx.listener(|_, _, window, cx| {
                                                            if let Err(err) = open_in_explorer(&app_data_dir()) {
                                                                window.push_notification(
                                                                    Notification::error(err.to_string()),
                                                                    cx,
                                                                );
                                                            }
                                                        })),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap(px(5.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(info_kv_row(
                                                "操作系统",
                                                format!(
                                                    "{}{}",
                                                    self.host_info.os_display,
                                                    if self.host_info.mica_supported { " · Mica" } else { "" }
                                                ),
                                                p.ink,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "主机硬件",
                                                format!(
                                                    "{} · {} 核 ({})",
                                                    self.host_info.computer_name,
                                                    self.host_info.cpu_cores,
                                                    self.host_info.arch
                                                ),
                                                p.muted,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "Geo / 权限",
                                                format!(
                                                    "Geo {geo_ready}/3 · {}",
                                                    if self.status.is_admin { "管理员" } else { "普通权限" }
                                                ),
                                                if geo_ready == 3 && self.status.is_admin {
                                                    p.net
                                                } else {
                                                    p.muted
                                                },
                                                p,
                                            )),
                                    ),
                            ),
                    ),
            )
    }

    fn render_proxies_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let groups: Vec<&ProxyNodeInfo> = self.proxies.iter().filter(|x| x.is_group).collect();
        let active_group = self
            .selected_group_name
            .as_deref()
            .and_then(|name| groups.iter().find(|g| g.name == name).copied())
            .or_else(|| groups.first().copied());

        let proxy_map: HashMap<&str, &ProxyNodeInfo> =
            self.proxies.iter().map(|x| (x.name.as_str(), x)).collect();
        let query = self.proxy_search_query.trim().to_ascii_lowercase();

        let member_names: Vec<String> = if let Some(g) = active_group {
            g.all_members.clone()
        } else {
            self.proxies
                .iter()
                .filter(|x| !x.is_builtin && !x.is_group)
                .map(|x| x.name.clone())
                .collect()
        };

        let mut visible_members: Vec<(String, Option<&ProxyNodeInfo>)> = member_names
            .into_iter()
            .map(|name| {
                let info = proxy_map.get(name.as_str()).copied();
                (name, info)
            })
            .filter(|(name, info)| {
                if query.is_empty() {
                    return true;
                }
                let sub = info
                    .and_then(|i| i.subscription_name.as_deref())
                    .unwrap_or("");
                let proto = info.map(|i| i.node_type.as_str()).unwrap_or("");
                name.to_ascii_lowercase().contains(&query)
                    || sub.to_ascii_lowercase().contains(&query)
                    || proto.to_ascii_lowercase().contains(&query)
            })
            .collect();

        if self.sort_nodes_by_delay {
            visible_members.sort_by_key(|(_, info)| {
                info.and_then(|i| i.latest_delay_ms)
                    .filter(|&d| d > 0)
                    .unwrap_or(u64::MAX)
            });
        }

        let current_selected = active_group.and_then(|g| g.now.as_deref()).unwrap_or("");
        let active_group_name = active_group.map(|g| g.name.clone()).unwrap_or_default();
        let is_selector = active_group
            .is_some_and(|g| g.node_type.eq_ignore_ascii_case("Selector"));
        let current_selected_delay = if current_selected.is_empty() {
            None
        } else {
            proxy_map
                .get(current_selected)
                .and_then(|i| i.latest_delay_ms)
        };
        let current_selected_testing =
            !current_selected.is_empty() && self.testing_nodes.contains(current_selected);
        let current_selected_owned = current_selected.to_string();

        let shown_nodes_count = visible_members.len();

        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .gap(px(10.))
            // Row 1: Search box + active group summary (fixed height, never squashes)
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div().flex_1().max_w(px(320.)).child(
                                    Input::new(&self.proxy_search_input)
                                        .small()
                                        .cleanable(true)
                                        .prefix(Icon::new(IconName::Search).size_4()),
                                ),
                            )
                            .child(micro_badge(
                                format!("{shown_nodes_count} 节点"),
                                p.muted,
                                p.layer_strong,
                            )),
                    )
                    .when(!active_group_name.is_empty(), |row| {
                        let (sel_delay_label, sel_delay_color) = if current_selected_testing {
                            ("测速中...".to_string(), p.accent)
                        } else {
                            match current_selected_delay {
                                Some(ms) if ms > 0 => (format!("{ms} ms"), delay_color(ms, p)),
                                Some(_) => ("超时".to_string(), p.danger),
                                None => ("测速".to_string(), p.muted),
                            }
                        };
                        let ping_sel_name = current_selected_owned.clone();
                        let hover_bg = p.hover_strong;
                        row.child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(p.faint)
                                        .child("当前选中:"),
                                )
                                .child(micro_badge(
                                    if current_selected.is_empty() {
                                        active_group_name.clone()
                                    } else {
                                        current_selected.to_string()
                                    },
                                    p.accent,
                                    p.accent.opacity(0.14),
                                ))
                                .when(
                                    !current_selected.is_empty()
                                        && !matches!(current_selected, "DIRECT" | "REJECT"),
                                    |r| {
                                        r.child(
                                            div()
                                                .id("proxy-selected-ping")
                                                .px(px(7.))
                                                .py(px(1.5))
                                                .rounded(px(4.))
                                                .border_1()
                                                .border_color(sel_delay_color.opacity(0.32))
                                                .bg(sel_delay_color.opacity(0.12))
                                                .text_size(px(11.))
                                                .font_weight(LABEL_WEIGHT)
                                                .text_color(sel_delay_color)
                                                .cursor_pointer()
                                                .hover(move |s| s.bg(hover_bg))
                                                .on_mouse_down(
                                                    MouseButton::Left,
                                                    cx.listener(move |this, _, window, cx| {
                                                        cx.stop_propagation();
                                                        this.test_single_node_delay(
                                                            ping_sel_name.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    }),
                                                )
                                                .child(sel_delay_label),
                                        )
                                    },
                                ),
                        )
                    }),
            )
            // Row 2: Single-line horizontally scrollable strategy-group strip (mouse wheel scrolls horizontally!)
            .when(!groups.is_empty(), |page| {
                page.child(
                    div()
                        .w_full()
                        .h(px(40.))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .id("proxy-groups-scroll")
                                .size_full()
                                .overflow_x_scrollbar()
                                .items_center()
                                .gap(px(6.))
                                .pb(px(4.))
                                .children(groups.iter().map(|g| {
                                    let selected = active_group.is_some_and(|ag| ag.name == g.name);
                                    let gname = g.name.clone();
                                    let hover = p.hover;
                                    let hover_strong = p.hover_strong;
                                    div()
                                        .id(SharedString::from(format!("proxy-grp-{}", g.name)))
                                        .relative()
                                        .h(px(32.))
                                        .flex_shrink_0()
                                        .px(px(11.))
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .whitespace_nowrap()
                                        .bg(if selected { hover_strong } else { p.control_face })
                                        .border_1()
                                        .border_color(if selected {
                                            p.accent.opacity(0.45)
                                        } else {
                                            p.stroke
                                        })
                                        .text_size(px(12.))
                                        .text_color(if selected { p.ink } else { p.muted })
                                        .when(selected, |d| d.font_weight(LABEL_WEIGHT))
                                        .hover(move |s| s.bg(hover_strong))
                                        .when(!selected, |d| d.hover(move |s| s.bg(hover)))
                                        .when(selected, |d| {
                                            d.child(
                                                div()
                                                    .absolute()
                                                    .left(px(8.))
                                                    .right(px(8.))
                                                    .bottom_0()
                                                    .h(px(2.))
                                                    .rounded(px(1.))
                                                    .bg(p.accent),
                                            )
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.selected_group_name = Some(gname.clone());
                                            this.sync_dashboard_selects(window, cx);
                                            cx.notify();
                                        }))
                                        .child(g.name.clone())
                                        .child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(p.faint)
                                                .child(format!("{}", g.all_members.len())),
                                        )
                                })),
                        ),
                )
            })
            // Nodes grid (strictly clipped inside flex_1 viewport so cards NEVER overflow into PageHeader or TitleBar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(if visible_members.is_empty() {
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap(px(8.))
                            .child(fluent_icon(CatalogIcon::Globe, 32., p.faint))
                            .child(div().text_size(px(14.)).text_color(p.muted).child("没有匹配的代理节点"))
                            .into_any_element()
                    } else {
                        div()
                            .id("proxies-grid-scroll")
                            .size_full()
                            .overflow_y_scrollbar()
                            .pr(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_stretch()
                                    .w_full()
                                    .gap(px(10.))
                                    .pb(px(10.))
                                    .children(visible_members.into_iter().map(|(name, info)| {
                                        let is_current = current_selected == name;
                                        let display_name = info
                                            .map(|i| i.original_name.clone())
                                            .unwrap_or_else(|| name.clone());
                                        let sub_tag =
                                            info.and_then(|i| i.subscription_name.clone());
                                        let proto = info
                                            .map(|i| i.node_type.clone())
                                            .unwrap_or_default();
                                        let delay = info.and_then(|i| i.latest_delay_ms);
                                        let is_builtin = info.is_some_and(|i| i.is_builtin)
                                            || matches!(name.as_str(), "DIRECT" | "REJECT");
                                        let is_testing = self.testing_nodes.contains(&name);

                                        let gname = active_group_name.clone();
                                        let nname = name.clone();
                                        let nname_test = name.clone();
                                        let nname_card_test = name.clone();
                                        let hover_bg = p.hover_strong;
                                        let hover_border = p.stroke_strong;
                                        let ping_hover = p.control_hover;
                                        let ping_hover_border = p.stroke_strong;

                                        let (ping_label, ping_fg, ping_bg) = if is_builtin {
                                            ("内置".to_string(), p.faint, p.layer_strong)
                                        } else if is_testing {
                                            ("测速中...".to_string(), p.accent, p.accent.opacity(0.14))
                                        } else {
                                            match delay {
                                                Some(ms) if ms > 0 => (
                                                    format!("{ms} ms"),
                                                    delay_color(ms, p),
                                                    delay_color(ms, p).opacity(0.12),
                                                ),
                                                Some(_) => (
                                                    "超时".to_string(),
                                                    p.danger,
                                                    p.danger.opacity(0.14),
                                                ),
                                                None => ("测速".to_string(), p.muted, p.layer_strong),
                                            }
                                        };

                                        div()
                                            .id(SharedString::from(format!("node-card-{name}")))
                                            .relative()
                                            .w(px(270.))
                                            .h(px(76.))
                                            .flex_shrink_0()
                                            .overflow_hidden()
                                            .p(px(12.))
                                            .rounded(px(8.))
                                            .border_1()
                                            .cursor_pointer()
                                            .border_color(if is_current {
                                                p.accent.opacity(0.65)
                                            } else {
                                                p.stroke
                                            })
                                            .when(is_current, |d| {
                                                d.bg(linear_gradient(
                                                    180.,
                                                    linear_color_stop(p.accent.opacity(0.18), 0.),
                                                    linear_color_stop(p.accent.opacity(0.08), 1.),
                                                ))
                                            })
                                            .when(!is_current, |d| {
                                                d.bg(linear_gradient(
                                                    180.,
                                                    linear_color_stop(p.layer_top, 0.),
                                                    linear_color_stop(p.layer, 1.),
                                                ))
                                                .hover(move |s| s.bg(hover_bg).border_color(hover_border))
                                            })
                                            .when(is_current, |d| d.child(left_accent_bar(p, 22.)))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if is_selector && !gname.is_empty() {
                                                    this.select_node_in_group(
                                                        gname.clone(),
                                                        nname.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                } else {
                                                    this.test_single_node_delay(
                                                        nname_card_test.clone(),
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child(
                                                v_flex()
                                                    .size_full()
                                                    .justify_between()
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(6.))
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .text_size(px(13.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .truncate()
                                                                    .child(display_name),
                                                            )
                                                            .when(is_current, |d| {
                                                                d.child(
                                                                    div().flex_shrink_0().child(fluent_icon(
                                                                        CatalogIcon::CircleCheck,
                                                                        15.,
                                                                        p.accent,
                                                                    )),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(px(6.))
                                                            .child(
                                                                h_flex()
                                                                    .flex_1()
                                                                    .min_w_0()
                                                                    .overflow_hidden()
                                                                    .items_center()
                                                                    .gap(px(4.))
                                                                    .when_some(sub_tag, |d, sub| {
                                                                        d.child(
                                                                            micro_badge(
                                                                                sub,
                                                                                p.accent,
                                                                                p.accent.opacity(0.14),
                                                                            )
                                                                            .max_w(px(110.))
                                                                            .truncate(),
                                                                        )
                                                                    })
                                                                    .when(!proto.is_empty(), |d| {
                                                                        d.child(micro_badge(
                                                                            proto,
                                                                            p.muted,
                                                                            p.layer_strong,
                                                                        ))
                                                                    }),
                                                            )
                                                            .child(
                                                                // Clickable latency badge: handle on mouse_down with stop_propagation
                                                                // so single-node delay test fires immediately without triggering card switch.
                                                                div()
                                                                    .id(SharedString::from(format!(
                                                                        "node-ping-{name}"
                                                                    )))
                                                                    .flex_shrink_0()
                                                                    .whitespace_nowrap()
                                                                    .min_w(px(44.))
                                                                    .flex()
                                                                    .items_center()
                                                                    .justify_center()
                                                                    .px(px(7.))
                                                                    .py(px(2.))
                                                                    .rounded(px(4.))
                                                                    .border_1()
                                                                    .border_color(if is_builtin {
                                                                        transparent_black()
                                                                    } else {
                                                                        p.stroke
                                                                    })
                                                                    .text_size(px(11.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .bg(ping_bg)
                                                                    .text_color(ping_fg)
                                                                    .when(!is_builtin, |d| {
                                                                        d.cursor_pointer()
                                                                            .hover(move |s| {
                                                                                s.bg(ping_hover)
                                                                                    .border_color(ping_hover_border)
                                                                            })
                                                                            .on_mouse_down(
                                                                                MouseButton::Left,
                                                                                cx.listener(move |this, _, window, cx| {
                                                                                    cx.stop_propagation();
                                                                                    this.test_single_node_delay(
                                                                                        nname_test.clone(),
                                                                                        window,
                                                                                        cx,
                                                                                    );
                                                                                }),
                                                                            )
                                                                    })
                                                                    .child(ping_label),
                                                            ),
                                                    ),
                                            )
                                    })),
                            )
                            .into_any_element()
                    }),
            )
    }

    fn render_app_rules_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut active_conn_counts: HashMap<String, usize> = HashMap::new();
        for c in &self.connections {
            if !c.process_name.is_empty() {
                *active_conn_counts
                    .entry(c.process_name.to_ascii_lowercase())
                    .or_insert(0) += 1;
            }
        }

        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(8.))
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(p.stroke)
                    .bg(p.layer_strong)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .truncate()
                            .child(if self.state.gateway_mode == GatewayMode::OnlyConfiguredApps {
                                "当前模式：「仅指定进程」— 仅下方启用的进程走各自固定节点，其余全部软件直连。"
                            } else {
                                "当前模式：下方进程规则优先级高于订阅分流规则，支持为每个进程分配不同订阅的专属固定节点。"
                            }),
                    )
                    .child(
                        micro_badge(
                            format!("{} 个可用节点", self.proxies.len()),
                            p.accent,
                            p.accent.opacity(0.14),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(if self.state.rules.is_empty() {
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap(px(10.))
                            .child(fluent_icon(CatalogIcon::Cpu, 36., p.faint))
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(LABEL_WEIGHT)
                                    .text_color(p.ink)
                                    .child("还没有配置任何进程固定节点"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .child("点击右上角「从运行中软件添加」或「浏览 .exe」开始分配固定节点"),
                            )
                            .into_any_element()
                    } else {
                        let mut rows = Vec::with_capacity(self.state.rules.len());
                        for rule in &self.state.rules {
                            let live_cnt = active_conn_counts
                                .get(&rule.process_name.to_ascii_lowercase())
                                .copied()
                                .unwrap_or(0);
                            rows.push(self.render_rule_row(rule, live_cnt, p, cx));
                        }
                        v_flex()
                            .id("rules-list-scroll")
                            .size_full()
                            .overflow_y_scrollbar()
                            .pr(px(12.))
                            .gap(px(8.))
                            .pb(px(8.))
                            .children(rows)
                            .into_any_element()
                    }),
            )
    }

    fn render_rule_row(
        &self,
        rule: &AppRuleEntry,
        live_conns: usize,
        p: &ArgusPalette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rule_id = rule.id.clone();
        let rule_id_toggle = rule.id.clone();
        let rule_id_mode = rule.id.clone();
        let rule_id_del = rule.id.clone();
        let select_state = self.rule_selects.get(&rule_id).cloned();

        let sub_text = if rule.executable_path.is_empty() {
            rule.process_name.clone()
        } else {
            format!("{} · {}", rule.process_name, rule.executable_path)
        };

        h_flex()
            .relative()
            .w_full()
            .flex_shrink_0()
            .px(px(14.))
            .py(px(10.))
            .items_center()
            .justify_between()
            .gap(px(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(if rule.enabled { p.stroke } else { p.stroke.opacity(0.5) })
            .bg(if rule.enabled {
                p.control_face
            } else {
                p.layer
            })
            .when(rule.enabled && live_conns > 0, |d| d.child(left_accent_bar(p, 20.)))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        Switch::new(SharedString::from(format!("rule-enable-{}", rule.id)))
                            .small()
                            .checked(rule.enabled)
                            .on_click(cx.listener(move |this, checked, _, cx| {
                                if let Some(r) = this.state.rules.iter_mut().find(|x| x.id == rule_id_toggle) {
                                    r.enabled = *checked;
                                    this.has_unapplied_changes = true;
                                    let _ = save_state(&this.state);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(3.))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(LABEL_WEIGHT)
                                            .text_color(if rule.enabled { p.ink } else { p.muted })
                                            .truncate()
                                            .child(rule.display_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("match-mode-{}", rule.id)))
                                            .px(px(6.))
                                            .py(px(1.5))
                                            .rounded(px(4.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.layer_strong)
                                            .text_size(px(11.))
                                            .text_color(p.muted)
                                            .cursor_pointer()
                                            .hover({
                                                let hs = p.hover_strong;
                                                let ink = p.ink;
                                                move |s| s.bg(hs).text_color(ink)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(r) =
                                                    this.state.rules.iter_mut().find(|x| x.id == rule_id_mode)
                                                {
                                                    r.match_mode = r.match_mode.next();
                                                    this.has_unapplied_changes = true;
                                                    let _ = save_state(&this.state);
                                                    cx.notify();
                                                }
                                            }))
                                            .child(format!("匹配: {}", rule.match_mode.label())),
                                    )
                                    .when(live_conns > 0, |d| {
                                        d.child(micro_badge(
                                            format!("{live_conns} 活跃连接"),
                                            p.net,
                                            p.net.opacity(0.14),
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.faint)
                                    .truncate()
                                    .child(sub_text),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(8.))
                    .child(fluent_icon(CatalogIcon::ArrowRight, 14., p.faint))
                    .when_some(select_state, |this, sel| {
                        this.child(
                            Select::new(&sel)
                                .w(px(300.))
                                .small()
                                .placeholder("选择固定节点（支持全订阅搜索）...")
                                .search_placeholder("输入订阅名或节点名搜索...")
                                .menu_width(px(370.)),
                        )
                    })
                    .child(
                        Button::new(SharedString::from(format!("delete-rule-{}", rule.id)))
                            .small()
                            .ghost()
                            .danger()
                            .icon(Icon::new(IconName::Delete))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.state.rules.retain(|x| x.id != rule_id_del);
                                this.has_unapplied_changes = true;
                                let _ = save_state(&this.state);
                                this.sync_all_rule_selects(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_subscriptions_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let active_id = self
            .state
            .active_subscription_id
            .clone()
            .or_else(|| self.subscriptions.first().map(|s| s.id.clone()));

        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .gap(px(12.))
            // Add subscription URL bar
            .child(
                fluent_card(p)
                    .w_full()
                    .flex_shrink_0()
                    .p(px(12.))
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(8.))
                            .items_center()
                            .child(
                                div()
                                    .w(px(190.))
                                    .flex_shrink_0()
                                    .child(Input::new(&self.sub_name_input).small()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&self.sub_url_input).small()),
                            )
                            .child(
                                fluent_tool_btn(
                                    "sub-add-url",
                                    if self.is_busy { "下载中..." } else { "添加订阅" },
                                    Some(CatalogIcon::Plus),
                                    true,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_subscription(window, cx);
                                })),
                            ),
                    ),
            )
            // Clickable subscription cards!
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(if self.subscriptions.is_empty() {
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap(px(10.))
                            .child(fluent_icon(CatalogIcon::FolderOpen, 36., p.faint))
                            .child(div().text_size(px(14.)).text_color(p.ink).child("还没有导入任何订阅"))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .child("请在上方粘贴订阅链接，或点击右上角「从 Clash Verge 导入」"),
                            )
                            .into_any_element()
                    } else {
                        v_flex()
                            .id("subs-list-scroll")
                            .size_full()
                            .overflow_y_scrollbar()
                            .pr(px(12.))
                            .gap(px(8.))
                            .pb(px(8.))
                            .children(self.subscriptions.iter().map(|sub| {
                                let is_active = active_id.as_deref() == Some(sub.id.as_str());
                                let sub_id_card = sub.id.clone();
                                let sub_name_card = sub.name.clone();
                                let sub_id_agg = sub.id.clone();
                                let sub_id_edit = sub.id.clone();
                                let sub_id_upd = sub.id.clone();
                                let sub_id_del = sub.id.clone();
                                let sub_url_copy = sub.url.clone();
                                let sub_yaml_path = profile_yaml_path(sub);
                                let sub_host = extract_url_host(&sub.url);
                                let sub_desc = sub.description.trim().to_string();
                                let updated_rel = format_relative_time(sub.updated_at);
                                let (expire_text, expire_warn) = format_expire_summary(sub.expire_ts);
                                let hover_bg = p.hover_strong;
                                let hover_border = p.stroke_strong;

                                let used = sub.upload_bytes + sub.download_bytes;
                                let pct = if sub.total_bytes > 0 {
                                    ((used as f64 / sub.total_bytes as f64) as f32).clamp(0.0, 1.0)
                                } else {
                                    0.0
                                };
                                let traffic_text = if sub.total_bytes > 0 {
                                    format!(
                                        "已用 {} / {}",
                                        format_bytes(used),
                                        format_bytes(sub.total_bytes)
                                    )
                                } else {
                                    "无限流量或未提供配额".to_string()
                                };

                                div()
                                    .id(SharedString::from(format!("sub-card-{}", sub.id)))
                                    .relative()
                                    .w_full()
                                    .flex_shrink_0()
                                    .px(px(14.))
                                    .py(px(12.))
                                    .rounded(px(8.))
                                    .border_1()
                                    .cursor_pointer()
                                    .border_color(if is_active {
                                        p.accent.opacity(0.70)
                                    } else {
                                        p.stroke
                                    })
                                    .bg(if is_active {
                                        p.accent.opacity(0.10)
                                    } else {
                                        p.control_face
                                    })
                                    .when(!is_active, |d| {
                                        d.hover(move |s| s.bg(hover_bg).border_color(hover_border))
                                    })
                                    .when(is_active, |d| d.child(left_accent_bar(p, 28.)))
                                    // Whole card switches active subscription!
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.switch_active_subscription(
                                            sub_id_card.clone(),
                                            sub_name_card.clone(),
                                            window,
                                            cx,
                                        );
                                    }))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(5.))
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(14.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .truncate()
                                                                    .child(sub.name.clone()),
                                                            )
                                                            .when(is_active, |d| {
                                                                d.child(micro_badge(
                                                                    "当前主订阅",
                                                                    p.accent,
                                                                    p.accent.opacity(0.16),
                                                                ))
                                                            })
                                                            .child(micro_badge(
                                                                format!("{} 节点", sub.node_count),
                                                                p.muted,
                                                                p.layer_strong,
                                                            ))
                                                            .when(sub.use_proxy_for_update, |d| {
                                                                d.child(micro_badge(
                                                                    "代理更新",
                                                                    p.net,
                                                                    p.net.opacity(0.14),
                                                                ))
                                                            })
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.))
                                                                    .text_color(p.faint)
                                                                    .child(updated_rel),
                                                            ),
                                                    )
                                                    // Host / URL preview + Description + Expiry
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(10.))
                                                            .min_w_0()
                                                            .when(!sub_host.is_empty(), |r| {
                                                                r.child(
                                                                    div()
                                                                        .text_size(px(11.5))
                                                                        .text_color(p.muted)
                                                                        .truncate()
                                                                        .child(sub_host),
                                                                )
                                                            })
                                                            .when(!sub_desc.is_empty(), |r| {
                                                                r.child(
                                                                    div()
                                                                        .text_size(px(11.5))
                                                                        .text_color(p.faint)
                                                                        .truncate()
                                                                        .child(format!("· {sub_desc}")),
                                                                )
                                                            })
                                                            .when(sub.expire_ts > 0, |r| {
                                                                r.child(
                                                                    div()
                                                                        .flex_shrink_0()
                                                                        .text_size(px(11.))
                                                                        .text_color(if expire_warn { p.upload } else { p.faint })
                                                                        .child(format!("到期：{expire_text}")),
                                                                )
                                                            }),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(10.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.))
                                                                    .text_color(p.muted)
                                                                    .child(traffic_text),
                                                            )
                                                            .when(sub.total_bytes > 0, |d| {
                                                                d.child(
                                                                    div()
                                                                        .w(px(140.))
                                                                        .h(px(5.))
                                                                        .rounded_full()
                                                                        .bg(p.stroke_strong)
                                                                        .overflow_hidden()
                                                                        .child(
                                                                            div()
                                                                                .h_full()
                                                                                .w(relative(pct))
                                                                                .rounded_full()
                                                                                .bg(if pct > 0.85 {
                                                                                    p.danger
                                                                                } else {
                                                                                    p.accent
                                                                                }),
                                                                        ),
                                                                )
                                                            }),
                                                    ),
                                            )
                                            // Action buttons stop propagation so they don't trigger card click!
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!("sub-actions-{}", sub.id)))
                                                    .flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(6.))
                                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                        cx.stop_propagation();
                                                    })
                                                    .on_click(|_, _, cx| {
                                                        cx.stop_propagation();
                                                    })
                                                    .child(
                                                        Switch::new(SharedString::from(format!(
                                                            "sub-agg-{}",
                                                            sub.id
                                                        )))
                                                        .small()
                                                        .checked(sub.include_in_aggregation)
                                                        .label("聚合")
                                                        .on_click(cx.listener(
                                                            move |this, checked, window, cx| {
                                                                if let Some(s) = this
                                                                    .subscriptions
                                                                    .iter_mut()
                                                                    .find(|x| x.id == sub_id_agg)
                                                                {
                                                                    s.include_in_aggregation = *checked;
                                                                    let _ = save_subscriptions(&this.subscriptions);
                                                                    this.apply_config(window, cx);
                                                                }
                                                            },
                                                        )),
                                                    )
                                                    .when(!sub.url.is_empty(), |d| {
                                                        d.child(
                                                            fluent_tool_btn(
                                                                format!("sub-copy-{}", sub.id),
                                                                "复制链接",
                                                                None,
                                                                false,
                                                                p,
                                                            )
                                                            .h(px(26.))
                                                            .px(px(8.))
                                                            .text_size(px(11.5))
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.copy_text_to_clipboard(
                                                                        &sub_url_copy,
                                                                        "订阅链接",
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                    })
                                                    .child(
                                                        fluent_tool_btn(
                                                            format!("sub-edit-{}", sub.id),
                                                            "编辑",
                                                            Some(CatalogIcon::SlidersHorizontal),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(26.))
                                                        .px(px(8.))
                                                        .text_size(px(11.5))
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.open_sub_edit_modal(
                                                                    &sub_id_edit,
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        )),
                                                    )
                                                    .child(
                                                        fluent_tool_btn(
                                                            format!("sub-yaml-{}", sub.id),
                                                            "YAML",
                                                            Some(CatalogIcon::FolderOpen),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(26.))
                                                        .px(px(8.))
                                                        .text_size(px(11.5))
                                                        .on_click(cx.listener(
                                                            move |_, _, window, cx| {
                                                                if let Err(err) =
                                                                    open_file_in_editor(&sub_yaml_path)
                                                                {
                                                                    window.push_notification(
                                                                        Notification::error(err.to_string()),
                                                                        cx,
                                                                    );
                                                                }
                                                            },
                                                        )),
                                                    )
                                                    .when(!sub.url.is_empty(), |d| {
                                                        d.child(
                                                            Button::new(SharedString::from(format!(
                                                                "sub-upd-{}",
                                                                sub.id
                                                            )))
                                                            .small()
                                                            .outline()
                                                            .icon(Icon::new(IconName::RefreshCw))
                                                            .tooltip("更新此订阅")
                                                            .on_click(cx.listener(
                                                                move |this, _, window, cx| {
                                                                    this.update_subscription(
                                                                        sub_id_upd.clone(),
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                        )
                                                    })
                                                    .child(
                                                        Button::new(SharedString::from(format!(
                                                            "sub-del-{}",
                                                            sub.id
                                                        )))
                                                        .small()
                                                        .ghost()
                                                        .danger()
                                                        .icon(Icon::new(IconName::Delete))
                                                        .tooltip("删除此订阅")
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.subscriptions.retain(|x| x.id != sub_id_del);
                                                                let _ = save_subscriptions(&this.subscriptions);
                                                                if this.state.active_subscription_id.as_deref()
                                                                    == Some(sub_id_del.as_str())
                                                                {
                                                                    this.state.active_subscription_id = this
                                                                        .subscriptions
                                                                        .first()
                                                                        .map(|s| s.id.clone());
                                                                    let _ = save_state(&this.state);
                                                                }
                                                                this.apply_config(window, cx);
                                                            },
                                                        )),
                                                    ),
                                            ),
                                    )
                            }))
                            .into_any_element()
                    }),
            )
    }

    fn render_processes_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.proc_search_query.trim().to_ascii_lowercase();
        let total_visible = self
            .processes
            .iter()
            .filter(|proc| self.show_system_processes || !proc.is_system)
            .count();
        let filtered: Vec<&DiscoveredProcessInfo> = self
            .processes
            .iter()
            .filter(|proc| self.show_system_processes || !proc.is_system)
            .filter(|proc| {
                query.is_empty()
                    || proc.process_name.to_ascii_lowercase().contains(&query)
                    || proc.display_name.to_ascii_lowercase().contains(&query)
                    || proc.executable_path.to_ascii_lowercase().contains(&query)
            })
            .collect();
        let shown_count = filtered.len();

        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div().flex_1().max_w(px(340.)).child(
                                    Input::new(&self.proc_search_input)
                                        .small()
                                        .cleanable(true)
                                        .prefix(Icon::new(IconName::Search).size_4()),
                                ),
                            )
                            .child(micro_badge(
                                format!("{shown_count} / {total_visible}"),
                                p.muted,
                                p.layer_strong,
                            )),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(10.))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(p.muted)
                                    .child("默认绑定节点:"),
                            )
                            .child(
                                Select::new(&self.quick_target_select)
                                    .w(px(230.))
                                    .small()
                                    .search_placeholder("搜索节点...")
                                    .menu_width(px(330.)),
                            )
                            .child(
                                Switch::new("show-sys-procs")
                                    .small()
                                    .checked(self.show_system_processes)
                                    .label("显示系统进程")
                                    .on_click(cx.listener(|this, checked, _, cx| {
                                        this.show_system_processes = *checked;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            // Argus-style clean table container with guaranteed flex viewport & non-shrinking rows
            .child(
                fluent_card(p)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(34.))
                            .flex_shrink_0()
                            .px(px(12.))
                            .items_center()
                            .border_b_1()
                            .border_color(p.stroke)
                            .bg(p.layer_strong)
                            .text_size(px(11.))
                            .font_weight(LABEL_WEIGHT)
                            .text_color(p.muted)
                            .child(div().w(px(200.)).flex_shrink_0().child("进程名称"))
                            .child(div().w(px(68.)).flex_shrink_0().child("PID"))
                            .child(div().w(px(160.)).flex_shrink_0().child("活跃连接 / 节点"))
                            .child(div().flex_1().min_w_0().child("可执行文件路径"))
                            .child(div().w(px(110.)).flex_shrink_0().text_right().child("操作")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .child(if filtered.is_empty() {
                                v_flex()
                                    .size_full()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.))
                                    .child(fluent_icon(CatalogIcon::Search, 28., p.faint))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(p.muted)
                                            .child("没有匹配的运行中软件"),
                                    )
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .id("procs-table-scroll")
                                    .size_full()
                                    .overflow_y_scrollbar()
                                    .pr(px(10.))
                                    .children(filtered.into_iter().map(|proc| {
                                        let already_added = self.state.rules.iter().any(|r| {
                                            r.process_name.eq_ignore_ascii_case(&proc.process_name)
                                        });
                                        let proc_name = proc.process_name.clone();
                                        let display_name = proc.display_name.clone();
                                        let exe_path = proc.executable_path.clone();
                                        let default_proxy = self.quick_target_proxy.clone();
                                        let hover = p.hover;

                                        h_flex()
                                            .w_full()
                                            .h(px(42.))
                                            .flex_shrink_0()
                                            .px(px(12.))
                                            .items_center()
                                            .border_b_1()
                                            .border_color(p.stroke.opacity(0.6))
                                            .hover(move |s| s.bg(hover))
                                            .child(
                                                div()
                                                    .w(px(200.))
                                                    .flex_shrink_0()
                                                    .pr(px(8.))
                                                    .text_size(px(13.))
                                                    .font_weight(LABEL_WEIGHT)
                                                    .text_color(p.ink)
                                                    .truncate()
                                                    .child(proc.process_name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .w(px(68.))
                                                    .flex_shrink_0()
                                                    .font_family(mono_font(cx))
                                                    .text_size(px(12.))
                                                    .text_color(p.muted)
                                                    .child(if proc.pid > 0 {
                                                        proc.pid.to_string()
                                                    } else {
                                                        "-".to_string()
                                                    }),
                                            )
                                            .child(
                                                div().w(px(160.)).flex_shrink_0().pr(px(8.)).child(
                                                    if proc.active_connections > 0 {
                                                        micro_badge(
                                                            format!(
                                                                "{} · {}",
                                                                proc.active_connections,
                                                                proc.current_node.as_deref().unwrap_or("-")
                                                            ),
                                                            p.net,
                                                            p.net.opacity(0.14),
                                                        )
                                                        .truncate()
                                                        .into_any_element()
                                                    } else {
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.faint)
                                                            .child("空闲")
                                                            .into_any_element()
                                                    },
                                                ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .pr(px(8.))
                                                    .text_size(px(11.))
                                                    .text_color(p.faint)
                                                    .truncate()
                                                    .child(if proc.executable_path.is_empty() {
                                                        "路径受限".to_string()
                                                    } else {
                                                        proc.executable_path.clone()
                                                    }),
                                            )
                                            .child(
                                                h_flex().w(px(110.)).flex_shrink_0().justify_end().child(
                                                    if already_added {
                                                        micro_badge(
                                                            "已在规则",
                                                            p.accent,
                                                            p.accent.opacity(0.14),
                                                        )
                                                        .into_any_element()
                                                    } else {
                                                        fluent_tool_btn(
                                                            format!(
                                                                "add-proc-{}-{}",
                                                                proc.process_name, proc.pid
                                                            ),
                                                            "绑定节点",
                                                            Some(CatalogIcon::Plus),
                                                            true,
                                                            p,
                                                        )
                                                        .h(px(26.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                this.add_or_focus_rule(
                                                                    display_name.clone(),
                                                                    proc_name.clone(),
                                                                    exe_path.clone(),
                                                                    default_proxy.clone(),
                                                                    window,
                                                                    cx,
                                                                );
                                                            },
                                                        ))
                                                        .into_any_element()
                                                    },
                                                ),
                                            )
                                    }))
                                    .into_any_element()
                            }),
                    ),
            )
    }

    fn render_connections_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.conn_search_query.trim().to_ascii_lowercase();
        let filtered: Vec<&LiveConnectionInfo> = self
            .connections
            .iter()
            .filter(|c| {
                query.is_empty()
                    || c.process_name.to_ascii_lowercase().contains(&query)
                    || c.endpoint().to_ascii_lowercase().contains(&query)
                    || c.chain_summary().to_ascii_lowercase().contains(&query)
                    || c.rule.to_ascii_lowercase().contains(&query)
            })
            .take(200)
            .collect();

        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .gap(px(10.))
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div().flex_1().max_w(px(380.)).child(
                                    Input::new(&self.conn_search_input)
                                        .small()
                                        .cleanable(true)
                                        .prefix(Icon::new(IconName::Search).size_4()),
                                ),
                            )
                            .child(micro_badge(
                                format!("显示 {} / 总计 {} 条", filtered.len(), self.connections.len()),
                                p.muted,
                                p.layer_strong,
                            )),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(px(10.))
                            .text_size(px(12.))
                            .child(
                                div()
                                    .text_color(p.upload)
                                    .child(format!("↑ {}", format_speed(self.upload_speed_bps))),
                            )
                            .child(
                                div()
                                    .text_color(p.download)
                                    .child(format!("↓ {}", format_speed(self.download_speed_bps))),
                            ),
                    ),
            )
            .child(
                fluent_card(p)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .w_full()
                            .h(px(34.))
                            .flex_shrink_0()
                            .px(px(12.))
                            .items_center()
                            .border_b_1()
                            .border_color(p.stroke)
                            .bg(p.layer_strong)
                            .text_size(px(11.))
                            .font_weight(LABEL_WEIGHT)
                            .text_color(p.muted)
                            .child(div().w(px(150.)).flex_shrink_0().child("进程"))
                            .child(div().w(px(58.)).flex_shrink_0().child("协议"))
                            .child(div().flex_1().min_w_0().child("目标地址"))
                            .child(div().w(px(220.)).flex_shrink_0().child("出站链路 / 规则"))
                            .child(div().w(px(110.)).flex_shrink_0().text_right().child("上/下行"))
                            .child(div().w(px(64.)).flex_shrink_0().text_right().child("操作")),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_hidden()
                            .child(if filtered.is_empty() {
                                v_flex()
                                    .size_full()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.))
                                    .child(fluent_icon(CatalogIcon::Network, 28., p.faint))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(p.muted)
                                            .child(if self.connections.is_empty() {
                                                "当前没有活跃连接（请开启系统代理或 TUN 模式）"
                                            } else {
                                                "没有符合搜索条件的连接"
                                            }),
                                    )
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .id("conns-table-scroll")
                                    .size_full()
                                    .overflow_y_scrollbar()
                                    .pr(px(10.))
                                    .children(filtered.into_iter().map(|conn| {
                                        let conn_id = conn.id.clone();
                                        let hover = p.hover;
                                        let proc_label = if conn.process_name.is_empty() {
                                            "系统/未知".to_string()
                                        } else {
                                            conn.process_name.clone()
                                        };
                                        h_flex()
                                            .w_full()
                                            .h(px(46.))
                                            .flex_shrink_0()
                                            .px(px(12.))
                                            .items_center()
                                            .border_b_1()
                                            .border_color(p.stroke.opacity(0.6))
                                            .hover(move |s| s.bg(hover))
                                            .child(
                                                div()
                                                    .w(px(150.))
                                                    .flex_shrink_0()
                                                    .pr(px(6.))
                                                    .text_size(px(12.))
                                                    .font_weight(LABEL_WEIGHT)
                                                    .text_color(p.ink)
                                                    .truncate()
                                                    .child(proc_label),
                                            )
                                            .child(
                                                div().w(px(58.)).flex_shrink_0().child(micro_badge(
                                                    conn.network.to_uppercase(),
                                                    p.muted,
                                                    p.layer_strong,
                                                )),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .pr(px(8.))
                                                    .font_family(mono_font(cx))
                                                    .text_size(px(12.))
                                                    .text_color(p.ink)
                                                    .truncate()
                                                    .child(conn.endpoint()),
                                            )
                                            .child(
                                                v_flex()
                                                    .w(px(220.))
                                                    .flex_shrink_0()
                                                    .pr(px(8.))
                                                    .min_w_0()
                                                    .child(
                                                        div()
                                                            .text_size(px(12.))
                                                            .text_color(p.accent)
                                                            .truncate()
                                                            .child(conn.chain_summary()),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.faint)
                                                            .truncate()
                                                            .child(conn.rule.clone()),
                                                    ),
                                            )
                                            .child(
                                                v_flex()
                                                    .w(px(110.))
                                                    .flex_shrink_0()
                                                    .items_end()
                                                    .text_size(px(11.))
                                                    .child(
                                                        div()
                                                            .text_color(p.upload)
                                                            .child(format!("↑ {}", format_bytes(conn.upload_bytes))),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(p.download)
                                                            .child(format!("↓ {}", format_bytes(conn.download_bytes))),
                                                    ),
                                            )
                                            .child(
                                                h_flex().w(px(64.)).flex_shrink_0().justify_end().child(
                                                    div()
                                                        .id(SharedString::from(format!("kill-conn-{}", conn.id)))
                                                        .px(px(8.))
                                                        .py(px(3.))
                                                        .rounded(px(4.))
                                                        .border_1()
                                                        .border_color(p.stroke)
                                                        .bg(p.control_face)
                                                        .text_size(px(11.))
                                                        .text_color(p.danger)
                                                        .cursor_pointer()
                                                        .hover({
                                                            let ch = p.control_hover;
                                                            move |s| s.bg(ch)
                                                        })
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            this.close_connection_async(
                                                                conn_id.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        }))
                                                        .child("断开"),
                                                ),
                                            )
                                    }))
                                    .into_any_element()
                            }),
                    ),
            )
    }

    fn render_logs_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.log_search_query.trim().to_ascii_lowercase();
        let level_filter = self.log_level_filter.as_str();

        let filtered: Vec<&String> = self
            .core_logs
            .iter()
            .rev()
            .filter(|line| {
                let lower = line.to_ascii_lowercase();
                let level_ok = match level_filter {
                    "error" => lower.contains("[err]") || lower.contains("level=error") || lower.contains("err="),
                    "warning" => lower.contains("level=warning") || lower.contains("warn"),
                    "info" => lower.contains("level=info") || lower.contains("[core]"),
                    _ => true,
                };
                if !level_ok {
                    return false;
                }
                query.is_empty() || lower.contains(&query)
            })
            .take(300)
            .collect();

        let levels = [
            ("all", "全部"),
            ("info", "INFO"),
            ("warning", "WARN"),
            ("error", "ERROR"),
        ];

        v_flex()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .gap(px(10.))
            // Filter & Search bar
            .child(
                h_flex()
                    .w_full()
                    .flex_shrink_0()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div().flex_1().max_w(px(340.)).child(
                                    Input::new(&self.log_search_input)
                                        .small()
                                        .cleanable(true)
                                        .prefix(Icon::new(IconName::Search).size_4()),
                                ),
                            )
                            .child(micro_badge(
                                format!("显示 {} / {} 条", filtered.len(), self.core_logs.len()),
                                p.muted,
                                p.layer_strong,
                            )),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(px(4.))
                            .children(levels.into_iter().map(|(key, label)| {
                                let active = self.log_level_filter == key;
                                let key_owned = key.to_string();
                                segmented_pill_btn(
                                    format!("log-lvl-{key}"),
                                    label,
                                    active,
                                    p,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.log_level_filter = key_owned.clone();
                                    cx.notify();
                                }))
                            })),
                    ),
            )
            // Full-height recessed log terminal
            .child(
                fluent_card(p)
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .p(px(10.))
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(p.stroke)
                            .bg(p.chart_surface)
                            .p(px(10.))
                            .overflow_hidden()
                            .child(if filtered.is_empty() {
                                v_flex()
                                    .size_full()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.))
                                    .child(fluent_icon(CatalogIcon::SquareTerminal, 28., p.faint))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .text_color(p.muted)
                                            .child("暂无匹配的内核日志"),
                                    )
                                    .into_any_element()
                            } else {
                                v_flex()
                                    .id("logs-scroll")
                                    .size_full()
                                    .overflow_y_scrollbar()
                                    .pr(px(10.))
                                    .gap(px(3.))
                                    .font_family(mono_font(cx))
                                    .children(filtered.into_iter().map(|line| {
                                        let lower = line.to_ascii_lowercase();
                                        let color = if lower.contains("[err]") || lower.contains("level=error") {
                                            p.danger
                                        } else if lower.contains("level=warning") || lower.contains("warn") {
                                            p.upload
                                        } else if lower.starts_with("[core]") {
                                            p.accent
                                        } else {
                                            p.muted
                                        };
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(12.))
                                            .text_color(color)
                                            .child(line.clone())
                                    }))
                                    .into_any_element()
                            }),
                    ),
            )
    }

    fn render_settings_page(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let log_levels = [
            ("silent", "Silent"),
            ("error", "Error"),
            ("warning", "Warning"),
            ("info", "Info"),
            ("debug", "Debug"),
        ];
        let dns_modes = [
            ("fake-ip", "Fake-IP (推荐)"),
            ("redir-host", "Redir-Host"),
        ];
        let core_dir = core_data_dir();
        let cfg_path = core_config_path();
        let data_dir = app_data_dir();
        let geo_files = ["Country.mmdb", "geoip.dat", "geosite.dat", "ASN.mmdb"];
        let geo_status: Vec<(&str, bool)> = geo_files
            .iter()
            .map(|f| (*f, core_dir.join(f).is_file()))
            .collect();

        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                v_flex()
                    .id("settings-scroll")
                    .size_full()
                    .overflow_y_scrollbar()
                    .pr(px(12.))
                    .gap(px(12.))
                    .pb(px(12.))
                    // 1. Mihomo Core & Network Parameters
                    .child(
                        fluent_card(p)
                            .w_full()
                            .flex_shrink_0()
                            .p(px(16.))
                            .child(
                                v_flex()
                                    .gap(px(12.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(fluent_icon(CatalogIcon::SlidersHorizontal, 16., p.accent))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("Mihomo 内核与网络设置"),
                                                    ),
                                            )
                                            .child(micro_badge(
                                                format!(
                                                    "Mihomo {}",
                                                    self.status.version.as_deref().unwrap_or("未就绪")
                                                ),
                                                p.net,
                                                p.net.opacity(0.14),
                                            )),
                                    )
                                    // Mixed Port Row
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("混合代理端口 (mixed-port · HTTP + SOCKS5)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.muted)
                                                            .child("修改后将自动重载内核，并在系统代理开启时同步更新 Windows 代理端口"),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(div().w(px(108.)).child(Input::new(&self.port_input).small()))
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-save-port",
                                                            "应用端口",
                                                            Some(CatalogIcon::Check),
                                                            true,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            let val = this.port_input.read(cx).value().to_string();
                                                            if let Ok(port) = val.trim().parse::<u16>()
                                                                && port >= 1024
                                                            {
                                                                this.state.mixed_port = port;
                                                                let _ = save_state(&this.state);
                                                                this.apply_config(window, cx);
                                                            } else {
                                                                window.push_notification(
                                                                    Notification::warning("请输入 1024~65535 的有效端口号"),
                                                                    cx,
                                                                );
                                                            }
                                                        })),
                                                    ),
                                            ),
                                    )
                                    // 2-column Toggle Grid (Allow LAN, IPv6, TCP Concurrent, Unified Delay, Auto Reset, Auto Launch)
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .gap(px(10.))
                                            .w_full()
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(8.))
                                                    .child(settings_toggle_row(
                                                        "set-allow-lan",
                                                        "允许局域网连接 (allow-lan)",
                                                        "允许同一局域网下的手机或其他设备通过本机 IP 共享代理",
                                                        self.state.allow_lan,
                                                        p,
                                                        cx.listener(|this, checked: &bool, window, cx| {
                                                            this.state.allow_lan = *checked;
                                                            let _ = save_state(&this.state);
                                                            this.apply_config(window, cx);
                                                        }),
                                                    ))
                                                    .child(settings_toggle_row(
                                                        "set-ipv6",
                                                        "启用 IPv6 支持 (ipv6 + dns.ipv6)",
                                                        "允许双栈 DNS 解析与 IPv6 流量代理，关闭则强制回退 IPv4",
                                                        self.state.ipv6,
                                                        p,
                                                        cx.listener(|this, checked: &bool, window, cx| {
                                                            this.state.ipv6 = *checked;
                                                            let _ = save_state(&this.state);
                                                            this.apply_config(window, cx);
                                                        }),
                                                    ))
                                                    .child(settings_toggle_row(
                                                        "set-tcp-concurrent",
                                                        "TCP 并发连接 (tcp-concurrent)",
                                                        "对域名解析出的多个 IP 同时并发握手，降低网页首包加载延迟",
                                                        self.state.tcp_concurrent,
                                                        p,
                                                        cx.listener(|this, checked: &bool, window, cx| {
                                                            this.state.tcp_concurrent = *checked;
                                                            let _ = save_state(&this.state);
                                                            this.apply_config(window, cx);
                                                        }),
                                                    ))
                                                    .child(settings_toggle_row(
                                                        "set-close-to-tray",
                                                        "关闭窗口时最小化到托盘",
                                                        "点击关闭按钮时隐藏到右下角系统托盘并在后台持续运行代理，右键托盘可完全退出",
                                                        self.state.close_to_tray,
                                                        p,
                                                        cx.listener(|this, checked: &bool, _, cx| {
                                                            this.state.close_to_tray = *checked;
                                                            this.close_to_tray_flag
                                                                .store(*checked, Ordering::Release);
                                                            let _ = save_state(&this.state);
                                                            cx.notify();
                                                        }),
                                                    )),
                                            )
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(8.))
                                                    .child(settings_toggle_row(
                                                        "set-unified-delay",
                                                        "统一延迟计算 (unified-delay)",
                                                        "去除代理协议首轮握手开销，让不同协议间的延迟测速结果更可比",
                                                        self.state.unified_delay,
                                                        p,
                                                        cx.listener(|this, checked: &bool, window, cx| {
                                                            this.state.unified_delay = *checked;
                                                            let _ = save_state(&this.state);
                                                            this.apply_config(window, cx);
                                                        }),
                                                    ))
                                                    .child(settings_toggle_row(
                                                        "set-auto-reset",
                                                        "切换规则时重置目标进程旧连接",
                                                        "修改指定软件的出口节点后自动断开其长连接，立即切到新节点",
                                                        self.state.auto_reset_connections,
                                                        p,
                                                        cx.listener(|this, checked: &bool, _, cx| {
                                                            this.state.auto_reset_connections = *checked;
                                                            let _ = save_state(&this.state);
                                                            cx.notify();
                                                        }),
                                                    ))
                                                    .child(settings_toggle_row(
                                                        "set-auto-launch",
                                                        "Windows 开机自动启动",
                                                        "写入当前用户启动项，登录系统后自动启动 FluxRoute",
                                                        self.state.auto_launch,
                                                        p,
                                                        cx.listener(|this, checked: &bool, window, cx| {
                                                            this.toggle_auto_launch(*checked, window, cx);
                                                        }),
                                                    )),
                                            ),
                                    )
                                    // Log Level Segmented Row
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("内核日志级别 (log-level)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.muted)
                                                            .child("控制 Mihomo 输出到「运行日志」页面的详细程度"),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .gap(px(4.))
                                                    .children(log_levels.into_iter().map(|(val, label)| {
                                                        let active = self.state.log_level == val;
                                                        let v = val.to_string();
                                                        segmented_pill_btn(
                                                            format!("set-loglvl-{val}"),
                                                            label,
                                                            active,
                                                            p,
                                                        )
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            if this.state.log_level != v {
                                                                this.state.log_level = v.clone();
                                                                let _ = save_state(&this.state);
                                                                this.apply_config(window, cx);
                                                            }
                                                        }))
                                                    })),
                                            ),
                                    ),
                            ),
                    )
                    // 2. TUN Virtual NIC (single switch + modal advanced settings) & DNS
                    .child(
                        fluent_card(p)
                            .w_full()
                            .flex_shrink_0()
                            .p(px(16.))
                            .child(
                                v_flex()
                                    .gap(px(12.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(fluent_icon(CatalogIcon::ShieldCheck, 16., p.net))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("TUN 虚拟网卡与 DNS 设置"),
                                                    ),
                                            )
                                            .child(
                                                fluent_tool_btn(
                                                    "set-flush-fakeip",
                                                    "清理 Fake-IP 缓存",
                                                    Some(CatalogIcon::Trash),
                                                    false,
                                                    p,
                                                )
                                                .h(px(28.))
                                                .px(px(10.))
                                                .text_size(px(12.))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.flush_fakeip_async(window, cx);
                                                })),
                                            ),
                                    )
                                    // Single clean TUN row: one switch for everyday use + popup button for advanced options
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(3.))
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .child("虚拟网卡 TUN 模式"),
                                                            )
                                                            .child(micro_badge(
                                                                format!(
                                                                    "{} · {}",
                                                                    self.state.tun_stack.to_uppercase(),
                                                                    if self.state.tun_strict_route {
                                                                        "严格路由"
                                                                    } else {
                                                                        "标准兼容"
                                                                    }
                                                                ),
                                                                if self.status.tun_enabled {
                                                                    p.net
                                                                } else {
                                                                    p.muted
                                                                },
                                                                if self.status.tun_enabled {
                                                                    p.net.opacity(0.14)
                                                                } else {
                                                                    p.layer_strong
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.muted)
                                                            .child("默认开启本开关即可接管全机流量（与 Clash Verge 默认参数一致，无特殊需求无需修改高级项）"),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .items_center()
                                                    .gap(px(10.))
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-tun-open-modal",
                                                            "高级设置",
                                                            Some(CatalogIcon::Settings),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.show_tun_modal = true;
                                                            cx.notify();
                                                        })),
                                                    )
                                                    .child(
                                                        Switch::new("set-tun-master")
                                                            .checked(self.status.tun_enabled)
                                                            .on_click(cx.listener(|this, checked, window, cx| {
                                                                this.toggle_tun_mode(*checked, window, cx);
                                                            })),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(
                                                v_flex()
                                                    .gap(px(2.))
                                                    .child(
                                                        div()
                                                            .text_size(px(13.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("DNS 增强解析模式 (dns.enhanced-mode)"),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.))
                                                            .text_color(p.muted)
                                                            .child("Fake-IP 响应更快且防 DNS 泄漏；Redir-Host 返回真实 IP 适合特殊内网软件"),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .flex_shrink_0()
                                                    .gap(px(4.))
                                                    .children(dns_modes.into_iter().map(|(val, label)| {
                                                        let active = self.state.dns_enhanced_mode == val;
                                                        let v = val.to_string();
                                                        segmented_pill_btn(
                                                            format!("set-dns-mode-{val}"),
                                                            label,
                                                            active,
                                                            p,
                                                        )
                                                        .on_click(cx.listener(move |this, _, window, cx| {
                                                            if this.state.dns_enhanced_mode != v {
                                                                this.state.dns_enhanced_mode = v.clone();
                                                                let _ = save_state(&this.state);
                                                                this.apply_config(window, cx);
                                                            }
                                                        }))
                                                    })),
                                            ),
                                    ),
                            ),
                    )
                    // 3. System Proxy Bypass Configuration (compact row -> click to open modal editor)
                    .child(
                        fluent_card(p)
                            .w_full()
                            .flex_shrink_0()
                            .p(px(14.))
                            .child({
                                let bypass_count = self
                                    .state
                                    .system_proxy_bypass
                                    .split(';')
                                    .filter(|s| !s.trim().is_empty())
                                    .count();
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .items_center()
                                            .gap(px(12.))
                                            .child(
                                                div()
                                                    .size(px(34.))
                                                    .flex_shrink_0()
                                                    .rounded(px(8.))
                                                    .bg(p.accent.opacity(0.14))
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(fluent_icon(CatalogIcon::Shield, 16., p.accent)),
                                            )
                                            .child(
                                                v_flex()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .gap(px(2.))
                                                    .child(
                                                        h_flex()
                                                            .items_center()
                                                            .gap(px(8.))
                                                            .child(
                                                                div()
                                                                    .text_size(px(13.5))
                                                                    .font_weight(LABEL_WEIGHT)
                                                                    .text_color(p.ink)
                                                                    .child("系统代理绕过列表 (ProxyOverride)"),
                                                            )
                                                            .child(micro_badge(
                                                                format!("{bypass_count} 条规则"),
                                                                p.accent,
                                                                p.accent.opacity(0.14),
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(px(11.5))
                                                            .text_color(p.muted)
                                                            .truncate()
                                                            .child("命中列表中的本机、内网段或指定域名时跳过 Windows 系统代理直接连接"),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        fluent_tool_btn(
                                            "set-bypass-open-modal",
                                            "编辑规则",
                                            Some(CatalogIcon::SlidersHorizontal),
                                            false,
                                            p,
                                        )
                                        .h(px(30.))
                                        .px(px(12.))
                                        .text_size(px(12.))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let cur = this.state.system_proxy_bypass.clone();
                                            this.bypass_input.update(cx, |i, cx| {
                                                i.set_value(cur, window, cx);
                                            });
                                            this.show_bypass_modal = true;
                                            cx.notify();
                                        })),
                                    )
                            }),
                    )
                    // 4. Mihomo Core Binary & File Locations
                    .child(
                        fluent_card(p)
                            .w_full()
                            .flex_shrink_0()
                            .p(px(16.))
                            .child(
                                v_flex()
                                    .gap(px(10.))
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(fluent_icon(CatalogIcon::Cpu, 16., p.group))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("Mihomo 内核管理与数据路径"),
                                                    ),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap(px(6.))
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-download-core",
                                                            if self.is_downloading_core {
                                                                "下载内核中..."
                                                            } else {
                                                                "下载官方内核"
                                                            },
                                                            Some(CatalogIcon::ArrowDown),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.download_mihomo_core_async(window, cx);
                                                        })),
                                                    )
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-pick-core",
                                                            "选择自定义内核",
                                                            Some(CatalogIcon::FolderOpen),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.pick_custom_core_file(window, cx);
                                                        })),
                                                    )
                                                    .when(self.state.custom_core_path.is_some(), |r| {
                                                        r.child(
                                                            fluent_tool_btn(
                                                                "set-reset-core",
                                                                "恢复内置内核",
                                                                Some(CatalogIcon::RotateCw),
                                                                false,
                                                                p,
                                                            )
                                                            .h(px(28.))
                                                            .px(px(10.))
                                                            .text_size(px(12.))
                                                            .on_click(cx.listener(|this, _, window, cx| {
                                                                this.reset_custom_core_path(window, cx);
                                                            })),
                                                        )
                                                    })
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-open-cfg",
                                                            "打开 config.yaml",
                                                            Some(CatalogIcon::FolderOpen),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(move |_, _, window, cx| {
                                                            if let Err(err) = open_in_explorer(&cfg_path) {
                                                                window.push_notification(
                                                                    Notification::error(err.to_string()),
                                                                    cx,
                                                                );
                                                            }
                                                        })),
                                                    )
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-restart-core",
                                                            "重启内核",
                                                            Some(CatalogIcon::Power),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.core.stop();
                                                            this.boot_core_and_refresh(window, cx);
                                                        })),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap(px(6.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(info_kv_row(
                                                "当前内核可执行文件",
                                                self.status
                                                    .core_path
                                                    .clone()
                                                    .unwrap_or_else(|| "未找到".to_string()),
                                                p.ink,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "运行配置路径",
                                                core_config_path().display().to_string(),
                                                p.muted,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "应用数据目录",
                                                data_dir.display().to_string(),
                                                p.muted,
                                                p,
                                            )),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_size(px(11.))
                                                    .text_color(p.faint)
                                                    .child("Geo 数据库:"),
                                            )
                                            .children(geo_status.into_iter().map(|(name, ok)| {
                                                micro_badge(
                                                    if ok {
                                                        format!("{name} ✓")
                                                    } else {
                                                        format!("{name} 缺失")
                                                    },
                                                    if ok { p.net } else { p.upload },
                                                    if ok {
                                                        p.net.opacity(0.14)
                                                    } else {
                                                        p.upload.opacity(0.14)
                                                    },
                                                )
                                            })),
                                    ),
                            ),
                    )
                    // 5. GitHub Releases Software Update & About
                    .child(
                        fluent_card(p)
                            .w_full()
                            .flex_shrink_0()
                            .p(px(16.))
                            .child({
                                let update_info = self.update_info.clone();
                                let has_update = update_info.as_ref().is_some_and(|u| u.has_update);
                                let status_badge_text = if self.is_downloading_update {
                                    "正在下载更新...".to_string()
                                } else if self.is_checking_update {
                                    "检查更新中...".to_string()
                                } else if let Some(ref u) = update_info {
                                    if u.has_update {
                                        format!("发现新版本 v{}", u.latest_version)
                                    } else if u.no_release_yet {
                                        format!("v{CURRENT_VERSION} · 暂无 Release")
                                    } else {
                                        format!("已是最新 v{CURRENT_VERSION}")
                                    }
                                } else {
                                    format!("v{CURRENT_VERSION}")
                                };
                                let status_badge_color = if has_update {
                                    p.accent
                                } else if self.is_checking_update || self.is_downloading_update {
                                    p.upload
                                } else {
                                    p.net
                                };
                                let open_releases_url = update_info
                                    .as_ref()
                                    .map(|u| u.html_url.clone())
                                    .unwrap_or_else(|| GITHUB_RELEASES_URL.to_string());

                                v_flex()
                                    .gap(px(10.))
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(px(12.))
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(px(8.))
                                                    .child(fluent_icon(CatalogIcon::Globe, 16., p.accent))
                                                    .child(
                                                        div()
                                                            .text_size(px(14.))
                                                            .font_weight(LABEL_WEIGHT)
                                                            .text_color(p.ink)
                                                            .child("软件更新与开源仓库 (GitHub Releases)"),
                                                    )
                                                    .child(micro_badge(
                                                        status_badge_text,
                                                        status_badge_color,
                                                        status_badge_color.opacity(0.14),
                                                    )),
                                            )
                                            .child(
                                                h_flex()
                                                    .gap(px(6.))
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-check-update",
                                                            if self.is_checking_update {
                                                                "检查中..."
                                                            } else {
                                                                "检查更新"
                                                            },
                                                            Some(CatalogIcon::RefreshCw),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(|this, _, window, cx| {
                                                            this.check_update_async(false, window, cx);
                                                        })),
                                                    )
                                                    .when(has_update, |row| {
                                                        row.child(
                                                            fluent_tool_btn(
                                                                "set-download-update",
                                                                if self.is_downloading_update {
                                                                    "下载并安装中..."
                                                                } else {
                                                                    "从 GitHub 下载更新"
                                                                },
                                                                Some(CatalogIcon::ArrowDown),
                                                                true,
                                                                p,
                                                            )
                                                            .h(px(28.))
                                                            .px(px(10.))
                                                            .text_size(px(12.))
                                                            .on_click(cx.listener(|this, _, window, cx| {
                                                                this.download_and_install_update_async(window, cx);
                                                            })),
                                                        )
                                                    })
                                                    .child(
                                                        fluent_tool_btn(
                                                            "set-open-github",
                                                            "GitHub Releases",
                                                            Some(CatalogIcon::ArrowRight),
                                                            false,
                                                            p,
                                                        )
                                                        .h(px(28.))
                                                        .px(px(10.))
                                                        .text_size(px(12.))
                                                        .on_click(cx.listener(move |_, _, window, cx| {
                                                            if let Err(err) = open_url_in_browser(&open_releases_url) {
                                                                window.push_notification(
                                                                    Notification::error(err.to_string()),
                                                                    cx,
                                                                );
                                                            }
                                                        })),
                                                    ),
                                            ),
                                    )
                                    .child(
                                        v_flex()
                                            .gap(px(6.))
                                            .p(px(10.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(p.stroke)
                                            .bg(p.chart_surface)
                                            .child(info_kv_row(
                                                "当前版本 / 开源仓库",
                                                format!("FluxRoute v{CURRENT_VERSION} · {GITHUB_REPO_URL}"),
                                                p.ink,
                                                p,
                                            ))
                                            .child(info_kv_row(
                                                "更新通道",
                                                "GitHub Releases（直连失败时自动回退本地 Mihomo 代理加速下载）",
                                                p.muted,
                                                p,
                                            ))
                                            .when_some(update_info, |box_el, u| {
                                                let asset_desc = match (&u.asset_name, u.asset_size) {
                                                    (Some(name), sz) if sz > 0 => {
                                                        format!("{name} ({})", format_bytes(sz))
                                                    }
                                                    (Some(name), _) => name.clone(),
                                                    _ => "网页手动下载".to_string(),
                                                };
                                                let notes_preview: String = u
                                                    .release_notes
                                                    .lines()
                                                    .filter(|l| !l.trim().is_empty())
                                                    .take(3)
                                                    .collect::<Vec<_>>()
                                                    .join(" · ");
                                                box_el
                                                    .child(info_kv_row(
                                                        "最新 Release",
                                                        if u.no_release_yet {
                                                            "尚未发布".to_string()
                                                        } else {
                                                            format!("v{} · {}", u.latest_version, asset_desc)
                                                        },
                                                        if u.has_update { p.accent } else { p.net },
                                                        p,
                                                    ))
                                                    .when(!notes_preview.is_empty(), |b| {
                                                        b.child(
                                                            div()
                                                                .text_size(px(11.))
                                                                .text_color(p.muted)
                                                                .truncate()
                                                                .child(format!("更新说明：{notes_preview}")),
                                                        )
                                                    })
                                            }),
                                    )
                            }),
                    ),
            )
    }

    fn render_bypass_modal(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let current_text = self.bypass_input.read(cx).value().to_string();
        let entries: Vec<String> = current_text
            .split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let hover_bg = p.hover_strong;

        div()
            .id("bypass-modal-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).opacity(if p.dark { 0.52 } else { 0.30 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.show_bypass_modal = false;
                    cx.notify();
                }),
            )
            .child(
                v_flex()
                    .id("bypass-modal-dialog")
                    .w(px(600.))
                    .max_w(relative(0.92))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.stroke_strong)
                    .bg(p.flyout)
                    .p(px(18.))
                    .gap(px(12.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    // Header
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(fluent_icon(CatalogIcon::Shield, 16., p.accent))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(LABEL_WEIGHT)
                                            .text_color(p.ink)
                                            .child("编辑系统代理绕过列表 (ProxyOverride)"),
                                    )
                                    .child(micro_badge(
                                        format!("{} 条", entries.len()),
                                        p.accent,
                                        p.accent.opacity(0.14),
                                    )),
                            )
                            .child(
                                div()
                                    .id("bypass-modal-close")
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_bypass_modal = false;
                                        cx.notify();
                                    }))
                                    .child(fluent_icon(CatalogIcon::X, 15., p.muted)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child("使用英文分号 ; 分隔域名、通配符或局域网段，命中以下规则时将跳过 Windows 系统代理直接连接："),
                    )
                    // Clean editable input
                    .child(Input::new(&self.bypass_input))
                    // Parsed tag preview inside recessed box
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(6.))
                            .p(px(10.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(p.stroke)
                            .bg(p.chart_surface)
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(p.faint)
                                    .child("当前规则预览"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .gap(px(6.))
                                    .max_h(px(120.))
                                    .overflow_hidden()
                                    .children(entries.into_iter().take(32).map(|item| {
                                        micro_badge(item, p.ink, p.layer_strong)
                                    })),
                            ),
                    )
                    // Footer actions
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pt(px(4.))
                            .child(
                                fluent_tool_btn(
                                    "bypass-modal-reset",
                                    "恢复默认",
                                    Some(CatalogIcon::RotateCw),
                                    false,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.bypass_input.update(cx, |i, cx| {
                                        i.set_value(DEFAULT_PROXY_BYPASS, window, cx);
                                    });
                                    cx.notify();
                                })),
                            )
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .child(
                                        fluent_tool_btn(
                                            "bypass-modal-cancel",
                                            "取消",
                                            None,
                                            false,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.show_bypass_modal = false;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        fluent_tool_btn(
                                            "bypass-modal-save",
                                            "保存并生效",
                                            Some(CatalogIcon::Check),
                                            true,
                                            p,
                                        )
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            let val = this.bypass_input.read(cx).value().to_string();
                                            this.state.system_proxy_bypass = val.trim().to_string();
                                            let _ = save_state(&this.state);
                                            if this.state.system_proxy_enabled {
                                                let _ = set_windows_system_proxy_with_bypass(
                                                    true,
                                                    this.state.mixed_port,
                                                    &this.state.system_proxy_bypass,
                                                );
                                            }
                                            this.show_bypass_modal = false;
                                            window.push_notification(
                                                Notification::success("已保存系统代理绕过规则"),
                                                cx,
                                            );
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    ),
            )
    }

    fn render_tun_modal(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let tun_stacks = [
            ("gvisor", "gVisor (推荐)"),
            ("system", "System"),
            ("mixed", "Mixed"),
        ];
        let hover_bg = p.hover_strong;

        div()
            .id("tun-modal-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).opacity(if p.dark { 0.52 } else { 0.30 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.show_tun_modal = false;
                    cx.notify();
                }),
            )
            .child(
                v_flex()
                    .id("tun-modal-dialog")
                    .w(px(560.))
                    .max_w(relative(0.92))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.stroke_strong)
                    .bg(p.flyout)
                    .p(px(18.))
                    .gap(px(12.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(fluent_icon(CatalogIcon::ShieldCheck, 16., p.net))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(LABEL_WEIGHT)
                                            .text_color(p.ink)
                                            .child("TUN 虚拟网卡高级设置"),
                                    )
                                    .child(micro_badge(
                                        self.state.tun_stack.to_uppercase(),
                                        p.net,
                                        p.net.opacity(0.14),
                                    )),
                            )
                            .child(
                                div()
                                    .id("tun-modal-close")
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_tun_modal = false;
                                        cx.notify();
                                    }))
                                    .child(fluent_icon(CatalogIcon::X, 15., p.muted)),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(p.muted)
                            .child("默认参数（gVisor 协议栈 + DNS 劫持开启 + 严格路由关闭）与 Clash Verge 默认配置一致，无特殊需求无需修改。"),
                    )
                    // TUN Stack
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(px(12.))
                            .p(px(10.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(p.stroke)
                            .bg(p.chart_surface)
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(LABEL_WEIGHT)
                                            .text_color(p.ink)
                                            .child("TUN 协议栈 (tun.stack)"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(p.muted)
                                            .child("gVisor 兼容性最佳；System 吞吐更高；Mixed 混合栈"),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap(px(4.))
                                    .children(tun_stacks.into_iter().map(|(val, label)| {
                                        let active = self.state.tun_stack == val;
                                        let v = val.to_string();
                                        segmented_pill_btn(
                                            format!("modal-tun-stack-{val}"),
                                            label,
                                            active,
                                            p,
                                        )
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            if this.state.tun_stack != v {
                                                this.state.tun_stack = v.clone();
                                                let _ = save_state(&this.state);
                                                this.apply_config(window, cx);
                                            }
                                        }))
                                    })),
                            ),
                    )
                    // DNS Hijack
                    .child(settings_toggle_row(
                        "modal-tun-dnshijack",
                        "TUN DNS 劫持 (any:53 · 推荐开启)",
                        "自动接管发往 53 端口的 DNS 查询，确保域名规则与 Fake-IP 正常命中",
                        self.state.tun_dns_hijack,
                        p,
                        cx.listener(|this, checked: &bool, window, cx| {
                            this.state.tun_dns_hijack = *checked;
                            let _ = save_state(&this.state);
                            this.apply_config(window, cx);
                        }),
                    ))
                    // Strict Route
                    .child(settings_toggle_row(
                        "modal-tun-strict",
                        "TUN 严格路由 (strict-route · 特殊需求)",
                        "强制接管所有非默认网卡路由；默认关闭以兼容 WSL / Tailscale / 虚拟机",
                        self.state.tun_strict_route,
                        p,
                        cx.listener(|this, checked: &bool, window, cx| {
                            this.state.tun_strict_route = *checked;
                            let _ = save_state(&this.state);
                            this.apply_config(window, cx);
                        }),
                    ))
                    // Footer
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pt(px(4.))
                            .child(
                                fluent_tool_btn(
                                    "tun-modal-reset",
                                    "恢复推荐默认",
                                    Some(CatalogIcon::RotateCw),
                                    false,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.state.tun_stack = "gvisor".to_string();
                                    this.state.tun_strict_route = false;
                                    this.state.tun_dns_hijack = true;
                                    let _ = save_state(&this.state);
                                    this.apply_config(window, cx);
                                    window.push_notification(
                                        Notification::success("已恢复 TUN 推荐默认参数 (gVisor)"),
                                        cx,
                                    );
                                    cx.notify();
                                })),
                            )
                            .child(
                                fluent_tool_btn(
                                    "tun-modal-done",
                                    "完成",
                                    Some(CatalogIcon::Check),
                                    true,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.show_tun_modal = false;
                                    cx.notify();
                                })),
                            ),
                    ),
            )
    }

    fn render_sub_edit_modal(&self, p: &ArgusPalette, cx: &mut Context<Self>) -> impl IntoElement {
        let editing_sub = self
            .editing_sub_id
            .as_deref()
            .and_then(|id| self.subscriptions.iter().find(|s| s.id == id))
            .cloned();
        let is_remote = !self.sub_edit_url_input.read(cx).value().trim().is_empty();
        let yaml_path = editing_sub.as_ref().map(profile_yaml_path);
        let hover_bg = p.hover_strong;

        div()
            .id("sub-edit-modal-scrim")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(Hsla::from(rgb(0x000000)).opacity(if p.dark { 0.54 } else { 0.32 }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.editing_sub_id = None;
                    cx.notify();
                }),
            )
            .child(
                v_flex()
                    .id("sub-edit-modal-dialog")
                    .w(px(580.))
                    .max_w(relative(0.92))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(p.stroke_strong)
                    .bg(p.flyout)
                    .p(px(18.))
                    .gap(px(12.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    // Header
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(fluent_icon(CatalogIcon::SlidersHorizontal, 16., p.accent))
                                    .child(
                                        div()
                                            .text_size(px(15.))
                                            .font_weight(LABEL_WEIGHT)
                                            .text_color(p.ink)
                                            .child("编辑订阅配置"),
                                    )
                                    .child(micro_badge(
                                        if is_remote { "远程订阅" } else { "本地配置" },
                                        p.accent,
                                        p.accent.opacity(0.14),
                                    )),
                            )
                            .child(
                                div()
                                    .id("sub-edit-modal-close")
                                    .size(px(28.))
                                    .rounded(px(6.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_sub_id = None;
                                        cx.notify();
                                    }))
                                    .child(fluent_icon(CatalogIcon::X, 15., p.muted)),
                            ),
                    )
                    // Name & Description
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(10.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.muted)
                                            .child("名称"),
                                    )
                                    .child(Input::new(&self.sub_edit_name_input).small()),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.muted)
                                            .child("描述 / 备注"),
                                    )
                                    .child(Input::new(&self.sub_edit_desc_input).small()),
                            ),
                    )
                    // Subscription URL + Copy Button
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.muted)
                                            .child("订阅链接"),
                                    )
                                    .child(
                                        div()
                                            .id("sub-edit-copy-url")
                                            .text_size(px(11.5))
                                            .text_color(p.accent)
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                let u = this.sub_edit_url_input.read(cx).value().to_string();
                                                this.copy_text_to_clipboard(&u, "订阅链接", window, cx);
                                            }))
                                            .child("复制链接"),
                                    ),
                            )
                            .child(Input::new(&self.sub_edit_url_input).small()),
                    )
                    // User-Agent
                    .child(
                        v_flex()
                            .w_full()
                            .gap(px(4.))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.muted)
                                    .child("User-Agent（留空使用默认）"),
                            )
                            .child(Input::new(&self.sub_edit_ua_input).small()),
                    )
                    // Timeout & Update Interval
                    .child(
                        h_flex()
                            .w_full()
                            .gap(px(10.))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.muted)
                                            .child("HTTP 请求超时（秒）"),
                                    )
                                    .child(Input::new(&self.sub_edit_timeout_input).small()),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(p.muted)
                                            .child("更新间隔（分钟）"),
                                    )
                                    .child(Input::new(&self.sub_edit_interval_input).small()),
                            ),
                    )
                    // Switches
                    .child(settings_toggle_row(
                        "sub-edit-use-proxy",
                        "使用内核代理更新",
                        "更新订阅时通过本地 Mihomo 代理端口拉取，适合直连受限的机场链接",
                        self.sub_edit_use_proxy,
                        p,
                        cx.listener(|this, checked: &bool, _, cx| {
                            this.sub_edit_use_proxy = *checked;
                            cx.notify();
                        }),
                    ))
                    .child(settings_toggle_row(
                        "sub-edit-agg",
                        "参与跨订阅节点聚合",
                        "开启后此订阅的所有节点会出现在「进程分流」与「🌐 全部聚合节点」中",
                        self.sub_edit_aggregate,
                        p,
                        cx.listener(|this, checked: &bool, _, cx| {
                            this.sub_edit_aggregate = *checked;
                            cx.notify();
                        }),
                    ))
                    // Footer Actions
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .pt(px(4.))
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .when_some(yaml_path, |r, path| {
                                        r.child(
                                            fluent_tool_btn(
                                                "sub-edit-open-yaml",
                                                "打开 YAML 文件",
                                                Some(CatalogIcon::FolderOpen),
                                                false,
                                                p,
                                            )
                                            .h(px(30.))
                                            .px(px(10.))
                                            .text_size(px(12.))
                                            .on_click(cx.listener(move |_, _, window, cx| {
                                                if let Err(err) = open_file_in_editor(&path) {
                                                    window.push_notification(
                                                        Notification::error(err.to_string()),
                                                        cx,
                                                    );
                                                }
                                            })),
                                        )
                                    })
                                    .when(is_remote, |r| {
                                        r.child(
                                            fluent_tool_btn(
                                                "sub-edit-proxy-update",
                                                "保存并代理更新",
                                                Some(CatalogIcon::RefreshCw),
                                                false,
                                                p,
                                            )
                                            .h(px(30.))
                                            .px(px(10.))
                                            .text_size(px(12.))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save_sub_edit_modal(true, true, window, cx);
                                            })),
                                        )
                                    }),
                            )
                            .child(
                                h_flex()
                                    .gap(px(8.))
                                    .child(
                                        fluent_tool_btn(
                                            "sub-edit-cancel",
                                            "取消",
                                            None,
                                            false,
                                            p,
                                        )
                                        .h(px(30.))
                                        .px(px(12.))
                                        .text_size(px(12.))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.editing_sub_id = None;
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        fluent_tool_btn(
                                            "sub-edit-save",
                                            "保存",
                                            Some(CatalogIcon::Check),
                                            true,
                                            p,
                                        )
                                        .h(px(30.))
                                        .px(px(14.))
                                        .text_size(px(12.))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.save_sub_edit_modal(false, false, window, cx);
                                        })),
                                    ),
                            ),
                    ),
            )
    }
}

fn info_kv_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    value_color: Hsla,
    p: &ArgusPalette,
) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .text_size(px(12.))
                .text_color(p.faint)
                .flex_shrink_0()
                .child(label.into()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_right()
                .text_size(px(12.))
                .font_weight(LABEL_WEIGHT)
                .text_color(value_color)
                .truncate()
                .child(value.into()),
        )
}

fn segmented_pill_btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    p: &ArgusPalette,
) -> Stateful<Div> {
    let hover_bg = if active { p.accent.opacity(0.24) } else { p.hover_strong };
    div()
        .id(id.into())
        .h(px(26.))
        .px(px(10.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .border_1()
        .border_color(if active {
            p.accent.opacity(0.55)
        } else {
            p.stroke
        })
        .bg(if active {
            p.accent.opacity(0.16)
        } else {
            p.control_face
        })
        .text_size(px(11.))
        .font_weight(if active { LABEL_WEIGHT } else { FontWeight::NORMAL })
        .text_color(if active { p.accent } else { p.muted })
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(label.into())
}

fn settings_toggle_row(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    checked: bool,
    p: &ArgusPalette,
    on_click: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> Div {
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .p(px(10.))
        .rounded(px(6.))
        .border_1()
        .border_color(p.stroke)
        .bg(p.chart_surface)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(LABEL_WEIGHT)
                        .text_color(p.ink)
                        .truncate()
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(p.muted)
                        .child(subtitle),
                ),
        )
        .child(
            div().flex_shrink_0().child(
                Switch::new(id)
                    .small()
                    .checked(checked)
                    .on_click(on_click),
            ),
        )
}
