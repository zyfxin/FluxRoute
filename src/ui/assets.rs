use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::assets::IconName as CatalogIcon;
use gpui_kit::*;

const LOGO_SVG_BYTES: &[u8] = include_bytes!("../../resources/logo.svg");
const FLUENT_STROKE_WIDTH: &str = "1.875";
const STROKED_PREFIX: &str = "vr/stroked/";

gpui_kit::assets::icon_assets!(
    ProductIcons,
    [
        Activity,
        ArrowDown,
        ArrowRight,
        ArrowUp,
        ArrowUpDown,
        Check,
        ChevronDown,
        ChevronRight,
        Circle,
        CircleCheck,
        CircleX,
        Cpu,
        Delete,
        FolderOpen,
        Globe,
        LayoutDashboard,
        LayoutGrid,
        ListFilter,
        Menu,
        Moon,
        Network,
        Play,
        Plus,
        Power,
        RefreshCw,
        RotateCw,
        Search,
        Settings,
        Shield,
        ShieldCheck,
        SlidersHorizontal,
        SquareTerminal,
        Sun,
        Trash,
        TriangleAlert,
        Wifi,
        X,
        Zap
    ]
);

pub fn icon_path(icon: CatalogIcon) -> SharedString {
    format!("{STROKED_PREFIX}{}", icon.path()).into()
}

pub fn fluent_icon(icon: CatalogIcon, size_px: f32, color: Hsla) -> Svg {
    svg()
        .path(icon_path(icon))
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

fn restyle_stroke(svg_bytes: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(svg_bytes)
        .replacen(
            "stroke-width=\"2\"",
            &format!("stroke-width=\"{FLUENT_STROKE_WIDTH}\""),
            1,
        )
        .into_bytes()
}

pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == "fluxroute/logo.svg" {
            return Ok(Some(Cow::Borrowed(LOGO_SVG_BYTES)));
        }
        if let Some(inner) = path.strip_prefix(STROKED_PREFIX) {
            return Ok(ProductIcons
                .load(inner)?
                .map(|bytes| Cow::Owned(restyle_stroke(&bytes))));
        }
        if let Some(bytes) = ProductIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = ProductIcons.list(path)?;
        paths.extend(gpui_kit::assets::Assets.list(path)?);
        if "fluxroute/logo.svg".starts_with(path) {
            paths.push("fluxroute/logo.svg".into());
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// Renders the multi-color vector brand logo at exact HiDPI device pixels (Argus technique).
pub fn brand_logo(size_px: f32) -> impl IntoElement {
    thread_local! {
        static RASTERS: RefCell<HashMap<i32, Arc<RenderImage>>> = RefCell::default();
    }

    canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let scale = window.scale_factor();
            let pixels = (f32::from(bounds.size.width) * scale).round().max(1.) as i32;
            let image = RASTERS.with(|rasters| {
                if let Some(img) = rasters.borrow().get(&pixels) {
                    return Some(img.clone());
                }
                let renderer = cx.svg_renderer();
                let parsed = renderer.parse_svg(LOGO_SVG_BYTES).ok()?;
                let side = DevicePixels(pixels);
                let img = renderer
                    .render_parsed(&parsed, SvgSize::ExactSize(gpui_kit::size(side, side)))
                    .ok()?;
                rasters.borrow_mut().insert(pixels, img.clone());
                Some(img)
            });

            if let Some(img) = image {
                let side = px(pixels as f32 / scale);
                let at = Bounds::new(
                    point(
                        window.pixel_snap(bounds.origin.x),
                        window.pixel_snap(bounds.origin.y),
                    ),
                    gpui_kit::size(side, side),
                );
                let _ = window.paint_image(at, at, Corners::default(), img, 0, false);
            }
        },
    )
    .size(px(size_px))
    .flex_shrink_0()
}
