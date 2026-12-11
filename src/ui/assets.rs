//! 内嵌图标资源：SVG 由 gpui 的 AssetSource 加载。

use std::{borrow::Cow, path::PathBuf};

use gpui::prelude::*;
use gpui::{AssetSource, Hsla, Result, SharedString, Svg, svg};

macro_rules! icon_assets {
    ($($name:literal),* $(,)?) => {
        pub fn load_icon_bytes(path: &str) -> Option<&'static [u8]> {
            match path {
                $(concat!("icons/", $name, ".svg") => Some(include_bytes!(concat!("../../assets/icons/", $name, ".svg")).as_slice()),)*
                _ => None,
            }
        }

        pub const ICON_NAMES: &[&str] = &[$($name),*];
    };
}

icon_assets!(
    "volume-high",
    "volume-low",
    "volume-off",
    "volume-mute",
    "volume-arc-low",
    "volume-arc-high",
    "volume-bar-low",
    "volume-bar-high",
    "volume-dot-low",
    "volume-dot-high",
    "speaker",
    "bookshelf",
    "headphones",
    "headset",
    "earbuds",
    "microphone",
    "monitor",
    "settings",
    "pin",
    "chevron-down",
    "chevron-up",
    "chevron-right",
    "close",
    "minimize",
    "maximize",
    "restore",
    "undo",
    "redo",
    "apps",
    "ban",
    "folder",
    "music",
    "check",
    "keyboard",
    "palette",
    "power",
    "info",
    "sun",
    "play",
    "pause",
    "next",
    "prev",
    "stop",
    "search",
    "adjustments",
    "levels",
    "wrench",
    "wifi",
    "bluetooth",
    "hotspot",
    "pencil",
    "fold",
    "unfold",
    "panel",
    "restart",
    "dialog",
    "tray",
    "menu",
    "mouse",
);

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(load_icon_bytes(path).map(Cow::Borrowed))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        Ok(ICON_NAMES
            .iter()
            .map(|name| SharedString::from(format!("{prefix}{name}.svg")))
            .collect())
    }
}

/// 加载一个内嵌图标。
pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(gpui::px(size))
        .text_color(color)
        .flex_none()
}

/// 设备类型对应的图标文件名。
pub fn device_icon_name(kind: crate::audio::DeviceKind) -> &'static str {
    use crate::audio::DeviceKind;
    match kind {
        DeviceKind::Speakers => "speaker",
        DeviceKind::Headphones => "headphones",
        DeviceKind::Headset => "headset",
        DeviceKind::Microphone => "microphone",
        DeviceKind::Digital => "monitor",
        DeviceKind::Unknown => "speaker",
    }
}

/// 可以给播放设备挑的一个图标。
///
/// 一张表管三处：设置页的图标选择器、面板 / 托盘 / 设备菜单的解析。
/// 名字（`icon`）就是 `assets/icons/<icon>.svg`，绝不写别的字符串。
pub struct DeviceIconChoice {
    pub icon: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
}

/// 可选的设备图标（顺序就是选择器里的顺序）。
pub const DEVICE_ICON_CHOICES: &[DeviceIconChoice] = &[
    DeviceIconChoice {
        icon: "speaker",
        zh: "音箱",
        en: "Speakers",
    },
    DeviceIconChoice {
        icon: "bookshelf",
        zh: "书架音箱",
        en: "Bookshelf",
    },
    DeviceIconChoice {
        icon: "headphones",
        zh: "头戴耳机",
        en: "Headphones",
    },
    DeviceIconChoice {
        icon: "headset",
        zh: "耳麦",
        en: "Headset",
    },
    DeviceIconChoice {
        icon: "earbuds",
        zh: "入耳耳机",
        en: "Earbuds",
    },
    DeviceIconChoice {
        icon: "monitor",
        zh: "显示器",
        en: "Display",
    },
    DeviceIconChoice {
        icon: "microphone",
        zh: "麦克风",
        en: "Microphone",
    },
];

/// 这台设备实际该画哪个图标：有自定义（且名字合法）就用它，否则按设备类型猜。
///
/// 白名单是必须的：配置是用户能直接编辑的 JSON，写个不存在的名字会让 SVG
/// 加载失败、那一格变成空白。
pub fn device_icon_resolved(
    config: &crate::config::Config,
    id: &str,
    kind: crate::audio::DeviceKind,
) -> Cow<'static, str> {
    if let Some(icon) = config.device_icon(id) {
        if let Some(choice) = DEVICE_ICON_CHOICES
            .iter()
            .find(|choice| choice.icon == icon)
        {
            return Cow::Borrowed(choice.icon);
        }
    }
    Cow::Borrowed(device_icon_name(kind))
}

/// 音量图标：根据音量和静音状态切换。
pub fn volume_icon_name(volume: f32, muted: bool) -> &'static str {
    if muted || volume <= 0.001 {
        "volume-off"
    } else if volume < 0.45 {
        "volume-low"
    } else {
        "volume-high"
    }
}

/// 图标缓存目录中 PNG 的读取。
pub fn load_png_rgba(path: &PathBuf) -> Option<(u32, u32, Vec<u8>)> {
    let bytes = std::fs::read(path).ok()?;
    let image = image::load_from_memory(&bytes).ok()?.into_rgba8();
    let (width, height) = image.dimensions();
    Some((width, height, image.into_raw()))
}

/// 「关于」页里那张捐赠收款码（微信 / 支付宝二合一）。
///
/// 和图标一样编进 exe：绿色版只有一个 exe，旁边不摆图片文件。
/// 换图只换 `assets/donate.png`，尺寸写在设置页的浮层里（367×232 的横图）。
pub const DONATE_QR_PNG: &[u8] = include_bytes!("../../assets/donate.png");

/// 把内嵌的收款码解成 gpui 能画的图。
///
/// `RenderImage` 要的是 BGRA，PNG 解出来是 RGBA，逐像素换一下再交给它
/// （面板里的应用图标走的是同一套处理）。
pub fn donate_image() -> Option<std::sync::Arc<gpui::RenderImage>> {
    let decoded = image::load_from_memory(DONATE_QR_PNG).ok()?.into_rgba8();
    let (width, height) = decoded.dimensions();
    let mut rgba = decoded.into_raw();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(std::sync::Arc::new(gpui::RenderImage::new(vec![
        image::Frame::new(buffer),
    ])))
}

/// 「关于」页顶上那个软件图标的两张底（红底米线 / 米底红线）。
///
/// 源是 exe 自带的那套 64px SVG（`assets/app_icon/bolume-*-64.svg`，和 `.ico`
/// 里的 64px 帧同一张图）—— 不另画一份，改图标只改 `.ico` / `.svg` 那一套。
///
/// **为什么不用 `svg()` 直接画**：gpui 的 `svg()` 把整份 SVG 当蒙版，只按
/// `text_color` 铺一种颜色（`paint_svg` → `render_alpha_mask`）。这个图标是
/// 「红底 + 米色线条」两色，走那条路会糊成一块纯色板。所以这里自己光栅化。
pub const LOGO_RED_SVG: &[u8] = include_bytes!("../../assets/app_icon/bolume-red-64.svg");
pub const LOGO_CREAM_SVG: &[u8] = include_bytes!("../../assets/app_icon/bolume-cream-64.svg");

/// 把内嵌的 app 图标光栅化成 `side` 物理像素见方的位图，**同一张同一个尺寸只解一次**。
///
/// 关键在「物理像素」：图标是 64 逻辑像素见方，这里按 `64 × 屏幕缩放` 出图，
/// 交给 `img` 时逻辑尺寸正好也是 64 → 一个源像素对一个屏幕像素，不缩放、不重采样。
/// 换成固定 256px 的位图再缩到 46px，就是设置页里看到的那些锯齿边。
pub fn logo_image(cream: bool, side: u32) -> Option<std::sync::Arc<gpui::RenderImage>> {
    use std::{cell::RefCell, collections::HashMap, sync::Arc};
    thread_local! {
        /// [(底, 边长)] → 位图。窗口拖到另一块缩放不同的屏上会多出一个条目，
        /// 条目数上限就是「用户用过的缩放档位数」，不会长。
        static CACHE: RefCell<HashMap<(bool, u32), Arc<gpui::RenderImage>>> =
            RefCell::new(HashMap::new());
    }
    let side = side.max(1);
    CACHE.with(|cache| {
        if let Some(hit) = cache.borrow().get(&(cream, side)) {
            return Some(hit.clone());
        }
        let bytes = if cream { LOGO_CREAM_SVG } else { LOGO_RED_SVG };
        let image = rasterize_logo(bytes, side)?;
        cache.borrow_mut().insert((cream, side), image.clone());
        Some(image)
    })
}

/// 把那份 64px 的 SVG 光栅化到 `side × side`。
///
/// `tiny_skia::Pixmap` 存的是**预乘 alpha**（RGB 已经乘过 A），而 gpui 收的
/// `RenderImage` 是直通 alpha —— 圆角外面那圈抗锯齿像素不反预乘会发暗，
/// 在米色底上就是一圈脏边。
fn rasterize_logo(svg: &[u8], side: u32) -> Option<std::sync::Arc<gpui::RenderImage>> {
    let tree = resvg::usvg::Tree::from_data(svg, &resvg::usvg::Options::default()).ok()?;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(side, side)?;
    let scale = side as f32 / tree.size().width();
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let mut rgba = pixmap.data().to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        let alpha = pixel[3];
        if alpha != 0 && alpha != 255 {
            let unmultiply = 255.0 / f32::from(alpha);
            for channel in &mut pixel[..3] {
                *channel = (f32::from(*channel) * unmultiply).round().min(255.0) as u8;
            }
        }
    }
    rgba_image(rgba, side, side)
}

/// 把一张现成的 RGBA（straight alpha）位图交给 gpui 画。
///
/// 用途是设置页里的托盘图标预览：那张图是 `tray::preview_rgba` 按目标尺寸
/// **原生画出来**的，这里只换通道（gpui 按 BGRA 读），一个像素都不缩放 ——
/// 缩放会给出灰边，用户放大看就会发现「不锐利」。
pub fn rgba_image(rgba: Vec<u8>, width: u32, height: u32) -> Option<std::sync::Arc<gpui::RenderImage>> {
    if rgba.len() != (width as usize) * (height as usize) * 4 {
        return None;
    }
    let mut rgba = rgba;
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(std::sync::Arc::new(gpui::RenderImage::new(vec![
        image::Frame::new(buffer),
    ])))
}
