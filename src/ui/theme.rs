//! Authentic Argus-aligned Windows 11 Fluent + native Mica theme tokens, CJK font fallback,
//! and multi-tier translucent glass surfaces (matching Ray-lea/Argus `resources/theme.json`).
use std::sync::OnceLock;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeMode};
use gpui_kit::*;

pub const LABEL_WEIGHT: FontWeight = FontWeight::MEDIUM;
pub const NAV_EXPANDED_WIDTH: f32 = 194.;
pub const NAV_COLLAPSED_WIDTH: f32 = 52.;
pub const TOOLBAR_HEIGHT: f32 = 44.;

/// Returns true on Windows 11 22H2+ (build >= 22621), where `DWMWA_SYSTEMBACKDROP_TYPE`
/// natively renders the translucent Mica material that samples the desktop wallpaper when
/// focused and fades cleanly to neutral gray when unfocused.
pub fn supports_mica() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        #[cfg(target_os = "windows")]
        {
            use winreg::RegKey;
            use winreg::enums::HKEY_LOCAL_MACHINE;
            let Ok(hklm) = RegKey::predef(HKEY_LOCAL_MACHINE)
                .open_subkey("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion")
            else {
                return false;
            };
            let build_str: String = hklm.get_value("CurrentBuildNumber").unwrap_or_default();
            build_str.trim().parse::<u32>().unwrap_or(0) >= 22621
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    })
}

/// Syncs Windows 11 DWM immersive dark mode & Mica backdrop attribute with our in-app theme mode.
#[cfg(target_os = "windows")]
fn sync_dwm_mica_theme(window: &Window, dark: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{
        DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute,
    };

    let Ok(handle) = <Window as HasWindowHandle>::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return;
    };
    let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
    let dark_flag: i32 = if dark { 1 } else { 0 };
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_flag as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
        if supports_mica() {
            // DWMSBT_MAINWINDOW = 2 (Windows 11 Mica — natively samples desktop wallpaper gradient)
            let backdrop: u32 = 2;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                &backdrop as *const _ as *const _,
                std::mem::size_of::<u32>() as u32,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn sync_dwm_mica_theme(_window: &Window, _dark: bool) {}

#[derive(Clone, Copy)]
pub struct ArgusPalette {
    pub dark: bool,
    pub active: bool,
    /// Layer 0: Transparent on Windows 11 Mica so the real DWM wallpaper gradient shines through;
    /// falls back to `#202020` / `#f3f3f3` when Mica is unavailable.
    pub window_bg: Hsla,
    /// Optional subtle ambient sheet background (transparent on Mica to preserve seamless gradient).
    pub workspace_bg: Hsla,
    /// Layer 1: Argus card surface over Mica (`rgba(255,255,255,0.035)` dark / `0.50` light).
    pub layer: Hsla,
    /// Subtle upper stop for card vertical glass gradient (`0.055` -> `0.025` dark).
    pub layer_top: Hsla,
    /// Layer 2: Elevated pills / nested headers (`rgba(255,255,255,0.06)` dark / `0.78` light).
    pub layer_strong: Hsla,
    /// Layer 3: Recessed dark well for sparklines / charts (Argus `monitor-floor`: `#1d1e21` / `#ececef`).
    pub chart_surface: Hsla,
    pub control_face: Hsla,
    pub control_hover: Hsla,
    pub control_checked: Hsla,
    pub control_edge: Hsla,
    pub card_highlight: Hsla,
    pub hover: Hsla,
    pub hover_strong: Hsla,
    pub press: Hsla,
    pub stroke: Hsla,
    pub stroke_strong: Hsla,
    pub flyout: Hsla,
    pub ink: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub accent: Hsla,
    pub on_accent: Hsla,
    pub net: Hsla,
    pub download: Hsla,
    pub upload: Hsla,
    pub group: Hsla,
    pub danger: Hsla,
    pub on_danger: Hsla,
}

fn rgba_hex(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(hex)).opacity(alpha)
}

fn white_alpha(alpha: f32) -> Hsla {
    Hsla::from(rgb(0xffffff)).opacity(alpha)
}

fn black_alpha(alpha: f32) -> Hsla {
    Hsla::from(rgb(0x000000)).opacity(alpha)
}

fn remainder(under: Hsla, over: Hsla) -> Hsla {
    Hsla {
        a: 1. - (1. - over.a) / (1. - under.a).max(0.001),
        ..over
    }
}

impl ArgusPalette {
    pub fn for_mode(dark: bool, active: bool) -> Self {
        let mica = supports_mica();

        if dark {
            // Exact Argus `resources/theme.json` dark tokens over live Windows 11 Mica.
            // Keeping `window_bg` & `workspace_bg` completely transparent lets DWM Mica's
            // real wallpaper-tinted gradient shine cleanly through the whole shell while
            // cards (3.5% white), controls (6% white), and chart wells (#1d1e21) create
            // crisp 4-tier visual depth.
            let stroke = white_alpha(0.07);
            let stroke_strong = white_alpha(0.12);
            Self {
                dark: true,
                active,
                window_bg: if mica {
                    transparent_black()
                } else {
                    rgb(0x202020).into()
                },
                workspace_bg: if mica {
                    // Whisper-light dark veil only when unfocused or subtle structural lift
                    transparent_black()
                } else {
                    rgba_hex(0x242529, 0.96)
                },
                layer: if mica {
                    white_alpha(0.032)
                } else {
                    rgba_hex(0x292a2e, 0.94)
                },
                layer_top: if mica {
                    white_alpha(if active { 0.058 } else { 0.044 })
                } else {
                    rgba_hex(0x2e3036, 0.96)
                },
                layer_strong: white_alpha(0.06),
                chart_surface: if mica {
                    rgba_hex(0x16181d, 0.72)
                } else {
                    rgb(0x1d1e21).into()
                },
                control_face: white_alpha(0.06),
                control_hover: white_alpha(0.085),
                control_checked: white_alpha(0.12),
                control_edge: remainder(stroke, stroke_strong),
                card_highlight: white_alpha(if active { 0.085 } else { 0.045 }),
                hover: white_alpha(0.045),
                hover_strong: white_alpha(0.08),
                press: white_alpha(0.03),
                stroke,
                stroke_strong,
                flyout: rgba_hex(0x282930, 0.98),
                ink: rgb(0xf1f2f6).into(),
                muted: rgb(0xa9adbb).into(),
                faint: rgb(0x6f7384).into(),
                accent: if active {
                    rgb(0x4cc2ff).into()
                } else {
                    rgb(0x5aa6cf).into()
                },
                on_accent: rgb(0x00213b).into(),
                net: rgb(0x4fd18b).into(),
                download: rgb(0x46cff4).into(),
                upload: rgb(0xf4b446).into(),
                group: rgb(0x9b8cff).into(),
                danger: rgb(0xff6a5c).into(),
                on_danger: rgb(0x2a0400).into(),
            }
        } else {
            // Exact Argus `resources/theme.json` light tokens over live Windows 11 Light Mica.
            let stroke = black_alpha(0.075);
            let stroke_strong = black_alpha(0.14);
            Self {
                dark: false,
                active,
                window_bg: if mica {
                    transparent_black()
                } else {
                    rgb(0xf3f3f3).into()
                },
                workspace_bg: if mica {
                    transparent_black()
                } else {
                    rgba_hex(0xf6f6f8, 0.96)
                },
                layer: if mica {
                    white_alpha(0.48)
                } else {
                    rgba_hex(0xffffff, 0.96)
                },
                layer_top: if mica {
                    white_alpha(if active { 0.66 } else { 0.56 })
                } else {
                    rgba_hex(0xffffff, 0.98)
                },
                layer_strong: white_alpha(0.78),
                chart_surface: rgb(0xececef).into(),
                control_face: white_alpha(0.72),
                control_hover: rgba_hex(0xfafafa, 0.55),
                control_checked: rgb(0xffffff).into(),
                control_edge: remainder(stroke, stroke_strong),
                card_highlight: white_alpha(0.85),
                hover: black_alpha(0.04),
                hover_strong: black_alpha(0.06),
                press: black_alpha(0.07),
                stroke,
                stroke_strong,
                flyout: rgba_hex(0xfafafc, 0.99),
                ink: rgb(0x1b1c22).into(),
                muted: rgb(0x5b5f6d).into(),
                faint: rgb(0x8e92a0).into(),
                accent: if active {
                    rgb(0x0067c0).into()
                } else {
                    rgb(0x2b6fa8).into()
                },
                on_accent: rgb(0xffffff).into(),
                net: rgb(0x1f9d55).into(),
                download: rgb(0x0a8bbd).into(),
                upload: rgb(0xc27a00).into(),
                group: rgb(0x6a52ec).into(),
                danger: rgb(0xc42b1c).into(),
                on_danger: rgb(0xffffff).into(),
            }
        }
    }

    pub fn current(cx: &App) -> Self {
        Self::for_mode(cx.theme().mode == ThemeMode::Dark, true)
    }

    pub fn current_for(window: &Window, cx: &App) -> Self {
        Self::for_mode(cx.theme().mode == ThemeMode::Dark, window.is_window_active())
    }
}

pub fn tabular() -> FontFeatures {
    static FEATURES: OnceLock<FontFeatures> = OnceLock::new();
    FEATURES
        .get_or_init(|| FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .clone()
}

pub fn body_line_height() -> DefiniteLength {
    relative(1.4)
}

fn pick_installed_font(candidates: &[&str], fallback: SharedString, cx: &App) -> SharedString {
    let system = cx.text_system();
    for name in candidates {
        let id = system.resolve_font(&gpui_kit::font((*name).to_string()));
        if system
            .get_font_for_id(id)
            .is_some_and(|resolved| resolved.family.as_ref() == *name)
        {
            return SharedString::from((*name).to_string());
        }
    }
    fallback
}

pub fn sans_font(cx: &App) -> SharedString {
    static FONT: OnceLock<SharedString> = OnceLock::new();
    FONT.get_or_init(|| {
        pick_installed_font(
            &["Segoe UI Variable Text", "Segoe UI", "Microsoft YaHei UI"],
            cx.theme().font_family.clone(),
            cx,
        )
    })
    .clone()
}

pub fn display_font(cx: &App) -> SharedString {
    static FONT: OnceLock<SharedString> = OnceLock::new();
    FONT.get_or_init(|| {
        pick_installed_font(
            &["Segoe UI Variable Display", "Segoe UI Variable Text", "Segoe UI"],
            cx.theme().font_family.clone(),
            cx,
        )
    })
    .clone()
}

pub fn mono_font(cx: &App) -> SharedString {
    static FONT: OnceLock<SharedString> = OnceLock::new();
    FONT.get_or_init(|| {
        pick_installed_font(
            &["Cascadia Mono", "Consolas", "Courier New"],
            cx.theme().mono_font_family.clone(),
            cx,
        )
    })
    .clone()
}

fn cjk_fallbacks() -> FontFallbacks {
    static FALLBACKS: OnceLock<FontFallbacks> = OnceLock::new();
    FALLBACKS
        .get_or_init(|| {
            FontFallbacks::from_fonts(vec![
                "Microsoft YaHei UI".to_string(),
                "Microsoft YaHei".to_string(),
                "Segoe UI Emoji".to_string(),
                "Segoe UI Symbol".to_string(),
            ])
        })
        .clone()
}

/// Applies Argus's Windows 11 Fluent + Mica color tokens onto gpui-component's active Theme,
/// and syncs DWM's immersive dark mode attribute so Mica switches immediately.
pub fn apply(mode: ThemeMode, window: Option<&mut Window>, cx: &mut App) {
    let dark = mode == ThemeMode::Dark;
    if let Some(win) = window.as_deref() {
        sync_dwm_mica_theme(win, dark);
    }

    Theme::change(mode, window, cx);
    let p = ArgusPalette::for_mode(dark, true);
    let sans = sans_font(cx);

    let theme = Theme::global_mut(cx);
    let mut tokens = theme.semantic_tokens();
    tokens.colors.background = if dark {
        rgb(0x202020).into()
    } else {
        rgb(0xf3f3f3).into()
    };
    tokens.colors.foreground = p.ink;
    // Opaque surface for dropdowns / menus so text over translucent Mica stays crisp.
    tokens.colors.surface = Hsla { a: 1., ..p.flyout };
    tokens.colors.surface_foreground = p.ink;
    tokens.colors.primary = p.accent;
    tokens.colors.primary_foreground = p.on_accent;
    tokens.colors.secondary = p.control_face;
    tokens.colors.secondary_foreground = p.ink;
    tokens.colors.muted = p.layer;
    tokens.colors.muted_foreground = p.muted;
    tokens.colors.accent = p.hover;
    tokens.colors.accent_foreground = p.ink;
    tokens.colors.destructive = p.danger;
    tokens.colors.destructive_foreground = p.on_danger;
    tokens.colors.border = p.stroke;
    tokens.colors.input = p.control_face;
    tokens.colors.ring = p.accent;
    tokens.typography.md.size = px(13.);
    tokens.typography.sans = sans;
    theme.apply_semantic_tokens(&tokens);

    theme.colors.group_box = p.layer;
    theme.colors.list_hover = p.hover;
    theme.colors.list_active = p.accent.opacity(0.15);
    theme.colors.list_active_border = p.accent.opacity(0.);
    theme.colors.danger = rgb(0xc42b1c).into();
    theme.colors.danger_hover = rgb(0xc42b1c).into();
    theme.colors.danger_active = Hsla::from(rgb(0xc42b1c)).opacity(0.9);
    theme.colors.danger_foreground = white();
    theme.colors.success = p.net;
    theme.colors.warning = p.upload;
    theme.colors.info = p.download;
    theme.colors.tab_foreground = p.muted;
    theme.colors.tab_active_foreground = p.ink;
    theme.colors.tab_active = p.control_checked;
    theme.colors.tab_bar = p.control_face;
    theme.colors.tab_bar_segmented = p.layer_strong;
    theme.colors.switch = p.faint;
    theme.colors.switch_thumb = if dark { rgb(0x1b1c22).into() } else { white() };
    theme.colors.title_bar = transparent_black();
    theme.colors.title_bar_border = p.stroke.opacity(0.);
    // Sleek Windows 11 Fluent scrollbar: transparent track, subtle translucent thumb, fade on hover/scroll
    theme.colors.scrollbar = transparent_black();
    theme.colors.scrollbar_thumb = if dark {
        rgba_hex(0xffffff, 0.22)
    } else {
        rgba_hex(0x000000, 0.22)
    };
    theme.colors.scrollbar_thumb_hover = if dark {
        rgba_hex(0xffffff, 0.42)
    } else {
        rgba_hex(0x000000, 0.40)
    };
    theme.scrollbar_mode = gpui_kit::component::scroll::ScrollbarMode::Hover;
    theme.radius = px(6.);
    theme.radius_lg = px(8.);
    theme.tokens = theme.colors.into();
    let thumb_rest = theme.tokens.scrollbar_thumb;
    let thumb_hover = theme.tokens.scrollbar_thumb_hover;
    Theme::sync_base(cx);
    {
        let base = gpui_kit::base::Theme::global_mut(cx);
        base.scrollbar = base.scrollbar.clone().with_styles(
            gpui_kit::base::ScrollbarStyles::default()
                .track(|s| s.bg(transparent_black()))
                .track_hover(|s| s.bg(transparent_black()))
                .track_active(|s| s.bg(transparent_black()))
                .thumb(move |s| {
                    s.bg(thumb_rest)
                        .width(px(4.))
                        .inset(px(3.))
                        .radius(px(99.))
                })
                .thumb_hover(move |s| {
                    s.bg(thumb_hover)
                        .width(px(6.))
                        .inset(px(3.))
                        .radius(px(99.))
                })
                .thumb_active(move |s| {
                    s.bg(thumb_hover)
                        .width(px(6.))
                        .inset(px(3.))
                        .radius(px(99.))
                }),
        );
    }
    cx.refresh_windows();
}

/// Registers Argus's root surface plugin for crisp CJK fallback fonts, tabular numerals,
/// and clearing `Root`'s background to transparent when Windows 11 Mica is active.
pub fn install_surface(cx: &mut App) {
    gpui_kit::base::Root::register_plugin(cx, |_, _| FluentSurface);
}

struct FluentSurface;

impl Render for FluentSurface {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl gpui_kit::base::RootPlugin for FluentSurface {
    fn prepare(&mut self, window: &mut Window, _: &mut Context<Self>) {
        window.set_rem_size(px(16.));
    }

    fn style(&self, surface: &mut Stateful<Div>, _: &mut Window, _: &mut App) {
        surface.text_style().font_fallbacks = Some(cjk_fallbacks());
        surface.text_style().font_features = Some(tabular());
        surface.text_style().line_height = Some(body_line_height());
        // Critical Argus Mica fix: clear gpui-kit Root's default opaque background so
        // Windows 11's native DWM Mica wallpaper gradient renders cleanly underneath.
        if supports_mica() {
            use gpui_kit::gpui::Refineable;
            surface
                .style()
                .refine(&StyleRefinement::default().bg(transparent_black()));
        }
    }
}

/// Fluent bottom bevel edge (Argus `widgets::control_edge`).
pub fn control_edge(p: &ArgusPalette) -> Div {
    div()
        .absolute()
        .left(px(3.))
        .right(px(3.))
        .bottom(px(-1.))
        .h(px(1.))
        .bg(p.control_edge)
}

/// Fluent vertical accent selection bar (3 × height px).
pub fn left_accent_bar(p: &ArgusPalette, height: f32) -> Div {
    div()
        .absolute()
        .left_0()
        .top(relative(0.5))
        .mt(px(-height / 2.))
        .w(px(3.))
        .h(px(height))
        .rounded(px(2.))
        .bg(p.accent)
}

/// Shared Argus Fluent glass card container: subtle vertical translucent gradient over live
/// Windows 11 Mica, 8px radius, crisp 1px stroke, and delicate top specular highlight.
pub fn fluent_card(p: &ArgusPalette) -> Div {
    div()
        .relative()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .border_1()
        .border_color(p.stroke)
        .bg(linear_gradient(
            180.,
            linear_color_stop(p.layer_top, 0.),
            linear_color_stop(p.layer, 1.),
        ))
        .child(
            div()
                .absolute()
                .top_0()
                .left(px(8.))
                .right(px(8.))
                .h(px(1.))
                .bg(p.card_highlight),
        )
}

/// Shared Fluent status pill with translucent accent wash.
pub fn status_pill(text: impl Into<SharedString>, color: Hsla, p: &ArgusPalette) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(9.))
        .py(px(3.))
        .rounded(px(99.))
        .border_1()
        .border_color(color.opacity(if p.dark { 0.36 } else { 0.28 }))
        .bg(color.opacity(if p.dark { 0.14 } else { 0.10 }))
        .text_size(px(12.))
        .text_color(color)
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(text.into())
}

/// Compact badge tag with consistent 4px radius and 11px font.
pub fn micro_badge(text: impl Into<SharedString>, fg: Hsla, bg: Hsla) -> Div {
    div()
        .px(px(6.))
        .py(px(1.5))
        .rounded(px(4.))
        .bg(bg)
        .text_size(px(11.))
        .font_weight(LABEL_WEIGHT)
        .text_color(fg)
        .flex_shrink_0()
        .child(text.into())
}
