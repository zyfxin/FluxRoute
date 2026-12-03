#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core_manager;
mod mihomo_pipe;
mod models;
mod process_win;
mod rule_engine;
mod state_store;
mod sub_manager;
mod sys_proxy;
mod tray_win;
mod ui;
mod updater;

use std::sync::Arc;

use core_manager::{CoreProcessManager, pipe_client};
use gpui_kit::component::{ThemeMode, TitleBar};
use gpui_kit::*;
use ui::app_view::AppRouterView;
use ui::assets::AppAssets;
use ui::theme;

fn run_self_check() -> i32 {
    let core = CoreProcessManager::new();
    let mut state = state_store::load_state();
    // Ensure safe non-TUN dry boot during automated check
    state.tun_enabled = false;
    state.system_proxy_enabled = false;

    let mut subs = sub_manager::load_subscriptions();
    if subs.is_empty()
        && let Ok((count, suggested)) = sub_manager::import_from_clash_verge()
    {
        println!("AutoImportedFromClashVerge: {count}");
        subs = sub_manager::load_subscriptions();
        if state.active_subscription_id.is_none() {
            state.active_subscription_id = suggested;
            let _ = state_store::save_state(&state);
        }
    }

    println!("StandaloneSubscriptions: count={}", subs.len());
    for s in &subs {
        println!(
            "  Sub: {} (nodes={}, aggregate={})",
            s.name, s.node_count, s.include_in_aggregation
        );
    }

    let (yaml, _, total_nodes) = match state_store::generate_config_from_state(&state) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("FAIL generate_config_from_state: {e}");
            return 1;
        }
    };
    println!(
        "GeneratedStandaloneYamlBytes={}, TotalAggregatedNodes={}",
        yaml.len(),
        total_nodes
    );

    if let Err(e) = core.ensure_started(&yaml) {
        eprintln!("FAIL start standalone core: {e}");
        return 1;
    }

    let Some(bin) = core.core_binary_path() else {
        eprintln!("FAIL: core/mihomo.exe not found");
        return 1;
    };
    println!("BundledCore: {}", bin.display());

    let client = pipe_client();
    let status = client.get_standalone_status(
        core.is_running(),
        sys_proxy::is_user_admin(),
        Some(bin.display().to_string()),
        false,
        subs.first().map(|s| s.name.clone()),
    );
    println!(
        "StandaloneCore: running={}, connected={}, version={:?}, mode={}, port={}",
        status.core_running, status.is_connected, status.version, status.mode, status.mixed_port
    );

    let result = if status.is_connected {
        match client.get_proxies() {
            Ok(proxies) => {
                println!("LiveMihomoProxies={}", proxies.len());
                0
            }
            Err(e) => {
                eprintln!("FAIL get_proxies: {e}");
                1
            }
        }
    } else {
        eprintln!("FAIL standalone core not connected: {:?}", status.error_message);
        1
    };

    core.stop();
    if result == 0 {
        println!("STANDALONE_SELF_CHECK_OK");
    }
    result
}

fn main() {
    if std::env::args().any(|a| a == "--self-check") {
        std::process::exit(run_self_check());
    }

    if !tray_win::acquire_single_instance_or_focus_existing() {
        return;
    }

    let core = Arc::new(CoreProcessManager::new());
    let core_for_ui = core.clone();

    gpui_kit::application()
        .with_assets(AppAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            theme::install_surface(cx);
            theme::apply(ThemeMode::Dark, None, cx);

            let mut options = TitleBar::window_options();
            if theme::supports_mica() {
                options.window_background = WindowBackgroundAppearance::MicaBackdrop;
            }
            options.window_bounds = Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1220.), px(800.)),
                cx,
            )));
            options.window_min_size = Some(size(px(960.), px(640.)));
            options.titlebar = Some(TitlebarOptions {
                title: Some("FluxRoute · 智能代理路由".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(9.0), px(9.0))),
            });

            let core_inner = core_for_ui.clone();
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| AppRouterView::new(core_inner, window, cx))
            })
            .expect("failed to open FluxRoute window");
        });

    // Clean shutdown: stop bundled core and clear Windows system proxy if we enabled it
    let st = state_store::load_state();
    if st.system_proxy_enabled {
        let _ = sys_proxy::set_windows_system_proxy(false, st.mixed_port);
    }
    core.stop();
    tray_win::release_single_instance_lock();
}
