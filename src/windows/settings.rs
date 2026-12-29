//! 设置窗口：设备选择 + 对齐 EarTrumpet 的设置项
//! （常规 / 应用列表 / 音量 / 鼠标 / 外观 / 关于）。

use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
};

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Bounds, ClickEvent, Context, ElementId, FocusHandle,
    IntoElement, KeyDownEvent, Modifiers, MouseButton, Pixels, Render, RenderImage, SharedString,
    Window, div, img, px, relative, rgba,
};

use crate::{
    audio::{AudioCommand, AudioEngine, DeviceInfo, Snapshot},
    config::{
        ActivityEffect, AppBlockEntry, AppBlockKind, AppIconStyle, BrightnessMergeSide,
        BrightnessPlacement,
        Config, ConfigStore,
        DisplayNameMode, FooterSide, Hotkey, HotkeySlots, MAX_TOOLTIP_LINE_CHARS, MAX_TOOLTIP_LINES,
        OsdConfig, OsdFilterMode, OsdFunction, OsdPart, PanelLayout,
        PopupAnimStyle, TrayIconStyle, TrayMotion,
    },
    display::DisplayInfo,
    i18n::Lang,
    platform::hotkey::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN},
    tray::render_tooltip,
    ui::{
        DEVICE_ICON_CHOICES, Picker, ScrollDragState, Scrollbar,
        color::{hex_of, hsv_to_rgb, parse_rgb, rgb_to_hsv},
        picker::{HexEdit, HexHandlers, hex_field},
        device_icon_resolved,
        footer_preview::FooterEdit,
        icon, theme,
    },
    windows::osd::{OsdState, OsdTarget},
};

/// 每个动作可以录几组快捷键（配置与界面都按这个数来）。
const HOTKEY_SLOTS: usize = 3;

/// 项目地址：写在设置页「关于」里，点一下用默认浏览器打开。
///
/// 只认这一处，改名换地址只改这里（README 里也是同一个）。
const PROJECT_URL: &str = "https://github.com/wusumu/Bolume";
/// 问题反馈（GitHub Issues）。
const ISSUES_URL: &str = "https://github.com/wusumu/Bolume/issues";
/// 交流反馈 QQ 群（README 里挂的是同一个号）。
const QQ_GROUP: &str = "437613795";

/// 屏幕取色的轮询间隔（和 OSD 编辑器保持一致）。
const COLOR_PICK_TICK: std::time::Duration = std::time::Duration::from_millis(20);

/// 「点别处」把改名落盘之后，这一下点击的**后续动作**还要不要算数。
///
/// 设备行是「点一下切成默认设备」，而落盘发生在按下阶段、`click` 在松开之后，
/// 中间隔着几十毫秒。这段时间内的点击视作「只是来收尾改名的」。
const RENAME_CLICK_GRACE: std::time::Duration = std::time::Duration::from_millis(400);

/// 界面淡入淡出共用的一套数值：时长、位移、缓动。
///
/// 打开时的第一屏（以及每次换页）是「淡入 + 上浮 [`PAGE_RISE_PX`] 像素」，
/// 关窗就必须是**同一段反过来播**：「淡出 + 下沉同样多」。两边各自写一份
/// 时长/曲线，迟早会走岔 —— 之前关窗是 150ms 线性、开窗是 200ms 三次缓出，
/// 收起来就显得又急又硬。
const PAGE_FADE_MS: u64 = 200;

/// 淡入时内容从下方多远浮上来（`relative().top()`，只挪画的位置，不参与布局）。
const PAGE_RISE_PX: f32 = 10.0;

/// 三次缓出：起手有速度、结尾慢慢收住。
///
/// gpui 自带的 quint 太前倾 —— 190ms 的动画 85ms 就走完 95%，肉眼基本只剩
/// 「一下跳过去」。
fn page_easing(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// 关窗动画的时长（跟淡入同一个数）。
///
/// 点「确定 / 取消」时窗口不能一帧就没了 —— 那样看着像闪退，用户会以为
/// 程序崩了。
const CLOSE_FADE_MS: u64 = PAGE_FADE_MS;

/// 实际用的关窗时长。
///
/// 调试用：`BOLUME_CLOSE_MS=1200` 把它放慢，方便逐帧截图核对淡出曲线
/// （跟 `ui::anim` 的 `BOLUME_ANIM_MS` 一个路数）；平时不设这个变量。
fn close_fade_ms() -> u64 {
    std::env::var("BOLUME_CLOSE_MS")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(CLOSE_FADE_MS)
        .max(1)
}

/// 左侧导航的宽度与按钮尺寸（照 QcClip 的设置页侧栏）。
const SIDEBAR_WIDTH: f32 = 168.0;
const NAV_HEIGHT: f32 = 32.0;
const NAV_GAP: f32 = 3.0;
/// 侧栏滚动条那一槽的宽度（条本身 [`SCROLLBAR_WIDTH`]，居中画在槽里）。
const NAV_SCROLLBAR_SLOT: f32 = 12.0;

/// 滚动条：滑块 6px 宽，外面留 12px 的槽（不压内容）。
const SCROLLBAR_WIDTH: f32 = 6.0;
const SCROLLBAR_GUTTER: f32 = 12.0;

/// 数字字体弹出层的尺寸（固定高度：字体族多到几百个，不固定会顶出屏幕）。
const FONT_MENU_WIDTH: f32 = 260.0;
const FONT_MENU_HEIGHT: f32 = 320.0;

/// 设备下拉的尺寸。设备名字长，宽度给足；台数不多，高度只是封顶。
const DEVICE_MENU_WIDTH: f32 = 300.0;
const DEVICE_MENU_HEIGHT: f32 = 280.0;

/// 「每条边调什么」那四组胶囊的 id，按 `WheelZoneEdge::index()` 排（上/下/左/右）。
///
/// 写成常量表是因为 `segmented()` 收 `&'static str` —— id 会进点击闭包，
/// 循环里 `format!` 出来的临时值活不到那时候。
const ZONE_EDGE_TARGET_IDS: [&str; 4] = [
    "zone-edge-target-top",
    "zone-edge-target-bottom",
    "zone-edge-target-left",
    "zone-edge-target-right",
];

/// 设置页：每个大功能单独一页，左栏切换。
///
/// 顺序就是左栏从上到下的顺序，也是「用得多的在上面」这个顺序：
/// 常规（含开机自启与启动时套用的状态）→ 设备（页签里还有显示器）
/// → 外观 / 音量 / 面板 / 托盘 → 快捷键 / 屏幕提示 / 黑名单 / 关于。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Page {
    #[default]
    General,
    /// 设备：播放 / 录制设备列表；「显示器」（亮度）放在这一页的第二个页签里。
    Devices,
    Appearance,
    /// 音量：页签里还有「响度均衡」。
    Volume,
    /// 面板：音量面板的布局 / 尺寸 / 动画 / 页脚，以及自动隐藏和列表行为。
    Panel,
    /// 托盘：图标样式、右键菜单、悬浮提示。
    Tray,
    Shortcuts,
    /// 触发：不在窗口里也能触发的入口 —— 目前是「屏幕边缘 / 指定区域滚轮」。
    Triggers,
    Osd,
    /// 黑名单：哪些应用在前台时整个 Bolume 让路。
    Blocklist,
    /// 配置档：几套设置之间来回切（`Configs/` 里的 .json）。
    Profiles,
    About,
}

const PAGE_COUNT: usize = 12;

/// 解除静音矩阵里的一格：开关 id、当前值、点一下怎么改。
type UnmuteCell = (&'static str, bool, fn(&mut Config));

impl Page {
    const ALL: [Page; PAGE_COUNT] = [
        Page::General,
        Page::Devices,
        Page::Appearance,
        Page::Volume,
        Page::Panel,
        Page::Tray,
        Page::Shortcuts,
        Page::Triggers,
        Page::Osd,
        Page::Blocklist,
        Page::Profiles,
        Page::About,
    ];

    fn index(self) -> usize {
        Self::ALL.iter().position(|page| *page == self).unwrap_or(0)
    }

    fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Devices => "devices",
            Self::Appearance => "appearance",
            Self::Volume => "volume",
            Self::Panel => "panel",
            Self::Tray => "tray",
            Self::Shortcuts => "shortcuts",
            Self::Triggers => "triggers",
            Self::Osd => "osd",
            Self::Blocklist => "blocklist",
            Self::Profiles => "profiles",
            Self::About => "about",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "settings",
            Self::Devices => "headphones",
            Self::Appearance => "palette",
            Self::Volume => "volume-high",
            // 面板 = 从屏幕底边弹出来的那块卡片；托盘 = 任务栏上那个小方图标。
            // 别再拿音量条 / 喇叭顶替：左侧导航里「音量」「面板」「托盘」三页
            // 各是各的事，图标重复了分不清点的是哪一页。
            Self::Panel => "panel",
            Self::Tray => "tray",
            Self::Shortcuts => "keyboard",
            // 触发 = 鼠标在屏幕上做的一件事，就用一只鼠标：和「快捷键」的键盘
            // 一眼分得开，也不会跟「面板」「托盘」那些方块图标混。
            Self::Triggers => "mouse",
            Self::Osd => "monitor",
            Self::Blocklist => "ban",
            // 配置 = 可以拿去改的东西，一把扳手。别再拿「层叠的几条」：
            // 那眼睛看着像音量条，和「音量」页混。
            Self::Profiles => "wrench",
            Self::About => "info",
        }
    }

    fn title(self, lang: Lang) -> &'static str {
        match self {
            Self::General => lang.pick("常规", "General"),
            // 「设备」太笼统：这一页管的是播放设备名单（外加显示器亮度），
            // 左侧导航写「声音设备」一眼就知道点进去是什么。
            Self::Devices => lang.pick("声音设备", "Audio devices"),
            Self::Appearance => lang.pick("外观", "Appearance"),
            Self::Volume => lang.pick("音量", "Volume"),
            Self::Panel => lang.pick("面板", "Panel"),
            Self::Tray => lang.pick("托盘", "Tray"),
            Self::Shortcuts => lang.pick("快捷键", "Shortcuts"),
            // 这一页只有滚轮热区，本质是「屏幕某块区域上的触发」。
            Self::Triggers => lang.pick("区域触发", "Zone triggers"),
            Self::Osd => lang.pick("屏幕提示", "On-screen"),
            Self::Blocklist => lang.pick("黑名单", "Blocklist"),
            Self::Profiles => lang.pick("配置", "Profiles"),
            Self::About => lang.pick("关于", "About"),
        }
    }
}

/// 每页管哪些顶层配置字段（`Config` 的 serde 字段名）。
///
/// 「恢复本页更改 / 本页恢复出厂设置」按这张表动配置：只碰本页能改到的字段，
/// 别的页一个字都不动。切分照的是设置页的实际归属 ——
///
/// - 「常规」页除了自启 / 管理员 / 语言，还带着「启动时套用」那两张卡（`startup`）；
/// - 「声音设备」页的两个页签是设备名单与显示器亮度（`brightness`）；
/// - 外观 / 面板 / 托盘三组本来是同一批卡片拆出来的，这儿的归属照那三组划分；
/// - 「关于」页没有自己的设置项，清单是空的。
///
/// 这里故意不用 `#[serde(flatten)]` 之类的结构化写法：一张平铺的表最容易看懂，
/// 加字段时也只要在对应那一行补一个名字（测试会盯着「有没有名字没被任何一页收」）。
fn page_fields(page: Page) -> &'static [&'static str] {
    match page {
        Page::General => &[
            "language",
            "launch_at_login",
            "launch_method",
            "run_as_admin",
            "startup",
        ],
        Page::Devices => &["device_names", "display_names", "device_icons", "brightness"],
        Page::Appearance => &[
            "theme_follow_system",
            "theme_light_surface",
            "theme_light_accent",
            "theme_dark_surface",
            "theme_dark_accent",
            "theme_surface",
            "theme_accent",
            "ui_font_size",
            "ui_opacity",
            "ui_font",
            "ui_font_weight",
            "ui_contrast",
            "ui_motion",
        ],
        Page::Volume => &[
            "use_logarithmic_volume",
            "logarithmic_min_db",
            "use_scroll_wheel_in_tray",
            "use_global_mouse_wheel_hook",
            "use_scroll_wheel_in_apps",
            "scroll_wheel_step",
            "scroll_wheel_in_db",
            "log_scroll_wheel_step",
            "release_sound",
            "release_sound_osd",
            "volume_cap",
            "unmute",
            "volume_sound",
            "loudness",
            "app_loudness",
        ],
        Page::Panel => &[
            "hide_on_focus_lost",
            "show_system_sounds",
            "sounding_apps_first",
            "app_sort",
            "app_names",
            "hidden_apps",
            "flyout_width",
            "panel_bar_thickness",
            "panel_bar_round",
            "panel_layout",
            "panel_anchor",
            "panel_anchor_hotkey_only",
            "panel_slot",
            "panel_x_percent",
            "panel_y_percent",
            "vertical_app_names",
            "click_app_icon_mute",
            "vertical_height",
            "panel_font",
            "panel_font_size",
            "panel_letter_spacing",
            "panel_line_height",
            "panel_device_height",
            "panel_font_weight",
            "device_name_size",
            "app_icon_size",
            "app_name_capitalize",
            "activity_effect",
            "popup_animation",
            "popup_animation_ms",
            "popup_anim_style",
            "panel_close_animation",
            "footer",
        ],
        Page::Tray => &[
            "tray_icon_style",
            "app_icon_style",
            "tray_icon_color",
            "tray_icon_custom",
            "tray_color_by_level",
            "tray_motion",
            "tray_motion_gain",
            "tray_number_font",
            "tray_number_antialias",
            // `tray_number_size` 不在清单里：它是 rev 67 之前的旧字段，只剩迁移读它，
            // 而且 `skip_serializing` 让它在 JSON 里根本不存在（搬不过去）。
            "tray_digit_one",
            "tray_digit_two",
            "tray_digit_three",
            "tray_number_background",
            "tray_digit_offset_x",
            "tray_digit_offset_y",
            "tray_menu",
            "tray_menu_style",
            "tray_menu_max_width",
            "tooltip",
        ],
        Page::Shortcuts => &[
            "hotkey_flyout",
            "hotkey_settings",
            "hotkey_volume_up",
            "hotkey_volume_down",
            "hotkey_app_volume_up",
            "hotkey_app_volume_down",
            "hotkey_volume_step",
            "hotkey_volume_follow_log",
            "hotkey_volume_in_db",
            "hotkey_app_volume_step",
            "hotkey_app_volume_follow_log",
            "hotkey_app_volume_in_db",
            "hotkey_media_prev",
            "hotkey_media_next",
            "hotkey_media_play_pause",
            "hotkey_media_mute",
            "hotkey_media_stop",
            "hotkey_brightness_up",
            "hotkey_brightness_down",
            "hotkey_brightness_all_up",
            "hotkey_brightness_all_down",
            "hotkey_brightness_monitor_up",
            "hotkey_brightness_monitor_down",
            "hotkey_hold_repeat",
            "hotkey_repeat_interval",
            "hotkey_repeat_delay",
            "hotkey_repeat_actions",
            "hotkey_ignore_system_repeat",
            "hotkey_swallow_raw",
            "hotkey_screen_hold_repeat",
            "hotkey_screen_repeat_interval",
            "hotkey_screen_repeat_delay",
            "hotkey_screen_ignore_system_repeat",
            "hotkey_screen_swallow_raw",
        ],
        // 触发目前只有滚轮热区一项；以后加「屏幕角热键」「边缘双击」都归这页。
        Page::Triggers => &["wheel_zone"],
        Page::Osd => &["osd", "editor_bg", "editor_panel_w"],
        Page::Blocklist => &["app_block"],
        // 配置页管的是「哪一份配置」，不是某一项设置：没有可恢复的字段，
        // 菜单里那两条「本页」自然是灰的（见 `page_has_fields`）。
        Page::Profiles => &[],
        // 「关于」这页现在也管两件事：自动检查更新（开关 + 立即检查），
        // 所以它不再是纯展示页 —— 恢复本页会把这一项也恢复掉。
        Page::About => &[
            "check_updates",
            "update_proxy_enabled",
            "update_proxy_host",
            "update_proxy_port",
        ],
    }
}

/// 任何一页都不该碰的字段：窗口尺寸是「上次开多大」，跟着重置会把窗口缩掉；
/// `config_rev` 是配置结构自己的版本，重置后还得是当前这一版。
const UNTOUCHED_FIELDS: [&str; 3] = ["settings_width", "settings_height", "config_rev"];

/// 关于页里可以手输的更新设置（代理拆成主机、端口两个框）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateField {
    /// 代理主机（IP 或域名）。
    ProxyHost,
    /// 代理端口（只收数字）。
    ProxyPort,
}

impl UpdateField {
    /// 这一格最多放几个字符。
    fn max_chars(self) -> usize {
        match self {
            // 地址允许粘一整条 URL / `host:port` 上来。
            UpdateField::ProxyHost => 260,
            // 端口最多 5 位。
            UpdateField::ProxyPort => 5,
        }
    }

    /// 端口那格只收数字，别的键一律吞掉。
    fn filter(self, text: &str) -> String {
        match self {
            UpdateField::ProxyHost => text.chars().filter(|c| !c.is_control()).collect(),
            UpdateField::ProxyPort => text.chars().filter(char::is_ascii_digit).collect(),
        }
    }

    /// 渲染 / 鼠标命中区用的 id 前缀。
    fn id(self) -> &'static str {
        match self {
            UpdateField::ProxyHost => "update-proxy-host",
            UpdateField::ProxyPort => "update-proxy-port",
        }
    }
}

/// 关于页输入框的编辑状态（单行）：文字 + 光标 + 选区锚点。
///
/// 位置都按**字符**数算（不是字节）：渲染是逐字铺格子、每格再切成左右两半当
/// 鼠标命中区，只有字符下标能和这些格子一一对上。
///
/// 单独一套而不是复用 `rename_cursor`：那个只服务于「光标永远在末尾」的改名框，
/// 这里要能整段选中、Home/End 跳、拖选。
struct FieldEdit {
    field: UpdateField,
    text: String,
    /// 光标位置（0..=字符数）。
    caret: usize,
    /// 选区的另一头；和 `caret` 相等就是没选区。
    anchor: usize,
    /// 正按着左键拖：移动时才跟着挪光标。
    drag: bool,
    /// 输入法还没提交的那段（字符区间）：下一次按键要把它整个换掉。
    marked: Option<(usize, usize)>,
}

impl FieldEdit {
    fn new(field: UpdateField, text: String) -> Self {
        let len = text.chars().count();
        Self {
            field,
            text,
            caret: len,
            anchor: len,
            drag: false,
            marked: None,
        }
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    /// 规范化的选区（前, 后），没选中东西时是 `None`。
    fn selection(&self) -> Option<(usize, usize)> {
        let (from, to) = (self.anchor.min(self.caret), self.anchor.max(self.caret));
        (from != to).then_some((from, to))
    }

    fn clamp(&mut self) {
        let len = self.len();
        self.caret = self.caret.min(len);
        self.anchor = self.anchor.min(len);
    }

    fn select_all(&mut self) {
        self.marked = None;
        self.anchor = 0;
        self.caret = self.len();
    }

    /// 把光标挪到 `to`；`extend` 为假（没按 Shift）时把锚点一起带过去。
    fn move_to(&mut self, to: usize, extend: bool) {
        self.marked = None;
        self.caret = to.min(self.len());
        if !extend {
            self.anchor = self.caret;
        }
    }

    /// 删掉选区；删了返回 true。
    fn delete_selection(&mut self) -> bool {
        self.marked = None;
        let Some((from, to)) = self.selection() else {
            return false;
        };
        let chars: Vec<char> = self.text.chars().collect();
        self.text = chars[..from].iter().chain(chars[to..].iter()).collect();
        self.caret = from;
        self.anchor = from;
        true
    }

    /// 插入一段文字（有选区就先删掉），超长的部分截断。
    fn insert(&mut self, text: &str) {
        let text = self.field.filter(text);
        if text.is_empty() {
            return;
        }
        // 有选区就先删掉，光标落到选区开头。
        self.delete_selection();
        let max = self.field.max_chars();
        let chars: Vec<char> = self.text.chars().collect();
        let at = self.caret.min(chars.len());
        let room = max.saturating_sub(chars.len());
        let inserted: String = text.chars().take(room).collect();
        if inserted.is_empty() {
            return;
        }
        let mut next: String = chars[..at].iter().collect();
        next.push_str(&inserted);
        next.extend(chars[at..].iter());
        self.text = next;
        self.caret = at + inserted.chars().count();
        self.anchor = self.caret;
    }

    /// 退格：有选区先删选区，否则删光标前一个字。
    fn backspace(&mut self) {
        if self.delete_selection() || self.caret == 0 {
            return;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let at = self.caret - 1;
        self.text = chars[..at].iter().chain(chars[self.caret..].iter()).collect();
        self.caret = at;
        self.anchor = at;
    }

    /// Delete：有选区先删选区，否则删光标后一个字。
    fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let chars: Vec<char> = self.text.chars().collect();
        let at = self.caret.min(chars.len());
        if at >= chars.len() {
            return;
        }
        self.text = chars[..at].iter().chain(chars[at + 1..].iter()).collect();
    }

    /// 输入法那条路：`mark` 为真表示这还是候选串，下一次按键要把它整个换掉。
    fn ime(&mut self, text: &str, mark: bool) {
        if let Some((from, to)) = self.marked.take() {
            let chars: Vec<char> = self.text.chars().collect();
            let to = to.min(chars.len()).max(from);
            let mut next: String = chars[..from].iter().collect();
            next.extend(chars[to..].iter());
            self.text = next;
            self.caret = from;
            self.anchor = from;
        }
        let start = self.caret;
        self.insert(text);
        if mark {
            self.marked = Some((start, self.caret));
        }
    }

    /// 选中的那段文字（Ctrl+C / Ctrl+X 用）。
    fn selected_text(&self) -> String {
        let Some((from, to)) = self.selection() else {
            return String::new();
        };
        self.text.chars().skip(from).take(to - from).collect()
    }
}

/// 关窗确认框里按了哪一颗。
#[derive(Clone, Copy, PartialEq, Eq)]
enum CloseAnswer {
    Save,
    Discard,
    Cancel,
}

/// 「关于」页图标这一次弹跳怎么弹。
///
/// 点击和光标移进来都给一次反馈，但手感要不一样：点一下是「按下去再弹回来」，
/// 挪鼠标进来只是「轻轻顶一下」。两者共用 [`crate::ui::anim::press_bounce`]，
/// 只是幅度和时长不同。
#[derive(Clone, Copy)]
struct LogoPulse {
    /// 重放计数：写进动画的 `ElementId`，变一下就从头再弹一遍。
    seq: u32,
    /// 过冲幅度（`0.16` = 弹到 1.16 倍）。
    amp: f32,
    /// 这一遍播多久。
    ms: u64,
}

impl LogoPulse {
    /// 点下去：压 8%、弹 16%，一口气弹完再落回去。
    fn press() -> (f32, u64) {
        (0.16, 380)
    }

    /// 光标移进来：幅度和时长都压到点按的六成，别抢戏。
    fn hover() -> (f32, u64) {
        (0.07, 260)
    }
}

/// 菜单里的「恢复」那一条：恢复出厂还是恢复更改、只动本页还是整份。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Restore {
    /// `true` = 恢复出厂默认，`false` = 退回到打开设置窗时的样子。
    factory: bool,
    /// `true` = 整份配置，`false` = 只动当前这一页。
    whole: bool,
    /// `true` = 从用户挑的一份备份文件里只搬本页的字段（`factory` / `whole` 不看）。
    from_file: bool,
}

impl Restore {
    fn revert(whole: bool) -> Self {
        Self {
            factory: false,
            whole,
            from_file: false,
        }
    }

    fn factory(whole: bool) -> Self {
        Self {
            factory: true,
            whole,
            from_file: false,
        }
    }

    /// 从备份文件只导入本页。
    const IMPORT: Self = Self {
        factory: false,
        whole: false,
        from_file: true,
    };
}

pub struct Settings {
    config: Rc<RefCell<ConfigStore>>,
    /// 帧耗时诊断：`dist/settings_fps.on` 存在时，每 `FPS_REPORT_EVERY` 帧往 trace
    /// 写一行「最近 N 帧的间隔 / render 耗时」。默认不写（每帧写盘会自己变成卡顿）。
    fps_at: std::cell::Cell<Option<std::time::Instant>>,
    fps_spans: std::cell::RefCell<Vec<f32>>,
    fps_render_us: std::cell::Cell<f64>,
    /// 这一批里 `page_body` 累积的耗时（ms）与次数：用来算「一帧有多少花在建元素树上」。
    build_ms: std::cell::Cell<f64>,
    build_n: std::cell::Cell<u32>,
    /// 这一批里 render 函数本体（进门到 pages 建完）的累积耗时。
    render_ms: std::cell::Cell<f64>,
    config_path: SharedString,
    snapshot: Rc<RefCell<Snapshot>>,
    engine: Rc<AudioEngine>,
    /// 当前在哪一页（左侧导航）。
    page: Page,
    /// 每页一个滚动句柄：切回来时还停在原来的位置。
    scrolls: [gpui::ScrollHandle; PAGE_COUNT],
    /// 上一次记下的窗口尺寸（用来判断要不要落盘）。
    last_size: std::cell::Cell<(f32, f32)>,
    /// 尺寸落盘的世代号：拖动过程中只写最后一次。
    size_generation: Rc<std::cell::Cell<u64>>,
    /// 录快捷键用的焦点：键盘事件只在焦点元素上派发。
    focus: FocusHandle,
    /// 正在录哪个快捷键（`None` = 没在录）：动作 + 第几组。
    capturing: Option<(HotkeySlot, usize)>,
    /// 刚用 × 清空过哪一格、什么时候。
    ///
    /// 格子自己挂着「点一下开始录」，× 是叠在它上面的子元素：按下时已经
    /// `stop_propagation` 了，但 gpui 的 click 是另一条链路，万一还是冒上来，
    /// 清完立刻又被打开录制，看着就像「没清掉」。用 400ms 的时间窗兜一下。
    just_cleared: Option<(HotkeySlot, usize, std::time::Instant)>,
    /// 光标正停在哪一行的「连续触发」勾选框上（行 id）。
    ///
    /// 方框只有 14px、旁边又没字，得靠悬浮气泡说清它管什么。气泡是行里
    /// **最后**一个子元素 —— 放前面会被后面的标题文字盖住（gpui 没有 z-index，
    /// 后画的在上），越出行边界的又会被下一行或卡片的 `overflow_hidden` 吃掉。
    /// 所以只能靠这个状态决定「这一行要不要多画一个气泡」。
    repeat_tip: Option<&'static str>,
    /// 快捷键页当前在哪一页签：0 = 音频设备，1 = 屏幕设备。
    ///
    /// 只是界面状态，不落盘：下次打开回到第一页，免得一进来就是空的第二页。
    shortcut_tab: usize,
    /// 设备页当前在哪一页签：0 = 设备，1 = 显示器（亮度）。
    ///
    /// 和快捷键页同一套：只是界面状态，不落盘。
    device_tab: usize,
    /// 音量页当前在哪一页签：0 = 音量，1 = 响度均衡。
    volume_tab: usize,
    /// 页面切换的序号：**每次换页 / 换页签都 +1**。
    ///
    /// 它被拼进内容的动画 id 里，于是每次切换都是一个「全新的元素」，
    /// 淡入从 0 重新开始。不这么写的话，gpui 按 id 记动画状态，
    /// 切回上一页会命中已经播完的那份状态，动画就一次都不会再放。
    ///
    /// 用 `Cell` 是因为 `bump_page_anim` 只读地拿 `&self`（`page_view` 之类
    /// 全在 `&self` 上跑），而这里要改。
    page_anim: std::cell::Cell<u64>,
    /// 上一次切换是什么时候（`None` = 还没切过）。
    ///
    /// 用来判「上一段淡入还在跑吗」：连点时后台还在播上一段 200ms 的淡入，
    /// 这时候再起一段新的，画面就一直在半透明和刚浮现之间来回 ——
    /// 看着像「点了没反应，得等一会儿」。所以只要上一段没播完，这次就直接
    /// 一帧到位（见 `page_view`），停一下再切才重新有动画。
    page_anim_at: std::cell::Cell<Option<std::time::Instant>>,
    /// 这一次切换要不要跳过淡入（由 `bump_page_anim` 在连点时置上）。
    page_fade_skip: std::cell::Cell<bool>,
    /// 正在手动输入哪个数值（字段 + 已输入的字符）。
    editing: Option<(NumberField, String)>,
    /// 字体弹出层：`Some((改哪个字体, x, y))` = 打开着，坐标是点击处的窗口坐标。
    /// 用绝对定位浮在根节点上，才不会被滚动区剪掉。
    font_menu: Option<(FontTarget, f32, f32)>,
    /// 字体列表自己的滚动位置（弹出层每次打开都重置）。
    font_scroll: gpui::ScrollHandle,
    /// 字体弹层里的搜索词（空 = 不过滤；打开时清空）。
    font_filter: String,
    /// 弹层刚打开时要滚到第几行（当前选中的那个字体），滚过一次就清掉。
    font_pending_scroll: Option<usize>,
    /// 键盘选中了字体列表的第几行（含「默认」那一行）。
    ///
    /// `None` = 还没用方向键挑过：第一次按 ↑ / ↓ 先落在当前字体所在行，
    /// 再移一格 —— 这样「从当前用的那个开始往旁边试」才是连贯的。
    /// 搜索词一变（列表整批换掉）就清空，行号不能再沿用。
    font_cursor: Option<usize>,
    /// 设备下拉：`Some((哪一行, x, y))`，坐标同样是点击处的窗口坐标。
    picker: Option<(DevicePicker, f32, f32)>,
    /// 设备图标选择器：`Some((设备 id, x, y))` = 打开着，坐标是点击处的窗口坐标。
    ///
    /// 单独一个浮层而不是塞进 `picker`：那边列的是设备，这边列的是图标，
    /// 布局和行高都不一样。
    icon_picker: Option<(String, f32, f32)>,
    /// 设备列表自己的滚动位置。
    picker_scroll: gpui::ScrollHandle,
    /// 左侧导航的滚动位置。
    ///
    /// 窗口压矮（比如笔记本小屏、或者用户自己拽小）时 11 格放不下，
    /// 不滚动的话下面几格连同「关于」一起被切掉，看着像功能没了。
    nav_scroll: gpui::ScrollHandle,
    /// 滚动条的拖动状态：页面一根、字体列表一根，共用一个状态（同一时刻只拖一根）。
    scroll_drag: ScrollDragState,
    /// 正在编辑托盘提示的哪一份内容（正常 / 静音），以及文本和光标。
    tooltip_edit: Option<TooltipEditor>,
    /// 页脚可视化编辑器的拖拽 / 悬停 / 量到的矩形。
    ///
    /// 放在实体上而不是每次重画时新建：改一次配置整棵就重建，状态跟着重建
    /// 就等于「拖到一半东西没了」。
    footer_preview: crate::ui::footer_preview::FooterPreviewState,
    /// 「启动时设置应用音量」名单里某一行的就地编辑：(第几行, 已输入的字符)。
    app_edit: Option<(usize, String)>,
    /// 托盘菜单编辑器弹层是否打开。
    tray_menu_open: bool,
    /// 弹层自己的滚动位置。
    tray_menu_scroll: gpui::ScrollHandle,
    /// 预览列的滚动位置。
    ///
    /// 预览按真实像素画，数值比这一列宽时会横向溢出 —— 给它一根横条，
    /// 想看右半边（勾选点 / 箭头）能横向拖过去。
    tray_preview_scroll: gpui::ScrollHandle,
    /// 数值框（目前在用：弹层里的菜单宽度）的矩形，由 canvas 每帧写回。
    ///
    /// 弹层面板为了「点面板不算点空白」把按下事件 `stop_propagation` 收了，
    /// 冒泡相位那个「点别处提交」根本轮不到，只能在捕获相位判断「这一下是不是
    /// 还落在框里」—— 所以要它的矩形。
    number_edit_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 弹层里「菜单最大宽度」那根滑条的拖拽状态。
    ///
    /// 拖拽期间要记住是这一根在被拖（`VolumeSlider` 按元素令牌区分），
    /// 不然鼠标移出条外就不跟手了。
    menu_width_drag: crate::ui::SliderDragState,
    /// 正在拖的条目：`(所在子菜单, 下标)`，`None` 的那一半表示在右键根菜单里。
    tray_drag: Option<(Option<usize>, usize)>,
    /// 拖的是不是子菜单本身（子菜单只有一层，不能再塞进别的子菜单）。
    tray_drag_is_folder: bool,
    /// 拖动时当前悬停的落点（松手就搬到这里）。
    tray_drop: Option<TrayDrop>,
    /// 正在重命名的子菜单：(子菜单 id, 已输入的文字)。
    tray_rename: Option<(String, String)>,
    /// 正在改名的设备：(设备 id, 已输入的文字)。
    device_rename: Option<(String, String)>,
    /// 正在改名的显示器：(显示器 key, 已输入的文字)。
    ///
    /// 和音频设备同一套就地编辑（光标、点哪改哪、中文走输入法），只是存到
    /// `display_names` 而不是 `device_names`。
    display_rename: Option<(String, String)>,
    /// 设备改名时的光标（UTF-16 偏移，0..=长度）。
    ///
    /// 只有设备改名用它：点文字能把光标点到那一格，退格/Delete 也按它删，
    /// 其余几个就地输入框仍按「追加到末尾」处理。
    rename_cursor: usize,
    /// 设备改名输入区的矩形（由 canvas 每帧写回）：点击时按 x 反推光标落在第几个字。
    rename_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 上一次因「点别处」而落盘的时刻。
    ///
    /// 设备行本身是「点一下切成默认设备」，而点别处提交就发生在那一下的按下阶段。
    /// 刚提交完的这一下不该顺带把设备切走 —— 见 `device_row` 里的判断。
    rename_commit_at: Option<std::time::Instant>,
    /// 上一次点别处落盘的是哪一格（设备 id / 显示器 key）。
    ///
    /// 「点同一行的『改名』按钮」和「点别处」是同一个按下事件：捕获相位先把名字
    /// 存下去，按钮再看到一个干净的状态就会开一格空白的 —— 接着敲的字会把刚存
    /// 的名字整个替换掉。记着是谁刚存过，按钮这一下就别重开。
    rename_commit_key: Option<String>,
    /// Ctrl+Z 的撤销栈，所有就地输入框共用一份：(改之前的文字, 改之前的光标)。
    ///
    /// 同一时刻只会有一个输入框在编辑，所以一份就够；换了格子（见
    /// `text_undo_owner`）整栈清空 —— 否则会把上一格的内容退到这一格里。
    text_undo: Vec<(String, usize)>,
    /// 上面那份撤销栈属于哪一格（见 `undo_slot`）。
    text_undo_owner: Option<u8>,
    /// 就地编辑时输入法正在拼的那一段（UTF-16 下标，`None` = 没有在拼）。
    /// 设备改名和子菜单改名共用一份 —— 同一时刻只会有一个在编辑。
    text_marked: Option<std::ops::Range<usize>>,
    /// 正在就地编辑 OSD 文字：`(槽位, 缓冲)`，槽位 0 = 标题，1..=3 = 额外文字。
    osd_text_edit: Option<(u8, String)>,
    /// 「保持显示」是不是开着（设置页自己的状态，和按钮文案一致）。
    osd_pinned: bool,
    /// 「预览屏幕提示」正在预览哪一套模板（音量 / 媒体键 / 亮度）。
    ///
    /// 三套的尺寸、位置、内容都不一样，只弹音量那套的话，按媒体键和亮度键
    /// 时卡片长什么样、压在哪个角落，在设置页根本看不到。
    osd_preview: crate::config::OsdTemplate,
    /// 标题栏按下了但还没开始拖：真正的拖动等鼠标动起来再交给系统。
    ///
    /// **不能在按下的瞬间就 `start_window_move()`** —— 那会立刻进系统的标题栏拖动
    /// 模态环，环里会把双击的第二次按下吞掉，双击就永远收不到 `click_count == 2`。
    titlebar_armed: bool,
    /// 关窗通知的订阅：设置窗关掉时把「保持显示」钉住的提示条一起收走。
    window_closed: Option<gpui::Subscription>,
    /// 正在「拖到目标窗口上」拾取应用：记着往哪块名单里放，松手后落名单。
    block_pick: Option<BlockList>,
    /// 两颗拾取按钮各自的矩形（窗口内逻辑像素）：`(x, y, 宽, 高)`。
    ///
    /// 状态卡靠它判「拖回按钮上了没有」。判整个窗口不行 —— 设置窗常被挤在
    /// 目标窗口前面（拖到全屏浏览器 / 游戏上时就是这样），光标在整个窗口范围内
    /// 都可能还压在目标上。只有回到按钮这一小块，松手才是「取消」。
    ///
    /// **必须按名单分开存**：黑名单和「全屏例外」各有一颗，共用一格会被后布局
    /// 的那颗覆盖 —— 按黑名单那颗拖，量到的却是例外那颗的矩形（实测过）。
    block_pick_button: [Rc<std::cell::Cell<Option<(f32, f32, f32, f32)>>>; 2],
    /// 黑名单页「手动输入 exe 名」的草稿（`Some` = 框里有内容）。
    ///
    /// 点别处只是**收起键盘**，草稿留在这儿 —— 只有回车或「添加」才真往名单里写。
    block_name_edit: Option<String>,
    /// 输入框是不是拿着键盘（点进框里才吃键；失焦后草稿还在，续敲要先点回来）。
    block_name_focus: bool,
    /// 「全屏例外」那份名单的手输草稿 / 焦点（和上面那对完全平行）。
    block_exempt_edit: Option<String>,
    block_exempt_focus: bool,
    /// 黑名单页的一条临时提示：(文字, 序号)，序号用来让旧定时器失效。
    block_notice: Option<(String, u64)>,
    /// 关于页的临时提示（「群号已复制」）：(文字, 序号)，序号让旧定时器失效。
    about_notice: Option<(String, u64)>,
    /// 关于页里正在手输的那一格（代理地址 / 端口）：草稿 + 光标 + 选区。
    update_edit: Option<FieldEdit>,
    /// 那两个输入框的屏幕矩形（每帧由测量画布写回）：判断「这一下点在框里还是
    /// 点别处」—— 捕获相位比子控件先跑，只能靠事先量好的矩形。
    update_host_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    update_port_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 自选底色的取色器（`None` = 没打开）。
    color_wheel: Option<ColorWheel>,
    /// 每项颜色上一次调出来的自选色（点过预设色还能翻回来）。
    ///
    /// 只活在这一次设置窗里：它记的是「刚才在色轮里调成什么」，不是持久偏好，
    /// 没必要写进配置文件。
    color_memory: std::collections::HashMap<ColorTarget, String>,
    /// 捐赠浮层是不是开着（「关于」页那行按钮点开的收款码）。
    ///
    /// 只是界面状态，不落盘：关掉窗口再打开就该是收着的。
    donate_open: bool,
    /// 「关于」页顶上那个软件图标：点一下在两种底之间换（红底 / 米底）。
    ///
    /// 和捐赠浮层一样只是界面状态，不落盘 —— 默认红底，关掉窗口再开就回来了。
    about_logo_cream: bool,
    /// 图标这一次弹跳的幅度 / 时长，以及重放计数。
    ///
    /// gpui 的动画只在 `ElementId` 变化时从头播，所以把计数写进 id 里 ——
    /// 计数一动，id 就变，动画就从第一帧重新弹一遍。点击和光标移进来是
    /// 两种不同的手感（弹得大 / 弹得轻），所以幅度时长跟着一起记。
    about_logo_pulse: LogoPulse,
    /// 收款码解码后的图：解一次就留着，浮层重画不用反复解 PNG。
    donate_image: RefCell<Option<Arc<RenderImage>>>,
    /// 标题栏那个三横杠菜单是不是开着（恢复更改 / 恢复出厂设置都在里面）。
    restore_menu_open: bool,
    /// 当前生效的是哪一份副配置：内容跟主配置一模一样的那一份。
    ///
    /// 启用 / 设为主配置之后要能一眼看出「现在用的是这份」，所以不留记号，
    /// 直接在列表里比内容 —— 重启、手动改文件都不会让标注变假。
    profile_active: RefCell<Option<PathBuf>>,
    /// 「上一次的主配置」快照（根目录的 `config.backup.json`），存在且跟当前不同才有值。
    ///
    /// 主配置那行的「启用」就靠它切回去 —— 启用副配置会把 `config.json` 整份盖掉，
    /// 不留这一份就再也回不来了。
    profile_main_backup: RefCell<Option<PathBuf>>,
    /// 配置页的列表缓存。
    ///
    /// 不在每帧里读目录（那是 IO）：进这一页、以及增删改导入之后自己刷一次。
    profiles: RefCell<Vec<crate::profiles::Profile>>,
    /// 正在改名的档：(文件, 输入缓冲)。
    profile_rename: Option<(PathBuf, String)>,
    /// 新建配置时的名字输入。
    profile_new: Option<String>,
    /// 等确认「删除」的那一档（文件删了可找不回来，所以先弹框问一句）。
    profile_pending_delete: Option<PathBuf>,
    /// 等确认「和主配置互换」的那一档。
    ///
    /// 互换会改写两个文件（主配置 + 那一份），不是随手能撤回来的动作，
    /// 所以点「设为主配置」先弹一句问，确认了才动。
    profile_swap: Option<PathBuf>,
    /// 「副本」弹窗：(来源文件，`None` = 当前主配置) + 新名字的输入缓冲。
    ///
    /// 复制会在 `Configs/` 里新增一个文件，弹窗里顺手把名字改掉比先复制再改名
    /// 少一步；名字默认是「X 副本」。
    profile_copy: Option<(Option<PathBuf>, String)>,
    /// 配置档名字输入框的光标、选区另一头、以及「这一下左键是按在框里」。
    ///
    /// 三处输入框（新建 / 改名 / 副本弹窗）**同时只有一处在编辑**，所以共用一份：
    /// 进编辑时按当前文字重设，切到别的框时自然失效。下标按 UTF-16（和输入法同一套单位）。
    profile_caret: usize,
    profile_anchor: Option<usize>,
    profile_caret_drag: bool,
    /// 正在拖的副配置（列表下标）与落点（0..=行数）。
    ///
    /// 只有副配置能拖：主配置永远钉在列表最上面，它的位置没有意义。
    profile_drag: Option<usize>,
    profile_drop: Option<usize>,
    /// 配置页的临时提示（成功 / 失败），2.6 秒后自己消失。
    profile_notice: Option<(String, u64)>,
    /// 提示的序号：连着操作几次时，只有最后那条到点才把自己清掉。
    profile_notice_seq: u64,
    /// 「有未保存的更改，关掉就没了」那个确认框是不是开着。
    ///
    /// 设置页是草稿模式：改了只在内存里，按「应用 / 保存」才落盘。
    /// 所以点 × 时得先问一句，不然用户以为改好了、关掉才发现全丢了。
    confirm_close: bool,
    /// 正在播「关窗淡出」：起点时刻，`None` = 没在关。
    ///
    /// 点确定 / 取消 / × 之后要先把整扇窗淡到全透明再摘掉，否则窗口一帧内
    /// 消失，看着像闪退。淡出期间再点按钮一律早退，别把保存 / 丢弃走第二遍。
    closing_at: Option<std::time::Instant>,
    /// 托盘图标样式的预览图：key 是「样式 + 颜色 + 数字外观」，命中就复用同一张位图。
    ///
    /// 预览是每帧都要交给 gpui 画的，重建一次就是一次光栅化（数字图标还要量字形），
    /// 不缓存的话拖动这一页会明显掉帧。
    tray_preview: RefCell<std::collections::HashMap<String, Option<Arc<RenderImage>>>>,
    /// 律动预览的四个状态机（下标 = `TrayMotion::index`）。
    ///
    /// 每帧推进一次、画一张 16px 的图 —— 用户要的是「真的会动」，
    /// 静态排一行只能看出形状，看不出节奏。
    tray_motion_state: RefCell<Vec<crate::motion::Motion>>,
    /// 律动预览的时间起点：鼓点节奏按它算（不给 `Instant::now() - Duration`）。
    tray_motion_started: Cell<Option<std::time::Instant>>,
    /// 触发页那块屏幕画布的实际矩形（窗口坐标），拖动时要拿它换算 0..1。
    zone_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// 正在画布上拖什么。
    zone_drag: Option<ZoneDrag>,
    /// 区域模式里当前选中的是第几块（画布给描边、下面那几行跟着高亮）。
    zone_selected: usize,
    /// 屏幕宽高比（宽 / 高），画布按它出屏幕框；打开设置窗时量一次。
    zone_aspect: f32,
    /// 每台屏的名字（画布上「哪一块屏」的胶囊用），打开设置窗时量一次。
    zone_screens: Vec<String>,
}

/// 触发页画布上正在拖的东西。
#[derive(Clone, Copy, PartialEq, Debug)]
enum ZoneDrag {
    /// 在边上按下了，还没决定是「点一下切换」还是「拖着改厚度」。
    ///
    /// `at` 是按下时的 0..1 位置：移动不足 3px 就当点击，超过才算拖动 ——
    /// 不这么分，点一下切换边的时候总会顺手把厚度改掉一点点。
    PressEdge { edge: u8, at: (f32, f32) },
    /// 边缘模式：拖某条边的内缘改厚度（0 上 / 1 下 / 2 左 / 3 右）。
    Thickness(u8),
    /// 区域模式：整块拖着走。
    Move {
        /// 拖的是第几块（区域可以有好几块）。
        index: usize,
        /// 按下时的窗口坐标（用上一次拖动位置算增量要稳一些，见 `zone_drag_to`）。
        start: (f32, f32),
        /// 按下时的矩形 `(x, y, w, h)`（归一化）。
        orig: (f32, f32, f32, f32),
    },
    /// 区域模式：拖角改大小（0 左上 / 1 右上 / 2 左下 / 3 右下）。
    Resize {
        index: usize,
        start: (f32, f32),
        orig: (f32, f32, f32, f32),
        corner: u8,
    },
}

/// 只干一件事的包装元素：把子元素原样画出来，顺便在 paint 阶段往窗口上挂
/// 移动 / 抬起监听。
///
/// 为什么非得包一层：`Window::on_mouse_event` 只接受**绘制期间**追加的监听，
/// 而画布是普通 `div` 拼出来的（render 阶段），在那儿挂会一帧一帧地叠加。
struct ZoneDragSurface {
    id: ElementId,
    child: AnyElement,
    /// (指针位置, 左键还按着没有)
    on_move: Rc<dyn Fn(gpui::Point<Pixels>, bool, &mut App)>,
    on_up: Rc<dyn Fn(&mut Window, &mut App)>,
}

impl IntoElement for ZoneDragSurface {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for ZoneDragSurface {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        _inspector: Option<&gpui::InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // 窗口级监听：光标在画布外也照样送进来（gpui 只把元素级事件派给
        // 光标底下那个元素，这才是「拖出去就僵住」的根子）。
        let on_move = self.on_move.clone();
        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _window, cx| {
            if phase != gpui::DispatchPhase::Bubble {
                return;
            }
            on_move(
                event.position,
                event.pressed_button == Some(MouseButton::Left),
                cx,
            );
        });
        let on_up = self.on_up.clone();
        window.on_mouse_event(move |_: &gpui::MouseUpEvent, phase, window, cx| {
            if phase != gpui::DispatchPhase::Bubble {
                return;
            }
            on_up(window, cx);
        });

        self.child.paint(window, cx);
    }
}

/// 往黑名单里加一条的结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BlockAdd {
    /// 加进去了。
    Added,
    /// 名单里已经有这一条（同类型 + 同路径）。
    Duplicate,
    /// 看不出来是什么程序（空串之类）。
    Invalid,
}

/// 黑名单页里两块名单：让路名单 / 全屏例外名单。
///
/// 两块的行、输入框、文件选择、移除按钮长得一模一样，只差往哪个 `Vec` 里写，
/// 所以都走同一套函数，靠这个枚举分派 —— 免得两份实现各自长歪。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum BlockList {
    /// 前台是它们就让路。
    Block,
    /// 全屏时也不让路（「全屏状态禁用」的例外）。
    Exempt,
}

/// 拖动条目的落点：插到某个容器（根菜单 / 第 i 个子菜单）的第 `index` 个位置。
///
/// 只区分「插在哪一格之间」，不放回哪个容器 —— 拖到根菜单某一行上就是回根菜单，
/// 拖进子菜单卡片里就是进子菜单，同一个模型就够用。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TrayDrop {
    Insert {
        /// `None` = 右键根菜单，`Some(i)` = 第 i 个子菜单。
        folder: Option<usize>,
        /// 插入位置（`len` 表示末尾）。
        index: usize,
    },
}

/// 设备下拉：选项来自运行时设备列表，铺成一排标签会把整页撑得很长。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DevicePicker {
    /// 启动时切到的那台默认设备。
    StartupDefault,
    /// 最大音量限制绑定的设备。
    BoundDevice,
    /// 手动往「启动时套用设备开关名单」里加一台设备。
    AddDeviceState,
    /// 手动往「启动时设置应用音量」的名单里加一个应用。
    AddAppVolume,
}

/// 托盘提示的编辑目标：正常状态 / 静音状态，各有一份模板。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TooltipTarget {
    Normal,
    Muted,
}

/// 多行模板编辑器的状态。
///
/// 这里没有用系统输入框：本项目整套界面是自绘的，文本框也照同一套做法自己维护
/// 「行 + 光标」。行列都按**字符**算（不是字节），中文才不会切到半个字。
struct TooltipEditor {
    target: TooltipTarget,
    lines: Vec<String>,
    row: usize,
    /// 光标在这一行的第几个字符之后（0..=该行字符数）。
    col: usize,
    /// 选区的另一头（按下 / Shift+方向键定下的锚点）。和 `(row, col)` 不同时
    /// 就是有选区；松手后也不清 —— 用户还要接着删 / 输入替换。
    anchor: Option<(usize, usize)>,
    /// 这次左键是不是在编辑区里按下的。
    ///
    /// 光看「按键压着」不够：从别处开始拖（拖滚动条、拖窗口）路过编辑区时，
    /// 左键同样压着，选区会被一路带跑 —— 那正是「有时不太正常」的来源。
    drag: bool,
    /// Ctrl+Z 的撤销栈：每次改字前压一份「全部行 + 光标」。
    history: Vec<(Vec<String>, usize, usize)>,
}

impl TooltipEditor {
    fn new(target: TooltipTarget, lines: Vec<String>) -> Self {
        let mut lines = lines;
        if lines.is_empty() {
            lines.push(String::new());
        }
        let row = lines.len() - 1;
        let col = lines[row].chars().count();
        Self {
            target,
            lines,
            row,
            col,
            anchor: None,
            drag: false,
            history: Vec::new(),
        }
    }

    /// 改字之前记一步（内容没变就不重复压）。
    fn snapshot(&mut self) {
        let snap = (self.lines.clone(), self.row, self.col);
        if self.history.last() == Some(&snap) {
            return;
        }
        if self.history.len() >= 100 {
            self.history.remove(0);
        }
        self.history.push(snap);
    }

    /// Ctrl+Z：退回上一步（行、光标、选区一起还原）。
    fn undo(&mut self) -> bool {
        let Some((lines, row, col)) = self.history.pop() else {
            return false;
        };
        self.lines = lines;
        self.anchor = None;
        self.drag = false;
        let last = self.lines.len().saturating_sub(1);
        self.row = row.min(last);
        self.col = col.min(self.lines[self.row].chars().count());
        true
    }

    fn current(&self) -> &str {
        self.lines
            .get(self.row)
            .map(|line| line.as_str())
            .unwrap_or("")
    }

    /// 把光标挪到某个位置（越界就夹到最近的有效位置）。
    fn set_caret(&mut self, row: usize, col: usize) {
        self.row = row.min(self.lines.len().saturating_sub(1));
        self.col = col.min(self.current().chars().count());
    }

    /// 按下鼠标：光标落到这里，并把它当成选区锚点。
    ///
    /// `extend` 是 Shift+点击：锚点不动，只把另一头拖过去，接着扩选区。
    fn begin_selection(&mut self, row: usize, col: usize, extend: bool) {
        let anchor = if extend {
            self.anchor.or(Some((self.row, self.col)))
        } else {
            None
        };
        self.set_caret(row, col);
        self.anchor = anchor.or(Some((self.row, self.col)));
        // 从这一刻起，鼠标移动就是在拖选区。
        self.drag = true;
    }

    /// 按住左键拖过某个位置：只挪光标那一头。
    fn drag_to(&mut self, row: usize, col: usize) {
        self.set_caret(row, col);
    }

    /// 规范化的选区（前 → 后）；没有选中东西时返回 `None`。
    fn selection(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.anchor?;
        let caret = (self.row, self.col);
        let (start, end) = if anchor <= caret {
            (anchor, caret)
        } else {
            (caret, anchor)
        };
        if start == end {
            None
        } else {
            Some((start, end))
        }
    }

    /// 有选区时按方向键：先收成一个点（`to_end` 决定收到哪一头）。
    /// 返回 true 表示这次按键只是把选区收掉了，光标别再动。
    fn collapse_selection(&mut self, to_end: bool) -> bool {
        let Some((start, end)) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let (row, col) = if to_end { end } else { start };
        self.set_caret(row, col);
        self.anchor = None;
        true
    }

    /// Shift+方向键：没锚点就以当前光标为锚点，然后照常挪光标。
    fn extend_selection(&mut self) {
        if self.anchor.is_none() {
            self.anchor = Some((self.row, self.col));
        }
    }

    /// 删掉选区并把光标落到选区起点；返回删没删东西。
    fn delete_selection(&mut self) -> bool {
        let Some(((start_row, start_col), (end_row, end_col))) = self.selection() else {
            self.anchor = None;
            return false;
        };
        let head: String = self.lines[start_row].chars().take(start_col).collect();
        let tail: String = self.lines[end_row].chars().skip(end_col).collect();
        let merged = format!("{head}{tail}");
        self.lines
            .splice(start_row..=end_row, std::iter::once(merged));
        self.set_caret(start_row, start_col);
        self.anchor = None;
        true
    }

    /// 选区里的文字（Ctrl+C 用）。
    fn selected_text(&self) -> String {
        let Some(((start_row, start_col), (end_row, end_col))) = self.selection() else {
            return String::new();
        };
        if start_row == end_row {
            return self.lines[start_row]
                .chars()
                .skip(start_col)
                .take(end_col - start_col)
                .collect();
        }
        let mut parts: Vec<String> = Vec::new();
        parts.push(self.lines[start_row].chars().skip(start_col).collect());
        for row in start_row + 1..end_row {
            parts.push(self.lines[row].clone());
        }
        parts.push(self.lines[end_row].chars().take(end_col).collect());
        parts.join("\n")
    }

    /// 全选（Ctrl+A）。
    fn select_all(&mut self) {
        self.anchor = Some((0, 0));
        let last = self.lines.len().saturating_sub(1);
        self.set_caret(last, self.lines[last].chars().count());
    }

    /// 在当前光标处插入一段文字（变量、粘贴的内容）。
    fn insert(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        // 有选区：输入先顶替掉选中的内容。
        self.delete_selection();
        let line = self.lines.get(self.row).cloned().unwrap_or_default();
        let chars: Vec<char> = line.chars().collect();
        let col = self.col.min(chars.len());
        let before: String = chars[..col].iter().collect();
        let after: String = chars[col..].iter().collect();
        let room = MAX_TOOLTIP_LINE_CHARS.saturating_sub(chars.len());
        if room == 0 {
            return;
        }
        let mut inserted = String::new();
        for ch in text.chars().filter(|ch| !ch.is_control()) {
            if inserted.chars().count() >= room {
                break;
            }
            inserted.push(ch);
        }
        let merged = format!("{before}{inserted}{after}");
        self.col = col + inserted.chars().count();
        if let Some(slot) = self.lines.get_mut(self.row) {
            *slot = merged;
        }
    }

    fn insert_char(&mut self, ch: char) {
        if ch.is_control() {
            return;
        }
        let mut buffer = [0u8; 4];
        self.insert(ch.encode_utf8(&mut buffer));
    }

    /// 粘贴：换行拆成多行，超长由 `insert` / `split_line` 各自夹住。
    fn paste(&mut self, text: &str) {
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        for (index, part) in normalized.split('\n').enumerate() {
            if index > 0 {
                self.split_line();
            }
            self.insert(part);
        }
    }

    /// 回车：在光标处拆行（到上限就不再拆，免得按下去没反应还错乱）。
    fn split_line(&mut self) {
        // 有选区就先把选中的删掉，再在删除处拆行。
        self.delete_selection();
        if self.lines.len() >= MAX_TOOLTIP_LINES {
            return;
        }
        let line = self.lines.get(self.row).cloned().unwrap_or_default();
        let chars: Vec<char> = line.chars().collect();
        let col = self.col.min(chars.len());
        let head: String = chars[..col].iter().collect();
        let tail: String = chars[col..].iter().collect();
        self.lines[self.row] = head;
        self.lines.insert(self.row + 1, tail);
        self.row += 1;
        self.col = 0;
    }

    /// 退格：行首时把这一行接回上一行尾部。
    fn backspace(&mut self) {
        // 有选区：一次删掉整块，别再往左啃一格。
        if self.delete_selection() {
            return;
        }
        let line = self.lines.get(self.row).cloned().unwrap_or_default();
        let chars: Vec<char> = line.chars().collect();
        if self.col > 0 {
            let col = self.col.min(chars.len());
            let mut merged: String = chars[..col - 1].iter().collect();
            merged.extend(chars[col..].iter());
            self.lines[self.row] = merged;
            self.col = col - 1;
            return;
        }
        if self.row == 0 {
            return;
        }
        let previous_len = self.lines[self.row - 1].chars().count();
        let tail = self.lines.remove(self.row);
        self.row -= 1;
        self.lines[self.row].push_str(&tail);
        self.col = previous_len;
    }

    /// Delete：行尾时把下一行接上来。
    fn delete_forward(&mut self) {
        if self.delete_selection() {
            return;
        }
        let line = self.lines.get(self.row).cloned().unwrap_or_default();
        let chars: Vec<char> = line.chars().collect();
        if self.col < chars.len() {
            let col = self.col;
            let mut merged: String = chars[..col].iter().collect();
            merged.extend(chars[col + 1..].iter());
            self.lines[self.row] = merged;
            return;
        }
        if self.row + 1 >= self.lines.len() {
            return;
        }
        let tail = self.lines.remove(self.row + 1);
        self.lines[self.row].push_str(&tail);
    }

    fn move_up(&mut self) {
        if self.row == 0 {
            return;
        }
        self.row -= 1;
        self.clamp_col();
    }

    fn move_down(&mut self) {
        if self.row + 1 >= self.lines.len() {
            return;
        }
        self.row += 1;
        self.clamp_col();
    }

    /// 左移一格，行首时退到上一行末尾。
    fn move_left(&mut self) {
        if self.col > 0 {
            self.col -= 1;
        } else if self.row > 0 {
            self.row -= 1;
            self.col = self.current().chars().count();
        }
    }

    /// 右移一格，行尾时进到下一行行首。
    fn move_right(&mut self) {
        let len = self.current().chars().count();
        if self.col < len {
            self.col += 1;
        } else if self.row + 1 < self.lines.len() {
            self.row += 1;
            self.col = 0;
        }
    }

    fn clamp_col(&mut self) {
        self.col = self.col.min(self.current().chars().count());
    }

    /// 提交前收拾一下：去掉末尾的空行（中间的空行渲染时也会被丢掉，
    /// 但留着一串空行会让下次进来光标停在看不见的地方）。
    fn trimmed(&self) -> Vec<String> {
        let mut lines = self.lines.clone();
        while lines.len() > 1 && lines.last().map(|line| line.trim().is_empty()) == Some(true) {
            lines.pop();
        }
        lines
    }
}

/// 某个状态下要编辑的行（配置里没写过就用当前语言的默认内容）。
fn tooltip_lines_for(config: &Config, target: TooltipTarget, lang: Lang) -> Vec<String> {
    let stored = match target {
        TooltipTarget::Normal => &config.tooltip.lines,
        TooltipTarget::Muted => &config.tooltip.muted_lines,
    };
    if !stored.is_empty() {
        return stored.clone();
    }
    default_tooltip_lines(lang, target)
}

/// 默认模板：第一行读数（静音那份显示状态词）、第二行当前播放设备。
///
/// 和自定义关闭时的内置内容对齐（`tray::default_template`），只是静音那份
/// 换成状态词 —— 独立的一套内容，更像「另一种状态」。
fn default_tooltip_lines(_lang: Lang, target: TooltipTarget) -> Vec<String> {
    let template = crate::tray::default_template();
    match target {
        TooltipTarget::Normal => template.iter().map(|line| line.to_string()).collect(),
        TooltipTarget::Muted => vec!["{name} {state}".to_string(), template[1].to_string()],
    }
}

/// 拖动中把光标那一头挪到 (row, col)。
///
/// 只认「在编辑区里按下左键」的那次拖动：
/// - 右键 / 中键拖着经过编辑区，不许改选区；
/// - 从别处（滚动条、窗口边框）拖过来时左键也压着，同样不许改 ——
///   以前就是靠「左键压着」判断，才会出现鼠标滑过就把选区带跑的怪现象；
/// - 松手事件万一来不及收到，下一次移动看到左键已经不压着就自动收尾。
/// 鼠标按住拖过某个字符命中区：只挪光标那一头，锚点留在按下时那一格。
fn drag_update_caret(
    this: &mut Settings,
    field: UpdateField,
    to: usize,
    event: &gpui::MouseMoveEvent,
    cx: &mut Context<Settings>,
) {
    let Some(edit) = this.update_edit.as_mut() else {
        return;
    };
    if edit.field != field {
        return;
    }
    if !matches!(event.pressed_button, Some(gpui::MouseButton::Left)) {
        edit.drag = false;
        return;
    }
    if !edit.drag {
        return;
    }
    // 命中区互相挨着，先到的那层说了算，别让外层把端点拉回去。
    cx.stop_propagation();
    if edit.caret == to.min(edit.len()) {
        return;
    }
    edit.move_to(to, true);
    cx.notify();
}

fn drag_caret(
    this: &mut Settings,
    target: TooltipTarget,
    row: usize,
    col: usize,
    event: &gpui::MouseMoveEvent,
    window: &mut Window,
    cx: &mut Context<Settings>,
) {
    let Some(editor) = this.tooltip_edit.as_mut() else {
        return;
    };
    if editor.target != target {
        return;
    }
    if !matches!(event.pressed_button, Some(gpui::MouseButton::Left)) {
        editor.drag = false;
        return;
    }
    if !editor.drag {
        return;
    }
    // 命中区有重叠时（字块嵌在行里），先到的那层说了算，别让外层把端点拉回去。
    cx.stop_propagation();
    if (editor.row, editor.col) == (row, col) {
        return;
    }
    editor.drag_to(row, col);
    refresh_ui(window, cx);
}

/// 预览用的设备：优先当前默认设备，没有设备时编一台像样的出来，
/// 免得设置页在没插耳机 / 无音频设备时看不见预览效果。
fn preview_device(snapshot: &Snapshot, lang: Lang) -> DeviceInfo {
    snapshot
        .devices
        .iter()
        .find(|device| device.is_default)
        .or_else(|| snapshot.devices.first())
        .cloned()
        .unwrap_or_else(|| DeviceInfo {
            id: String::new(),
            name: lang.pick("扬声器", "Speakers").to_string(),
            description: String::new(),
            is_default: true,
            enabled: true,
            // 62% 是个能同时看出百分比和 dB 的中间值。
            volume: 0.62,
            muted: false,
            peak: 0.0,
            kind: crate::audio::DeviceKind::Speakers,
        })
}

/// OSD 预览里的示例内容：用固定的 42%，和实际音量无关，
/// 免得一调音量预览就跟着跳。
///
/// 内容照着**这套模板平时那一次操作**来：音量 / 媒体键 / 亮度各是什么字、有没有条，
/// 都和真机上一致（`function` 只影响这里的样例，不影响配置）。
fn preview_osd_state(lang: Lang, cfg: &OsdConfig, function: OsdFunction) -> OsdState {
    let mut state = OsdState {
        function,
        target: OsdTarget::Device,
        icon: cfg.icon_style().icon,
        title: String::new(),
        subtitle: String::new(),
        // 示例直接用最长的那一档：100% 能放下，42% 自然也没问题。
        percent: String::new(),
        db: String::new(),
        fraction: 0.42,
        show_bar: true,
        muted: false,
        playing: None,
    };
    match function {
        // 亮度只有百分比、没有分贝，图标固定是太阳。
        OsdFunction::Brightness => {
            state.icon = "sun";
            state.title = lang.pick("亮度", "Brightness").to_string();
            state.percent = cfg.percent_display("100%");
        }
        // 媒体键只报动作，不画条也不报读数。
        f if f.is_media() => {
            state.icon = "play";
            state.title = f.label(lang).to_string();
            state.fraction = 0.0;
            state.show_bar = false;
        }
        _ => {
            state.title = lang.pick("音量", "Volume").to_string();
            state.percent = cfg.percent_display("100%");
            state.db = "-12.0 dB".to_string();
        }
    }
    // 用户填了标题就盖掉自动内容，和真实提示条一致。
    if !cfg.title_text.trim().is_empty() {
        state.title = cfg.title_text.clone();
    }
    state
}

/// 预览下面那行小字：这是哪一套模板。
fn template_label(template: crate::config::OsdTemplate, lang: Lang) -> &'static str {
    match template {
        crate::config::OsdTemplate::Volume => lang.pick("音量", "Volume"),
        crate::config::OsdTemplate::Media => lang.pick("媒体键", "Media keys"),
        crate::config::OsdTemplate::Brightness => lang.pick("亮度", "Brightness"),
    }
}

/// 托盘数字某一档位数的某一项外观（PS 字符面板那四件套）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
enum TrayDigitMetric {
    /// 字号（点，0 = 自动）。
    SizePt,
    /// 水平缩放（%）。
    Width,
    /// 垂直缩放（%）。
    Height,
    /// 字距（1/1000 em，可为负）。
    Tracking,
}

/// 设置页里可以手动输入的数值字段。
///
/// 这些都是 uint 小数字（音量步进、托盘数字字号），没有自由文本输入控件
/// 也能做：点一下数字框就进入「打字」状态，按键由 `handle_edit_key` 接手。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
enum NumberField {
    /// 快捷键音量步进（百分比 / dB）。
    HotkeyStep,
    /// 百分比滚轮步进（线性刻度）。
    WheelStep,
    /// 对数滚轮步进，**单位 dB，内部按十分之一 dB 存**（`value = dB × 10`）。
    LogWheelStep,
    /// 托盘数字：第 `digits` 档（1 / 2 / 3 位）的某一项外观。
    TrayDigit(u8, TrayDigitMetric),
    /// 数字底色块：色块边长占画布的百分比（不影响数字）。
    TrayNumberBgSize,
    /// 数字底色块：圆角占半边长的百分比。
    TrayNumberBgRound,
    /// 数字在图标里左右微调（16px 画布上的像素，负 = 左）。
    TrayDigitOffsetX,
    /// 数字在图标里上下微调（正 = 下）。
    TrayDigitOffsetY,
    /// 启动时设置的主音量（百分比）。
    StartupVolume,
    /// 设备最大音量上限（百分比）。
    VolumeCap,
    /// 快捷键步进，**单位 dB**（和 `HotkeyStep` 是同一个字段，只换显示单位）。
    HotkeyStepDb,
    /// 当前应用的快捷键音量步进（百分比）。
    AppHotkeyStep,
    /// 当前应用的快捷键音量步进（dB，和 `AppHotkeyStep` 同一个字段）。
    AppHotkeyStepDb,
    /// 显示器亮度一次 +/− 的步进（百分点）。
    BrightnessStep,
    /// 亮度滚轮步进（一格滚轮走多少个百分点）。
    BrightnessScrollStep,
    /// 亮度面板宽度（逻辑像素，0 = 跟随音量面板）。
    BrightnessWidth,
    /// 亮度面板竖向高度（逻辑像素，0 = 跟随音频面板）。
    BrightnessVerticalHeight,
    /// 音量面板宽度（逻辑像素）。
    FlyoutWidth,
    /// 页脚图标的边长（逻辑像素）。
    FooterIconSize,
    /// 音量面板竖向高度（逻辑像素，0 = 自动按内容算）。
    FlyoutVerticalHeight,
    /// 面板里音量条的粗细（逻辑像素）。
    PanelBarThickness,
    /// 面板里音量条的圆角（半高的百分比，100 = 全圆头）。
    PanelBarRound,
    /// OSD 卡片宽度（逻辑像素）。
    OsdWidth,
    /// OSD 卡片高度（逻辑像素）。
    OsdHeight,
    /// OSD 圆角（逻辑像素）。
    OsdCorner,
    /// OSD 不透明度（百分比）。
    OsdOpacity,
    /// OSD 停留时长（毫秒）。
    OsdHold,
    /// OSD 里某个元素自己的尺寸（图标边长 / 字号 / 音量条厚度，逻辑像素）。
    OsdSize(OsdPart),
    /// 面板里设备名的字号（逻辑像素）。
    DeviceNameSize,
    /// 音量面板的字号（逻辑像素，内部按十分之一像素存：`value = px × 10`）。
    PanelFontSize,
    /// 音量面板的字间距（逻辑像素，内部按十分之一存；**唯一允许负数的字段**）。
    PanelLetterSpacing,
    /// 音量面板的行高（逻辑像素，0 = 跟着字号自动算）。
    PanelLineHeight,
    /// 音量面板顶部「播放设备」那一块的高度（逻辑像素，0 = 默认 92）。
    DeviceRowHeight,
    /// 面板弹出动画时长（毫秒）。
    PopupAnimation,
    /// 设置窗的字号（逻辑像素，内部按十分之一像素存：`value = px × 10`）。
    UiFontSize,
    /// 界面不透明度（百分比）。
    UiOpacity,
    /// 界面对比度（百分比，100 = 主题原样）。
    UiContrast,
    /// 托盘右键菜单（自绘）的最大宽度（逻辑像素）。
    TrayMenuWidth,
    /// 动态图标的灵敏度（百分比）。
    TrayMotionGain,
    /// 按住连发的间隔（毫秒）。
    HotkeyRepeatInterval,
    /// 按住多久才开始连发（毫秒，0 = 不等）。
    HotkeyRepeatDelay,
    /// 屏幕页那一套的连发间隔（毫秒）。和 `HotkeyRepeatInterval` 是两个字段：
    /// 两个页签的设置互不共用。
    ScreenRepeatInterval,
    /// 屏幕页那一套的连发延迟（毫秒）。
    ScreenRepeatDelay,
    /// 「指定显示器」那组亮度快捷键调第几台（1 起）。
    BrightnessHotkeyMonitor,
    /// 亮度快捷键自己的步进（百分点，0 = 跟面板的「亮度步进」）。
    BrightnessHotkeyStep,
    /// 响度均衡：最大放大级别（百分比，1–100）。
    LoudnessLevel,
    /// 响度均衡：音量变化级别（1–10）。
    LoudnessSmooth,
    /// 音量音效自己的响度（百分比）。
    VolumeSound,
    /// 滚轮热区：感应带厚度（逻辑像素）。
    ZoneThickness,
    /// 滚轮热区：一格滚轮走多少个百分点。
    ZoneStep,
    /// 滚轮热区调亮度时，一格走多少个百分点（就是亮度页那个「滚轮步进」）。
    BrightnessWheelStep,
    /// 面板自定义位置：横向百分比。
    PanelXPercent,
    /// 面板自定义位置：纵向百分比。
    PanelYPercent,
}

/// 设置页里那几格 OSD 数值（尺寸 / 圆角 / 元素大小 / 文字）对准的一直是**音量模板**：
/// 页面上那块预览就是按音量模板画的。编辑器停在媒体键或亮度模板时不能跟着它走，
/// 否则「看着是音量卡，改的是另一张」。要调另外两套，用编辑器的参数栏。
fn with_volume_osd<R>(
    config: &mut crate::config::Config,
    edit: impl FnOnce(&mut crate::config::OsdConfig) -> R,
) -> R {
    let saved = config.osd.template();
    if saved != crate::config::OsdTemplate::Volume {
        config.osd.set_template(crate::config::OsdTemplate::Volume);
    }
    let out = edit(&mut config.osd);
    if saved != crate::config::OsdTemplate::Volume {
        config.osd.set_template(saved);
    }
    out
}

impl NumberField {
    /// 数字框里显示的值（有符号：面板字间距能填负数）。
    ///
    /// 面板那三个「字体字号」字段和其他字段的单位不一样，单独在这儿换算：
    /// 字号 / 字间距内部按**十分之一像素**存（好让 +/− 走 0.5px），
    /// 行高就是整数像素。其余字段全是像素 / 百分比 / 毫秒，恒为非负。
    fn value(self, config: &Config) -> i32 {
        match self {
            Self::PanelFontSize => (config.panel_font_size * 10.0).round() as i32,
            Self::UiFontSize => (config.ui_font_size * 10.0).round() as i32,
            Self::PanelLetterSpacing => (config.panel_letter_spacing * 10.0).round() as i32,
            Self::PanelLineHeight => config.panel_line_height.round() as i32,
            Self::TrayDigit(digits, metric) => {
                let metrics = tray_digit_metrics(config, digits);
                match metric {
                    TrayDigitMetric::SizePt => metrics.size_pt as i32,
                    TrayDigitMetric::Width => metrics.width as i32,
                    TrayDigitMetric::Height => metrics.height as i32,
                    TrayDigitMetric::Tracking => metrics.tracking,
                }
            }
            // 位移能填负数（往左 / 往上），同样走有符号这一层。
            Self::TrayDigitOffsetX => config.tray_digit_offset_x,
            Self::TrayDigitOffsetY => config.tray_digit_offset_y,
            _ => self.value_nonneg(config) as i32,
        }
    }

    /// 非负字段的原值。
    fn value_nonneg(self, config: &Config) -> u32 {
        match self {
            // 面板那三个字段在上面的有符号版本里就截住了，走不到这儿。
            Self::PanelFontSize | Self::PanelLetterSpacing | Self::PanelLineHeight => {
                unreachable!("面板字体字段走有符号的那一层")
            }
            // 界面字号也按十分之一存（0.5px 一档），同样走上面的那一层。
            Self::UiFontSize => unreachable!("界面字号走有符号的那一层"),
            // 托盘数字四件套也走有符号的那一层（字距能填负数）。
            Self::TrayDigit(..) => unreachable!("托盘数字字段走有符号的那一层"),
            // 位移同理。
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                unreachable!("数字位移走有符号的那一层")
            }
            Self::HotkeyStep => config.hotkey_volume_step,
            Self::WheelStep => config.scroll_wheel_step,
            // 十分之一 dB：0.1 dB 是读数（一位小数）能表达的最小变化。
            Self::LogWheelStep => (config.log_scroll_wheel_step * 10.0).round().max(0.0) as u32,
            Self::StartupVolume => config.startup.master_volume,
            Self::VolumeCap => config.volume_cap.percent,
            Self::HotkeyStepDb => config.hotkey_volume_step,
            Self::AppHotkeyStep | Self::AppHotkeyStepDb => config.hotkey_app_volume_step,
            Self::BrightnessStep => config.brightness.step,
            Self::BrightnessScrollStep => config.brightness.scroll_step,
            // 0 = 用默认的 92；填了就被夹到上限以内。
            Self::DeviceRowHeight => config.panel_device_height.round().max(0.0) as u32,
            Self::BrightnessWidth => config.brightness.width,
            Self::BrightnessVerticalHeight => config.brightness.vertical_height,
            Self::FlyoutWidth => config.flyout_width,
            Self::FooterIconSize => config.footer.icon_size,
            Self::FlyoutVerticalHeight => config.vertical_height,
            Self::PanelBarThickness => config.panel_bar_thickness,
            Self::PanelBarRound => config.panel_bar_round,
            Self::OsdWidth => config.osd.width,
            Self::OsdHeight => config.osd.height,
            Self::OsdCorner => config.osd.corner,
            Self::OsdOpacity => config.osd.opacity,
            Self::OsdHold => config.osd.hold_ms,
            Self::OsdSize(part) => config.osd.part(part).size,
            Self::DeviceNameSize => config.device_name_size,
            Self::PopupAnimation => config.popup_animation_ms,
            Self::UiOpacity => config.ui_opacity,
            Self::UiContrast => config.ui_contrast,
            Self::TrayMenuWidth => config.tray_menu_max_width,
            Self::TrayMotionGain => config.tray_motion_gain,
            Self::TrayNumberBgSize => config.tray_number_background.size,
            Self::TrayNumberBgRound => config.tray_number_background.round,
            Self::HotkeyRepeatInterval => config.hotkey_repeat_interval,
            Self::HotkeyRepeatDelay => config.hotkey_repeat_delay,
            Self::ScreenRepeatInterval => config.hotkey_screen_repeat_interval,
            Self::ScreenRepeatDelay => config.hotkey_screen_repeat_delay,
            Self::BrightnessHotkeyMonitor => config.brightness.hotkey_monitor,
            Self::BrightnessHotkeyStep => config.brightness.hotkey_step,
            // 两个都是整数百分比 / 级别，直接就是显示值。
            Self::LoudnessLevel => config.loudness.level.clamp(1, 100),
            Self::LoudnessSmooth => config.loudness.smoothness.clamp(1, 10),
            Self::VolumeSound => config.volume_sound.volume,
            Self::ZoneThickness => config.wheel_zone.thickness,
            Self::ZoneStep => config.wheel_zone.step_percent,
            Self::BrightnessWheelStep => config.brightness.scroll_step,
            Self::PanelXPercent => config.panel_x_percent.clamp(0.0, 100.0).round() as u32,
            Self::PanelYPercent => config.panel_y_percent.clamp(0.0, 100.0).round() as u32,
        }
    }

    /// 可填范围。负数只给面板字间距一个字段。
    fn range(self) -> (i32, i32) {
        match self {
            // 设置窗字号：10.0–20.0px，按十分之一存。
            Self::UiFontSize => (
                (crate::config::UI_FONT_SIZE_RANGE.0 * 10.0).round() as i32,
                (crate::config::UI_FONT_SIZE_RANGE.1 * 10.0).round() as i32,
            ),
            // 6.0–72.0px，按十分之一存。
            Self::PanelFontSize => (
                (crate::config::PANEL_FONT_SIZE_RANGE.0 * 10.0).round() as i32,
                (crate::config::PANEL_FONT_SIZE_RANGE.1 * 10.0).round() as i32,
            ),
            // −5.0–20.0px（负 = 紧排），按十分之一存。
            Self::PanelLetterSpacing => (
                (crate::config::PANEL_LETTER_SPACING_RANGE.0 * 10.0).round() as i32,
                (crate::config::PANEL_LETTER_SPACING_RANGE.1 * 10.0).round() as i32,
            ),
            // 0 = 跟着字号自动算；上限只是挡天文数字，正常想填多少填多少。
            Self::PanelLineHeight => (0, crate::config::PANEL_LINE_HEIGHT_MAX as i32),
            Self::TrayDigit(_, metric) => match metric {
                TrayDigitMetric::SizePt => (
                    crate::config::TrayDigitMetrics::SIZE_RANGE.0 as i32,
                    crate::config::TrayDigitMetrics::SIZE_RANGE.1 as i32,
                ),
                TrayDigitMetric::Width | TrayDigitMetric::Height => (
                    crate::config::TrayDigitMetrics::SCALE_RANGE.0 as i32,
                    crate::config::TrayDigitMetrics::SCALE_RANGE.1 as i32,
                ),
                TrayDigitMetric::Tracking => crate::config::TrayDigitMetrics::TRACKING_RANGE,
            },
            // 左右 / 上下微调：16px 画布上挪 8px 已经贴到边上，再大就不是「微调」了。
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                crate::config::TRAY_DIGIT_OFFSET_RANGE
            }
            _ => {
                let (low, high) = self.range_nonneg();
                (low as i32, high as i32)
            }
        }
    }

    fn range_nonneg(self) -> (u32, u32) {
        match self {
            // 同上：这三个字段的范围在 `range()` 里给（有符号）。
            Self::PanelFontSize | Self::PanelLetterSpacing | Self::PanelLineHeight => {
                unreachable!("面板字体字段走有符号的那一层")
            }
            Self::UiFontSize => unreachable!("界面字号走有符号的那一层"),
            Self::TrayDigit(..) => unreachable!("托盘数字字段走有符号的那一层"),
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                unreachable!("数字位移走有符号的那一层")
            }
            Self::HotkeyStep => (1, 100),
            Self::WheelStep => (1, 100),
            Self::LogWheelStep => (
                (crate::config::LOG_SCROLL_STEP_RANGE_DB.0 * 10.0).round() as u32,
                (crate::config::LOG_SCROLL_STEP_RANGE_DB.1 * 10.0).round() as u32,
            ),
            Self::StartupVolume => (0, 100),
            // 上限压到 0 就等于常驻静音，没有意义；最低给 5%。
            Self::VolumeCap => (5, 100),
            // 参考实现的 increase / decrease 就是 2，这里允许 1..20。
            Self::HotkeyStepDb | Self::AppHotkeyStep | Self::AppHotkeyStepDb => (1, 100),
            Self::BrightnessStep => (1, 20),
            Self::BrightnessScrollStep => crate::config::BRIGHTNESS_SCROLL_STEP_RANGE,
            // 0 = 默认 92，上限只是挡天文数字。
            Self::DeviceRowHeight => (0, crate::config::PANEL_DEVICE_HEIGHT_MAX),
            Self::BrightnessWidth => crate::config::BRIGHTNESS_WIDTH_RANGE,
            Self::BrightnessVerticalHeight | Self::FlyoutVerticalHeight => {
                crate::config::VERTICAL_HEIGHT_RANGE
            }
            Self::FlyoutWidth => crate::config::FLYOUT_WIDTH_RANGE,
            Self::FooterIconSize => crate::config::FOOTER_ICON_SIZE_RANGE,
            Self::PanelBarThickness => crate::config::PANEL_BAR_THICKNESS_RANGE,
            Self::PanelBarRound => (0, 100),
            Self::OsdWidth => (160, 900),
            Self::OsdHeight => (48, 320),
            // 圆角最大到高度一半就够了（再大看不出变化）。
            Self::OsdCorner => (0, 160),
            // 太透明就看不见字了，最低给 20%。
            Self::OsdOpacity => (20, 100),
            Self::OsdHold => (200, 10000),
            Self::OsdSize(part) => part.size_range(),
            // 比 9 号再小就糊成一团，20 号以外设备名会溢出成三行。
            Self::DeviceNameSize => (9, 20),
            // 0 = 不动画（面板直接出现）；再长就慢得难受了。
            Self::PopupAnimation => (0, 2000),
            // 低于 30% 连字都读不出来，不如不给。
            Self::UiOpacity => (30, 100),
            Self::UiContrast => crate::config::UI_CONTRAST_RANGE,
            Self::TrayMenuWidth => crate::config::TRAY_MENU_WIDTH_RANGE,
            Self::TrayMotionGain => crate::config::TRAY_MOTION_GAIN_RANGE,
            Self::TrayNumberBgSize => crate::config::TrayNumberBackground::SIZE_RANGE,
            Self::TrayNumberBgRound => crate::config::TrayNumberBackground::ROUND_RANGE,
            Self::HotkeyRepeatInterval | Self::ScreenRepeatInterval => {
                crate::config::HOTKEY_REPEAT_RANGE
            }
            Self::HotkeyRepeatDelay | Self::ScreenRepeatDelay => {
                crate::config::HOTKEY_REPEAT_DELAY_RANGE
            }
            // 台数上限按 8 给：再多的场面亮度面板本来也放不下。
            Self::BrightnessHotkeyMonitor => (1, 8),
            Self::BrightnessHotkeyStep => crate::config::BRIGHTNESS_HOTKEY_STEP_RANGE,
            // 目标电平 / 上限都是线性幅度，1% 就已经很小了，不给 0（0 等于全程静音）。
            Self::LoudnessLevel => (1, 100),
            // 参考实现的 `CompRate` 没有硬上限；给到 10.0（= 20 dB 斜率）足够，
            // 再大就是「所有内容一样响」的死压，听感会喘。
            // 1 = 一块走 50%，10 = 一块走千分之一。
            Self::LoudnessSmooth => (1, 10),
            // 0 就是「开了但不出声」，容易让人以为坏了，最低给 5%。
            Self::VolumeSound => (5, 100),
            Self::ZoneThickness => crate::config::WheelZone::THICKNESS_RANGE,
            Self::ZoneStep => crate::config::WheelZone::STEP_RANGE,
            // 和亮度页那个「滚轮步进」是同一个字段，范围也只能是同一套。
            Self::BrightnessWheelStep => crate::config::BRIGHTNESS_SCROLL_STEP_RANGE,
            Self::PanelXPercent | Self::PanelYPercent => (0, 100),
            // 参考实现默认 3000ms；少于 100ms 窗口里连一块都攒不满。

            // 0 dB = 不提升（参考实现的行为）；+18 dB（8 倍）再往上就没意义了。

        }
    }

    fn apply(self, config: &mut Config, value: i32) {
        match self {
            Self::PanelFontSize => config.panel_font_size = value as f32 / 10.0,
            Self::UiFontSize => config.ui_font_size = value as f32 / 10.0,
            Self::PanelLetterSpacing => config.panel_letter_spacing = value as f32 / 10.0,
            Self::PanelLineHeight => config.panel_line_height = value as f32,
            // 字距能填负数，所以托盘数字这几项走有符号这一层。
            Self::TrayDigit(digits, metric) => {
                let metrics = tray_digit_metrics_mut(config, digits);
                match metric {
                    TrayDigitMetric::SizePt => metrics.size_pt = value.max(0) as u32,
                    TrayDigitMetric::Width => metrics.width = value.max(0) as u32,
                    TrayDigitMetric::Height => metrics.height = value.max(0) as u32,
                    TrayDigitMetric::Tracking => metrics.tracking = value,
                }
            }
            // 一行都不给负数：夹一下再往下传，免得手改配置文件写出负数。
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                let (low, high) = crate::config::TRAY_DIGIT_OFFSET_RANGE;
                let value = value.clamp(low, high);
                if matches!(self, Self::TrayDigitOffsetX) {
                    config.tray_digit_offset_x = value;
                } else {
                    config.tray_digit_offset_y = value;
                }
            }
            _ => self.apply_nonneg(config, value.max(0) as u32),
        }
    }

    fn apply_nonneg(self, config: &mut Config, value: u32) {
        match self {
            // 同上：面板字体字段走 `apply()`。
            Self::PanelFontSize | Self::PanelLetterSpacing | Self::PanelLineHeight => {
                unreachable!("面板字体字段走有符号的那一层")
            }
            Self::UiFontSize => unreachable!("界面字号走有符号的那一层"),
            Self::HotkeyStep => config.hotkey_volume_step = value,
            Self::WheelStep => config.scroll_wheel_step = value,
            Self::LogWheelStep => config.log_scroll_wheel_step = value as f32 / 10.0,
            Self::TrayDigit(..) => unreachable!("托盘数字字段走有符号的那一层"),
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                unreachable!("数字位移走有符号的那一层")
            }
            Self::StartupVolume => config.startup.master_volume = value,
            Self::VolumeCap => config.volume_cap.percent = value,
            Self::HotkeyStepDb => config.hotkey_volume_step = value,
            Self::AppHotkeyStep | Self::AppHotkeyStepDb => config.hotkey_app_volume_step = value,
            Self::BrightnessStep => config.brightness.step = value,
            Self::BrightnessScrollStep => config.brightness.scroll_step = value,
            Self::DeviceRowHeight => config.panel_device_height = value as f32,
            Self::BrightnessWidth => config.brightness.width = value,
            Self::BrightnessVerticalHeight => config.brightness.vertical_height = value,
            Self::FlyoutWidth => config.flyout_width = value,
            Self::FooterIconSize => {
                config.footer.icon_size =
                    value.clamp(
                        crate::config::FOOTER_ICON_SIZE_RANGE.0,
                        crate::config::FOOTER_ICON_SIZE_RANGE.1,
                    );
            }
            Self::FlyoutVerticalHeight => config.vertical_height = value,
            Self::PanelBarThickness => config.panel_bar_thickness = value,
            Self::PanelBarRound => config.panel_bar_round = value,
            // 这几格读的一直是音量模板那份（上面那块预览也是按音量模板画的），
            // 写的时候也必须落在同一份上 —— 否则编辑器停在亮度模板时，
            // 「预览是音量卡，改的却是亮度卡」。
            Self::OsdWidth => with_volume_osd(config, |osd| osd.set_card(|c| c.width = value)),
            Self::OsdHeight => with_volume_osd(config, |osd| osd.set_card(|c| c.height = value)),
            Self::OsdCorner => with_volume_osd(config, |osd| osd.set_card(|c| c.corner = value)),
            Self::OsdOpacity => with_volume_osd(config, |osd| osd.set_card(|c| c.opacity = value)),
            Self::OsdHold => config.osd.hold_ms = value,
            Self::OsdSize(part) => with_volume_osd(config, |osd| osd.set_part_size(part, value)),
            Self::DeviceNameSize => config.device_name_size = value,
            Self::PopupAnimation => config.popup_animation_ms = value,
            Self::UiOpacity => config.ui_opacity = value,
            Self::UiContrast => config.ui_contrast = value,
            Self::TrayMenuWidth => config.tray_menu_max_width = value,
            Self::TrayMotionGain => config.tray_motion_gain = value,
            Self::TrayNumberBgSize => config.tray_number_background.size = value,
            Self::TrayNumberBgRound => config.tray_number_background.round = value,
            Self::HotkeyRepeatInterval => config.hotkey_repeat_interval = value,
            Self::HotkeyRepeatDelay => config.hotkey_repeat_delay = value,
            Self::ScreenRepeatInterval => config.hotkey_screen_repeat_interval = value,
            Self::ScreenRepeatDelay => config.hotkey_screen_repeat_delay = value,
            Self::BrightnessHotkeyMonitor => config.brightness.hotkey_monitor = value,
            Self::BrightnessHotkeyStep => config.brightness.hotkey_step = value,
            Self::LoudnessLevel => config.loudness.level = value.clamp(1, 100),
            Self::LoudnessSmooth => config.loudness.smoothness = value.clamp(1, 10),
            Self::VolumeSound => config.volume_sound.volume = value.clamp(5, 100),
            Self::ZoneThickness => config.wheel_zone.thickness = value,
            Self::ZoneStep => config.wheel_zone.step_percent = value.clamp(1, 100),
            Self::BrightnessWheelStep => config.brightness.scroll_step = value.clamp(1, 100),
            Self::PanelXPercent => config.panel_x_percent = value.clamp(0, 100) as f32,
            Self::PanelYPercent => config.panel_y_percent = value.clamp(0, 100) as f32,
        }
    }

    /// 数值框里显示的文字（自动大小写「自动」）。
    fn display(self, value: i32, lang: Lang) -> String {
        match self {
            // 「字体字号」那套：11.5 这种一位小数，整数就不带尾巴。
            Self::PanelFontSize => format!("{} px", tenths_text(value)),
            // 设置窗字号同样是 px，13.5 这种。
            Self::UiFontSize => format!("{} px", tenths_text(value)),
            // 字间距带正负号：+2 一眼看出是放松，−1.5 是收紧。
            Self::PanelLetterSpacing => {
                let text = tenths_text(value);
                if value > 0 { format!("+{text}") } else { text }
            }
            // 0 = 跟着字号自动算（和高度类字段一个写法）。
            Self::PanelLineHeight => {
                if value == 0 {
                    lang.pick("自动", "Auto").to_string()
                } else {
                    format!("{value} px")
                }
            }
            // 位移带正负号：+2 是往右 / 往下，−2 是往左 / 往上，一眼分得清方向。
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                if value > 0 {
                    format!("+{value} px")
                } else {
                    format!("{value} px")
                }
            }
            _ => self.display_nonneg(value.max(0) as u32, lang),
        }
    }

    fn display_nonneg(self, value: u32, lang: Lang) -> String {
        match self {
            // 同上：面板字体字段的显示在 `display()` 里（带小数 / 正负号）。
            Self::PanelFontSize | Self::PanelLetterSpacing | Self::PanelLineHeight => {
                unreachable!("面板字体字段走有符号的那一层")
            }
            Self::UiFontSize => unreachable!("界面字号走有符号的那一层"),
            // 数字位移同理（能填负数，显示带正负号）。
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => {
                unreachable!("数字位移走有符号的那一层")
            }
            Self::HotkeyStep
            | Self::WheelStep
            | Self::StartupVolume
            | Self::VolumeCap
            | Self::VolumeSound
            | Self::BrightnessStep => format!("{value}%"),
            Self::HotkeyStepDb | Self::AppHotkeyStepDb => format!("{value} dB"),
            Self::AppHotkeyStep => format!("{value}%"),
            Self::BrightnessScrollStep => format!("{value}%"),
            // 存的是十分之一 dB，显示成一位小数。
            Self::LogWheelStep => format!("{:.1} dB", value as f32 / 10.0),
            Self::TrayDigit(_, metric) => match metric {
                // 0 是「自动」，比一个具体点数更好懂。
                TrayDigitMetric::SizePt => {
                    if value == 0 {
                        lang.pick("自动", "Auto").to_string()
                    } else if lang.is_en() {
                        format!("{value} pt")
                    } else {
                        // 和 Photoshop 的中文界面一致：字号叫「点」。
                        format!("{value} 点")
                    }
                }
                TrayDigitMetric::Width | TrayDigitMetric::Height => format!("{value}%"),
                TrayDigitMetric::Tracking => format!("{value}"),
            },
            // 0 = 跟随音量面板，比写死一个数字更好懂。
            Self::BrightnessWidth => {
                if value == 0 {
                    lang.pick("跟随", "Match").to_string()
                } else {
                    format!("{value} px")
                }
            }
            Self::FlyoutWidth => format!("{value} px"),
            Self::FooterIconSize => format!("{value} px"),
            // 0 在这一对字段里是「跟谁一样高」，写清楚比显示 0 px 好懂。
            Self::BrightnessVerticalHeight => {
                if value == 0 {
                    lang.pick("跟随", "Match").to_string()
                } else {
                    format!("{value} px")
                }
            }
            Self::FlyoutVerticalHeight => {
                if value == 0 {
                    lang.pick("自动", "Auto").to_string()
                } else {
                    format!("{value} px")
                }
            }
            Self::PanelBarThickness => format!("{value} px"),
            // 0 = 用默认的 92px，和行高一样写成「自动」。
            Self::DeviceRowHeight => {
                if value == 0 {
                    lang.pick("自动", "Auto").to_string()
                } else {
                    format!("{value} px")
                }
            }
            Self::PanelBarRound => format!("{value}%"),
            Self::OsdWidth | Self::OsdHeight | Self::OsdCorner => format!("{value} px"),
            Self::OsdOpacity => format!("{value}%"),
            Self::OsdHold => format!("{:.1} s", value as f32 / 1000.0),
            Self::OsdSize(_) => format!("{value} px"),
            Self::DeviceNameSize => format!("{value} px"),
            Self::PopupAnimation => format!("{value} ms"),
            Self::UiOpacity | Self::UiContrast => format!("{value}%"),
            Self::TrayMenuWidth => format!("{value} px"),
            Self::TrayMotionGain => format!("{value}%"),
            // 底色的大小 / 圆角都是百分比：100% 圆角就是正圆。
            Self::TrayNumberBgSize | Self::TrayNumberBgRound => format!("{value}%"),
            Self::HotkeyRepeatInterval
            | Self::HotkeyRepeatDelay
            | Self::ScreenRepeatInterval
            | Self::ScreenRepeatDelay => format!("{value} ms"),
            Self::BrightnessHotkeyMonitor => format!("#{value}"),
            Self::BrightnessHotkeyStep => {
                if value == 0 {
                    lang.pick("跟随", "Match").to_string()
                } else {
                    format!("{value}%")
                }
            }
            Self::LoudnessLevel => format!("{value}%"),
            Self::LoudnessSmooth => format!("{value}"),
            Self::ZoneThickness => format!("{value} px"),
            Self::ZoneStep => format!("{value}%"),
            Self::BrightnessWheelStep => format!("{value}%"),
            Self::PanelXPercent | Self::PanelYPercent => format!("{value}%"),
        }
    }

    /// 这个字段能不能输入小数点（dB 步进和面板字号 / 字间距都按十分之一存）。
    fn allows_decimal(self) -> bool {
        matches!(
            self,
            Self::LogWheelStep | Self::PanelFontSize | Self::PanelLetterSpacing | Self::UiFontSize
        )
    }

    /// 这个字段能不能填负数（字间距：负 = 紧排；数字位移：负 = 往左 / 往上）。
    fn allows_negative(self) -> bool {
        matches!(
            self,
            Self::PanelLetterSpacing | Self::TrayDigitOffsetX | Self::TrayDigitOffsetY
        )
    }

    /// 手动输入框最多几个字符。
    fn edit_len(self) -> usize {
        if matches!(
            self,
            Self::PanelFontSize | Self::PanelLetterSpacing | Self::UiFontSize
        ) {
            // 字号最长 "72.0"，字间距还要给负号留一位。
            4 + usize::from(self.allows_negative())
        } else if self.allows_decimal() {
            5
        } else if matches!(self, Self::OsdHold) {
            // 最长 20000ms，五位。
            5
        } else if matches!(
            self,
                | Self::OsdWidth
                | Self::OsdHeight
                | Self::PopupAnimation
                | Self::HotkeyRepeatInterval
                | Self::HotkeyRepeatDelay
                | Self::ScreenRepeatInterval
                | Self::ScreenRepeatDelay
        ) {
            4
        } else {
            3
        }
    }

    /// 手动输入落成内部整数（dB 步进把 `0.5` 变成 5）。
    fn parse_edit(self, buffer: &str, current: i32) -> i32 {
        if self.allows_decimal() {
            buffer
                .trim()
                .parse::<f32>()
                .map(|value| (value * 10.0).round().clamp(-10_000.0, 10_000.0) as i32)
                .unwrap_or(current)
        } else {
            buffer.trim().parse::<i32>().unwrap_or(current)
        }
    }

    /// 按一下 +/−。
    ///
    /// 「自动」(0) 是个占位值，本身等于 70%：从它往上给 80%、往下给 60%，
    /// 免得按一下只挪 1 个百分点、看不出变化。
    fn stepped(self, current: i32, direction: i32) -> i32 {
        let (low, high) = self.range();
        // 连发延迟的 0 是正经值（「不等」），不是占位值：往上按一格就是 50ms。
        if matches!(self, Self::HotkeyRepeatDelay | Self::ScreenRepeatDelay) {
            return (current + direction * self.step_size()).clamp(low, high);
        }
        if direction > 0 && current == low && low == 0 {
            // 高度类字段的 0 是「自动 / 跟随」，往上按一下直接给一个像样的高度。
            if matches!(
                self,
                Self::FlyoutVerticalHeight | Self::BrightnessVerticalHeight
            ) {
                return 200.min(high);
            }
            // 托盘数字的字号 0 是「自动」（≈旧版观感）；往上一次给 12pt（16px 画布上正好）。
            if matches!(self, Self::TrayDigit(_, TrayDigitMetric::SizePt)) {
                return 12.min(high);
            }
            return 80.min(high);
        }
        let next = current + direction * self.step_size();
        next.clamp(low, high)
    }

    /// 按一次 +/− 走多少（单位就是 `value()` 那个内部单位）。
    ///
    /// 像素和毫秒类的字段按 1 走太细了（1400ms 要点 1400 下），
    /// 给一个「一眼能看出来」的步长；要精确值直接点数字输入。
    fn step_size(self) -> i32 {
        match self {
            Self::OsdWidth | Self::OsdHeight => 8,
            // 面板宽度一像素一像素地调才有意义（滑条长度直接跟着变）。
            Self::BrightnessWidth => 1,
            Self::FlyoutWidth | Self::TrayMenuWidth => 8,
            Self::TrayMotionGain => 10,
            // 高度按 8px 走：1px 一按要点太多次，精确值直接点数字输入。
            Self::BrightnessVerticalHeight | Self::FlyoutVerticalHeight => 8,
            Self::OsdCorner => 2,
            Self::OsdOpacity => 5,
            Self::OsdHold => 100,
            // 字号按 0.5px 走（内部十分之一），不透明度按 5%：
            // 一像素 / 1% 一按看不出来，精确值直接点数字输入。
            Self::UiFontSize | Self::UiOpacity => 5,
            // 对比度也是 1% 看不出来，按 5% 走。
            Self::UiContrast => 5,
            // 动画时长按 25ms 走（原来只有 200/300/400/500 四档）。
            Self::PopupAnimation => 25,
            // 面板字号 / 字间距内部是「十分之一像素」，走 5 = 半像素，
            // 正好是字体字号框里最常用的一档（11.5 / 12 / 12.5）。
            Self::PanelFontSize | Self::PanelLetterSpacing => 5,
            // 托盘数字：字号按 1pt 走（16px 画布上一档约 1.3px），宽高按 5%，
            // 字距按 10（= 1/100 em，16px 下约 0.16px 一档）。
            Self::TrayDigit(_, TrayDigitMetric::SizePt) => 1,
            Self::TrayDigit(_, TrayDigitMetric::Width | TrayDigitMetric::Height) => 5,
            Self::TrayDigit(_, TrayDigitMetric::Tracking) => 10,
            // 底色的大小 / 圆角都是百分比，1% 一按在 16px 上看不出变化（不到 0.2px）。
            Self::TrayNumberBgSize | Self::TrayNumberBgRound => 5,
            // 位移就是图标像素，一格一像素正好（16px 画布上一步就能看出来）。
            Self::TrayDigitOffsetX | Self::TrayDigitOffsetY => 1,
            // 响度那两个都是小整数，一档一格。
            Self::LoudnessLevel | Self::LoudnessSmooth => 1,
            // 厚度按 2px 走：一步一像素太磨，一步四像素在 1~10 这一段又跳得太狠
            // （薄边本来就是靠这一小段调手感的），精确值直接点数字。
            Self::ZoneThickness => 2,
            // 位置百分比一格 5%：从贴着右边挪到中间按几下就到，又不至于一按就飞过头。
            Self::PanelXPercent | Self::PanelYPercent => 5,
            _ => 1,
        }
    }

    /// 改这个字段要不要重画托盘图标（数字相关的都要）。
    fn touches_tray(self) -> bool {
        matches!(
            self,
            Self::TrayDigit(..)
                | Self::TrayNumberBgSize
                | Self::TrayNumberBgRound
                | Self::TrayDigitOffsetX
                | Self::TrayDigitOffsetY
        )
    }
}

/// 触发页画布用的屏幕信息：主屏宽高比 + 每台屏的名字。
///
/// 枚举显示器在外面是「打开设置窗」这一级的动作，不进每帧渲染：它要过一遍
/// `EnumDisplayMonitors` + 每台读一次 DPI，每帧调会明显卡。
fn zone_screen_info() -> (f32, Vec<String>) {
    let list = crate::platform::monitors::monitors();
    let main = list
        .iter()
        .find(|info| info.is_primary)
        .or_else(|| list.first());
    let aspect = main
        .map(|info| {
            if info.bounds.3 > 1.0 {
                info.bounds.2 / info.bounds.3
            } else {
                16.0 / 9.0
            }
        })
        .unwrap_or(16.0 / 9.0);
    (aspect, list.iter().map(|info| info.name.clone()).collect())
}

/// 画布上那个屏幕框的像素尺寸（宽, 高）。
///
/// 按屏幕宽高比算，高度夹在 140~230 之间：带鱼屏不至于压成一条线，
/// 竖屏也不至于把整页撑爆。
fn zone_canvas_size(aspect: f32) -> (f32, f32) {
    const MAX_W: f32 = 320.0;
    let aspect = aspect.clamp(0.6, 3.6);
    let h = (MAX_W / aspect).clamp(140.0, 230.0);
    let w = (h * aspect).clamp(180.0, MAX_W + 24.0);
    (w, h)
}

/// 画布上厚度的显示上限：短边的 35%，至少 24px。
fn zone_thick_span(cw: f32, ch: f32) -> f32 {
    (cw.min(ch) * 0.35).max(24.0)
}

/// 逻辑厚度（1..400 px）→ 画布上那条带子有多宽。
///
/// 两个坑都在这一个函数里：
/// 1. 不能按真实比例画 —— 2560 宽的屏上 4px 只有 0.16%，折到 320 宽的画布上
///    连一个像素都没有。
/// 2. 也不能线性拉 —— 实际最常用的就是 1~60 这一段，线性拉全挤在下限上，
///    拖半天不带变的。所以用平方根：小值拉开，大值压缩，但始终单调，
///    拖动还是「拖到哪，数字就是多少」。
///
/// 下限只给 2px：画布上再薄就看不见了，但也不至于像以前那样 6px 起步 ——
/// 那样 4~39 这一段全画成一个样，「最低 4px」看着根本不像 4px。
fn zone_thick_px(thickness: u32, span: f32) -> f32 {
    const FLOOR: f32 = 2.0;
    let (low, high) = crate::config::WheelZone::THICKNESS_RANGE;
    let t = ((thickness as f32 - low as f32) / (high as f32 - low as f32)).clamp(0.0, 1.0);
    FLOOR + (span - FLOOR) * t.sqrt()
}

/// `zone_thick_px` 的反解：画布上离边多远 → 逻辑厚度。
fn zone_thick_from_px(distance: f32, span: f32) -> u32 {
    const FLOOR: f32 = 2.0;
    let (low, high) = crate::config::WheelZone::THICKNESS_RANGE;
    let t = ((distance - FLOOR) / (span - FLOOR)).clamp(0.0, 1.0);
    let value = low as f32 + (high as f32 - low as f32) * t * t;
    value.round().clamp(low as f32, high as f32) as u32
}

/// 取某一档位数（1 / 2 / 3 位）的托盘数字外观。
fn tray_digit_metrics(config: &Config, digits: u8) -> crate::config::TrayDigitMetrics {
    match digits {
        1 => config.tray_digit_one,
        2 => config.tray_digit_two,
        _ => config.tray_digit_three,
    }
}

/// 同上，可变引用（写配置用）。
fn tray_digit_metrics_mut(
    config: &mut Config,
    digits: u8,
) -> &mut crate::config::TrayDigitMetrics {
    match digits {
        1 => &mut config.tray_digit_one,
        2 => &mut config.tray_digit_two,
        _ => &mut config.tray_digit_three,
    }
}

/// 内部值（十分之一）→ 显示文字：`115` → `11.5`，`120` → `12`。
fn tenths_text(value: i32) -> String {    let sign = if value < 0 { "-" } else { "" };
    let abs = value.unsigned_abs();
    if abs % 10 == 0 {
        format!("{sign}{}", abs / 10)
    } else {
        format!("{sign}{}.{}", abs / 10, abs % 10)
    }
}

/// 字体下拉框在改哪个字体。
///
/// 三个字体是分开存的：`tray_number_font` 只影响托盘上那几个数字（光栅化时用），
/// `ui_font` 是整个设置窗的字体族，`panel_font` 是音量面板的
/// （两个窗口各自在根节点上挂一次，全树继承，互不影响）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontTarget {
    /// 托盘数字。
    TrayNumber,
    /// 整个设置窗。
    Ui,
    /// 音量面板。
    Panel,
}

impl FontTarget {
    fn current(self, config: &Config) -> String {
        match self {
            Self::TrayNumber => config.tray_number_font.clone(),
            Self::Ui => config.ui_font.clone(),
            Self::Panel => config.panel_font.clone(),
        }
    }

    fn set(self, config: &mut Config, family: String) {
        match self {
            Self::TrayNumber => config.tray_number_font = family,
            Self::Ui => config.ui_font = family,
            Self::Panel => config.panel_font = family,
        }
    }

    fn set_weight(self, config: &mut Config, weight: u32) {
        match self {
            // 托盘数字从 rev 67 起不再有字重设置（笔画粗细固定 600）。
            Self::TrayNumber => {}
            Self::Ui => config.ui_font_weight = weight,
            Self::Panel => config.panel_font_weight = weight,
        }
    }

    fn title(self, lang: Lang) -> &'static str {
        match self {
            Self::TrayNumber => lang.pick("数字字体", "Number font"),
            Self::Ui => lang.pick("界面字体", "Interface font"),
            Self::Panel => lang.pick("面板字体", "Panel font"),
        }
    }

    fn description(self, lang: Lang) -> &'static str {
        match self {
            Self::TrayNumber => lang.pick(
                "托盘上的数字用哪个字形",
                "Which typeface the tray digits use",
            ),
            Self::Ui => lang.pick(
                "设置窗口里所有文字用哪个字形；「默认」是系统字体",
                "Typeface for every text in this window; Default follows the system",
            ),
            Self::Panel => lang.pick(
                "音量面板里所有文字用哪个字形；「默认」是系统字体（和设置窗分开存）",
                "Typeface for every text in the volume panel; Default follows the system",
            ),
        }
    }
}

/// 「跟随系统」模式下的两档槽位：系统亮色用哪一套底色 / 强调色、深色用哪一套。
///
/// 两档各自占两个配置字段 —— 切到不跟随系统时它们还留着，
/// 下次打开「跟随系统」还是原来配的那两套。
#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeSlot {
    Light,
    Dark,
}

/// 自选颜色作用在哪一项上。
///
/// 前两项是「固定主题」那一套的自选色；后四项是「跟随系统」时亮 / 暗两档
/// 各自的自选色 —— 每档一套，跟随时两档才能长得不一样。
/// 存的都是十六进制串（空 = 用那套主题自己的颜色），配置里各占一个字段。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ColorTarget {
    /// 背景 / 卡片底色，连带决定文字和描边用深色还是浅色。
    Surface,
    /// 强调色：选中态、滑条、角标。
    Accent,
    /// 跟随系统 → 亮色档的自选底色。
    LightSurface,
    /// 跟随系统 → 亮色档的自选强调色。
    LightAccent,
    /// 跟随系统 → 深色档的自选底色。
    DarkSurface,
    /// 跟随系统 → 深色档的自选强调色。
    DarkAccent,
    /// 托盘图标的墨色。跟主题无关，是任务栏上那个小图标的颜色。
    ///
    /// 空 = 跟随任务栏深浅（深色任务栏画浅墨、浅色画深墨），和系统图标一致。
    Tray,
    /// 数字图标那块底色的颜色。空 = 用默认的朱红（不是「跟随」）。
    TrayNumberBackground,
}

impl ColorTarget {
    /// 是不是底色。底色不给「跟随系统」那个空心块：底色的「跟随」= 打底模板自己的
    /// 底色，再摆一个空心块只是多占一格（点掉已选中的色块也能回到模板）。
    fn is_surface(self) -> bool {
        matches!(self, Self::Surface | Self::LightSurface | Self::DarkSurface)
    }

    fn current(self, config: &Config) -> &str {
        match self {
            Self::Surface => &config.theme_surface,
            Self::Accent => &config.theme_accent,
            Self::LightSurface => &config.theme_light_surface,
            Self::LightAccent => &config.theme_light_accent,
            Self::DarkSurface => &config.theme_dark_surface,
            Self::DarkAccent => &config.theme_dark_accent,
            Self::Tray => &config.tray_icon_color,
            Self::TrayNumberBackground => &config.tray_number_background.color,
        }
    }

    fn apply(self, config: &mut Config, value: String) {
        match self {
            Self::Surface => config.theme_surface = value,
            Self::Accent => config.theme_accent = value,
            Self::LightSurface => config.theme_light_surface = value,
            Self::LightAccent => config.theme_light_accent = value,
            Self::DarkSurface => config.theme_dark_surface = value,
            Self::DarkAccent => config.theme_dark_accent = value,
            Self::Tray => config.tray_icon_color = value,
            Self::TrayNumberBackground => config.tray_number_background.color = value,
        }
    }

    /// 取色器面板 / 行首的标签。
    fn label(self, lang: Lang) -> &'static str {
        match self {
            Self::Tray => lang.pick("图标颜色", "Icon color"),
            Self::TrayNumberBackground => lang.pick("底色", "Background colour"),
            _ if self.is_surface() => lang.pick("背景色", "Background"),
            _ => lang.pick("强调色", "Accent"),
        }
    }

    /// 预设色块。
    ///
    /// 底色给的是「深色几档 + 浅色几档 + 几个低饱和色相」：这几档换上去之后
    /// 文字和描边的对比度都还够。强调色给的是饱和度足够高、当高亮不刺眼的一批。
    /// 托盘图标是 16px 的单色小图标，先给四个中性档（深色任务栏用白、浅色用黑），
    /// 再给一批中等明度的彩色 —— 太暗的在深色任务栏上会糊成一团。
    fn presets(self) -> &'static [&'static str] {
        match self {
            Self::Tray => &[
                "#ffffff", "#c8c8c8", "#8a8a8a", "#101010", "#7c9cff", "#22d3ee", "#34d399",
                "#fbbf24", "#fb923c", "#f87171", "#c084fc", "#f472b6",
            ],
            // 数字的底色是一整块，浅色那几档和深色那几档都得给：
            // 深色任务栏上浅底块最醒目，浅色任务栏上反过来。
            Self::TrayNumberBackground => &[
                "#d6402a", "#b3261e", "#1f2329", "#3a4048", "#5a6572", "#f4efe6", "#ffffff",
                "#f0b429", "#2f9e6e", "#2f6fd0", "#7c5cd6", "#e0567f",
            ],
            _ if self.is_surface() => &[
                "#151519", "#1b1f24", "#20252c", "#262b33", "#2d2a36", "#22303f", "#2b3a2f",
                "#3a2b2b", "#f6f6fa", "#ececf2", "#e8eef6", "#f4efe6",
            ],
            _ => &[
                "#7c9cff", "#5b8def", "#6ea8fe", "#a78bfa", "#c084fc", "#34d399", "#22d3ee",
                "#fbbf24", "#fb923c", "#f87171", "#f472b6", "#94a3b8",
            ],
        }
    }

    /// 色块行最前面要不要摆那个「半深半浅」块。
    ///
    /// 它对托盘墨色是「跟随任务栏」、对强调色是「跟随 Windows 强调色」——
    /// 都是「跟着别人」。数字底色没有可跟的：空串就是回默认朱红，
    /// 摆一个跟谁都不像的块只会让人点下去看不出变化。
    fn has_follow(self) -> bool {
        !self.is_surface() && !matches!(self, Self::TrayNumberBackground)
    }
}

/// 改完颜色后让托盘重画一张 —— 只对任务栏上那张位图有必要。
///
/// 主题那几项改完，窗口和面板跟着重画就完事；托盘图标是系统托盘里的一张位图，
/// 不跟着任何窗口重绘，换了色号必须显式推一次新图，否则要等到下次调音量才变。
fn refresh_tray_for(target: ColorTarget, cx: &mut gpui::App) {
    if matches!(
        target,
        ColorTarget::Tray | ColorTarget::TrayNumberBackground
    ) {
        crate::gui::refresh_tray_icon(cx);
    }
}

/// 色块上的「已选中」圆点用什么颜色：亮底配深色点，暗底配浅色点。
///
/// 用感知亮度（0.299R + 0.587G + 0.114B）而不是 HSL 的 L：同样是 50% 的 L，
/// 黄色看着比蓝色亮得多，按 L 判断会在黄色上配出看不见的白点。
fn dot_on(color: gpui::Hsla) -> gpui::Hsla {
    let rgb = gpui::hsla_to_rgba(color);
    let luminance = 0.299 * rgb.red + 0.587 * rgb.green + 0.114 * rgb.blue;
    // `rgba()` 给的是 RGB，这里统一转成 Hsla（界面里所有颜色都是 Hsla）。
    if luminance > 0.6 {
        gpui::rgb_to_hsla(rgba(0x16161aff))
    } else {
        gpui::rgb_to_hsla(rgba(0xf7f7faff))
    }
}

/// 自选颜色的取色器：点色块行末尾的「+」打开。
///
/// 方块 / 色相条 / 拖拽全在 `ui::picker` 里（和 OSD 编辑器共用同一份），
/// 这里只存「改的是哪一项」和面板贴在哪儿。
struct ColorWheel {
    target: ColorTarget,
    /// 点开时的窗口坐标（面板按它定位）。
    x: f32,
    y: f32,
    /// HSV / 色号 / 拖拽状态。
    picker: Picker,
    /// 正在屏幕上取色（窗口已藏起来）。
    picking: bool,
    /// 右键菜单的位置（窗口坐标）。`None` = 没弹。
    menu: Option<(f32, f32)>,
}

impl ColorWheel {
    /// 按当前配置里的色号造一个：空串（跟随）就用当前模板那一项的色号当起点。
    fn new(target: ColorTarget, x: f32, y: f32, value: &str) -> Self {
        let fallback = if target.is_surface() {
            (0x15, 0x15, 0x19)
        } else if matches!(target, ColorTarget::TrayNumberBackground) {
            // 数字底色空着画的是默认朱红，取值器就从那一档起步。
            (0xd6, 0x40, 0x2a)
        } else {
            (0x7c, 0x9c, 0xff)
        };
        let rgb = parse_rgb(value).unwrap_or(fallback);
        let (h, s, v) = rgb_to_hsv(rgb.0, rgb.1, rgb.2);
        Self {
            target,
            x,
            y,
            picker: Picker::new(h, s, v, hex_of(rgb)),
            picking: false,
            menu: None,
        }
    }
}

/// 页签属于哪一页（决定点下去改哪个字段）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum TabTarget {
    Shortcuts,
    Devices,
    Volume,
}

/// 可自定义的全局快捷键，对应配置里的十七个字段（每个字段三组）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HotkeySlot {
    Flyout,
    Settings,
    VolumeUp,
    VolumeDown,
    AppVolumeUp,
    AppVolumeDown,
    MediaPrev,
    MediaNext,
    MediaPlayPause,
    MediaMute,
    MediaStop,
    BrightnessUp,
    BrightnessDown,
    BrightnessAllUp,
    BrightnessAllDown,
    BrightnessMonitorUp,
    BrightnessMonitorDown,
}

impl HotkeySlot {
    fn set(self, config: &mut Config, index: usize, hotkey: Hotkey) {
        let slots = match self {
            Self::Flyout => &mut config.hotkey_flyout,
            Self::Settings => &mut config.hotkey_settings,
            Self::VolumeUp => &mut config.hotkey_volume_up,
            Self::VolumeDown => &mut config.hotkey_volume_down,
            Self::AppVolumeUp => &mut config.hotkey_app_volume_up,
            Self::AppVolumeDown => &mut config.hotkey_app_volume_down,
            Self::MediaPrev => &mut config.hotkey_media_prev,
            Self::MediaNext => &mut config.hotkey_media_next,
            Self::MediaPlayPause => &mut config.hotkey_media_play_pause,
            Self::MediaMute => &mut config.hotkey_media_mute,
            Self::MediaStop => &mut config.hotkey_media_stop,
            Self::BrightnessUp => &mut config.hotkey_brightness_up,
            Self::BrightnessDown => &mut config.hotkey_brightness_down,
            Self::BrightnessAllUp => &mut config.hotkey_brightness_all_up,
            Self::BrightnessAllDown => &mut config.hotkey_brightness_all_down,
            Self::BrightnessMonitorUp => &mut config.hotkey_brightness_monitor_up,
            Self::BrightnessMonitorDown => &mut config.hotkey_brightness_monitor_down,
        };
        slots.set(index, hotkey);
    }
}

impl Drop for Settings {
    fn drop(&mut self) {
        // 窗口关掉时别把「正在录制」留在开启状态，否则媒体键会被钩子一直吞掉。
        crate::platform::hotkey::set_capturing(false);
        // 编辑器里还有没提交的内容（写完直接关窗口）也要落盘，
        // 不能因为用户没点空白处就把刚写的模板丢了。
        if let Some(editor) = self.tooltip_edit.take() {
            let target = editor.target;
            let lines = editor.trimmed();
            let _ = self.config.borrow_mut().update(|config| match target {
                TooltipTarget::Normal => config.tooltip.lines = lines,
                TooltipTarget::Muted => config.tooltip.muted_lines = lines,
            });
        }
        // 应用音量也一样：边输边关窗口别把刚敲的数字丢了。
        if let Some((index, buffer)) = self.app_edit.take() {
            if let Ok(percent) = buffer.trim().parse::<u32>() {
                let _ = self.config.borrow_mut().update(|config| {
                    if let Some(app) = config.startup.app_volumes.get_mut(index) {
                        app.percent = percent.min(100);
                    }
                });
            }
        }
    }
}

/// 托盘菜单条目在设置页里显示的名字。
fn tray_node_label(lang: Lang, id: &str) -> String {
    if id == "devices" {
        return lang.pick("播放设备列表", "Playback devices").to_string();
    }
    crate::gui::tray_action_label(lang, id)
        .unwrap_or(id)
        .to_string()
}

impl Settings {
    pub fn new(
        config: Rc<RefCell<ConfigStore>>,
        config_path: impl Into<SharedString>,
        snapshot: Rc<RefCell<Snapshot>>,
        engine: Rc<AudioEngine>,
        cx: &mut Context<Self>,
    ) -> Self {
        // 设置页开着的时候是「草稿模式」：改动只留内存，按「应用 / 保存」才落盘。
        // 参照点（`恢复更改` 要退回的那一份）由 `ConfigStore` 自己记。
        config.borrow_mut().begin_draft();
        let (zone_aspect, zone_screens) = zone_screen_info();
        Self {
            config,
            fps_at: std::cell::Cell::new(None),
            fps_spans: std::cell::RefCell::new(Vec::new()),
            fps_render_us: std::cell::Cell::new(0.0),
            build_ms: std::cell::Cell::new(0.0),
            build_n: std::cell::Cell::new(0),
            render_ms: std::cell::Cell::new(0.0),
            config_path: config_path.into(),
            snapshot,
            engine,
            page: Page::default(),
            scrolls: std::array::from_fn(|_| gpui::ScrollHandle::new()),
            last_size: std::cell::Cell::new((0.0, 0.0)),
            size_generation: Rc::new(std::cell::Cell::new(0)),
            focus: cx.focus_handle(),
            capturing: None,
            repeat_tip: None,
            just_cleared: None,
            shortcut_tab: 0,
            device_tab: 0,
            volume_tab: 0,
            page_anim: std::cell::Cell::new(0),
            page_anim_at: std::cell::Cell::new(None),
            page_fade_skip: std::cell::Cell::new(false),
            editing: None,
            font_menu: None,
            font_scroll: gpui::ScrollHandle::new(),
            font_filter: String::new(),
            font_pending_scroll: None,
            font_cursor: None,
            picker: None,
            icon_picker: None,
            picker_scroll: gpui::ScrollHandle::new(),
            nav_scroll: gpui::ScrollHandle::new(),
            scroll_drag: ScrollDragState::new(),
            tooltip_edit: None,
            footer_preview: crate::ui::footer_preview::FooterPreviewState::default(),
            app_edit: None,
            tray_menu_open: false,
            tray_menu_scroll: gpui::ScrollHandle::new(),
            tray_preview_scroll: gpui::ScrollHandle::new(),
            number_edit_bounds: Rc::new(Cell::new(None)),
            menu_width_drag: crate::ui::SliderDragState::new(),
            tray_drag: None,
            tray_drag_is_folder: false,
            tray_drop: None,
            tray_rename: None,
            device_rename: None,
            display_rename: None,
            rename_cursor: 0,
            rename_bounds: Rc::new(Cell::new(None)),
            rename_commit_at: None,
            rename_commit_key: None,
            text_undo: Vec::new(),
            text_undo_owner: None,
            text_marked: None,
            osd_text_edit: None,
            osd_pinned: false,
            osd_preview: crate::config::OsdTemplate::Volume,
            titlebar_armed: false,
            window_closed: None,
            block_pick: None,
            block_pick_button: [Rc::new(std::cell::Cell::new(None)), Rc::new(std::cell::Cell::new(None))],
            block_name_edit: None,
            block_name_focus: false,
            block_exempt_edit: None,
            block_exempt_focus: false,
            block_notice: None,
            about_notice: None,
            update_edit: None,
            update_host_bounds: Rc::new(Cell::new(None)),
            update_port_bounds: Rc::new(Cell::new(None)),
            color_wheel: None,
            color_memory: std::collections::HashMap::new(),
            donate_open: false,
            about_logo_cream: false,
            about_logo_pulse: LogoPulse {
                seq: 0,
                amp: LogoPulse::press().0,
                ms: LogoPulse::press().1,
            },
            donate_image: RefCell::new(None),
            restore_menu_open: false,
            confirm_close: false,
            closing_at: None,
            tray_preview: RefCell::new(std::collections::HashMap::new()),
            tray_motion_state: RefCell::new(
                (0..4).map(|_| crate::motion::Motion::default()).collect(),
            ),
            tray_motion_started: Cell::new(None),
            profiles: RefCell::new(Vec::new()),
            profile_active: RefCell::new(None),
            profile_main_backup: RefCell::new(None),
            profile_rename: None,
            profile_new: None,
            profile_pending_delete: None,
            profile_swap: None,
            profile_copy: None,
            profile_caret: 0,
            profile_anchor: None,
            profile_caret_drag: false,
            profile_drag: None,
            profile_drop: None,
            profile_notice: None,
            profile_notice_seq: 0,
            zone_bounds: Rc::new(Cell::new(None)),
            zone_drag: None,
            zone_selected: 0,
            zone_aspect,
            zone_screens,
        }
    }

    /// 记住窗口尺寸：拖动停下 0.6 秒后写进配置，拖的过程中不落盘。
    /// 攒够一批帧间隔就写一行 trace。
    ///
    /// 每帧写盘本身就会把帧率压下去（`trace()` 是入队 + 独立线程，但格式化字符串
    /// 和分配还是在渲染线程上），所以只报聚合值、且只在探针开着时。
    fn flush_fps(&self) {
        /// 一批多少帧报一次。切页是离散的，攒不满 40 帧就永远不报，所以取小。
        const BATCH: usize = 8;
        let mut spans = self.fps_spans.borrow_mut();
        if spans.len() < BATCH {
            return;
        }
        let mut sorted: Vec<f32> = spans.clone();
        spans.clear();
        drop(spans);
        sorted.sort_by(f32::total_cmp);
        let sum: f32 = sorted.iter().sum();
        let mean = sum / sorted.len() as f32;
        let median = sorted[sorted.len() / 2];
        let worst = *sorted.last().unwrap_or(&0.0);
        let fps = if mean > 0.0 { 1000.0 / mean } else { 0.0 };
        let render_total = self.render_ms.replace(0.0);
        let render_avg = render_total / sorted.len() as f64;
        let build_ms = self.build_ms.replace(0.0);
        let build_n = self.build_n.replace(0);
        let build_avg = if build_n > 0 {
            build_ms / build_n as f64
        } else {
            0.0
        };
        crate::platform::hotkey::trace(&format!(
            "settings fps: {fps:.1} fps  mean={mean:.1}ms  median={median:.1}ms  worst={worst:.1}ms  render={render_avg:.2}ms  build={build_avg:.2}ms  n={}",
            sorted.len()
        ));
    }

    fn remember_size(&self, window: &Window, cx: &mut Context<Self>) {
        // `viewport_size()` 就是客户区（内容区）尺寸，和创建时传给
        // `WindowOptions::window_bounds` 的是同一个量，这里不能再扣边框：
        // 扣了就会「启动一次小一圈」。窗口外框由 gpui 自己按 border_offset 补。
        let size = window.viewport_size();
        let (width, height) = (size.width.as_f32(), size.height.as_f32());
        if width < 200.0 || height < 200.0 {
            return;
        }
        // 最大化（或还原中）拿到的不是用户挑的尺寸：记下来下次打开就顶满一屏。
        if window.is_maximized() {
            return;
        }
        let (last_width, last_height) = self.last_size.get();
        if (width - last_width).abs() < 2.0 && (height - last_height).abs() < 2.0 {
            return;
        }
        self.last_size.set((width, height));

        let generation = self.size_generation.get() + 1;
        self.size_generation.set(generation);
        let generation_handle = self.size_generation.clone();
        let store = self.config.clone();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(600))
                .await;
            // 期间又拖过：交给更晚的那次写。
            if generation_handle.get() != generation {
                return;
            }
            // 窗口尺寸不是用户在设置页做的改动：走 `update_now` 立刻落盘，
            // 不进草稿 —— 否则拖一下窗口就变成「有未保存的更改」，还得按应用才记住。
            let _ = store.borrow_mut().update_now(|config| {
                config.settings_width = width;
                config.settings_height = height;
            });
        })
        .detach();
    }

    /// 滚动条（可拖动）。轨道和滑块由 `Scrollbar` 自己画、自己收鼠标事件；
    /// 这一列挂在滚动区**外面**的槽里，所以永远压不到内容上。
    ///
    /// `interactive` 关掉时只画不收事件：浮层打开时下面那根要停掉，
    /// 否则点在遮罩上会顺着穿过去，弹层关掉的同时页面也翻了一屏。
    fn scrollbar_column(
        &self,
        scroll: &gpui::ScrollHandle,
        token: u64,
        interactive: bool,
    ) -> AnyElement {
        Scrollbar::new(
            SharedString::from(format!("settings-scrollbar-{token}")),
            token,
            scroll.clone(),
            self.scroll_drag.clone(),
            SCROLLBAR_WIDTH,
            interactive,
        )
        .into_any_element()
    }

    fn bind(
        &self,
        apply: impl Fn(&mut Config) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let store = self.config.clone();
        move |window, cx| {
            let _ = store.borrow_mut().update(|config| apply(config));
            refresh_ui(window, cx);
        }
    }

    /// 跟 `bind` 一样，改完还要把「哪些系统键归我们管」推给低级钩子。
    ///
    /// 屏幕提示这一页的小开关同时兼任「这颗系统键拦不拦」：钩子线程不读配置，
    /// 只存着一份位图（见 `hotkey::set_takeover`）。不推的话会出现「开关已经关了、
    /// 按键还是被拦下来」，看着就像开关坏了。
    fn bind_osd(
        &self,
        apply: impl Fn(&mut Config) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let store = self.config.clone();
        move |window, cx| {
            let _ = store.borrow_mut().update(|config| apply(config));
            let osd = store.borrow().get().osd.clone();
            crate::platform::hotkey::set_takeover(&osd);
            refresh_ui(window, cx);
        }
    }

    /// 跟 `bind` 一样，但改完还要把新值推给音频线程（响度均衡是引擎里跑的）。
    fn bind_loudness(
        &self,
        apply: impl Fn(&mut Config) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let store = self.config.clone();
        move |window, cx| {
            let _ = store.borrow_mut().update(|config| apply(config));
            crate::gui::refresh_loudness(cx);
            refresh_ui(window, cx);
        }
    }

    /// 解除静音矩阵的表头：左边那列留白，右边写着「增大 / 减小」。
    ///
    /// 列宽要和 `switch_cell` 对齐（46），否则表头的小字会飘到开关外面。
    fn unmute_matrix_header(&self, lang: Lang) -> AnyElement {
        let label = |text: &'static str| {
            div()
                .w(px(46.))
                .flex()
                .justify_center()
                .text_size(theme::fs(10.))
                .text_color(theme::text_tertiary())
                .child(text)
                .into_any_element()
        };
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .pb(px(3.))
            .child(div().flex_1())
            .child(label(lang.pick("增大", "Up")))
            .child(label(lang.pick("减小", "Down")))
            .into_any_element()
    }

    /// 矩阵的一行：左边操作方式，右边两格开关（左 = 增大，右 = 减小）。
    ///
    /// 行高只有一条小开关那么高（不再有第二行描述），所以 7 行加起来才跟
    /// 原来两行「一格一行」差不多高。
    fn unmute_matrix_row(&self, title: &'static str, up: UnmuteCell, down: UnmuteCell) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs(12.))
                    .text_color(theme::text_secondary())
                    .child(title),
            )
            .child(self.switch_cell(up.0, up.1, self.bind(up.2)))
            .child(self.switch_cell(down.0, down.1, self.bind(down.2)))
            .into_any_element()
    }

    /// 矩阵里的一格：一个小开关，点它翻转，悬停有底色。
    ///
    /// 不走 `toggle_row` —— 那里是「标题 + 描述 + 开关」的一整行，14 格就是十四行。
    /// 矩阵里标签在左边、方向在列头，格子里只留开关。
    fn switch_cell(
        &self,
        id: &'static str,
        value: bool,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .w(px(46.))
            .h(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(move |_, window, cx| on_toggle(window, cx))
            .child(self.mini_switch(value))
            .into_any_element()
    }

    /// 小号开关（30×17）：矩阵里一格一个，尺寸比 `toggle_row` 里的小一圈。
    fn mini_switch(&self, value: bool) -> AnyElement {
        let knob_x = if value { 15.0 } else { 2.0 };
        let track_color = if value {
            theme::accent()
        } else {
            theme::track()
        };
        div()
            .w(px(30.))
            .h(px(17.))
            .flex_none()
            .rounded(px(8.5))
            .bg(track_color)
            .relative()
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(knob_x))
                    .size(px(13.))
                    .rounded(px(6.5))
                    .bg(theme::text_primary()),
            )
            .into_any_element()
    }

    /// 紧凑开关行（子项专用）：一行一条，标题 + 可选的小字提示 + 小开关。
    ///
    /// 子项天生是一长串（OSD 那六种操作、解除静音那十四格…），用 `toggle_row` 的
    /// 两行版式会撑成半页，而且同一句说明会在每一行重复。这里把说明压回标题
    /// 同一行的后面（用小字、不够就截断），行高只有 26 —— 和矩阵那一片同一个密度。
    fn compact_toggle_row(
        &self,
        id: &'static str,
        title: &'static str,
        hint: &'static str,
        value: bool,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(7.))
            .py(px(3.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(move |_, window, cx| on_toggle(window, cx))
            .child(
                div()
                    .flex_none()
                    .text_size(theme::fs(12.))
                    .text_color(theme::text_primary())
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(hint),
            )
            .child(self.mini_switch(value))
            .into_any_element()
    }

    /// 矩阵里的分隔线：主音量那四行和应用音量条那三行之间。
    fn unmute_matrix_divider(&self) -> AnyElement {
        div()
            .mx(px(6.))
            .my(px(4.))
            .h(px(1.))
            .bg(theme::border())
            .into_any_element()
    }

    fn toggle_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &'static str,
        value: bool,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        self.toggle_row_when(id, title, description, value, true, on_toggle)
    }

    /// 带「能不能点」的开关行：条件不成立时整行置灰、点了也不动。
    ///
    /// 用在「这台机器根本不支持」的开关上（比如没有一台能调亮度的显示器时的
    /// 亮度面板开关）：点了翻转一下配置、面板还是不出现，比灰着更让人糊涂。
    fn toggle_row_when(
        &self,
        id: &'static str,
        title: &'static str,
        description: &'static str,
        value: bool,
        usable: bool,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let knob_x = if value && usable { 16.0 } else { 2.0 };
        let track_color = if value && usable {
            theme::accent()
        } else {
            theme::track()
        };

        div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .when(usable, |row| {
                row.cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(move |_, window, cx| on_toggle(window, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(if usable {
                                theme::text_primary()
                            } else {
                                theme::text_tertiary()
                            })
                            .child(title),
                    )
                    // 描述留空就不占位置：有些开关一眼就懂，不需要第二行解释。
                    .when(!description.is_empty(), |column| {
                        column.child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(description),
                        )
                    }),
            )
            .child(
                div()
                    .w(px(34.))
                    .h(px(20.))
                    .flex_none()
                    .rounded(px(10.))
                    .bg(track_color)
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(px(2.))
                            .left(px(knob_x))
                            .size(px(16.))
                            .rounded(px(8.))
                            .bg(if usable {
                                theme::text_primary()
                            } else {
                                theme::text_tertiary()
                            }),
                    ),
            )
            .into_any_element()
    }

    /// 字重的三档选项（界面 / 面板共用）。
    ///
    /// 只给三档、且跨度拉开：300 和 400、600 和 700 在界面字号上几乎没差别，
    /// 留着中间的档只会让人以为没生效。「半粗」（600）实测和「粗」一模一样，已经收掉。
    fn weight_options(lang: Lang) -> &'static [(u32, &'static str)] {
        if lang.is_en() {
            &[(300, "Light"), (400, "Regular"), (700, "Bold")]
        } else {
            &[(300, "细"), (400, "常规"), (700, "粗")]
        }
    }

    /// 分段选择：用于滚轮步进这类枚举值。
    fn choice_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &str,
        options: &'static [(u32, &'static str)],
        value: u32,
        on_pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let options: Vec<(u32, String)> = options
            .iter()
            .map(|(option_value, label)| (*option_value, (*label).to_string()))
            .collect();
        self.choice_row_owned(id, title, description, options, value, on_pick)
    }

    /// 分段选择控件本身（不带标题那一列）。
    ///
    /// 抽出来给「音效」那一行用：它要在分段选择**右边**再挂一个「试听」按钮，
    /// 两行列不下，只能自己排。
    fn segmented(
        &self,
        id: &'static str,
        options: Vec<(u32, String)>,
        value: u32,
        on_pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        self.segmented_shared(SharedString::from(id), options, value, on_pick)
    }

    /// 同上，但 id 是运行时拼的（区域可以有好几块，id 得带序号）。
    fn segmented_shared(
        &self,
        id: SharedString,
        options: Vec<(u32, String)>,
        value: u32,
        on_pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let on_pick = Rc::new(on_pick);
        let mut group = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_end()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track());

        for (option_value, label) in &options {
            let selected = *option_value == value;
            let on_pick = on_pick.clone();
            let option_value = *option_value;
            group = group.child(
                div()
                    .id(SharedString::from(format!("{}-{option_value}", id.as_ref())))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .text_size(theme::fs(11.))
                    .cursor_pointer()
                    .when(selected, |style| {
                        style.bg(theme::accent()).text_color(theme::text_primary())
                    })
                    .when(!selected, |style| style.text_color(theme::text_tertiary()))
                    .on_click(move |_, window, cx| on_pick(option_value, window, cx))
                    .child(label.clone()),
            );
        }
        group.into_any_element()
    }

    /// 分段选择（选项是运行时拼出来的，例如设备列表）。
    ///
    /// 选项多了会自动折行——设备数量不固定，硬挤在一行会把标题压没。
    fn choice_row_owned(
        &self,
        id: &'static str,
        title: &'static str,
        description: &str,
        options: Vec<(u32, String)>,
        value: u32,
        on_pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let desc = description.to_string();
        let group = self.segmented(id, options, value, on_pick);

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(title),
                    )
                    .when(!desc.is_empty(), move |row| {
                        row.child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(desc),
                        )
                    }),
            )
            .child(group)
            .into_any_element()
    }

    /// 一张托盘图标预览（28px，原生画，命中缓存就复用）。
    ///
    /// key 里带上所有会影响画面的配置：样式、墨色、软件图标配色、数字字体 / 抗锯齿 /
    /// 三档字号、律动效果。任何一项变了就换一张，没变就还画那一位图。
    fn tray_preview_image(
        &self,
        style: TrayIconStyle,
        app_icon: AppIconStyle,
        config: &Config,
    ) -> Option<Arc<RenderImage>> {
        // 预览就是 16px —— 托盘上真实的尺寸，不经放大也不经缩小。
        const SIDE: u32 = 16;
        // 设置页是浅色还是深色：墨色要跟**这张卡片**的底色对比，而不是跟任务栏。
        // 以前照任务栏算，深色任务栏的白色图标铺在浅色卡片上根本看不见，
        // 只好垫一块黑底，看着像五个黑格子。
        let surface = gpui::hsla_to_rgba(theme::surface());
        let dark_ui = 0.299 * surface.red + 0.587 * surface.green + 0.114 * surface.blue < 0.5;
        let key = format!(
            "{style:?}|{}|{:?}|{}|{:?}|{:?}|{:?}|{SIDE}|{dark_ui}|{:?}|{}|{}",
            config.tray_icon_color,
            app_icon,
            config.tray_number_font,
            config.tray_number_antialias,
            config.tray_motion,
            [
                config.tray_digit_one,
                config.tray_digit_two,
                config.tray_digit_three
            ],
            config.tray_number_background,
            // 位置微调也进 key：不加的话挪完数字，卡片还显示旧图。
            config.tray_digit_offset_x,
            config.tray_digit_offset_y,
        );
        if let Some(hit) = self.tray_preview.borrow().get(&key) {
            return hit.clone();
        }
        let number = crate::gui::number_style(config);
        // 数字有底色时，墨色交给托盘那一层按底色取对比（拿 `None` 进去才对得上
        // 任务栏上的真实效果）；其余情况照旧跟设置页深浅走。
        let ink = match (style, number.background) {
            (TrayIconStyle::Number, Some(_)) if config.tray_icon_color.trim().is_empty() => None,
            _ => Some(Self::preview_ink(config)),
        };
        let spec = crate::tray::IconSpec {
            style,
            ink,
            // 预览固定用静止的墨色：彩色律动是跟着声音走的，卡片上看不出所以然，
            // 反而会让五张预览各是一个颜色，分不清是「样式」不一样还是「颜色」不一样。
            color_by_level: false,
            custom: &config.tray_icon_custom,
            app_icon,
            number: &number,
        };
        let rgba = crate::tray::preview_rgba(&spec, SIDE, 0.72, 72, config.tray_motion);
        let image = crate::ui::assets::rgba_image(rgba, SIDE, SIDE);
        self.tray_preview
            .borrow_mut()
            .insert(key, image.clone());
        image
    }

    /// 托盘图标样式：五档全部摊开，每张卡一张「托盘上真实会画出来的那一张」+ 标题。
    ///
    /// 以前这一行是文字分段按钮 —— 看不出「喇叭 / 数字 / 软件图标 / 动态」长什么样，
    /// 也不知道自己调过的数字字体用上去是什么效果。预览是按 28px **原生重画**的，
    /// 不是把 16px 的小图放大（那会糊成一团灰边）。
    fn tray_style_picker(
        &self,
        config: &Config,
        lang: Lang,
        on_pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let on_pick = Rc::new(on_pick);
        let current = match config.tray_icon_style {
            TrayIconStyle::Arcs => 0u32,
            TrayIconStyle::Number => 1,
            TrayIconStyle::App => 2,
            TrayIconStyle::Dynamic => 3,
            TrayIconStyle::Custom => 4,
        };
        let options: [(u32, TrayIconStyle, &'static str); 5] = [
            (0, TrayIconStyle::Arcs, lang.pick("喇叭", "Speaker")),
            (1, TrayIconStyle::Number, lang.pick("数字", "Number")),
            (2, TrayIconStyle::App, lang.pick("软件图标", "App icon")),
            (3, TrayIconStyle::Dynamic, lang.pick("动态", "Dynamic")),
            (4, TrayIconStyle::Custom, lang.pick("自定义图标", "Custom .ico")),
        ];

        let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
        for (value, style, title) in options {
            let selected = value == current;
            // 自定义那一档画的是铅笔，不必去解用户的 ico（可能根本还没选）。
            let preview = (style != TrayIconStyle::Custom)
                .then(|| self.tray_preview_image(style, config.app_icon_style, config))
                .flatten();
            let thumbnail: AnyElement = match (style, preview) {
                // 「自定义」不显示用户此刻挑的那张图（那是他自己的文件，不说明这一档是什么），
                // 一支笔表示「自己去挑」。
                (TrayIconStyle::Custom, _) => {
                    icon("pencil", 15., theme::text_secondary()).into_any_element()
                }
                (_, Some(image)) => img(image).w(px(16.)).h(px(16.)).into_any_element(),
                (_, None) => icon("speaker", 15., theme::text_tertiary()).into_any_element(),
            };
            let on_pick = on_pick.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("tray-style-{value}")))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .w(px(74.))
                    .h(px(56.))
                    .rounded(px(theme::RADIUS_ROW))
                    .border_1()
                    .border_color(if selected {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .bg(if selected {
                        theme::accent_soft()
                    } else {
                        theme::surface()
                    })
                    .cursor_pointer()
                    .active(|style| style.opacity(0.72))
                    .on_click(move |_, window, cx| on_pick(value, window, cx))
                    // 图标就是 16px 实际像素，不垫底、不放大。
                    .child(
                        div()
                            .h(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(thumbnail),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(if selected {
                                theme::text_primary()
                            } else {
                                theme::text_secondary()
                            })
                            .child(title),
                    ),
            );
        }
        row.into_any_element()
    }

    /// 预览里用的墨色：用户自选了就用他的，否则按设置页深浅给一个能看清的。
    ///
    /// 不跟任务栏 —— 托盘上墨色是照任务栏选的，但预览是画在设置页的卡片上，
    /// 跟着任务栏走会出现「白图标铺在浅色卡片上」，只能靠垫黑底补救，那样更丑。
    fn preview_ink(config: &Config) -> [u8; 3] {
        let surface = gpui::hsla_to_rgba(theme::surface());
        let dark = 0.299 * surface.red + 0.587 * surface.green + 0.114 * surface.blue < 0.5;
        crate::tray::parse_ink(&config.tray_icon_color).unwrap_or(if dark {
            [238, 238, 238]
        } else {
            [32, 32, 32]
        })
    }

    /// 四个律动效果各推一帧（16px），返回可以直接交给 `img()` 的位图。
    ///
    /// 每帧都推：状态机里存着包络 / 节拍 / 相位，推进的 dt 是真实的帧间隔，
    /// 所以看起来和托盘上那块一模一样，而不是四张静态形状图。
    fn motion_preview_frames(&self, config: &Config) -> Vec<Option<Arc<RenderImage>>> {
        const SIDE: u32 = 16;
        let start = match self.tray_motion_started.get() {
            Some(start) => start,
            None => {
                let now = std::time::Instant::now();
                self.tray_motion_started.set(Some(now));
                now
            }
        };
        // 一个 1.3Hz 的鼓点：安静时贴 0.22，砸下去抬到 1.0 再落回来。
        let seconds = start.elapsed().as_secs_f32();
        let beat = (seconds * 1.3 * std::f32::consts::TAU).sin() * 0.5 + 0.5;
        let peak = 0.22 + 0.78 * beat.powf(1.7);
        let gain = (config.tray_motion_gain as f32 / 100.0).clamp(0.5, 3.0);
        let ink = Self::preview_ink(config);
        let mut states = self.tray_motion_state.borrow_mut();
        let mut frames = Vec::with_capacity(states.len());
        for index in 0..states.len() {
            let effect = TrayMotion::from_index(index as u32);
            let coverage = states[index].step(peak, gain, effect, SIDE);
            let rgba = crate::tray::motion_rgba(&coverage, ink, SIDE);
            frames.push(crate::ui::assets::rgba_image(rgba, SIDE, SIDE));
        }
        frames
    }

    /// 律动效果：四种同时摆出来，而且是**活的** —— 每帧推进、每帧重画。
    fn motion_picker(
        &self,
        config: &Config,
        lang: Lang,
        on_pick: impl Fn(u32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let on_pick = Rc::new(on_pick);
        let frames = self.motion_preview_frames(config);
        let labels: [&'static str; 4] = if lang.is_en() {
            ["Bars", "Ripple", "Orbit", "Pulse"]
        } else {
            ["律动条", "涟漪", "光环", "呼吸"]
        };
        let current = config.tray_motion.index();

        let mut row = div().flex().flex_wrap().items_center().gap(px(8.));
        for (index, label) in labels.iter().enumerate() {
            let selected = index as u32 == current;
            let thumbnail: AnyElement = match frames.get(index).cloned().flatten() {
                Some(image) => img(image).w(px(16.)).h(px(16.)).into_any_element(),
                None => icon("levels", 15., theme::text_tertiary()).into_any_element(),
            };
            let on_pick = on_pick.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("tray-motion-{index}")))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(5.))
                    .w(px(74.))
                    .h(px(56.))
                    .rounded(px(theme::RADIUS_ROW))
                    .border_1()
                    .border_color(if selected {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .bg(if selected {
                        theme::accent_soft()
                    } else {
                        theme::surface()
                    })
                    .cursor_pointer()
                    .active(|style| style.opacity(0.72))
                    .on_click(move |_, window, cx| on_pick(index as u32, window, cx))
                    .child(
                        div()
                            .h(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(thumbnail),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(if selected {
                                theme::text_primary()
                            } else {
                                theme::text_secondary()
                            })
                            .child(*label),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(7.))
            .px(px(9.))
            .py(px(8.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("律动效果", "Motion effect")),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick(
                                "四个都是活的，跟托盘上一样只吃峰值电平；点一下换那一种",
                                "All four are live, reading the same peak level as the tray; click to switch",
                            )),
                    ),
            )
            .child(row)
            .into_any_element()
    }

    /// 动作行：标题 + 说明 + 右边一个按钮（用于「记录当前状态」这类一次性操作）。
    fn action_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: String,
        label: &'static str,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let desc = description;
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(title),
                    )
                    .when(!desc.is_empty(), move |row| {
                        row.child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(desc),
                        )
                    }),
            )
            .child(
                div()
                    .id(SharedString::from(format!("{id}-button")))
                    .flex_none()
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_secondary())
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(move |_, window, cx| on_click(window, cx))
                    .child(label),
            )
            .into_any_element()
    }

    /// 设备下拉行：标题 + 说明 + 右边一个「当前设备」按钮。
    ///
    /// 以前是把所有设备铺成一排标签，七台机器配长名字能折出五六行，
    /// 整页被拉得很长、标题列也被挤没 —— 设备列表用下拉，一行就够。
    fn device_picker_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &str,
        current: &str,
        hint: &'static str,
        which: DevicePicker,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let open = matches!(self.picker, Some((kind, _, _)) if kind == which);
        let shown = if current.is_empty() {
            SharedString::from(hint)
        } else {
            SharedString::from(current.to_string())
        };
        let dim = current.is_empty();

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .truncate()
                            .text_color(theme::text_tertiary())
                            .child(description.to_string()),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(id))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_none()
                    .pl(px(9.))
                    .pr(px(7.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            // 根节点那条「点别处」不该把刚打开的下拉又关掉。
                            cx.stop_propagation();
                            if matches!(this.picker, Some((kind, _, _)) if kind == which) {
                                this.picker = None;
                            } else {
                                this.picker_scroll = gpui::ScrollHandle::new();
                                this.picker = Some((
                                    which,
                                    event.position.x.as_f32(),
                                    event.position.y.as_f32(),
                                ));
                            }
                            refresh_ui(window, cx);
                        }),
                    )
                    .child(
                        div()
                            .max_w(px(200.))
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs(11.5))
                            .text_color(if dim {
                                theme::text_tertiary()
                            } else {
                                theme::text_primary()
                            })
                            .child(shown),
                    )
                    .child(icon(
                        if open { "chevron-up" } else { "chevron-down" },
                        11.0,
                        theme::text_tertiary(),
                    )),
            )
            .into_any_element()
    }

    /// 步进行：标题 + [−] 数值 [+]。
    ///
    /// 对数下限这种「五档数值」用分段选择会在窄列里挤成好几行，
    /// 换成步进器一行就能放下。
    fn stepper_row(
        &self,
        id: &'static str,
        title: &'static str,
        value_text: String,
        on_step: impl Fn(i32, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let on_step = Rc::new(on_step);
        let button = |slot: u32, glyph: &'static str, delta: i32| {
            let on_step = on_step.clone();
            div()
                .id(SharedString::from(format!("{id}-{slot}")))
                .size(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(theme::fs(12.))
                .text_color(theme::text_secondary())
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(move |_, window, cx| on_step(delta, window, cx))
                .child(glyph)
        };

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(12.5))
                    .text_color(theme::text_primary())
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .p(px(2.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .child(button(0, "−", -1))
                    .child(
                        div()
                            .w(px(48.))
                            .flex_none()
                            .text_size(theme::fs(11.))
                            .text_color(theme::text_primary())
                            .text_center()
                            .child(value_text),
                    )
                    .child(button(1, "+", 1)),
            )
            .into_any_element()
    }

    /// 可自由填写的数值行：标题 + [−] 数值 [+]。
    ///
    /// 中间那个数字框点一下就能直接敲：0-9 追加、Backspace 退格、
    /// Enter 确认、Esc 放弃，点别处也算确认。之所以自己做，是因为这个
    /// gpui 版本没有输入框控件，而步进器只给固定几档又满足不了自由填写。
    fn number_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &'static str,
        field: NumberField,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(title),
                    )
                    .when(!description.is_empty(), |row| {
                        row.child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(description),
                        )
                    }),
            )
            .child(self.number_stepper(id, field, field.value(config), lang, cx))
            .into_any_element()
    }

    /// 一个数字控件（− 值 +），不带标题和说明。
    ///
    /// 从 `number_row` 里抽出来给顶部那行「连续触发」用：那行要塞三样东西，
    /// 用不了「标题一行 + 说明一行 + 控件居右」的两行版式。
    fn number_stepper(
        &self,
        id: &'static str,
        field: NumberField,
        current: i32,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editing = match &self.editing {
            Some((active, buffer)) if *active == field => Some(buffer.as_str()),
            _ => None,
        };
        let text = match editing {
            // 没有真输入框，用一个细竖条当光标，让人看出正在输。
            Some(buffer) => format!("{buffer}▏"),
            None => field.display(current, lang),
        };
        let active = editing.is_some();

        let step = |slot: u32, glyph: &'static str, direction: i32, cx: &mut Context<Self>| {
            div()
                .id(SharedString::from(format!("{id}-{slot}")))
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .text_size(theme::fs(14.))
                .text_color(theme::text_secondary())
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let value = field.stepped(field.value(this.config.borrow().get()), direction);
                    this.set_number(field, value, window, cx);
                }))
                .child(glyph)
        };

        let input = div()
            .id(SharedString::from(format!("{id}-value")))
            // 「20.0 dB」比「100%」宽，带小数的字段给宽一点，别被截成省略号；
            // 「20000 ms」比两者都长，再单给一档。
            .w(px(match field {
                other if other.allows_decimal() => 80.,
                _ => 68.,
            }))
            .flex_none()
            .py(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .when(active, |style| style.bg(theme::accent()))
            .text_size(theme::fs(14.))
            .text_color(theme::text_primary())
            .text_center()
            .truncate()
            .hover(|style| style.opacity(0.8))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.begin_edit(field, window, cx)
            }))
            .child(text);

        div()
            .flex()
            .items_center()
            .gap(px(1.))
            .p(px(2.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .child(step(0, "−", -1, cx))
            .child(input)
            .child(step(1, "+", 1, cx))
            .into_any_element()
    }

    /// 托盘数字某一档位数的一整组外观（字号 / 宽度 / 高度 / 字距）。
    ///
    /// 一行放四个小格子而不是四行 —— 三档位数一共十二项，按 `number_row` 那样
    /// 一行一个要占一整屏。
    fn digit_metrics_group(
        &self,
        digits: u8,
        title: &'static str,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let cells = [
            (TrayDigitMetric::SizePt, lang.pick("字号", "Size")),
            (TrayDigitMetric::Width, lang.pick("宽度", "Width")),
            (TrayDigitMetric::Height, lang.pick("高度", "Height")),
            (TrayDigitMetric::Tracking, lang.pick("字距", "Tracking")),
        ];
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW));
        for (metric, label) in cells {
            row = row.child(self.digit_metric_cell(digits, metric, label, config, lang, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_size(theme::fs(12.))
                    .text_color(theme::text_secondary())
                    .child(title),
            )
            .child(row)
            .into_any_element()
    }

    /// 数字位置微调：一行两个格子（左右 / 上下），各自 − 值 +。
    ///
    /// 合成一行而不是两行：位移是一对相关的量，摆在一起才有「挪到哪儿了」的
    /// 空间感；单位固定是图标像素，说明里写清楚就够，不用每格再挂一段注解。
    fn digit_offset_row(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let axis = |label: &'static str| {
            div()
                .flex_none()
                .pr(px(4.))
                .text_size(theme::fs(11.))
                .text_color(theme::text_tertiary())
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("位置微调", "Position")),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick(
                                "只挪数字，底色块不动；单位是图标像素（16px 画布）",
                                "Moves the digits only; in icon pixels on a 16px canvas",
                            )),
                    ),
            )
            .child(axis("X"))
            .child(self.number_stepper(
                "tray-digit-offset-x",
                NumberField::TrayDigitOffsetX,
                NumberField::TrayDigitOffsetX.value(config),
                lang,
                cx,
            ))
            .child(axis("Y"))
            .child(self.number_stepper(
                "tray-digit-offset-y",
                NumberField::TrayDigitOffsetY,
                NumberField::TrayDigitOffsetY.value(config),
                lang,
                cx,
            ))
            .into_any_element()
    }

    /// 上面那一组里的一个小格子：`标签 + 数字框`（点数字进入输入）。
    fn digit_metric_cell(
        &self,
        digits: u8,
        metric: TrayDigitMetric,
        label: &'static str,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = NumberField::TrayDigit(digits, metric);
        let current = field.value(config);
        let editing = match &self.editing {
            Some((active, buffer)) if *active == field => Some(buffer.as_str()),
            _ => None,
        };
        let text = match editing {
            Some(buffer) => format!("{buffer}▏"),
            None => field.display(current, lang),
        };
        let active = editing.is_some();
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(
                div()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_tertiary())
                    .child(label),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "tray-digit-{digits}-{metric:?}"
                    )))
                    .w(px(64.))
                    .flex_none()
                    .py(px(2.))
                    .rounded(px(4.))
                    .bg(theme::track())
                    .cursor_pointer()
                    .when(active, |style| style.bg(theme::accent()))
                    .text_size(theme::fs(12.5))
                    .text_color(theme::text_primary())
                    .text_center()
                    .truncate()
                    .hover(|style| style.opacity(0.8))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.begin_edit(field, window, cx)
                    }))
                    .child(text),
            )
            .into_any_element()
    }

    /// 落一个数值：夹到合法区间、写盘、立刻重画。
    fn set_number(        &mut self,
        field: NumberField,
        value: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (low, high) = field.range();
        let value = value.clamp(low, high);
        if field.value(self.config.borrow().get()) == value {
            refresh_ui(window, cx);
            return;
        }
        let store = self.config.clone();
        let _ = store
            .borrow_mut()
            .update(|config| field.apply(config, value));
        if field.touches_tray() {
            // 托盘数字的外观变了，图标得照新的字号 / 宽高 / 字距重新光栅化。
            crate::gui::refresh_tray_icon(cx);
        }
        if field == NumberField::VolumeCap {
            // 上限变了要立刻压一遍，别等到下一次 tick。
            crate::gui::refresh_volume_cap(cx);
        }
        if matches!(
            field,
            NumberField::LoudnessLevel | NumberField::LoudnessSmooth
        ) {
            // 响度参数只活在音频线程里，得推一份新的过去；累积的平均值会被清空重攒。
            crate::gui::refresh_loudness(cx);
        }
        if field == NumberField::BrightnessWidth {
            // 宽度变了：亮度窗要重排（滑条长度、预设折行都跟着变）；
            // 贴在面板右侧时，面板本身也得重新让位。
            crate::gui::refresh_flyout_size(cx);
        }
        if field == NumberField::BrightnessVerticalHeight {
            // 竖向高度变了：亮度窗重排（推子长度跟着变），面板可能也得让位。
            crate::gui::refresh_flyout_size(cx);
        }
        if field == NumberField::FlyoutVerticalHeight {
            // 音量面板高度变了；亮度面板选「跟随」时也跟着一起变。
            crate::gui::refresh_flyout_size(cx);
        }
        if field == NumberField::FlyoutWidth {
            // 音量面板宽度变了：整块重排，亮度窗如果跟着它也得挪一下。
            crate::gui::refresh_flyout_size(cx);
        }
        if field == NumberField::FooterIconSize {
            // 页脚高度不变（按钮自己撑到放得下），只需要重画那一排。
            crate::gui::refresh_flyout_footer(cx);
        }
        if matches!(
            field,
            NumberField::PanelFontSize
                | NumberField::PanelLetterSpacing
                | NumberField::PanelLineHeight
                | NumberField::DeviceRowHeight
        ) {
            // 面板字号 / 行高直接决定面板宽高，整块要重排（亮度面板跟着挪）；
            // 字间距只影响文字宽度，但重排一次不花什么，一起刷掉。
            crate::gui::refresh_flyout_size(cx);
        }
        if matches!(
            field,
            NumberField::UiFontSize | NumberField::UiOpacity | NumberField::UiContrast
        ) {
            // 字号 / 不透明度 / 对比度是「界面级」的：先推进主题层，再让这扇窗自己立刻变。
            //
            // 字号变了整窗都要重排（行高跟着字号走）。面板有自己的一套字号
            // （`panel_font_size` / `ui_font_size`），这里顺手刷一次只是让面板按最新配置重排，不影响它的字号。
            crate::gui::apply_theme_extras(&self.config.borrow().get().clone());
            crate::windows::platform::set_opacity(window, theme::ui_opacity());
            if field == NumberField::UiFontSize {
                crate::gui::refresh_flyout_size(cx);
            }
            if field == NumberField::UiContrast {
                // 调色板是全局的：面板、OSD 也得跟着换色。
                cx.refresh_windows();
            }
        }
        refresh_ui(window, cx);
    }

    /// 点数字框：进入手动输入状态。
    fn begin_edit(&mut self, field: NumberField, window: &mut Window, cx: &mut Context<Self>) {
        // 已经在改这一格了：再点一下只是把光标放回来，不能把敲了一半的数字清掉。
        if matches!(&self.editing, Some((active, _)) if *active == field) {
            return;
        }
        if self.capturing.is_some() {
            self.cancel_capture(window, cx);
        }
        self.editing = Some((field, String::new()));
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 确认手动输入。空输入（直接点走）按「没改」处理。
    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((field, buffer)) = self.editing.take() else {
            return;
        };
        let current = field.value(self.config.borrow().get());
        let value = field.parse_edit(&buffer, current);
        self.set_number(field, value, window, cx);
    }

    /// 放弃手动输入（Esc）。
    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_none() {
            return;
        }
        refresh_ui(window, cx);
    }

    /// 手动输入状态的按键；返回 true 表示这个键已经被吃掉。
    fn handle_edit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.editing.is_none() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "enter" => {
                self.commit_edit(window, cx);
                return true;
            }
            "escape" => {
                self.cancel_edit(window, cx);
                return true;
            }
            _ => {}
        }

        let Some((field, buffer)) = self.editing.as_mut() else {
            return false;
        };
        let decimal = field.allows_decimal();
        let max_len = field.edit_len();
        // 字符键先看键名；有些输入路径（输入法、软键盘、自动化工具发
        // `KEYEVENTF_UNICODE`）只给字符不给键名，那就退回 `key_char`，
        // 不然这些来源的数字一个都进不来。
        let typed = match key.chars().collect::<Vec<_>>().as_slice() {
            [only] => Some(*only),
            _ => event.keystroke.key_char.as_deref().and_then(|text| {
                match text.chars().collect::<Vec<_>>().as_slice() {
                    [only] => Some(*only),
                    _ => None,
                }
            }),
        };
        let handled = if key == "backspace" {
            buffer.pop();
            true
        } else {
            match typed {
                Some(digit) if digit.is_ascii_digit() => {
                    // 百分比 / 像素三位数够用，dB 步进还要留出 "20.0" 四个字符。
                    if buffer.len() < max_len {
                        buffer.push(digit);
                    }
                    true
                }
                // dB 步进允许一个小数点："0.5" → 5（十分之一 dB）。
                Some('.') if decimal && !buffer.contains('.') && !buffer.is_empty() => {
                    buffer.push('.');
                    true
                }
                // 字间距可以收紧到负数：负号只能打在最前面，长度也算进额度。
                Some('-') if field.allows_negative() && buffer.is_empty() => {
                    buffer.push('-');
                    true
                }
                _ => false,
            }
        };
        if handled {
            refresh_ui(window, cx);
        }
        handled
    }

    /// 点应用音量那一格的数字：进入就地输入。
    fn begin_app_edit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.capturing.is_some() {
            self.cancel_capture(window, cx);
        }
        // 同一时刻只留一个输入框：数值框那边先确认掉。
        self.commit_edit(window, cx);
        self.app_edit = Some((index, String::new()));
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 确认应用音量：空输入 / 停在同样的数字都按「没改」处理。
    fn commit_app_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((index, buffer)) = self.app_edit.take() else {
            return;
        };
        let percent = buffer
            .trim()
            .parse::<u32>()
            .ok()
            .map(|value| value.min(100));
        if let Some(percent) = percent {
            let store = self.config.clone();
            let _ = store.borrow_mut().update(|config| {
                if let Some(app) = config.startup.app_volumes.get_mut(index) {
                    app.percent = percent;
                }
            });
        }
        refresh_ui(window, cx);
    }

    /// 放弃应用音量的手动输入（Esc）。
    fn cancel_app_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_edit.take().is_none() {
            return;
        }
        refresh_ui(window, cx);
    }

    /// 应用音量就地输入的按键；返回 true 表示这个键已经被吃掉。
    fn handle_app_edit_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.app_edit.is_none() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "enter" => {
                self.commit_app_edit(window, cx);
                return true;
            }
            "escape" => {
                self.cancel_app_edit(window, cx);
                return true;
            }
            _ => {}
        }

        let Some((_, buffer)) = self.app_edit.as_mut() else {
            return false;
        };
        let handled = if key == "backspace" {
            buffer.pop();
            true
        } else {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(digit), None) if digit.is_ascii_digit() => {
                    if buffer.len() < 3 {
                        buffer.push(digit);
                    }
                    true
                }
                _ => false,
            }
        };
        if handled {
            refresh_ui(window, cx);
        }
        handled
    }

    /// 点托盘提示的编辑区：进入编辑（光标停在最后一行的末尾）。
    fn begin_tooltip_edit(
        &mut self,
        target: TooltipTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.capturing.is_some() {
            self.cancel_capture(window, cx);
        }
        let (config, lang) = {
            let store = self.config.borrow();
            (store.get().clone(), store.get().language)
        };
        self.tooltip_edit = Some(TooltipEditor::new(
            target,
            tooltip_lines_for(&config, target, lang),
        ));
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 提交模板：写盘、立刻按新内容刷新托盘提示。
    fn commit_tooltip_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.tooltip_edit.take() else {
            return;
        };
        let target = editor.target;
        let lines = editor.trimmed();
        let store = self.config.clone();
        let changed = {
            let config = store.borrow();
            let current = match target {
                TooltipTarget::Normal => &config.get().tooltip.lines,
                TooltipTarget::Muted => &config.get().tooltip.muted_lines,
            };
            current != &lines
        };
        if changed {
            let _ = store.borrow_mut().update(|config| match target {
                TooltipTarget::Normal => config.tooltip.lines = lines,
                TooltipTarget::Muted => config.tooltip.muted_lines = lines,
            });
            crate::gui::refresh_tray_icon(cx);
        }
        refresh_ui(window, cx);
    }

    /// 放弃这次编辑（Esc）。
    fn cancel_tooltip_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tooltip_edit.take().is_none() {
            return;
        }
        refresh_ui(window, cx);
    }

    /// 往模板里插一段文字（变量按钮 / 粘贴）。
    fn insert_tooltip_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.tooltip_edit.is_none() {
            self.begin_tooltip_edit(TooltipTarget::Normal, window, cx);
        }
        if let Some(editor) = self.tooltip_edit.as_mut() {
            editor.insert(text);
        }
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 模板编辑器的按键；返回 true 表示这个键已经被吃掉。
    ///
    /// 这里接管的是「文本编辑」而不是「快捷键」：回车换行、方向键挪光标、
    /// Ctrl+V 粘贴、Esc 放弃，其余可打印字符照 `key_char` 插进来。
    fn handle_tooltip_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tooltip_edit.is_none() {
            return false;
        }
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let control = keystroke.modifiers.control;
        let shift = keystroke.modifiers.shift;

        // Ctrl+A 全选 / Ctrl+C 复制选区：拖动选完总要能整块搬走。
        if control && key == "a" {
            if let Some(editor) = self.tooltip_edit.as_mut() {
                editor.select_all();
            }
            refresh_ui(window, cx);
            return true;
        }
        // Ctrl+Z 撤销（Shift+Ctrl+Z 留给「重做」，暂时不做，别把它当撤销吞掉）。
        if control && !shift && key == "z" {
            if let Some(editor) = self.tooltip_edit.as_mut() {
                if editor.undo() {
                    refresh_ui(window, cx);
                }
            }
            return true;
        }
        if control && key == "c" {
            if let Some(text) = self
                .tooltip_edit
                .as_ref()
                .map(|editor| editor.selected_text())
                .filter(|text| !text.is_empty())
            {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            }
            return true;
        }

        if control && key == "v" {
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()));
            if let Some(text) = text {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    editor.snapshot();
                    editor.paste(&text);
                }
                refresh_ui(window, cx);
            }
            return true;
        }

        let handled = match key {
            "escape" => {
                self.cancel_tooltip_edit(window, cx);
                return true;
            }
            // 下面几支都会改字：进去先记一步，Ctrl+Z 才好退。
            "enter" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    editor.snapshot();
                    editor.split_line();
                }
                true
            }
            "backspace" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    editor.snapshot();
                    editor.backspace();
                }
                true
            }
            "delete" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    editor.snapshot();
                    editor.delete_forward();
                }
                true
            }
            "up" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    if shift {
                        editor.extend_selection();
                    } else if editor.collapse_selection(false) {
                        // 有选区时按方向键只是把选区收掉。
                    } else {
                        editor.move_up();
                    }
                }
                true
            }
            "down" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    if shift {
                        editor.extend_selection();
                    } else if editor.collapse_selection(true) {
                    } else {
                        editor.move_down();
                    }
                }
                true
            }
            "left" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    if shift {
                        editor.extend_selection();
                        editor.move_left();
                    } else if !editor.collapse_selection(false) {
                        editor.move_left();
                    }
                }
                true
            }
            "right" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    if shift {
                        editor.extend_selection();
                        editor.move_right();
                    } else if !editor.collapse_selection(true) {
                        editor.move_right();
                    }
                }
                true
            }
            "home" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    if shift {
                        editor.extend_selection();
                        editor.col = 0;
                    } else if !editor.collapse_selection(false) {
                        editor.col = 0;
                    }
                }
                true
            }
            "end" => {
                if let Some(editor) = self.tooltip_edit.as_mut() {
                    let len = editor.current().chars().count();
                    if shift {
                        editor.extend_selection();
                        editor.col = len;
                    } else if !editor.collapse_selection(true) {
                        editor.col = len;
                    }
                }
                true
            }
            // Ctrl / Alt 组合留给全局快捷键，别被模板编辑器吞掉。
            _ if control || keystroke.modifiers.alt => false,
            _ => {
                let typed = keystroke.key_char.clone();
                match typed {
                    Some(text) if !text.is_empty() => {
                        if let Some(editor) = self.tooltip_edit.as_mut() {
                            editor.snapshot();
                            for ch in text.chars() {
                                editor.insert_char(ch);
                            }
                        }
                        true
                    }
                    _ => false,
                }
            }
        };
        if handled {
            refresh_ui(window, cx);
        }
        handled
    }

    /// 模板编辑区：多行、带光标、点行定位。
    fn tooltip_editor(
        &self,
        target: TooltipTarget,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editing = matches!(&self.tooltip_edit, Some(editor) if editor.target == target);
        let lines = match (&self.tooltip_edit, editing) {
            (Some(editor), true) => editor.lines.clone(),
            _ => tooltip_lines_for(config, target, lang),
        };
        let caret = match (&self.tooltip_edit, editing) {
            (Some(editor), true) => Some((editor.row, editor.col)),
            _ => None,
        };
        // 选区（前 → 后），没在编辑 / 没选中时是 None。
        let selection = match (&self.tooltip_edit, editing) {
            (Some(editor), true) => editor.selection(),
            _ => None,
        };

        let rows: Vec<AnyElement> = lines
            .iter()
            .enumerate()
            .map(|(index, text)| {
                let col = caret.filter(|(row, _)| *row == index).map(|(_, col)| col);
                let tag = match target {
                    TooltipTarget::Normal => "n",
                    TooltipTarget::Muted => "m",
                };
                let chars: Vec<char> = text.chars().collect();
                let len = chars.len();
                let col = col.map(|col| col.min(len));
                let active = col.is_some();
                let caret_bar = || {
                    div()
                        .w(px(1.5))
                        .h(px(13.))
                        .flex_none()
                        .bg(theme::accent())
                        .into_any_element()
                };
                let is_selected = |glyph: usize| {
                    selection.is_some_and(|(start, end)| {
                        start <= (index, glyph) && (index, glyph) < end
                    })
                };
                // 选中跨行时，行尾那段空白也算在选区里 —— 不涂上看着是断开的。
                let tail_selected = selection.is_some_and(|(start, end)| {
                    let tail = (index, len);
                    start <= tail && tail < end
                });

                // 每行从左到右铺满：行首内边距（6px）→ 每个字的左右两半 → 行尾空白。
                // 中间不留接不到鼠标的缝，否则拖到缝上端点就不动了，像是「拖着拖着卡住」。
                // 只在左边留内边距：右边的留白交给行尾那块，不然那 6px 也会变成缝。
                let mut row = div()
                    .id(SharedString::from(format!("tooltip-line-{tag}-{index}")))
                    .flex()
                    .h(px(19.))
                    .pl(px(6.))
                    .rounded(px(3.))
                    .when(active, |style| style.bg(theme::surface_hover()))
                    .text_size(theme::fs(11.5))
                    .text_color(if text.is_empty() {
                        theme::text_tertiary()
                    } else {
                        theme::text_primary()
                    })
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            // 根节点那条「点别处提交」不该在点编辑区时触发。
                            cx.stop_propagation();
                            if !matches!(&this.tooltip_edit, Some(editor) if editor.target == target)
                            {
                                this.begin_tooltip_edit(target, window, cx);
                            }
                            if let Some(editor) = this.tooltip_edit.as_mut() {
                                // 命中行本身只会是行首那 6px 内边距（字和行尾空白各有自己的
                                // 命中区），所以这里按「行首」算，别把锚点丢到行尾。
                                editor.begin_selection(index, 0, event.modifiers.shift);
                            }
                            refresh_ui(window, cx);
                        }),
                    )
                    .on_mouse_move(cx.listener(
                        move |this, event: &gpui::MouseMoveEvent, window, cx| {
                            // 拖到行首那片留白上：端点收到行首。字和行尾各有命中区，
                            // 拖动时它们会先吃掉事件，轮不到这里。
                            drag_caret(this, target, index, 0, event, window, cx);
                        },
                    ));

                // 每个字都是一个小块，点到哪个字就把光标放到那个字前面 ——
                // 「点哪站哪」，不用字体度量（这套自绘文本拿不到每个字的坐标）。
                // 没在编辑时也照这样铺，否则「第一下点击」只能落到行尾。
                //
                // 拖动选择也靠它：一个字再切成左右两半（透明命中区），
                // 左半 = 光标在这个字前面、右半 = 这个字后面，按住拖过去就是选它。
                // 字块撑满整行高度（19px），这样上下不留缝，鼠标斜着拖不会突然卡住。
                for (glyph_index, ch) in chars.iter().enumerate() {
                    if col == Some(glyph_index) {
                        row = row.child(caret_bar());
                    }
                    let selected = is_selected(glyph_index);
                    let mut glyph = div()
                        .id(SharedString::from(format!(
                            "tooltip-glyph-{tag}-{index}-{glyph_index}"
                        )))
                        .relative()
                        .flex_none()
                        .flex()
                        .items_center()
                        .h(px(19.))
                        .when(selected, |style| style.bg(theme::accent_glow()))
                        .child(ch.to_string());

                    for right in [false, true] {
                        let to_col = glyph_index + usize::from(right);
                        glyph = glyph.child(
                            div()
                                .id(SharedString::from(format!(
                                    "tooltip-hit-{tag}-{index}-{glyph_index}-{}",
                                    u8::from(right)
                                )))
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .left(relative(if right { 0.5 } else { 0.0 }))
                                .w(relative(0.5))
                                .cursor(gpui::CursorStyle::IBeam)
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(
                                        move |this, event: &gpui::MouseDownEvent, window, cx| {
                                            cx.stop_propagation();
                                            if !matches!(
                                                &this.tooltip_edit,
                                                Some(editor) if editor.target == target
                                            ) {
                                                this.begin_tooltip_edit(target, window, cx);
                                            }
                                            if let Some(editor) = this.tooltip_edit.as_mut() {
                                                editor.begin_selection(
                                                    index,
                                                    to_col,
                                                    event.modifiers.shift,
                                                );
                                            }
                                            refresh_ui(window, cx);
                                        },
                                    ),
                                )
                                .on_mouse_move(cx.listener(
                                    move |this, event: &gpui::MouseMoveEvent, window, cx| {
                                        drag_caret(
                                            this, target, index, to_col, event, window, cx,
                                        );
                                    },
                                )),
                        );
                    }
                    row = row.child(glyph);
                }
                if col == Some(len) {
                    row = row.child(caret_bar());
                }
                // 行尾空白：撑满这一行剩下的宽度，点这里等于按 End。
                // 顺带负责「点空白也能进编辑」—— 一行字很短时，这点空白才是大头。
                let end = len;
                row = row.child(
                    div()
                        .id(SharedString::from(format!("tooltip-tail-{tag}-{index}")))
                        .flex_1()
                        .min_w(px(0.))
                        .h(px(19.))
                        .when(tail_selected, |style| style.bg(theme::accent_glow()))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(
                                move |this, event: &gpui::MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    if !matches!(
                                        &this.tooltip_edit,
                                        Some(editor) if editor.target == target
                                    ) {
                                        this.begin_tooltip_edit(target, window, cx);
                                    }
                                    if let Some(editor) = this.tooltip_edit.as_mut() {
                                        editor.begin_selection(index, end, event.modifiers.shift);
                                    }
                                    refresh_ui(window, cx);
                                },
                            ),
                        )
                        .on_mouse_move(cx.listener(
                            move |this, event: &gpui::MouseMoveEvent, window, cx| {
                                drag_caret(this, target, index, end, event, window, cx);
                            },
                        )),
                );
                row.into_any_element()
            })
            .collect();

        div()
            .id(SharedString::from(format!(
                "tooltip-box-{}",
                match target {
                    TooltipTarget::Normal => "n",
                    TooltipTarget::Muted => "m",
                }
            )))
            .mx(px(9.))
            .mb(px(4.))
            .py(px(3.))
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::border())
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _event, window, cx| {
                    cx.stop_propagation();
                    // 已经在编辑就别重来一遍 —— 那会把刚拖好的选区清掉。
                    if !matches!(&this.tooltip_edit, Some(editor) if editor.target == target) {
                        this.begin_tooltip_edit(target, window, cx);
                    }
                }),
            )
            // 松手就结束这次拖动：之后鼠标再滑过编辑区也不该改选区。
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(move |this, _event: &gpui::MouseUpEvent, _window, _cx| {
                    if let Some(editor) = this.tooltip_edit.as_mut() {
                        editor.drag = false;
                    }
                }),
            )
            .children(rows)
            .into_any_element()
    }

    /// 变量按钮：点一下插到光标处。
    ///
    /// 按钮上写的是**这一格会显示什么**（「网络名」「蓝牙设备」），点下去插进去的
    /// 才是 `{wifi_ssid}` / `{bluetooth}` 这种变量名。以前把裸变量摆在按钮上，
    /// 没人分得清 `{bluetooth}` 和 `{bt_devices}` 有什么区别，很容易把两个
    /// 内容一样的变量堆进同一行 —— 整条提示只有 127 个单元，堆重复内容会
    /// 把真正的设备名挤成半截。
    ///
    /// 头三个不是变量，是**对齐标记**：插到某一行里（写哪一行算哪一行），
    /// 那一行就按标记对齐，托盘的全局对齐方式对其它行照旧。标记本身不上屏。
    fn tooltip_chips(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        struct Chip {
            zh: &'static str,
            en: &'static str,
            token: &'static str,
            /// 对齐标记：换底色，一眼看出它不是内容。
            align: bool,
        }
        const fn chip(zh: &'static str, en: &'static str, token: &'static str) -> Chip {
            Chip {
                zh,
                en,
                token,
                align: false,
            }
        }
        const fn align_chip(zh: &'static str, en: &'static str, token: &'static str) -> Chip {
            Chip {
                zh,
                en,
                token,
                align: true,
            }
        }
        const CHIPS: &[Chip] = &[
            // 对齐标记（不是内容，只决定所在那一行怎么排）
            align_chip("左对齐", "Left", "{left}"),
            align_chip("居中", "Center", "{center}"),
            align_chip("右对齐", "Right", "{right}"),
            // 音量
            chip("读数", "Reading", "{detail}"),
            chip("音量", "Volume", "{volume}"),
            chip("百分比", "Percent", "{percent}"),
            chip("分贝", "dB", "{db}"),
            chip("静音标记", "Muted", "{muted}"),
            chip("刻度模式", "Scale", "{mode}"),
            chip("音量上限", "Cap", "{cap}"),
            // 设备
            chip("播放设备", "Device", "{device}"),
            chip("设备全名", "Device (full)", "{device_desc}"),
            chip("静音状态", "State", "{state}"),
            // 应用
            chip("发声应用", "Playing apps", "{apps}"),
            chip("应用数量", "App count", "{app_count}"),
            // 其它
            chip("时间", "Time", "{time}"),
            chip("名称", "Name", "{name}"),
            // WiFi / 蓝牙：摘要类变量「连上才有内容」，没连时整行会消失。
            chip("WiFi", "Wi-Fi", "{wifi}"),
            chip("WiFi 状态", "Wi-Fi state", "{wifi_state}"),
            chip("网络名", "Network", "{wifi_ssid}"),
            chip("信号", "Signal", "{wifi_signal}"),
            chip("IP 地址", "IP", "{wifi_ip}"),
            chip("蓝牙设备", "Bluetooth", "{bluetooth}"),
            chip("蓝牙状态", "Bluetooth state", "{bluetooth_state}"),
            chip("设备数量", "Device count", "{bt_count}"),
        ];
        let chips: Vec<AnyElement> = CHIPS
            .iter()
            .map(|chip| {
                let token = chip.token;
                div()
                    .id(SharedString::from(format!(
                        "tooltip-chip-{}",
                        token.trim_matches(['{', '}'])
                    )))
                    .px(px(6.))
                    .py(px(2.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(if chip.align {
                        theme::accent_glow()
                    } else {
                        theme::track()
                    })
                    .cursor_pointer()
                    .text_size(theme::fs(10.))
                    .text_color(if chip.align {
                        theme::accent()
                    } else {
                        theme::text_secondary()
                    })
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _event, window, cx| {
                            // 别让根节点把这次点击当成「点别处」而提交。
                            cx.stop_propagation();
                            this.insert_tooltip_text(token, window, cx);
                        }),
                    )
                    .child(lang.pick(chip.zh, chip.en))
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .flex_wrap()
            .gap(px(4.))
            .px(px(9.))
            .py(px(4.))
            .children(chips)
            .child(
                div()
                    .text_size(theme::fs(9.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "按钮上写的是它会显示的内容，点一下插到光标处（插进去的是变量名，下面的预览会显示实际效果）。左对齐 / 居中 / 右对齐只作用于它所在的那一行",
                        "Buttons say what they show; click to insert at the caret (the variable is inserted, the preview below shows the result). Left / Center / Right align only the line they sit on",
                    )),
            )
            .into_any_element()
    }

    /// 模板的实时预览（用当前设备、当前正在发声的应用算）。
    ///
    /// 没在编辑时预览配置里已经存的内容，编辑时才预览手上这份 —— 这样
    /// 刚打开这一页也能立刻看到效果，而不是空着一片。
    fn tooltip_preview_text(
        &self,
        target: TooltipTarget,
        config: &Config,
        snapshot: &Snapshot,
        lang: Lang,
        link: Option<&crate::platform::radio::LinkInfo>,
    ) -> String {
        let editing = matches!(&self.tooltip_edit, Some(editor) if editor.target == target);
        let lines = match (&self.tooltip_edit, editing) {
            (Some(editor), true) => editor.trimmed(),
            _ => match target {
                TooltipTarget::Normal => config.tooltip.lines.clone(),
                TooltipTarget::Muted => config.tooltip.muted_lines.clone(),
            },
        };
        let device = preview_device(snapshot, lang);
        let mut facts = crate::gui::tooltip_facts(snapshot, config, &device, link);
        let mut preview = config.tooltip.clone();
        preview.enabled = true;
        match target {
            TooltipTarget::Normal => preview.lines = lines,
            TooltipTarget::Muted => {
                preview.muted_enabled = true;
                preview.muted_lines = lines;
                facts.muted = true;
            }
        }
        render_tooltip(&preview, &facts, lang)
    }

    /// 一段预览：小标题 + 按行拆开的实际内容（空内容也明确写出来）。
    fn tooltip_preview(&self, text: String, lang: Lang) -> AnyElement {
        let lines: Vec<AnyElement> = if text.is_empty() {
            vec![
                div()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("（空，托盘上不显示文字）", "(empty — nothing shown)"))
                    .into_any_element(),
            ]
        } else {
            text.split("\r\n")
                .map(|line| {
                    // 居中靠补前导空格，而排版会把行首空格吃掉：预览里换成左内边距，
                    // 这样看到的缩进和托盘上那两行是一致的。
                    let lead = line.chars().take_while(|ch| *ch == ' ').count();
                    let body: String = line.chars().skip(lead).collect();
                    div()
                        .flex()
                        .items_center()
                        .h(px(15.))
                        .when(lead > 0, |row| row.pl(px(lead as f32 * 4.6)))
                        .text_size(theme::fs(11.))
                        .text_color(theme::text_secondary())
                        .child(body)
                        .into_any_element()
                })
                .collect()
        };
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .px(px(9.))
            .py(px(5.))
            .child(
                div()
                    .text_size(theme::fs(9.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("预览", "Preview")),
            )
            .children(lines)
            .into_any_element()
    }

    /// 「托盘提示」一整段：开关 + 变量按钮 + 两个多行模板（正常 / 静音）。
    fn tooltip_rows(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows: Vec<AnyElement> = Vec::new();

        let toggle = {
            let store = self.config.clone();
            self.toggle_row(
                "tooltip-enabled",
                lang.pick("自定义悬浮提示", "Custom tooltip"),
                // 打开后展开的编辑区已经说明了一切，这句解释是多余的。
                "",
                config.tooltip.enabled,
                move |window, cx| {
                    let lang = store.borrow().get().language;
                    let _ = store.borrow_mut().update(|config| {
                        config.tooltip.enabled = !config.tooltip.enabled;
                        // 第一次打开：把默认两行填进去，用户一进来就有东西可改。
                        if config.tooltip.enabled && config.tooltip.lines.is_empty() {
                            config.tooltip.lines =
                                default_tooltip_lines(lang, TooltipTarget::Normal);
                        }
                    });
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            )
        };
        rows.push(toggle);
        if !config.tooltip.enabled {
            return rows;
        }

        // 对齐：系统提示框没有对齐参数，居中 / 靠右靠逐行补空格做近似。
        // 想单独调某一行，就在那行里插一个对齐标记（下面变量条里那三个）。
        let align_row = {
            let store = self.config.clone();
            self.choice_row_owned(
                "tooltip-align",
                lang.pick("对齐方式", "Alignment"),
                lang.pick(
                    "居中 / 靠右会给短行补空格；自定义完全照编辑框里的空格显示",
                    "Center / right pad short lines with spaces; custom keeps your spacing as typed",
                ),
                vec![
                    (0u32, lang.pick("靠左", "Left").to_string()),
                    (1u32, lang.pick("居中", "Center").to_string()),
                    (2u32, lang.pick("靠右", "Right").to_string()),
                    (3u32, lang.pick("自定义", "Custom").to_string()),
                ],
                config.tooltip.align.index(),
                move |value, window, cx| {
                    let align = crate::config::TooltipAlign::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.tooltip.align = align);
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            )
        };
        // 模板编辑这一套（对齐 / 变量条 / 编辑框 / 预览）收进一张内嵌卡片，
        // 和「启动套用」那边开关展开的子项保持同一套版式。
        let link = crate::gui::link_info_now(cx);
        let preview = self.tooltip_preview_text(
            TooltipTarget::Normal,
            config,
            snapshot,
            lang,
            link.as_ref(),
        );
        rows.push(self.sub_group(vec![
            align_row,
            self.tooltip_chips(lang, cx),
            self.tooltip_editor(TooltipTarget::Normal, config, lang, cx),
            self.tooltip_preview(preview, lang),
        ]));

        // 静音是另一种状态，可以单独写一套。
        let muted_toggle = {
            let store = self.config.clone();
            self.toggle_row(
                "tooltip-muted",
                lang.pick("静音时单独显示", "Separate text when muted"),
                lang.pick(
                    "关掉就沿用上面那一套；打开后静音时用下面这份",
                    "Off reuses the text above; on shows the text below while muted",
                ),
                config.tooltip.muted_enabled,
                move |window, cx| {
                    let lang = store.borrow().get().language;
                    let _ = store.borrow_mut().update(|config| {
                        config.tooltip.muted_enabled = !config.tooltip.muted_enabled;
                        if config.tooltip.muted_enabled && config.tooltip.muted_lines.is_empty() {
                            config.tooltip.muted_lines =
                                default_tooltip_lines(lang, TooltipTarget::Muted);
                        }
                    });
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            )
        };
        rows.push(muted_toggle);
        if config.tooltip.muted_enabled {
            let preview =
                self.tooltip_preview_text(TooltipTarget::Muted, config, snapshot, lang, link.as_ref());
            rows.push(self.sub_group(vec![
                self.tooltip_editor(TooltipTarget::Muted, config, lang, cx),
                self.tooltip_preview(preview, lang),
            ]));
        }

        // 一句补充：摘要类变量没内容时整行消失（不是留个空行），
        // 这是「为什么我把蓝牙拖进去却没看到」的答案。
        rows.push(
            div()
                .px(px(9.))
                .pb(px(5.))
                .text_size(theme::fs(9.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "WiFi / 蓝牙那几颗只在真连上时才有内容 —— 没连的时候那一行整行不出现，不会留个空行。想同时显示名字和状态，把它们放在同一行、中间用空格隔开。",
                    "Wi-Fi / Bluetooth entries only have text while something is connected — an empty line is dropped instead of leaving a gap. To show name and state together, put them on one line, separated by a space.",
                ))
                .into_any_element(),
        );

        // 恢复默认：清空模板，再按语言填回内置内容。
        rows.push({
            let store = self.config.clone();
            let limit = if lang.is_en() {
                format!("Up to {MAX_TOOLTIP_LINES} lines, {MAX_TOOLTIP_LINE_CHARS} chars each")
            } else {
                format!("最多 {MAX_TOOLTIP_LINES} 行，每行 {MAX_TOOLTIP_LINE_CHARS} 个字符")
            };
            self.action_row(
                "tooltip-reset",
                lang.pick("恢复默认内容", "Restore default text"),
                limit,
                lang.pick("恢复", "Restore"),
                move |window, cx| {
                    let lang = store.borrow().get().language;
                    let _ = store.borrow_mut().update(|config| {
                        config.tooltip.lines = default_tooltip_lines(lang, TooltipTarget::Normal);
                        if config.tooltip.muted_enabled {
                            config.tooltip.muted_lines =
                                default_tooltip_lines(lang, TooltipTarget::Muted);
                        }
                    });
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            )
        });

        rows
    }

    /// 设备行：点一下切换默认播放设备，右侧小按钮禁用 / 启用。
    fn device_row(
        &self,
        device: &DeviceInfo,
        selected: bool,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let engine = self.engine.clone();
        let device_id = device.id.clone();
        let enabled = device.enabled;
        let name_color = if !enabled {
            theme::text_tertiary()
        } else if selected {
            theme::text_primary()
        } else {
            theme::text_secondary()
        };
        // 自定义名字之后，副标题换成系统原名（原名只在设置页里露出）。
        let (label, aliased, icon_name) = {
            let store = self.config.borrow();
            let cfg = store.get();
            (
                cfg.device_label(&device.id, &device.name),
                cfg.device_alias(&device.id).is_some(),
                device_icon_resolved(cfg, &device.id, device.kind).into_owned(),
            )
        };
        let renaming = self
            .device_rename
            .as_ref()
            .is_some_and(|(id, _)| *id == device.id);
        let subtitle = if aliased {
            DeviceLabel::Description(format!(
                "{}{}",
                lang.pick("原名：", "Original: "),
                device.name
            ))
        } else if device.description.is_empty() {
            DeviceLabel::Default
        } else {
            DeviceLabel::Description(device.description.clone())
        };

        // 换图标：和「改名」并排的小按钮。
        //
        // 左边那颗图标本身也能点（最直观），但 22px 的热区在一整行里太窄，
        // 点歪一下就把默认设备换掉了 —— 再给一个带文字的明确入口。
        let pick_icon = {
            let id = device.id.clone();
            let opening = self
                .icon_picker
                .as_ref()
                .is_some_and(|(other, _, _)| *other == device.id);
            div()
                .id(SharedString::from(format!(
                    "settings-device-icon-pick-{}",
                    device.id
                )))
                .flex_none()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .text_size(theme::fs(10.5))
                .cursor_pointer()
                .text_color(if opening {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.icon_picker = Some((
                            id.clone(),
                            event.position.x.as_f32(),
                            event.position.y.as_f32(),
                        ));
                        cx.notify();
                    }),
                )
                .child(lang.pick("图标", "Icon"))
        };

        // 改名：只在设置页里出现，点了就地编辑（中文走输入法）。
        let rename = {
            let id = device.id.clone();
            div()
                .id(SharedString::from(format!(
                    "settings-device-rename-{}",
                    device.id
                )))
                .flex_none()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .text_size(theme::fs(10.5))
                .cursor_pointer()
                .text_color(if renaming {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        // 别让这一下同时把设备切成默认设备。
                        cx.stop_propagation();
                        // 已经在改名：别把刚敲的字清空重来（换一行点的时候捕获相位
                        // 已经替上一行落过盘，这里 `None`）。
                        if this.device_rename.is_some() || this.rename_just_committed(&id) {
                            return;
                        }
                        // 从空白开始输入：系统原名往往几十个字符，留成前缀的话
                        // 光标在末尾，用户得先退格一路删完才能改名。
                        this.device_rename = Some((id.clone(), String::new()));
                        this.rename_cursor = 0;
                        this.text_marked = None;
                        this.focus.focus(window, cx);
                        cx.notify();
                    }),
                )
                .child(lang.pick("改名", "Rename"))
        };

        // 禁用 / 启用：走 IPolicyConfig::SetEndpointVisibility，和系统「声音」
        // 面板里右键「禁用设备」是同一件事。
        let power = {
            let engine = self.engine.clone();
            let power_id = device.id.clone();
            div()
                .id(SharedString::from(format!(
                    "settings-device-power-{}",
                    device.id
                )))
                .flex_none()
                .px(px(6.))
                .py(px(2.))
                .rounded(px(4.))
                .text_size(theme::fs(10.5))
                .cursor_pointer()
                .text_color(if enabled {
                    theme::text_tertiary()
                } else {
                    theme::accent()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    // 按钮长在整行里：这一下只切启用状态，别顺手换掉默认设备。
                    cx.stop_propagation();
                    engine.send(AudioCommand::SetDeviceEnabled {
                        device_id: power_id.clone(),
                        enabled: !enabled,
                    });
                    refresh_ui(window, cx);
                }))
                .child(if enabled {
                    lang.pick("禁用", "Disable")
                } else {
                    lang.pick("启用", "Enable")
                })
        };

        div()
            .id(SharedString::from(format!("settings-device-{}", device.id)))
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .cursor_pointer()
            .when(selected, |style| style.bg(theme::surface_hover()))
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, _| {
                // 已禁用的设备接不上音量接口，点它没有意义；
                // 正在改名的时候这一下也别把设备切走。
                if !enabled || this.device_rename.is_some() {
                    return;
                }
                // 还有一点：点别处落盘发生在这一下的**按下**阶段，等 `click` 来了
                // 改名态已经收掉了 —— 不拦一下，用户「点这一行来收尾改名」就顺手
                // 把默认播放设备换了。刚提交过的这一下不算切换。
                if this
                    .rename_commit_at
                    .is_some_and(|at| at.elapsed() < RENAME_CLICK_GRACE)
                {
                    return;
                }
                engine.send(AudioCommand::SetDefaultDevice {
                    device_id: device_id.clone(),
                });
            }))
            .child({
                let id = device.id.clone();
                div()
                    .id(SharedString::from(format!(
                        "settings-device-icon-{}",
                        device.id
                    )))
                    .size(px(24.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                            // 这一下只开图标选择器，别顺手把设备切成默认设备。
                            cx.stop_propagation();
                            this.icon_picker = Some((
                                id.clone(),
                                event.position.x.as_f32(),
                                event.position.y.as_f32(),
                            ));
                            cx.notify();
                        }),
                    )
                    .child(icon(
                        &icon_name,
                        18.0,
                        if selected {
                            theme::accent()
                        } else {
                            theme::text_secondary()
                        },
                    ))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    .child(if renaming {
                        self.rename_text_field(label.clone(), cx)
                    } else {
                        div()
                            .text_size(theme::fs(12.5))
                            .text_color(name_color)
                            .truncate()
                            .child(label.clone())
                            .into_any_element()
                    })
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .truncate()
                            .child(match subtitle {
                                DeviceLabel::Default => {
                                    if enabled {
                                        lang.pick("默认播放设备", "Default playback device")
                                            .to_string()
                                    } else {
                                        lang.pick("已禁用", "Disabled").to_string()
                                    }
                                }
                                DeviceLabel::Description(text) => text,
                            }),
                    ),
            )
            .when(selected, |style| {
                style.child(icon("check", 15.0, theme::accent()))
            })
            .child(pick_icon)
            .child(rename)
            .child(power)
            .into_any_element()
    }

    /// 快捷键行：连发勾选 + 标题 + 三组按键框，点哪一组就录哪一组
    /// （Backspace 解除绑定、Esc 放弃；媒体键也认）。
    ///
    /// 最前面那个方框管「按住不松手要不要连发」：勾上写进
    /// `hotkey_repeat_actions`，总闸（`hotkey_hold_repeat`）关着时一律不连发。
    fn hotkey_row(
        &self,
        id: &'static str,
        title: &'static str,
        slots: HotkeySlots,
        slot: HotkeySlot,
        action: crate::platform::hotkey::Action,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut chips = div().flex().items_center().gap(px(4.)).flex_none();
        for index in 0..HOTKEY_SLOTS {
            let hotkey = slots.get(index);
            let capturing = self.capturing == Some((slot, index));
            let text = if capturing {
                lang.pick("按键…", "Press…").to_string()
            } else {
                crate::platform::hotkey::display_text(hotkey)
                    .unwrap_or_else(|| lang.pick("未设置", "Not set").to_string())
            };
            let mut chip = div()
                .id(SharedString::from(format!("{id}-{index}")))
                // 三格等宽、铺满右侧那一段：左边名字区本来就很空，
                // 按钮窄了反而难认（「Ctrl+Alt+Num0」要完整放得下）。
                .w(px(124.))
                .px(px(4.))
                .py(px(3.))
                .rounded(px(theme::RADIUS_SMALL))
                .bg(if capturing {
                    theme::accent()
                } else {
                    theme::track()
                })
                .text_size(theme::fs(10.))
                .text_color(if capturing || !hotkey.is_empty() {
                    theme::text_primary()
                } else {
                    theme::text_tertiary()
                })
                .cursor_pointer()
                .hover(|style| style.opacity(0.8))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.begin_capture(slot, index, window, cx)
                }));

            // 录入中：右边贴一个小 ×，点它直接清空格子 —— 比记「按 Backspace」好找，
            // 也不用先退出录制。
            //
            // 用绝对定位 + `occlude()` 叠在格子上：格子自己挂着 `on_click`（点了开始录），
            // 里面再嵌一个可点的子元素，命中会被外层吃掉（这个项目里踩过好几次）。
            // 按下就处理、顺手 stop_propagation，外层就不会又开一次录制。
            if capturing {
                // 右边留出 × 的位置，别让「按键…」压到它底下。
                chip = chip.relative().pr(px(18.)).child(
                    div()
                        .id(SharedString::from(format!("{id}-{index}-clear")))
                        .absolute()
                        .right(px(2.))
                        .top(px(1.))
                        .size(px(14.))
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(3.))
                        .cursor_pointer()
                        .text_size(theme::fs(10.5))
                        .text_color(theme::text_primary())
                        .hover(|style| {
                            style
                                .bg(theme::surface_active())
                                .text_color(theme::danger())
                        })
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.just_cleared = Some((slot, index, std::time::Instant::now()));
                                this.commit_capture(Hotkey::default(), window, cx);
                            }),
                        )
                        .child("×"),
                );
            }
            chip = chip.text_center().truncate().child(text);
            chips = chips.child(chip);
        }

        // 连发勾选：配置里存的是动作名（`Action::key`），点一下增删一项。
        //
        // 「勾没勾」只看名单里有没有这个动作，跟总闸（`hotkey_hold_repeat`）无关 ——
        // 总闸只是把它暂停，不该顺手把每个人挑过的键清掉；关掉再打开，原来勾的还在。
        let hold_on = self.config.borrow().get().hotkey_hold_repeat;
        let repeat_on = self
            .config
            .borrow()
            .get()
            .hotkey_repeat_actions
            .iter()
            .any(|name| name == action.key());
        let toggle_repeat = self.bind(move |config| {
            let name = action.key().to_string();
            match config
                .hotkey_repeat_actions
                .iter()
                .position(|item| *item == name)
            {
                Some(index) => {
                    config.hotkey_repeat_actions.remove(index);
                }
                None => config.hotkey_repeat_actions.push(name),
            }
        });
        let check_box = div()
            .id(SharedString::from(format!("{id}-repeat")))
            .flex_none()
            .size(px(14.))
            .rounded(px(3.5))
            .border(px(1.))
            .border_color(if repeat_on {
                theme::accent()
            } else {
                theme::border_strong()
            })
            .bg(if repeat_on {
                theme::accent()
            } else {
                theme::surface_sunken()
            })
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| style.border_color(theme::accent()))
            .on_click(move |_, window, cx| toggle_repeat(window, cx))
            .on_hover(cx.listener(move |this, hovered: &bool, _window, cx| {
                let next = if *hovered {
                    Some(id)
                } else if this.repeat_tip == Some(id) {
                    None
                } else {
                    this.repeat_tip
                };
                if this.repeat_tip != next {
                    this.repeat_tip = next;
                    cx.notify();
                }
            }))
            .when(repeat_on, |style| {
                style.child(icon("check", 11.0, theme::text_primary()))
            });

        // 悬浮气泡：光标停在方框上才画出来。
        //
        // 位置跟着行内坐标走（`left(26)` = 方框右边留 4px），高度顶满整行 ——
        // 不越界才不会被下一行或卡片的 `overflow_hidden` 盖掉。
        let tip_on = self.repeat_tip == Some(id);
        let tip = div()
            .absolute()
            .left(px(26.))
            .top(px(0.))
            .bottom(px(0.))
            .pl(px(7.))
            .pr(px(9.))
            .flex()
            .items_center()
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::surface_elevated())
            .border(px(1.))
            .border_color(theme::border())
            .text_size(theme::fs(10.))
            .text_color(theme::text_secondary())
            .child(lang.pick(
                "按住这个键不松手时连续触发",
                "Repeats while the key is held down",
            ));

        div()
            .id(SharedString::from(id))
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            // 勾选这一列只在「按住连续触发」开着时出现：关掉之后整列收起，
            // 行也回到原来那样紧凑。
            .when(hold_on, |row| row.child(check_box))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(12.5))
                    .text_color(theme::text_primary())
                    .truncate()
                    .child(title),
            )
            .child(chips)
            // 最后画：压在标题上面，才像一条浮出来的提示。
            .when(hold_on && tip_on, |row| row.child(tip))
            .into_any_element()
    }

    /// 开始录制某个快捷键。
    ///
    /// 录之前先把手上的全局热键全撤掉：已经注册的组合会被系统直接截走，
    /// 设置窗口根本收不到（EarTrumpet 的 `HotkeyManager.Pause` 同理）。
    /// 媒体键则相反：`RegisterHotKey` 收不到它们，让低级钩子在录制期间接管。
    fn begin_capture(
        &mut self,
        slot: HotkeySlot,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 刚被 × 清掉的那一格：紧接着冒上来的 click 别再开录制。
        if let Some((last_slot, last_index, at)) = self.just_cleared {
            if last_slot == slot
                && last_index == index
                && at.elapsed() < std::time::Duration::from_millis(400)
            {
                return;
            }
        }
        self.capturing = Some((slot, index));
        self.focus.focus(window, cx);
        crate::platform::hotkey::apply(&[]);
        crate::platform::hotkey::set_capturing(true);
        refresh_ui(window, cx);
    }

    /// 放弃录制：热键注册按配置原样恢复。
    fn cancel_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.capturing.take().is_none() {
            return;
        }
        crate::platform::hotkey::set_capturing(false);
        let config = self.config.borrow().get().clone();
        crate::platform::hotkey::apply_config(&config);
        window.blur();
        refresh_ui(window, cx);
    }

    /// 当前是否在录快捷键（全局快捷键派发时先问这个）。
    pub fn is_capturing(&self) -> bool {
        self.capturing.is_some()
    }

    /// 收下一个按键并落子（媒体键由钩子送进来时走这条路）。
    pub fn accept_captured(&mut self, hotkey: Hotkey, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_capture(hotkey, window, cx);
    }

    /// 记下组合、落盘、重新注册，退出录制。
    fn commit_capture(&mut self, hotkey: Hotkey, window: &mut Window, cx: &mut Context<Self>) {
        let Some((slot, index)) = self.capturing.take() else {
            return;
        };
        crate::platform::hotkey::set_capturing(false);
        let store = self.config.clone();
        let _ = store
            .borrow_mut()
            .update(|config| slot.set(config, index, hotkey));
        let config = store.borrow().get().clone();
        crate::platform::hotkey::apply_config(&config);
        window.blur();
        refresh_ui(window, cx);
    }

    /// 录制状态下的按键：照搬 EarTrumpet 的 `HotkeyViewModel.OnPreviewKeyDown`。
    fn handle_capture_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.capturing.is_none() {
            return;
        }
        let keystroke = &event.keystroke;

        // Tab 永远让出去（EarTrumpet 同样直接 return，不消费）。
        if keystroke.key == "tab" {
            return;
        }
        // 其余按键全部吃掉，别让 gpui 把它当成快捷键或文本输入。
        cx.stop_propagation();

        // Backspace：解除这一格的绑定（界面上的提示也是这么写的）。
        if keystroke.key == "backspace" {
            self.commit_capture(Hotkey::default(), window, cx);
            return;
        }
        // Esc：放弃本次录制，原来绑着的键保持不动。
        if keystroke.key == "escape" {
            self.cancel_capture(window, cx);
            return;
        }

        let Some((key, needs_shift)) = crate::platform::hotkey::vk_for_key_name(&keystroke.key)
        else {
            // 只按修饰键（或认不出的键）：不落子，继续等主键。
            return;
        };
        // gpui 只给字符，`Numpad0` 和主键盘的 `0` 都是 `"0"` —— 再问一次系统，
        // 按住的是小键盘那颗就记小键盘的键码，两者不会互相顶掉。
        let (key, needs_shift) =
            crate::platform::hotkey::resolve_numpad(&keystroke.key, key, needs_shift);
        let mut mods = modifiers_bits(&keystroke.modifiers);
        if needs_shift {
            mods |= MOD_SHIFT;
        }
        self.commit_capture(Hotkey::new(mods, key), window, cx);
    }

    /// 开关打开后展开的子项统一包成这种内嵌小卡片。
    ///
    /// 版式和启动页的设备名单一致：比 section 的 `surface_sunken` 亮一档 + 一圈描边，
    /// 左右各缩进 5px，形成「卡片里的卡片」—— 一眼能看出这些行属于上面那个开关，
    /// 而不是和开关平级的另一项设置。
    fn sub_group(&self, children: Vec<AnyElement>) -> AnyElement {
        div()
            .mx(px(5.))
            .my(px(4.))
            .p(px(3.))
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::surface_elevated())
            .border_1()
            .border_color(theme::border_strong())
            .children(children)
            .into_any_element()
    }

    /// 页面内的分页签（快捷键：音频 / 屏幕；外观：界面 / 面板 / 托盘）。
    ///
    /// 样式是分段控件：一整条 `track` 底，选中的那格升到 `accent_soft`。
    /// 页签只是界面状态，不落进配置 —— 每次打开都从第一页开始。
    fn tab_bar(
        &self,
        id: &'static str,
        tabs: &'static [(&'static str, &'static str)],
        active: usize,
        target: TabTarget,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .flex_none()
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track());
        for (index, &(zh, en)) in tabs.iter().enumerate() {
            let on = index == active;
            row = row.child(
                div()
                    .id(SharedString::from(format!("{id}-{index}")))
                    .flex_1()
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(theme::fs(11.5))
                    .when(on, |style| {
                        style
                            .bg(theme::accent_soft())
                            .text_color(theme::text_primary())
                    })
                    .when(!on, |style| style.text_color(theme::text_secondary()))
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        let page = match target {
                            TabTarget::Shortcuts => {
                                this.shortcut_tab = index;
                                Page::Shortcuts
                            }
                            TabTarget::Devices => {
                                this.device_tab = index;
                                // 显示器那个页签先把亮度重读一遍：别把开机时的那次
                                // 失败一直挂在页面上。
                                if index == 1 {
                                    crate::gui::refresh_displays(cx);
                                }
                                Page::Devices
                            }
                            TabTarget::Volume => {
                                this.volume_tab = index;
                                Page::Volume
                            }
                        };
                        // 换页签等于换一整页内容：滚动位置跟着回到顶部，
                        // 否则新内容一上来就停在半截。
                        this.scrolls[page.index()].set_offset(gpui::point(px(0.), px(0.)));
                        this.bump_page_anim();
                        refresh_ui(window, cx);
                    }))
                    .child(lang.pick(zh, en)),
            );
        }
        row.into_any_element()
    }

    fn section(
        &self,
        title: &'static str,
        icon_name: &'static str,
        children: Vec<AnyElement>,
    ) -> AnyElement {
        // 整个大类套一层外框（标题也圈在里面）：
        //
        //   页面（surface_window）
        //   └ 大类（surface_sunken + 细边框）
        //     └ 子卡片（surface_elevated + 亮边框，见 `sub_group`）
        //
        // 以前只有子卡片有底色，大类之间就靠标题那一行小字分界，扫一眼看不出
        // 哪几行属于同一组。外框一加，「开关 + 它展开的子项」自然成了一个小盒。
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(5.))
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface_sunken())
            .p(px(7.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(2.))
                    .child(icon(icon_name, 12.0, theme::text_tertiary()))
                    .child(
                        div()
                            .text_size(theme::fs(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_tertiary())
                            .child(title),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .rounded(px(theme::RADIUS_ROW))
                    .p(px(3.))
                    .children(children),
            )
            .into_any_element()
    }
}

enum DeviceLabel {
    Default,
    Description(String),
}

/// GPUI 的修饰符状态转成 `RegisterHotKey` 的 MOD_* 位。
fn modifiers_bits(modifiers: &Modifiers) -> u32 {
    let mut bits = 0;
    if modifiers.control {
        bits |= MOD_CONTROL;
    }
    if modifiers.alt {
        bits |= MOD_ALT;
    }
    if modifiers.shift {
        bits |= MOD_SHIFT;
    }
    if modifiers.platform {
        bits |= MOD_WIN;
    }
    bits
}

/// 改完配置后立刻重画。
///
/// `App::refresh_windows()` 只是把窗口内部标记置脏；这个 gpui 版本在 Windows 上
/// 还要一条 WM_PAINT 才会真的走到绘制，否则界面要等到下一次尺寸/位置变化
/// （也就是用户拖一下窗口）才更新。`post_repaint` 补的就是这条消息。
fn refresh_ui(window: &mut Window, cx: &mut App) {
    cx.refresh_windows();
    crate::windows::platform::post_repaint(window);
}

/// 内置音效的名字：就是听感，不用再解释。
fn sound_style_label(style: crate::config::VolumeSoundStyle, lang: Lang) -> &'static str {
    use crate::config::VolumeSoundStyle;
    match style {
        VolumeSoundStyle::Click => lang.pick("轻点", "Click"),
        VolumeSoundStyle::Tick => lang.pick("滴答", "Tick"),
        VolumeSoundStyle::Pop => lang.pick("气泡", "Pop"),
        VolumeSoundStyle::Wood => lang.pick("木鱼", "Wood"),
        VolumeSoundStyle::Ratchet => lang.pick("棘轮", "Ratchet"),
        VolumeSoundStyle::Blip => lang.pick("电子", "Blip"),
        VolumeSoundStyle::Chime => lang.pick("铃音", "Chime"),
        VolumeSoundStyle::Custom => lang.pick("自定义", "Custom"),
    }
}

/// 会话 key → 能看的短名字。
///
/// 响度均衡的设置页要列出「单独设置过」的应用，应用没在跑时快照里就查不到名字，
/// 只能从 key 里抠：`exe:c:\a\b\player.exe` → `player.exe`。
fn app_key_file_name(key: &str) -> String {
    key.strip_prefix("exe:")
        .and_then(|path| path.rsplit(['\\', '/']).next())
        .filter(|name| !name.is_empty())
        .unwrap_or(key)
        .to_string()
}

/// 换配色之后重画**所有**窗口：设置窗、音量面板、亮度窗、托盘菜单、OSD。
///
/// `refresh_ui` 只补自己这一条 WM_PAINT —— 换主题时开着的音量面板 / 提示条
/// 会停在旧配色上，看着就像「点了没反应」。
fn repaint_theme(window: &mut Window, cx: &mut App) {
    crate::gui::repaint_windows(cx);
    crate::windows::platform::post_repaint(window);
}

/// 小节标题：一行粗一点的标题 + 一句说明，右边不挂控件。
///
/// 主题预设删掉之后，「亮色主题 / 深色主题」只剩下面那两行色块，
/// 得有个东西把两组分开，否则两行「背景色 / 强调色」看着像重复了。
fn section_row(title: &str, description: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(px(2.))
        .px(px(9.))
        .pt(px(10.))
        .pb(px(2.))
        .child(
            div()
                .text_size(theme::fs(13.))
                .text_color(theme::text_primary())
                .child(title.to_string()),
        )
        .child(
            div()
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(description.to_string()),
        )
        .into_any_element()
}

/// 黑名单改了以后同步给钩子线程。
///
/// 钩子里拿不到 gpui 的全局配置，它自己存了一份快照；不刷新的话
/// 「名单里加了程序、低级钩子照样吞键」这种症状看着像没生效。
fn sync_blocklist(store: &ConfigStore) {
    let config = store.get().clone();
    crate::platform::hotkey::apply_config(&config);
}

/// 空闲多久之后切页才重新播淡入。
///
/// 上一段淡入本身是 `PAGE_FADE_MS`，再加一点余量：真正连点（人手 150~300ms
/// 一下）时上一段还在跑或者刚收尾，这时候不该再起一段新的 —— 否则画面就一直
/// 在「半透明 → 刚浮现」里打转，看着像卡住。超过这个间隔才算是「停了一下，
/// 现在想看新的一页」，那时候动画才有意义。
fn page_fade_rearm_ms() -> u64 {
    PAGE_FADE_MS + 120
}

/// 这一次换页要不要跳过淡入：上一段淡入还没收尾（间隔小于
/// [`page_fade_rearm_ms`]）就跳。
///
/// 抽成纯函数是为了能测 —— 时间相关的行为最容易在改别处时悄悄坏掉。
fn page_fade_should_skip(last: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    last.is_some_and(|last| {
        // `saturating_duration_since`：万一拿到的时刻比现在还晚（理论上不会），
        // 别算出负数，当成「刚点完」处理。
        now.saturating_duration_since(last).as_millis() < u128::from(page_fade_rearm_ms())
    })
}

impl Settings {
    /// 换页 / 换页签都走这里：序号 +1，并记下时间、判这次要不要跳过淡入。
    ///
    /// 连点时**直接一帧到位**：内容瞬间就是满的，用户看到的每一击都有回应；
    /// 停手之后再点，动画照旧。
    fn bump_page_anim(&self) {
        self.page_anim.set(self.page_anim.get().wrapping_add(1));
        let now = std::time::Instant::now();
        self.page_fade_skip
            .set(page_fade_should_skip(self.page_anim_at.get(), now));
        self.page_anim_at.set(Some(now));
    }

    /// 切到某一页：侧栏的格子、左下角那块版本号都走这里。
    ///
    /// 有些页进来要顺手做点事（重读亮度、重扫配置档），集中在一处收口，
    /// 免得两条入口行为不一样。
    /// 直接落到「关于」页（托盘右键那一项走这条）。
    ///
    /// 设置窗已经开着时也一样：`open_page` 内部会做滚动对齐，切过去不会停在原页。
    pub fn go_about(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_page(Page::About, window, cx);
    }

    fn open_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        if self.page == page {
            return;
        }
        self.page = page;
        self.bump_page_anim();
        // 显示器那一签先把亮度重读一遍：别把开机时的那次失败一直挂在页面上。
        if page == Page::Devices && self.device_tab == 1 {
            let at = std::time::Instant::now();
            crate::gui::refresh_displays(cx);
            if fps_probe_enabled() {
                crate::platform::hotkey::trace(&format!(
                    "page {:?}: refresh_displays {:.1}ms",
                    page,
                    at.elapsed().as_secs_f32() * 1000.0
                ));
            }
        }
        // 配置页：进来重扫一次 `Configs/`（外面拖进来 / 删掉的文件也能看到），
        // 顺手把上一次没输完的名字、待确认的删除都收掉。
        if page == Page::Profiles {
            let at = std::time::Instant::now();
            self.reload_profiles();
            if fps_probe_enabled() {
                crate::platform::hotkey::trace(&format!(
                    "page {:?}: reload_profiles {:.1}ms",
                    page,
                    at.elapsed().as_secs_f32() * 1000.0
                ));
            }
            self.profile_rename = None;
            self.profile_new = None;
            self.profile_pending_delete = None;
            self.profile_swap = None;
            self.profile_copy = None;
        }
        // 别的页也有「设为主配置」「删除」的确认框开着走过场的情况：换页就收掉。
        if page != Page::Profiles {
            self.profile_swap = None;
            self.profile_pending_delete = None;
            self.profile_copy = None;
        }
        // 窗口矮、侧栏滚过一半时，换到的这格可能正好在视野外 —— 滚回来，
        // 否则切完页看不出自己现在在哪一项。
        if let Some(index) = Page::ALL
            .iter()
            .copied()
            .filter(|page| *page != Page::About)
            .position(|item| item == page)
        {
            self.nav_scroll.scroll_to_item(index);
        }
        refresh_ui(window, cx);
    }

    /// 左栏一格：图标 + 名称，选中的那格底色亮起来。
    fn nav_button(&self, page: Page, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let active = self.page == page;
        div()
            .id(SharedString::from(format!("settings-nav-{}", page.id())))
            .h(px(NAV_HEIGHT))
            .w_full()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(10.))
            .rounded(px(theme::RADIUS_ROW))
            .cursor_pointer()
            .when(active, |style| style.bg(theme::accent_soft()))
            .when(!active, |style| {
                style.hover(|style| style.bg(theme::surface_hover()))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.open_page(page, window, cx);
            }))
            .child(icon(
                page.icon(),
                15.0,
                if active {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                },
            ))
            .child(
                div()
                    .text_size(theme::fs(12.5))
                    .text_color(if active {
                        theme::text_primary()
                    } else {
                        theme::text_secondary()
                    })
                    .truncate()
                    .child(page.title(lang)),
            )
            .into_any_element()
    }

    /// 左侧导航栏：上面是分页，左下角那两行（程序名 + 版本）本身就是「关于」的入口。
    ///
    /// 「关于」是看一眼就走的信息页，不跟日常要点的分页抢同一列；而版本号本来就长在
    /// 那个角上 —— 同一件事占两个位置没意义，干脆合成一块：报版本，也点得进去。
    ///
    /// 上面那串要能滚：窗口压矮时 11 格放不下，不滚的话底下几格连同版本块一起被切掉，
    /// 用户看到的是「选项少了」。滚起来还不够 —— 得让人**看**得出下面还有：
    /// 右缘浮一根细滚动条，内容装得下时它自己就不画（`Scrollbar::metrics` 的判据）。
    fn sidebar(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let mut nav = div()
            .id("settings-nav")
            .flex()
            .flex_col()
            .gap(px(NAV_GAP))
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.nav_scroll)
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()));
        for page in Page::ALL.iter().copied().filter(|page| *page != Page::About) {
            nav = nav.child(self.nav_button(page, lang, cx));
        }

        div()
            .id("settings-sidebar")
            .w(px(SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme::border())
            .bg(theme::surface_sunken())
            .p(px(8.))
            // 导航区单独包一层：滚动条绝对定位浮在它右缘，不占 168px 里的宽度
            // （侧栏本来就窄，再让 6px 给滚动条，标题就得截断了）。
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(nav)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .right(px(-4.))
                            .w(px(NAV_SCROLLBAR_SLOT))
                            .child(self.scrollbar_column(&self.nav_scroll, 4, true)),
                    ),
            )
            .child(self.about_footer(lang, cx))
            .into_any_element()
    }

    /// 左下角的「关于」入口 —— 顺带报版本号。
    ///
    /// 以前是一行「Bolume 0.98 …… 关于」的纯文字：既不像按钮，也没说清点进去干什么，
    /// 版本号还占了主位。现在反过来：
    ///
    /// - 左边一个 ⓘ 徽章（圆形感叹号，信息页的通用符号），一眼知道这是「关于」；
    /// - 中间两行：上行写「关于」（主体，字号最大），下行才是 `Bolume 0.98`；
    /// - 右边一个 `›`：右箭头是「点进去」的符号，比 hover 变色更早说明问题；
    /// - 整块有描边，hover 提亮底 + 描边，选中时和导航格一样用强调色。
    ///
    /// 侧栏底色是 `surface_sunken`，光靠 hover 是看不出可点的，所以描边不能省。
    fn about_footer(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let active = self.page == Page::About;
        // 后台查到新版本没有（自动检测只点红点、不弹卡，见 `gui::finish_check_updates`）。
        //
        // 红点跟着「自动检查更新」那个开关走：用户可以一键关掉提醒。手动点「检测」
        // 查到的版本已经用卡片当面说过了，关着开关时不必再挂个点。
        let has_update = self.config.borrow().get().check_updates
            && matches!(
                crate::update::state(),
                crate::update::CheckState::Available(_)
            );
        div()
            .id("settings-about-footer")
            .w_full()
            .flex_none()
            .mt(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(7.))
            .py(px(6.))
            .rounded(px(theme::RADIUS_ROW))
            .border_1()
            .border_color(if active {
                theme::accent()
            } else {
                theme::border()
            })
            .cursor_pointer()
            .when(active, |style| style.bg(theme::accent_soft()))
            .when(!active, |style| {
                style.hover(|style| {
                    style
                        .bg(theme::surface_hover())
                        .border_color(theme::border_strong())
                })
            })
            .on_click(
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_page(Page::About, window, cx);
                }),
            )
            // ⓘ：信息页的通用符号。选中时实心强调色，平时是低调的灰底。
            //
            // 右上角那个红点是「后台查到新版本了」的唯一提示：自动检测不弹卡（见
            // `gui::finish_check_updates`），进设置一眼就能看见这里亮着。查到之后
            // 不进「关于」也没关系，红点会一直挂着，直到更新装完或下一轮查不到。
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(
                        div()
                            .size(px(20.))
                            .flex_none()
                            .rounded(px(theme::RADIUS_SMALL))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(if active {
                                theme::accent()
                            } else {
                                theme::muted_fill()
                            })
                            .child(icon(
                                "info",
                                12.,
                                if active {
                                    theme::surface()
                                } else {
                                    theme::text_secondary()
                                },
                            )),
                    )
                    .when(has_update, |style| {
                        style.child(
                            div()
                                .absolute()
                                .top(px(-2.))
                                .right(px(-2.))
                                .size(px(7.))
                                .rounded(px(3.5))
                                .bg(theme::danger())
                                .border_1()
                                .border_color(theme::surface_sunken()),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::fs(12.))
                            .text_color(if active {
                                theme::accent()
                            } else {
                                theme::text_primary()
                            })
                            .child(lang.pick("关于", "About")),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::fs(10.))
                            .text_color(theme::text_tertiary())
                            .child(format!("Bolume {}", crate::version())),
                    ),
            )
            // 右箭头：菜单 / 导航里「还能往里走」的写法，比 hover 更早表态。
            .child(icon(
                "chevron-right",
                10.,
                if active {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                },
            ))
            .into_any_element()
    }

    /// 设备列表（没设备时给一行占位）。
    /// 设备列表：活动设备一组，已禁用的单独放一组（方便再启用回来）。
    fn device_list(
        &self,
        snapshot: &Snapshot,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>) {
        let mut active = Vec::new();
        let mut disabled = Vec::new();
        for device in &snapshot.devices {
            if device.enabled {
                let selected = Some(device.id.as_str()) == snapshot.current_device_id.as_deref();
                active.push(self.device_row(device, selected, lang, cx));
            } else {
                disabled.push(self.device_row(device, false, lang, cx));
            }
        }
        if active.is_empty() {
            active.push(
                div()
                    .px(px(12.))
                    .py(px(12.))
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("没有检测到播放设备", "No playback devices found"))
                    .into_any_element(),
            );
        }
        (active, disabled)
    }

    fn general_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // 开机自启显示的是系统里的**实际**状态，不是配置里那个布尔值：
        // 任务管理器「启动」页里改过、或者在任务计划程序里删过任务之后，
        // 配置并不知道 —— 用户关掉再打开，这里显示的还是老样子就成了谎话。
        // 开关的翻转方向也按实际状态算，免得配置落后一格时点一下「反着来」。
        //
        // 方式同理：实际登记在哪边就显示哪边（都没有时按配置里记的那个）。
        let method = crate::platform::autostart::detected().unwrap_or(config.launch_method);
        let autostart_on = crate::platform::autostart::is_enabled(method);
        // 启动时提权：任务那两档把它写进任务定义的 RunLevel，注册表那档往 Run 值里加参数。
        let admin = config.run_as_admin;
        let autostart = self.toggle_row(
            "toggle-autostart",
            lang.pick("开机自动启动", "Launch at login"),
            lang.pick(
                "登录 Windows 后自动在托盘运行",
                "Start in the tray after you sign in",
            ),
            autostart_on,
            self.bind(move |config| {
                let enable = !autostart_on;
                config.launch_at_login = enable;
                // 顺手把方式也按实际登记的那个写回去：配置落后一格时（系统里是
                // 注册表、配置记着计划任务），照配置开就会在系统里留下两条。
                config.launch_method = method;
                crate::platform::autostart::set_enabled(method, enable, config.run_as_admin);
            }),
        );

        // 两档：注册表 / 计划任务（登录）。「系统启动时启动」已下线 —— 那一档要管理员
        // 注册、还要跨会话交接，远端机器上问题多，不做了。
        let launch_method = {
            let store = self.config.clone();
            self.choice_row_owned(
                "launch-method",
                lang.pick("选择开机自启方式", "Pick the launch method"),
                lang.pick(
                    "用户登录时启动由任务计划程序在会话建立时拉起，比普通开机启动快一两秒",
                    "Sign-in start is launched by Task Scheduler as soon as your session exists — a second or two ahead of the standard startup entry",
                ),
                vec![
                    (0u32, lang.pick("普通开机启动", "Standard start").to_string()),
                    (
                        1u32,
                        lang.pick("用户登录时启动[任务计划程序]", "At sign-in [Task Scheduler]")
                            .to_string(),
                    ),
                ],
                method.index(),
                move |value, window, cx| {
                    let next = crate::config::LaunchMethod::from_index(value);
                    let now = crate::platform::autostart::detected()
                        .unwrap_or(store.borrow().get().launch_method);
                    if next == now {
                        return;
                    }
                    let (was_on, admin) = {
                        let store = store.borrow();
                        (
                            crate::platform::autostart::is_enabled(now),
                            store.get().run_as_admin,
                        )
                    };
                    // 三档互斥：先把原来那条彻底撤掉，开着的话再在新方式上建一条。
                    // 顺序不能反 —— 中间那一下会两条同时在，启动两次。
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.launch_method = next);
                    crate::platform::autostart::set_enabled(now, false, admin);
                    if was_on {
                        crate::platform::autostart::set_enabled(next, true, admin);
                    }
                    refresh_ui(window, cx);
                },
            )
        };

        // 启动时以管理员运行。计划任务那一档靠 RunLevel（任务计划程序静默提权），
        // 注册表那档只能自己 runas 重开一次。
        let run_as_admin = {
            let store = self.config.clone();
            self.toggle_row(
                "toggle-run-as-admin",
                lang.pick("启动时以管理员运行", "Run as administrator at startup"),
                lang.pick(
                    "以最高权限启动；计划任务方式静默提权，注册表方式需 UAC 确认",
                    "Start with highest privileges; scheduled tasks raise it silently, a Run key asks for UAC once",
                ),
                admin,
                move |window, cx| {
                    let (on, method, enabled) = {
                        let mut store = store.borrow_mut();
                        let on = !store.get().run_as_admin;
                        let _ = store.update(|config| config.run_as_admin = on);
                        let config = store.get();
                        (on, config.launch_method, config.launch_at_login)
                    };
                    // 任务里的 RunLevel 和 Run 值里的参数都是登记时写死的，改完得重登一次。
                    if enabled {
                        crate::platform::autostart::set_enabled(method, true, on);
                    }
                    refresh_ui(window, cx);
                },
            )
        };

        // 没提权时的提示：只在「刚试过需要管理员权限的那件事、而且失败了」时出现，
        // 换成不需要权限的选项之后自动消失。用警示色 —— 这一句是「刚才没成功」，
        // 不是那种可以略过的小字说明。
        let admin_hint = crate::platform::autostart::admin_denied().then(|| {
            div()
                .px(px(9.))
                .pb(px(3.))
                .pt(px(1.))
                .text_size(theme::fs(10.5))
                .text_color(theme::danger())
                .child(lang.pick(
                    "需要管理员权限：请以管理员身份重新运行 Bolume",
                    "Administrator rights required — restart Bolume as administrator",
                ))
                .into_any_element()
        });

        // 「失去焦点时收起面板」和「应用列表」那两个开关都属于面板，
        // 摆在「面板」页里（是「这块面板怎么表现」，不是「软件怎么表现」）。

        let language = {
            let store = self.config.clone();
            self.choice_row(
                "language",
                lang.pick("语言", "Language"),
                lang.pick("界面语言", "Interface language"),
                &[(0, "中文"), (1, "English")],
                if config.language.is_en() { 1 } else { 0 },
                move |value, window, cx| {
                    let next = if value == 1 { Lang::En } else { Lang::Zh };
                    let _ = store.borrow_mut().update(|config| config.language = next);
                    crate::gui::refresh_tray_menu(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        let mut general_rows = vec![autostart, launch_method, run_as_admin];
        if let Some(hint) = admin_hint {
            general_rows.push(hint);
        }
        general_rows.push(language);

        // 「启动时套用」和「应用音量」两张卡并进常规页：开机那一套本来就是一回事，
        // 单占一页反而不值当（内容也就两张卡）。
        let mut sections = vec![self.section(
            lang.pick("常规", "General"),
            "settings",
            general_rows,
        )];
        sections.extend(self.startup_page(config, lang, snapshot, cx));
        sections
    }

    /// 设备页：页签一是音频设备，页签二是显示器（亮度）。
    ///
    /// 两块都是「这台机器上有什么硬件、各自怎么用」，并成一页省一个导航项。
    fn devices_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let tabs = self.tab_bar(
            "device-tabs",
            &[("设备", "Devices"), ("显示器", "Displays")],
            self.device_tab,
            TabTarget::Devices,
            lang,
            cx,
        );
        let mut out = vec![tabs];
        if self.device_tab == 1 {
            out.extend(self.display_page(config, lang, cx));
            return out;
        }
        let (active, disabled) = self.device_list(snapshot, lang, cx);
        let mut sections = vec![self.section(
            lang.pick("播放设备", "Playback devices"),
            "headphones",
            active,
        )];
        if !disabled.is_empty() {
            sections.push(self.section(
                lang.pick("已禁用设备", "Disabled devices"),
                "volume-off",
                disabled,
            ));
        }
        out.extend(sections);
        out
    }

    /// 启动页：这些开关只影响「下次启动那一次」，之后怎么调都不会被改回去。
    fn startup_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let profile = &config.startup;

        // 默认设备
        let set_default_device = self.toggle_row(
            "startup-default-device",
            lang.pick("启动时设置默认设备", "Set the default device at startup"),
            lang.pick(
                "启动后自动把默认播放设备切到下面这台",
                "Switch the default playback device to the one below",
            ),
            profile.set_default_device,
            self.bind(|config| {
                config.startup.set_default_device = !config.startup.set_default_device
            }),
        );

        // 设备选择：选项是运行时来的（设备列表不固定），用下拉——铺成一排标签
        // 会把整行折出好几层，页面立刻变得很长。
        let device_picker = if profile.set_default_device {
            Some(self.device_picker_row(
                "startup-default-device-pick",
                lang.pick("启动设备", "Startup device"),
                lang.pick(
                    "启动后把默认设备切成这台",
                    "Switch the default device to this one at launch",
                ),
                &self.stored_device_label(&profile.default_device_id, &profile.default_device_name),
                lang.pick("选一台设备", "Pick a device"),
                DevicePicker::StartupDefault,
                cx,
            ))
        } else {
            None
        };

        // 设备开关规则：禁用 / 手动 / 黑名单 / 白名单，四选一。
        let device_mode = {
            let store = self.config.clone();
            let options: &'static [(u32, &'static str)] = if lang.is_en() {
                &[
                    (0, "Disabled"),
                    (1, "Manual"),
                    (2, "Blacklist"),
                    (3, "Whitelist"),
                ]
            } else {
                &[(0, "禁用"), (1, "手动"), (2, "黑名单"), (3, "白名单")]
            };
            let description = match profile.device_state_mode {
                crate::config::DeviceStateMode::Disabled => lang.pick(
                    "这套功能整个关掉，启动时一台设备都不动",
                    "The whole feature is off: no device is touched at startup",
                ),
                crate::config::DeviceStateMode::Manual => lang.pick(
                    "名单里每台自己选启用 / 禁用；名单外的设备保持系统原样",
                    "Pick on/off per device in the list; anything not listed stays as the system left it",
                ),
                crate::config::DeviceStateMode::Blacklist => lang.pick(
                    "名单里的设备启动时禁用；不在名单里的（含新接的）保持系统原样",
                    "Devices on the list are disabled at startup; anything else stays as the system left it",
                ),
                crate::config::DeviceStateMode::Whitelist => lang.pick(
                    "只有名单里的设备保留，其它一律禁用 —— 以后新接的设备也会被禁用",
                    "Only the listed devices survive; everything else is disabled, including devices plugged in later",
                ),
            };
            self.choice_row(
                "startup-device-mode",
                lang.pick("设备开关规则", "Device switch rule"),
                description,
                options,
                profile.device_state_mode.index(),
                move |value, window, cx| {
                    let mode = crate::config::DeviceStateMode::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.startup.device_state_mode = mode);
                    refresh_ui(window, cx);
                },
            )
        };
        let device_mode = Some(device_mode);
        let record_states = if profile.device_state_mode.uses_list() {
            // 每份名单各算各的，切模式就是在换一份数据。
            let list = profile.device_list(profile.device_state_mode);
            let enabled = list.iter().filter(|state| state.enabled).count();
            let disabled = list.len() - enabled;
            let store = self.config.clone();
            let current: Vec<(String, String, bool)> = snapshot
                .devices
                .iter()
                .map(|device| (device.id.clone(), device.name.clone(), device.enabled))
                .collect();
            let mode = profile.device_state_mode;
            // 三种模式的「记录」记的不是同一批设备：
            // 手动 = 全部设备（带各自的开关）；黑名单 = 现在被禁用的；白名单 = 现在开着的。
            let description = if current.is_empty() {
                // 一台设备都没扫到（音频服务刚起来 / 刚刚重扫）：
                // 这时候按「记录」会把名单清空，先说清楚。
                lang.pick("当前没有可记录的设备", "No devices to record right now")
                    .to_string()
            } else if list.is_empty() {
                lang.pick("还没记录过", "Nothing recorded yet").to_string()
            } else {
                match mode {
                    crate::config::DeviceStateMode::Whitelist => {
                        if lang.is_en() {
                            format!("{} devices allowed", list.len())
                        } else {
                            format!("白名单里 {} 台", list.len())
                        }
                    }
                    crate::config::DeviceStateMode::Blacklist => {
                        if lang.is_en() {
                            format!("{} devices blocked", list.len())
                        } else {
                            format!("黑名单里 {} 台", list.len())
                        }
                    }
                    _ => {
                        if lang.is_en() {
                            format!(
                                "Recorded {} ({} on / {} off)",
                                list.len(),
                                enabled,
                                disabled
                            )
                        } else {
                            format!(
                                "已记录 {} 台（启用 {} / 禁用 {}）",
                                list.len(),
                                enabled,
                                disabled
                            )
                        }
                    }
                }
            };
            let record_title = match mode {
                crate::config::DeviceStateMode::Blacklist => {
                    lang.pick("记录当前禁用的设备", "Record the disabled devices")
                }
                crate::config::DeviceStateMode::Whitelist => {
                    lang.pick("记录当前启用的设备", "Record the enabled devices")
                }
                _ => lang.pick("记录当前设备开关", "Record current device switches"),
            };
            Some(self.action_row(
                "startup-record-devices",
                record_title,
                description,
                lang.pick("记录", "Record"),
                move |window, cx| {
                    // 空快照下按记录不该把已有名单抹掉。
                    if !current.is_empty() {
                        let states: Vec<crate::config::StartupDeviceState> = current
                            .iter()
                            .filter(|(_, _, enabled)| match mode {
                                crate::config::DeviceStateMode::Blacklist => !enabled,
                                crate::config::DeviceStateMode::Whitelist => *enabled,
                                _ => true,
                            })
                            .map(|(id, name, enabled)| crate::config::StartupDeviceState {
                                id: id.clone(),
                                name: name.clone(),
                                // 黑名单 / 白名单里 enabled 只是占位：成员资格本身决定含义。
                                enabled: match mode {
                                    crate::config::DeviceStateMode::Blacklist => false,
                                    crate::config::DeviceStateMode::Whitelist => true,
                                    _ => *enabled,
                                },
                            })
                            .collect();
                        let _ = store.borrow_mut().update(|config| {
                            *config.startup.device_list_mut(mode) = states;
                        });
                    }
                    refresh_ui(window, cx);
                },
            ))
        } else {
            None
        };

        // 主音量
        let set_master_volume = self.toggle_row(
            "startup-master-volume",
            lang.pick("启动时设置主音量", "Set the master volume at startup"),
            lang.pick(
                "启动后把默认设备的音量设成下面这个值",
                "Set the default device volume to the value below",
            ),
            profile.set_master_volume,
            self.bind(|config| {
                config.startup.set_master_volume = !config.startup.set_master_volume
            }),
        );
        let master_volume = if profile.set_master_volume {
            Some(self.number_row(
                "startup-master-volume-value",
                lang.pick("启动音量", "Startup volume"),
                lang.pick("点数字可以直接填", "Click the number to type"),
                NumberField::StartupVolume,
                config,
                lang,
                cx,
            ))
        } else {
            None
        };

        let mut device_section = vec![set_default_device];
        if let Some(picker) = device_picker {
            device_section.push(self.sub_group(vec![picker]));
        }
        if let Some(row) = device_mode {
            device_section.push(row);
        }

        // 名单单独包成一张内嵌小卡片：它和上面的「规则选择」不是一类东西
        // （一个是策略，一个是策略的数据），平铺在一起会像两个功能混在一块。
        let mut list_block: Vec<AnyElement> = Vec::new();
        if let Some(row) = record_states {
            list_block.push(row);
        }
        // 名单本身可以手动改：每台设备单独切「启动时启用 / 禁用」，也能删掉、加新的。
        if profile.device_state_mode.uses_list() {
            let list = profile.device_list(profile.device_state_mode);
            if list.is_empty() {
                list_block.push(self.note_row(if profile.device_state_mode
                    == crate::config::DeviceStateMode::Whitelist
                {
                    // 白名单空着是「什么都不做」而不是「禁用一切」，先说清楚免得以为坏了。
                    lang.pick(
                        "名单还是空的：白名单为空时一台都不会被动，请先点「记录」",
                        "The list is empty: an empty whitelist leaves every device alone, press Record first",
                    )
                } else {
                    lang.pick(
                        "名单还是空的：点上面的「记录」，或者从下面手动加一台",
                        "The list is empty: use Record above, or add a device below",
                    )
                }));
            } else {
                for (index, state) in list.iter().enumerate() {
                    list_block.push(self.startup_device_row(
                        index,
                        state,
                        snapshot,
                        profile.device_state_mode,
                        lang,
                        cx,
                    ));
                }
            }
            list_block.push(self.device_picker_row(
                "startup-add-device",
                lang.pick("手动添加设备", "Add a device"),
                lang.pick(
                    "从当前检测到的设备里挑一台加进名单",
                    "Pick one of the detected devices to add",
                ),
                "",
                lang.pick("添加设备", "Add device"),
                DevicePicker::AddDeviceState,
                cx,
            ));
        }

        if !list_block.is_empty() {
            let count = profile.device_list(profile.device_state_mode).len();
            device_section.push(
                div()
                    .mx(px(5.))
                    .my(px(4.))
                    .p(px(3.))
                    .flex()
                    .flex_col()
                    .rounded(px(theme::RADIUS_SMALL))
                    // 比外层的 `surface_sunken` 亮明显一档 + 一圈描边：
                    // 用 `surface` 只差 3% 亮度，实测在深色主题里根本看不出来。
                    .bg(theme::surface_elevated())
                    .border_1()
                    .border_color(theme::border_strong())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .px(px(7.))
                            .pt(px(2.))
                            .pb(px(4.))
                            .child(
                                div()
                                    .text_size(theme::fs(10.))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(theme::text_tertiary())
                                    .child(match profile.device_state_mode {
                                        crate::config::DeviceStateMode::Blacklist => {
                                            lang.pick("黑名单", "Blacklist")
                                        }
                                        crate::config::DeviceStateMode::Whitelist => {
                                            lang.pick("白名单", "Whitelist")
                                        }
                                        _ => lang.pick("名单", "List"),
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs(10.))
                                    .text_color(theme::text_tertiary())
                                    .child(format!("{count}{}", lang.pick(" 台", ""))),
                            ),
                    )
                    .children(list_block)
                    .into_any_element(),
            );
        }

        device_section.push(set_master_volume);
        if let Some(row) = master_volume {
            device_section.push(self.sub_group(vec![row]));
        }

        // 应用音量
        let set_app_volumes = self.toggle_row(
            "startup-app-volumes",
            lang.pick("启动时设置应用音量", "Set app volumes at startup"),
            lang.pick(
                "记过的应用一出现就套上它的音量，什么时候打开都算",
                "Recorded apps get their volume applied whenever they show up",
            ),
            profile.set_app_volumes,
            self.bind(|config| config.startup.set_app_volumes = !config.startup.set_app_volumes),
        );
        let record_apps = if profile.set_app_volumes {
            let store = self.config.clone();
            let current: Vec<(String, String, u32)> = snapshot
                .apps
                .iter()
                .filter(|app| !app.is_system)
                .map(|app| {
                    (
                        app.key.clone(),
                        app.name.clone(),
                        (app.volume * 100.0).round().clamp(0.0, 100.0) as u32,
                    )
                })
                .collect();
            let description = if current.is_empty() {
                // 没有任何会话时按「记录」会把名单清空，先说清楚。
                lang.pick(
                    "当前没有可记录的应用会话",
                    "No audio sessions to record right now",
                )
                .to_string()
            } else if profile.app_volumes.is_empty() {
                lang.pick("还没记录过", "Nothing recorded yet").to_string()
            } else {
                format!(
                    "{} {} {}",
                    lang.pick("已记录", "Recorded"),
                    profile.app_volumes.len(),
                    lang.pick("个应用", "apps")
                )
            };
            Some(self.action_row(
                "startup-record-apps",
                lang.pick("记录当前应用音量", "Record current app volumes"),
                description,
                lang.pick("记录", "Record"),
                move |window, cx| {
                    if current.is_empty() {
                        refresh_ui(window, cx);
                        return;
                    }
                    let apps: Vec<crate::config::StartupAppVolume> = current
                        .iter()
                        .map(|(key, name, percent)| crate::config::StartupAppVolume {
                            key: key.clone(),
                            name: name.clone(),
                            percent: *percent,
                        })
                        .collect();
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.startup.app_volumes = apps);
                    refresh_ui(window, cx);
                },
            ))
        } else {
            None
        };

        let mut app_section = vec![set_app_volumes];
        // 展开的子项和「启动设备」那边一样收进一张内嵌卡片。
        let mut app_block: Vec<AnyElement> = Vec::new();
        if let Some(row) = record_apps {
            app_block.push(row);
        }
        if profile.set_app_volumes {
            if profile.app_volumes.is_empty() {
                app_block.push(self.note_row(lang.pick(
                    "名单还是空的：点上面的「记录」，或者从下面手动加一个应用",
                    "The list is empty: use Record above, or add an app below",
                )));
            } else {
                for (index, app) in profile.app_volumes.iter().enumerate() {
                    app_block.push(self.startup_app_row(index, app, lang, cx));
                }
            }
            app_block.push(self.device_picker_row(
                "startup-add-app",
                lang.pick("手动添加应用", "Add an app"),
                lang.pick(
                    "从当前有声会话里挑一个加进名单",
                    "Pick one of the current audio sessions to add",
                ),
                "",
                lang.pick("添加应用", "Add app"),
                DevicePicker::AddAppVolume,
                cx,
            ));
        }
        if !app_block.is_empty() {
            app_section.push(self.sub_group(app_block));
        }

        vec![
            self.section(
                lang.pick("启动时套用", "Apply at startup"),
                "power",
                device_section,
            ),
            self.section(lang.pick("应用音量", "App volumes"), "apps", app_section),
        ]
    }

    /// 一行灰色小字：名单为空之类的说明。
    /// 外观页里的「托盘菜单」入口行：点开才进弹层编辑。
    fn tray_menu_entry_row(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root = &config.tray_menu.root;
        let folders = root.iter().filter(|node| node.is_folder()).count();
        let top = root.len();
        let separators = root.iter().filter(|node| node.is_separator()).count();
        let hidden = root.iter().filter(|node| !node.visible).count();
        let description = if lang.is_en() {
            format!(
                "{top} top-level items ({separators} separators), {folders} submenus, {hidden} hidden",
            )
        } else {
            format!(
                "{top} 个顶层条目（{separators} 条分隔线）· {folders} 个子菜单 · {hidden} 个已隐藏"
            )
        };

        div()
            .id("tray-menu-open")
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.tray_menu_open = true;
                    this.tray_menu_scroll.scroll_to_item(0);
                    cx.notify();
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("编辑托盘菜单", "Edit tray menu")),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(description),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_secondary())
                    .child(lang.pick("编辑", "Edit")),
            )
            .into_any_element()
    }

    /// 托盘菜单编辑器弹层（盖在设置页上，不改窗口尺寸）。
    /// 菜单最大宽度：一根滑条 + 可点的数值。
    ///
    /// 这一项原来在托盘页上，和「菜单外观」摆一起；但它调的是菜单自己的排版，
    /// 挪进编辑器里才顺手 —— 拖的时候能在同一屏里看条目怎么排。
    /// 「− / +」两个格子去掉：要连续调就拖条，要精确值就点数字手填。
    fn menu_width_row(
        &self,
        config: &Config,
        devices: &[crate::audio::DeviceInfo],
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let field = NumberField::TrayMenuWidth;
        let current = field.value(config);
        let (low, high) = field.range();
        let span = (high - low).max(1) as f32;
        let ratio = ((current - low) as f32 / span).clamp(0.0, 1.0);
        // 实际多宽是「最长那一项」说了算，上限只在内容更宽时才起作用 ——
        // 不写清楚的话，拉上限看不出变化，就像开关没开。
        let content = crate::windows::tray_menu::content_width(config, devices);
        let actual = crate::windows::tray_menu::actual_width(config, devices);
        let clipped = content > current as f32 + 0.5;
        let hint = if clipped {
            if lang.is_en() {
                "Content is wider than the cap — cut with …".to_string()
            } else {
                "内容比上限宽，超出部分用 … 截断".to_string()
            }
        } else if lang.is_en() {
            format!("Menu is {} px wide (set by the longest item)", actual.round() as i32)
        } else {
            format!("菜单实际 {} px（由最长的一项决定）", actual.round() as i32)
        };

        let editing = matches!(&self.editing, Some((active, _)) if *active == field);
        let text = match &self.editing {
            Some((active, buffer)) if *active == field => format!("{buffer}▏"),
            _ => field.display(current, lang),
        };

        let store = self.config.clone();
        // 原生菜单的宽度由系统按文字算，这一项对它不起作用：整行压淡、条拖不动，
        // 免得用户以为调了没反应。
        let native = config.tray_menu_style == crate::config::TrayMenuStyle::Native;
        let slider = crate::ui::VolumeSlider::new(
            "tray-menu-width-slider",
            ratio,
            self.menu_width_drag.clone(),
        )
        // 设置页的条不发声：关掉电平 / 流光那套，只留一根实心条。
        .effect(ActivityEffect::Off)
        .enabled(!native)
        .thickness(6.0)
        .height(20.0)
        .on_change(move |ratio, window, cx| {
            let value = (low as f32 + ratio.clamp(0.0, 1.0) * span).round() as i32;
            let value = value.clamp(low, high);
            // 同一格来回拖时不做无谓的写盘和重绘。
            if NumberField::TrayMenuWidth.value(store.borrow().get()) == value {
                return;
            }
            let _ = store
                .borrow_mut()
                .update(|config| config.tray_menu_max_width = value as u32);
            refresh_ui(window, cx);
        });

        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .px(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_secondary())
                            .child(lang.pick("最大宽度", "Max width")),
                    )
                    .child(div().flex_1().min_w(px(0.)).child(slider))
                    .child(
                        div()
                            .id("tray-menu-width-value")
                            .relative()
                            .w(px(58.))
                            .flex_none()
                            .py(px(2.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .when(editing, |style| style.bg(theme::accent()))
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_primary())
                            .text_center()
                            .truncate()
                            .hover(|style| style.opacity(0.8))
                            // 手填还在：点数字走设置页那套（数字键 / 退格 / 回车确认）。
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.begin_edit(field, window, cx)
                            }))
                            .child(text)
                            // 量下这一格：点别处要能落值（面板把冒泡截了，只能靠捕获相位）。
                            .child(Self::measure_only_canvas(self.number_edit_bounds.clone())),
                    ),
            )
            .child(
                div()
                    .text_size(theme::fs(9.5))
                    .text_color(theme::text_tertiary())
                    .child(hint),
            )
            .when(native, |row| row.opacity(0.5))
            .into_any_element()
    }

    fn tray_menu_overlay(
        &self,
        config: &Config,
        devices: &[crate::audio::DeviceInfo],
        lang: Lang,
        viewport: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.tray_menu_open {
            return None;
        }

        // 右边多一列真实预览：窗口窄的时候先保证编辑列表，预览跟着缩。
        let width = (viewport.width.as_f32() - 60.0).clamp(420.0, 640.0);
        let height = (viewport.height.as_f32() - 110.0).clamp(260.0, 560.0);
        let left = ((viewport.width.as_f32() - width) / 2.0).max(12.0);
        let top = ((viewport.height.as_f32() - height) / 2.0).max(44.0);

        let menu = config.tray_menu.clone();
        let mut list = div()
            .id("tray-menu-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.tray_menu_scroll)
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
            .py(px(2.));

        for (index, node) in menu.root.iter().enumerate() {
            if node.is_folder() {
                list = list.child(self.tray_menu_folder_card(index, node, lang, cx));
            } else {
                list = list.child(self.tray_menu_overlay_row(
                    None,
                    index,
                    menu.root.len(),
                    node,
                    lang,
                    cx,
                ));
            }
        }

        // 根菜单末尾的插入指示：拖到最后一行下半格时出现（没有落点盒子去点了）。
        let drop_at_root_end = self.tray_drag.is_some()
            && self.tray_drop
                == Some(TrayDrop::Insert {
                    folder: None,
                    index: menu.root.len(),
                });
        if drop_at_root_end {
            list = list.child(Self::tray_drop_bar());
        }

        let add_folder = {
            let label = lang.pick("子菜单", "Submenu").to_string();
            let apply = self.edit_tray_menu(move |menu| {
                let id = menu.next_folder_id();
                let number = menu.root.iter().filter(|node| node.is_folder()).count() + 1;
                let folder = crate::config::TrayMenuNode::folder(
                    &id,
                    &format!("{label} {number}"),
                    Vec::new(),
                );
                match menu.root.iter().position(|node| node.id == "quit") {
                    Some(index) => menu.root.insert(index, folder),
                    None => menu.root.push(folder),
                }
            });
            let apply = std::rc::Rc::new(apply);
            let apply = apply.clone();
            div()
                .id("tray-add-folder")
                .flex_none()
                .px(px(10.))
                .py(px(3.))
                .rounded(px(theme::RADIUS_SMALL))
                .bg(theme::track())
                .cursor_pointer()
                .text_size(theme::fs(11.))
                .text_color(theme::text_secondary())
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| apply(window, cx)))
                .child(lang.pick("＋ 新建子菜单", "+ New submenu"))
        };

        let add_separator = {
            let apply = self.edit_tray_menu(|menu| {
                // 默认插在「退出」前面（最后一段），没有退出就放到末尾。
                let index = menu
                    .root
                    .iter()
                    .position(|node| node.id == "quit")
                    .unwrap_or(menu.root.len());
                menu.insert_separator(None, index);
            });
            let apply = std::rc::Rc::new(apply);
            let apply = apply.clone();
            div()
                .id("tray-add-separator")
                .flex_none()
                .px(px(10.))
                .py(px(3.))
                .rounded(px(theme::RADIUS_SMALL))
                .bg(theme::track())
                .cursor_pointer()
                .text_size(theme::fs(11.))
                .text_color(theme::text_secondary())
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| apply(window, cx)))
                .child(lang.pick("＋ 分隔线", "+ Separator"))
        };

        Some(
            div()
                .id("tray-menu-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                        // 点弹层外面 = 关掉（顺便结束正在进行的重命名）。
                        this.tray_menu_open = false;
                        this.tray_drag = None;
                        this.tray_drop = None;
                        this.commit_tray_rename(window, cx);
                        // 宽度框还开着的话先把值收下，再关弹层。
                        this.commit_number_if_outside(event.position, window, cx);
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("tray-menu-panel")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(width))
                        .h(px(height))
                        .flex()
                        .flex_col()
                        // 挡住滚轮：不然弹层后面的设置页会跟着滚。
                        .occlude()
                        .rounded(px(theme::RADIUS_WINDOW))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::surface_elevated())
                        .p(px(8.))
                        .gap(px(6.))
                        // 这一层是遮挡层，根节点的捕获相位被它挡住 —— 宽度框的
                        // 「点别处就落值」得在这里补一次（见 `commit_number_if_outside`）。
                        .capture_any_mouse_down(cx.listener(
                            |this, event: &gpui::MouseDownEvent, window, cx| {
                                this.commit_number_if_outside(event.position, window, cx)
                            },
                        ))
                        // 点在面板上不算「点空白处」，否则一点就关。
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                        )
                        .on_mouse_up(
                            gpui::MouseButton::Left,
                            cx.listener(|this, _: &gpui::MouseUpEvent, window, cx| {
                                this.finish_tray_drag(window, cx);
                            }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .px(px(4.))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(theme::fs(12.))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(theme::text_primary())
                                        .child(lang.pick("托盘菜单", "Tray menu")),
                                )
                                .child(add_folder)
                                .child(add_separator)
                                .child(
                                    div()
                                        .id("tray-menu-close")
                                        .size(px(22.))
                                        .flex_none()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(theme::RADIUS_SMALL))
                                        .cursor_pointer()
                                        .hover(|style| style.bg(theme::surface_hover()))
                                        .on_click(cx.listener(
                                            |this, _: &ClickEvent, window, cx| {
                                                this.tray_menu_open = false;
                                                this.tray_drag = None;
                                                this.tray_drop = None;
                                                this.commit_tray_rename(window, cx);
                                                cx.notify();
                                            },
                                        ))
                                        .child(icon("close", 12.0, theme::text_secondary())),
                                ),
                        )
                        // 宽度是这份菜单自己的排版参数，跟条目编辑摆在一起才好调。
                        .child(self.menu_width_row(config, devices, lang, cx))
                        .child(
                            // 左：可编辑的条目列表；右：按当前配置真实渲染的菜单预览。
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(8.))
                                .flex_1()
                                .min_h_0()
                                .child(list)
                                .child(
                                    div()
                                        .flex_none()
                                        .w(px(198.))
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(
                                            div()
                                                .text_size(theme::fs(9.5))
                                                .text_color(theme::text_tertiary())
                                                .child(lang.pick("预览", "Preview")),
                                        )
                                        .child(
                                            div()
                                                .id("tray-menu-preview-scroll")
                                                .flex_1()
                                                .min_h_0()
                                                .overflow_y_scroll()
                                                // 预览按真实像素画：数值比这一列宽时会横向溢出，
                                                // 给它一根横条，能拖到右半边看勾选点 / 箭头。
                                                .overflow_x_scroll()
                                                .track_scroll(&self.tray_preview_scroll)
                                                .child(crate::windows::tray_menu::preview(
                                                    config, devices,
                                                )),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .text_size(theme::fs(9.5))
                                .text_color(theme::text_tertiary())
                                .child(lang.pick(
                                    "⠿ 拖条目上下换位置、拖进子菜单卡片里 · 点子菜单名字改名 · × 删除子菜单 / 分隔线",
                                    "⠿ drag an item up/down, or onto a submenu card · click a submenu name to rename · × deletes a submenu or separator",
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 子菜单卡片：标题行 + 里面的条目。拖动时整张卡片高亮，表示「放进这个子菜单」。
    fn tray_menu_folder_card(
        &self,
        index: usize,
        node: &crate::config::TrayMenuNode,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 子菜单不能再嵌子菜单：拖的是子菜单时，卡片里不放落点。
        let accepts = self.tray_drag.is_some() && !self.tray_drag_is_folder;
        let hot = accepts
            && matches!(
                self.tray_drop,
                Some(TrayDrop::Insert {
                    folder: Some(folder),
                    ..
                }) if folder == index
            );
        let drop_at_end = accepts
            && self.tray_drop
                == Some(TrayDrop::Insert {
                    folder: Some(index),
                    index: node.children.len(),
                });

        let mut card = div()
            .id(SharedString::from(format!("tray-folder-{index}")))
            .mx(px(5.))
            .my(px(4.))
            .p(px(3.))
            .flex()
            .flex_col()
            .rounded(px(theme::RADIUS_SMALL))
            .bg(if hot {
                theme::accent_soft()
            } else {
                theme::surface_sunken()
            })
            .border_1()
            .border_color(if hot {
                theme::accent()
            } else {
                theme::border()
            })
            .child(self.tray_menu_overlay_row(None, index, usize::MAX, node, lang, cx));

        if node.children.is_empty() {
            card = card.child(
                div()
                    .id(SharedString::from(format!("tray-folder-{index}-empty")))
                    .pl(px(20.))
                    .py(px(3.))
                    .text_size(theme::fs(9.5))
                    .text_color(if hot {
                        theme::accent()
                    } else {
                        theme::text_tertiary()
                    })
                    // 空卡片也得能接住拖进来的条目。
                    .when(accepts, |hint| {
                        hint.on_mouse_move(cx.listener(
                            move |this, _: &gpui::MouseMoveEvent, _, cx| {
                                this.set_tray_drop(
                                    TrayDrop::Insert {
                                        folder: Some(index),
                                        index: 0,
                                    },
                                    cx,
                                );
                            },
                        ))
                    })
                    .child(lang.pick("空的：把条目拖进来", "Empty — drag an item here")),
            );
        }
        if drop_at_end {
            card = card.child(Self::tray_drop_bar());
        }
        for (child_index, child) in node.children.iter().enumerate() {
            card = card.child(self.tray_menu_overlay_row(
                Some(index),
                child_index,
                node.children.len(),
                child,
                lang,
                cx,
            ));
        }
        card.into_any_element()
    }

    /// 就地编辑框的输入法通道：绘制时把 `ElementInputHandler` 挂给平台层，
    /// 输入法提交的字就会走 `EntityInputHandler` 落进当前编辑缓冲。
    fn text_edit_canvas(&self, cx: &mut Context<Self>) -> AnyElement {
        let focus = self.focus.clone();
        let entity = cx.entity();
        gpui::canvas(
            |_bounds, _window, _cx| {},
            move |bounds, _, window, cx| {
                window.handle_input(
                    &focus,
                    gpui::ElementInputHandler::new(bounds, entity.clone()),
                    cx,
                );
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full()
        .into_any_element()
    }

    /// 和 `text_edit_canvas` 一样，但顺手把这块矩形记下来 ——
    /// 点击输入区时要按它把 x 换算成「第几个字」。
    fn text_edit_canvas_measured(
        &self,
        cell: Rc<Cell<Option<Bounds<Pixels>>>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focus = self.focus.clone();
        let entity = cx.entity();
        gpui::canvas(
            |_bounds, _window, _cx| {},
            move |bounds, _, window, cx| {
                cell.set(Some(bounds));
                window.handle_input(
                    &focus,
                    gpui::ElementInputHandler::new(bounds, entity.clone()),
                    cx,
                );
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full()
        .into_any_element()
    }

    /// 只量矩形、不接输入的画布：把这一格的窗口坐标每帧写回 `cell`。
    ///
    /// 用于判断「这一下点在框里还是点别处」——捕获相位跑在子控件之前，拿不到
    /// 子控件自己设的标志，只能事先把矩形量好。
    fn measure_only_canvas(cell: Rc<Cell<Option<Bounds<Pixels>>>>) -> AnyElement {
        gpui::canvas(
            |_bounds, _window, _cx| {},
            move |bounds, _, _, _| cell.set(Some(bounds)),
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full()
        .into_any_element()
    }

    /// 点在数值框以外：把还在手填的数字收下（当作确认）。
    ///
    /// 根节点的捕获相位就够了 —— 除非点在托盘菜单弹层里：那一层挂了 `.occlude()`，
    /// gpui 的捕获监听要求自己的 hitbox 处于 hover 状态，被遮住以后根节点收不到。
    /// 所以弹层的卡片 / 背景各自也喊一次（它们自己是遮挡层，hover 在身上）。
    fn commit_number_if_outside(
        &mut self,
        position: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editing.is_none() {
            return;
        }
        // 只对弹层里那个宽度框做「点在框里就不算失焦」；别的数字框的矩形没量过，
        // 复用 `number_edit_bounds` 会拿到上一次的旧坐标，不能拿来判断。
        let on_width = matches!(&self.editing, Some((NumberField::TrayMenuWidth, _)));
        let inside = on_width
            && self
                .number_edit_bounds
                .get()
                .is_some_and(|bounds| bounds.contains(&position));
        if !inside {
            self.commit_edit(window, cx);
        }
    }

    /// 插入位置的指示条：两像素高的一条亮线，插在哪两行之间就画在哪。
    fn tray_drop_bar() -> AnyElement {
        div()
            .mx(px(6.))
            .my(px(1.))
            .h(px(2.))
            .flex_none()
            .rounded(px(1.))
            .bg(theme::accent())
            .into_any_element()
    }

    /// 弹层里的一行：拖动柄 + 显隐 + 名字 + 顺序按钮（子菜单 / 分隔线还多一个删除）。
    fn tray_menu_overlay_row(
        &self,
        folder: Option<usize>,
        index: usize,
        total: usize,
        node: &crate::config::TrayMenuNode,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_folder = node.is_folder();
        let is_separator = node.is_separator();
        let visible = node.visible;
        let id = match folder {
            None => format!("tray-row-{index}"),
            Some(f) => format!("tray-row-{f}-{index}"),
        };
        let dragging = self.tray_drag == Some((folder, index));

        let handle = {
            let folder_for_drag = folder;
            div()
                .id(SharedString::from(format!("{id}-handle")))
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .text_size(theme::fs(10.))
                .text_color(if dragging {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.tray_drag = Some((folder_for_drag, index));
                        this.tray_drag_is_folder = is_folder;
                        this.tray_drop = None;
                        cx.notify();
                    }),
                )
                .child("⠿")
        };

        let eye = {
            let apply = self.edit_tray_menu(move |menu| menu.set_visible(folder, index, !visible));
            let apply = std::rc::Rc::new(apply);
            let apply = apply.clone();
            div()
                .id(SharedString::from(format!("{id}-vis")))
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .text_size(theme::fs(11.))
                .text_color(if visible {
                    theme::text_secondary()
                } else {
                    theme::text_tertiary()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| apply(window, cx)))
                .child(if visible { "●" } else { "○" })
        };

        let up = {
            let apply = self.edit_tray_menu(move |menu| menu.shift(folder, index, true));
            let apply = std::rc::Rc::new(apply);
            let apply = apply.clone();
            let enabled = index > 0;
            div()
                .id(SharedString::from(format!("{id}-up")))
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_size(theme::fs(11.))
                .when(enabled, |style| {
                    style
                        .cursor_pointer()
                        .text_color(theme::text_secondary())
                        .hover(|style| style.bg(theme::surface_hover()))
                })
                .when(!enabled, |style| style.text_color(theme::text_tertiary()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    if enabled {
                        apply(window, cx);
                    }
                }))
                .child("↑")
        };

        let down = {
            let apply = self.edit_tray_menu(move |menu| menu.shift(folder, index, false));
            let apply = std::rc::Rc::new(apply);
            let apply = apply.clone();
            let enabled = index + 1 < total;
            div()
                .id(SharedString::from(format!("{id}-down")))
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .text_size(theme::fs(11.))
                .when(enabled, |style| {
                    style
                        .cursor_pointer()
                        .text_color(theme::text_secondary())
                        .hover(|style| style.bg(theme::surface_hover()))
                })
                .when(!enabled, |style| style.text_color(theme::text_tertiary()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    if enabled {
                        apply(window, cx);
                    }
                }))
                .child("↓")
        };

        let remove = if is_folder || is_separator {
            let apply = self.edit_tray_menu(move |menu| {
                if is_folder {
                    menu.delete_folder(index);
                } else {
                    menu.remove_node(folder, index);
                }
            });
            let apply = std::rc::Rc::new(apply);
            let apply = apply.clone();
            Some(
                div()
                    .id(SharedString::from(format!("{id}-del")))
                    .size(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_tertiary())
                    .hover(|style| style.bg(theme::surface_hover()))
                    // 弹层里（`.occlude()` + stop_propagation）子元素的 `on_click` 会被吞掉，
                    // 删除一律挂 `on_mouse_down`（和拖动柄、弹层开关一个做法）。
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |_, _: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            apply(window, cx);
                        }),
                    )
                    .child("×"),
            )
        } else {
            None
        };

        // 行首图标：和弹出来的菜单用同一张图（分隔线画一条线、认不出的动作留空位）。
        // 编辑器里能一眼看出「这一项弹出来长什么样」，不用去右边预览里找。
        let glyph: AnyElement = if is_separator {
            div()
                .w(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(12.)).h(px(1.)).bg(theme::text_tertiary()))
                .into_any_element()
        } else {
            let icon_name = if is_folder {
                Some("folder")
            } else if node.id == "devices" {
                Some("speaker")
            } else {
                crate::windows::tray_menu::action_icon(&node.id)
            };
            match icon_name {
                Some(icon_name) => div()
                    .w(px(16.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        icon_name,
                        12.,
                        if visible {
                            theme::text_secondary()
                        } else {
                            theme::text_tertiary()
                        },
                    ))
                    .into_any_element(),
                None => div().w(px(16.)).flex_none().into_any_element(),
            }
        };

        // 名字：子菜单点一下进重命名。
        let renaming = is_folder
            && self
                .tray_rename
                .as_ref()
                .is_some_and(|(rename_id, _)| *rename_id == node.id);
        let name: AnyElement = if renaming {
            let buffer = self
                .tray_rename
                .as_ref()
                .map(|(_, buffer)| buffer.clone())
                .unwrap_or_default();
            // 输入法要靠平台层的 `PlatformInputHandler` 才会把候选字送进来：
            // 这里在绘制时挂一个，`Settings` 的 `EntityInputHandler` 负责接住。
            let canvas = self.text_edit_canvas(cx);
            div()
                .relative()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(1.))
                .text_size(theme::fs(12.))
                .text_color(theme::text_primary())
                .child(buffer)
                .child(
                    div()
                        .w(px(1.5))
                        .h(px(12.))
                        .flex_none()
                        .bg(theme::text_primary()),
                )
                .child(canvas)
                .into_any_element()
        } else {
            let click_target = node.id.clone();
            let fallback_title = node.title.clone();
            let label = if is_folder {
                node.title.clone()
            } else {
                tray_node_label(lang, &node.id)
            };
            if is_separator {
                // 分隔线在列表里就画成一条线：一眼看出「这条是线，删了就没线」。
                div()
                    .id(SharedString::from(format!("{id}-name")))
                    .flex_1()
                    .min_w(px(0.))
                    .py(px(4.))
                    .child(div().h(px(1.)).w_full().bg(if visible {
                        theme::border_strong()
                    } else {
                        theme::track()
                    }))
                    .into_any_element()
            } else {
                div()
                    .id(SharedString::from(format!("{id}-name")))
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::fs(12.))
                    .text_color(if visible {
                        theme::text_primary()
                    } else {
                        theme::text_tertiary()
                    })
                    .when(is_folder, |style| style.cursor_pointer())
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if is_folder {
                            this.tray_rename = Some((click_target.clone(), fallback_title.clone()));
                            // 键盘事件只在焦点元素上派发：没焦点的话敲字没反应。
                            this.focus.focus(window, cx);
                            cx.notify();
                        }
                    }))
                    .child(label)
                    .into_any_element()
            }
        };

        let drop_above = self.tray_drop == Some(TrayDrop::Insert { folder, index });
        // 拖子菜单的时候，子菜单内部不能当落点（只有一层）。
        let drag_active =
            self.tray_drag.is_some() && !(self.tray_drag_is_folder && folder.is_some());

        let mut row = div()
            .id(SharedString::from(format!("{id}-row")))
            .relative()
            .flex()
            .items_center()
            .gap(px(3.))
            .when(folder.is_some(), |row| row.pl(px(14.)))
            .px(px(4.))
            .py(px(2.))
            .rounded(px(3.))
            .when(dragging, |row| row.bg(theme::surface_hover()))
            .child(handle)
            .child(eye)
            .child(glyph)
            .child(name)
            .child(up)
            .child(down)
            .children(remove);

        // 落点标记：松开就会插到这一行上面。
        if drop_above {
            row = row.child(
                div()
                    .absolute()
                    .left(px(1.))
                    .right(px(1.))
                    .top(px(0.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(theme::accent()),
            );
        }

        // 拖动中把行切成上下两半：上半格 = 插到这一行前面，下半格 = 插到它后面。
        if drag_active {
            row = row
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-drop-top")))
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(0.))
                        .h(relative(0.5))
                        .on_mouse_move(cx.listener(
                            move |this, _: &gpui::MouseMoveEvent, _, cx| {
                                this.set_tray_drop(TrayDrop::Insert { folder, index }, cx);
                            },
                        )),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{id}-drop-bottom")))
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(0.))
                        .h(relative(0.5))
                        .on_mouse_move(cx.listener(
                            move |this, _: &gpui::MouseMoveEvent, _, cx| {
                                this.set_tray_drop(
                                    TrayDrop::Insert {
                                        folder,
                                        index: index + 1,
                                    },
                                    cx,
                                );
                            },
                        )),
                );
        }

        row.into_any_element()
    }

    /// 更新拖动落点（没在拖就忽略），变了才重画。
    fn set_tray_drop(&mut self, target: TrayDrop, cx: &mut Context<Self>) {
        if self.tray_drag.is_none() || self.tray_drop == Some(target) {
            return;
        }
        self.tray_drop = Some(target);
        cx.notify();
    }

    /// 松手：把拖着的条目搬到当前落点。
    fn finish_tray_drag(&mut self, window: &mut Window, cx: &mut App) {
        let (Some(from), Some(TrayDrop::Insert { folder, index })) =
            (self.tray_drag, self.tray_drop)
        else {
            self.tray_drag = None;
            self.tray_drop = None;
            return;
        };
        // 原位放下（放在自己身上 / 自己后面）就不动，免得白写一次配置。
        let same = from.0 == folder && (index == from.1 || index == from.1 + 1);
        if !same {
            let _ = self
                .config
                .borrow_mut()
                .update(|config| config.tray_menu.move_node(from, folder, index));
            crate::gui::refresh_tray_menu(cx);
        }
        self.tray_drag = None;
        self.tray_drag_is_folder = false;
        self.tray_drop = None;
        refresh_ui(window, cx);
    }

    /// 重命名输入：回车确认、Esc 取消、退格删字。
    ///
    /// 文字本身不在这里插 —— 输入法 / `WM_CHAR` 走 `EntityInputHandler`
    /// （见本文件底部的 `impl EntityInputHandler for Settings`），
    /// 这样中文能直接打，也不会和这里的按键插一遍重复。
    fn handle_tray_rename_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.tray_rename.is_none() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        // 输入法正在拼字：回车 / Esc / 退格都该交给输入法（确认候选、取消、删候选字），
        // 我们这一层不能抢。
        if self.text_marked.is_some() {
            return false;
        }
        if key == "enter" {
            cx.stop_propagation();
            self.commit_tray_rename(window, cx);
            return true;
        }
        if key == "escape" {
            cx.stop_propagation();
            self.tray_rename = None;
            self.text_marked = None;
            cx.notify();
            return true;
        }
        if key == "backspace" {
            cx.stop_propagation();
            self.backspace_text_edit(cx);
            return true;
        }
        if key == "v" && event.keystroke.modifiers.control {
            cx.stop_propagation();
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()));
            if let Some(text) = text {
                self.insert_rename_text(&text);
                cx.notify();
            }
            return true;
        }
        false
    }

    /// 关于页那两格的按键：按标准单行输入框那一套来。
    ///
    /// 文字本身走键盘的 `key_char`（ASCII）和 `EntityInputHandler`（输入法），这里
    /// 管控制键 —— 两边都写会把同一个字插两遍。
    fn handle_update_field_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.update_edit.is_none() {
            return false;
        }
        // 代理被关掉的瞬间可能还留着草稿：这时候一格都不该吃键。
        if !self.config.borrow().get().update_proxy_enabled {
            self.update_edit = None;
            return false;
        }
        let key = event.keystroke.key.as_str();
        // 输入法正在拼字：回车 / Esc / 退格都该先交给输入法。
        if self.text_marked.is_some() {
            return false;
        }
        if key == "enter" {
            cx.stop_propagation();
            self.commit_update_field(window, cx);
            return true;
        }
        if key == "escape" {
            cx.stop_propagation();
            self.update_edit = None;
            self.text_marked = None;
            cx.notify();
            return true;
        }
        if key == "tab" {
            cx.stop_propagation();
            let current = self.update_edit.as_ref().map(|edit| edit.field);
            // 先把这一格收下（和回车一样），再跳到另一格。
            self.commit_update_field(window, cx);
            let target = match (current, event.keystroke.modifiers.shift) {
                (Some(UpdateField::ProxyHost), false) => UpdateField::ProxyPort,
                (Some(UpdateField::ProxyPort), true) => UpdateField::ProxyHost,
                (Some(UpdateField::ProxyHost), true) => UpdateField::ProxyHost,
                (Some(UpdateField::ProxyPort), false) => UpdateField::ProxyPort,
                (None, _) => UpdateField::ProxyHost,
            };
            self.begin_update_edit(target, None, false);
            // 跳到一格新地方，整段选上：接着打字就是替换。
            if let Some(edit) = self.update_edit.as_mut() {
                edit.select_all();
            }
            self.focus.focus(window, cx);
            cx.notify();
            return true;
        }

        let extend = event.keystroke.modifiers.shift;
        let control = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let Some(edit) = self.update_edit.as_mut() else {
            return false;
        };
        let len = edit.len();

        if control {
            match key {
                "a" => edit.select_all(),
                "c" | "x" => {
                    let selected = edit.selected_text();
                    if !selected.is_empty() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(selected));
                        if key == "x" {
                            edit.delete_selection();
                        }
                    }
                }
                "v" => {
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text().map(|text| text.to_string()));
                    if let Some(text) = text {
                        edit.insert(&text);
                    }
                }
                // 其它 Ctrl 组合（撤销之类）交给外面那套通用处理。
                _ => return false,
            }
            cx.stop_propagation();
            cx.notify();
            return true;
        }

        let handled = match key {
            "backspace" => {
                edit.backspace();
                true
            }
            "delete" => {
                edit.delete_forward();
                true
            }
            "left" => {
                edit.move_to(edit.caret.saturating_sub(1), extend);
                true
            }
            "right" => {
                edit.move_to((edit.caret + 1).min(len), extend);
                true
            }
            "home" => {
                edit.move_to(0, extend);
                true
            }
            "end" => {
                edit.move_to(len, extend);
                true
            }
            // 普通字符（数字、字母、点号）插在光标处，有选区就把选区顶掉。
            _ => match event.keystroke.key_char.as_deref() {
                Some(text) if !text.is_empty() => {
                    edit.insert(text);
                    true
                }
                _ => false,
            },
        };
        if handled {
            cx.stop_propagation();
            cx.notify();
        }
        handled
    }

    /// 把关于页那一格的草稿写进配置（回车 / 点别处都算确认）。
    fn commit_update_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.update_edit.take() else {
            return;
        };
        self.text_marked = None;
        let field = edit.field;
        let value = edit.text.trim().to_string();
        let store = self.config.clone();
        let _ = store.borrow_mut().update(|config| match field {
            UpdateField::ProxyHost => config.update_proxy_host = value.clone(),
            // 端口只留数字：粘进来的 「7890 」或者 「:7890」都能救回来。
            UpdateField::ProxyPort => config.update_proxy_port = field.filter(&value),
        });
        // 代理是全局的（只有更新会联网），改完立刻生效，不必等下次检查。
        let address = store.borrow().get().proxy_address();
        crate::platform::http::set_proxy(&address);
        refresh_ui(window, cx);
    }

    /// 当前正在就地编辑的那段文字（字体搜索 → 设备改名 → 子菜单改名 → OSD 文字 →
    /// 关于页的更新设置 → 黑名单输入）。
    ///
    /// 字体弹层排在第一位：它一开着就是模态的，键盘全归搜索框。
    fn text_edit(&self) -> Option<&str> {
        if self.font_menu.is_some() {
            return Some(self.font_filter.as_str());
        }
        // 配置页：改名 / 新建 / 副本弹窗里的名字，先给它们让路（同时只会有一处编辑）。
        if let Some((_, text)) = self.profile_copy.as_ref() {
            return Some(text.as_str());
        }
        if let Some((_, text)) = self.profile_rename.as_ref() {
            return Some(text.as_str());
        }
        if let Some(text) = self.profile_new.as_ref() {
            return Some(text.as_str());
        }
        self.device_rename
            .as_ref()
            .or(self.display_rename.as_ref())
            .or(self.tray_rename.as_ref())
            .map(|(_, text)| text.as_str())
            .or_else(|| self.osd_text_edit.as_ref().map(|(_, text)| text.as_str()))
            .or_else(|| {
                self.active_block_list()
                    .and_then(|list| self.block_draft(list).as_deref())
            })
    }

    /// 正在用键盘的那块名单：先看焦点，没焦点时退到「有草稿的那块」。
    fn active_block_list(&self) -> Option<BlockList> {
        if self.focused_block_list().is_some() {
            return self.focused_block_list();
        }
        if self.block_name_edit.is_some() {
            Some(BlockList::Block)
        } else if self.block_exempt_edit.is_some() {
            Some(BlockList::Exempt)
        } else {
            None
        }
    }

    /// 同上，拿可改的那份。
    fn text_edit_mut(&mut self) -> Option<&mut String> {
        if self.font_menu.is_some() {
            return Some(&mut self.font_filter);
        }
        if self.profile_copy.is_some() {
            return self.profile_copy.as_mut().map(|(_, text)| text);
        }
        if self.profile_rename.is_some() {
            return self.profile_rename.as_mut().map(|(_, text)| text);
        }
        if self.profile_new.is_some() {
            return self.profile_new.as_mut();
        }
        if self.device_rename.is_some() {
            self.device_rename.as_mut().map(|(_, text)| text)
        } else if self.display_rename.is_some() {
            self.display_rename.as_mut().map(|(_, text)| text)
        } else if self.tray_rename.is_some() {
            self.tray_rename.as_mut().map(|(_, text)| text)
        } else if self.osd_text_edit.is_some() {
            self.osd_text_edit.as_mut().map(|(_, text)| text)
        } else {
            match self.active_block_list() {
                Some(BlockList::Exempt) => self.block_exempt_edit.as_mut(),
                _ => self.block_name_edit.as_mut(),
            }
        }
    }

    /// 从外部（剪贴板）塞一段文字到重命名缓冲的末尾。
    fn insert_rename_text(&mut self, text: &str) {
        self.push_text_undo();
        let Some(buffer) = self.text_edit() else {
            return;
        };
        let max = if self.font_menu.is_some() {
            // 字体名都不长，24 个字足够筛了。
            24
        } else if self.caret_rename() {
            MAX_DEVICE_NAME_CHARS
        } else if self.osd_text_edit.is_some() {
            // OSD 一行最多几十个字，给 32 够放一整句话了。
            32
        } else if self.block_name_edit.is_some() || self.block_exempt_edit.is_some() {
            // 粘一整条路径也放得下。
            260
        } else {
            MAX_NAME_CHARS
        };
        let (next, marked) = rename_apply(buffer, self.text_marked.clone(), None, text, false, max);
        if let Some(buffer) = self.text_edit_mut() {
            *buffer = next;
        }
        self.text_marked = marked;
    }

    /// 现在是不是「带光标的就地改名」：音频设备和显示器共用这一套。
    fn caret_rename(&self) -> bool {
        self.device_rename.is_some() || self.display_rename.is_some()
    }

    /// 当前就地输入框的身份。换一格就要清空撤销栈，不能跨框回退。
    fn undo_slot(&self) -> Option<u8> {
        if self.font_menu.is_some() {
            Some(5)
        } else if self.device_rename.is_some() {
            Some(0)
        } else if self.display_rename.is_some() {
            Some(1)
        } else if self.tray_rename.is_some() {
            Some(2)
        } else if self.osd_text_edit.is_some() {
            Some(3)
        } else if self.block_name_edit.is_some() {
            Some(4)
        } else if self.block_exempt_edit.is_some() {
            // 第二块名单单独一格：两框之间来回点不该互相回退。
            Some(6)
        } else if self.profile_rename.is_some()
            || self.profile_new.is_some()
            || self.profile_copy.is_some()
        {
            Some(7)
        } else {
            None
        }
    }

    /// 改字之前记一步（Ctrl+Z 用）。换了一格就重新开始记。
    fn push_text_undo(&mut self) {
        let Some(slot) = self.undo_slot() else {
            return;
        };
        let Some(text) = self.text_edit().map(|text| text.to_string()) else {
            return;
        };
        let len = utf16_len(&text);
        // 只有设备 / 显示器改名有真光标，其余几个都是「接在末尾」。
        let caret = if self.caret_rename() {
            self.rename_cursor.min(len)
        } else {
            len
        };
        if self.text_undo_owner != Some(slot) {
            self.text_undo.clear();
            self.text_undo_owner = Some(slot);
        }
        if self.text_undo.last() == Some(&(text.clone(), caret)) {
            return;
        }
        if self.text_undo.len() >= 100 {
            self.text_undo.remove(0);
        }
        self.text_undo.push((text, caret));
    }

    /// Ctrl+Z：把当前输入框退回上一步。没得退就返回 false（让别处接手）。
    fn undo_text_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(slot) = self.undo_slot() else {
            return false;
        };
        if self.text_undo_owner != Some(slot) {
            return false;
        }
        let Some((text, caret)) = self.text_undo.pop() else {
            return false;
        };
        if let Some(buffer) = self.text_edit_mut() {
            *buffer = text;
        }
        self.rename_cursor = caret;
        self.text_marked = None;
        cx.notify();
        true
    }

    /// 就地输入框退格：先记一步再删（不然退完就没法撤销）。
    fn backspace_text_edit(&mut self, cx: &mut Context<Self>) {
        self.push_text_undo();
        if let Some(buffer) = self.text_edit_mut() {
            buffer.pop();
        }
        cx.notify();
    }

    /// 当前在改名的那一格：(id / key, 文本)。
    fn rename_slot(&self) -> Option<(String, String)> {
        self.device_rename
            .clone()
            .or_else(|| self.display_rename.clone())
    }

    /// 把文本写回当前那一格（设备 / 显示器）。
    fn set_rename_slot(&mut self, text: String) {
        if let Some((_, buffer)) = self.device_rename.as_mut() {
            *buffer = text;
        } else if let Some((_, buffer)) = self.display_rename.as_mut() {
            *buffer = text;
        }
    }

    /// 回车：按当前改的是哪一种分别落盘（空内容 = 恢复系统原名）。
    fn commit_rename(&mut self, window: &mut Window, cx: &mut App) {
        self.finish_rename(true, window, cx);
    }

    /// 点别处（失焦）：一样落盘，但**一个字都没敲就不动配置**。
    ///
    /// 以前失焦和回车完全等价，而「空 = 恢复原名」，于是「点开改名 → 没敲字 →
    /// 随手点一下别处」会把已有别名清掉。失焦的语义是「收下我写的这些」，
    /// 什么都没写就该什么都不改。
    fn blur_rename(&mut self, window: &mut Window, cx: &mut App) {
        self.finish_rename(false, window, cx);
    }

    /// 这一下刚把 `key` 这格存下去吗（由捕获相位顺手落的盘）。
    fn rename_just_committed(&self, key: &str) -> bool {
        self.rename_commit_key.as_deref() == Some(key)
            && self
                .rename_commit_at
                .is_some_and(|at| at.elapsed() < RENAME_CLICK_GRACE)
    }

    fn finish_rename(&mut self, explicit: bool, window: &mut Window, cx: &mut App) {
        if self.device_rename.is_some() {
            self.commit_device_rename(explicit, window, cx);
        } else {
            self.commit_display_rename(explicit, window, cx);
        }
    }

    /// 就地改名的输入区（音频设备 / 显示器共用）：已输入的文字 + 光标 + 输入法落点。
    ///
    /// `placeholder` 是内容为空时的灰字 —— 传系统原名，删干净了也知道原来叫什么。
    fn rename_text_field(&self, placeholder: String, cx: &mut Context<Self>) -> AnyElement {
        let buffer = self.rename_slot().map(|(_, text)| text).unwrap_or_default();
        let canvas = self.text_edit_canvas_measured(self.rename_bounds.clone(), cx);
        let empty = buffer.is_empty();
        let len = utf16_len(&buffer);
        let cursor = self.rename_cursor.min(len);
        let before = utf16_slice(&buffer, 0..cursor);
        let after = utf16_slice(&buffer, cursor..len);
        let click_buffer = buffer.clone();
        let caret = || {
            div()
                .w(px(1.5))
                .h(px(12.))
                .flex_none()
                .bg(theme::text_primary())
        };
        div()
            .relative()
            .flex()
            .items_center()
            .gap(px(1.))
            .text_size(theme::fs(12.5))
            .text_color(theme::text_primary())
            // 失焦落盘统一由根节点的捕获相位负责（见 `render` 里的
            // `capture_any_mouse_down`）。早期试过 `on_mouse_down_out`，它只在
            // 「这一下的事件路径经过本元素」时才触发，点侧栏 / 点别页时路径根本
            // 不经过输入框，照样漏。
            // 点文字就是把光标放到那一格：这一下既不算「点别处」（不提交名字），
            // 也不能冒泡到整行去（不然行上的点击会把这一格顶掉）。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    let Some(bounds) = this.rename_bounds.get() else {
                        return;
                    };
                    let x = event.position.x.as_f32() - bounds.origin.x.as_f32();
                    this.rename_cursor =
                        index_at_x(&click_buffer, x, theme::fs(12.5).as_f32(), window);
                    cx.notify();
                }),
            )
            // 空白时把当前名字当占位提示，删干净了也知道原来叫什么。
            .when(empty, |row| {
                row.child(caret()).child(
                    div()
                        .text_color(theme::text_tertiary())
                        .child(placeholder.clone()),
                )
            })
            .when(!empty, |row| row.child(before).child(caret()).child(after))
            .child(canvas)
            .into_any_element()
    }

    /// 挂上「窗口失焦就落盘」。
    ///
    /// 点窗口里的别处已经由根节点的捕获相位兜住了（见 `render`），但切到别的
    /// 程序、Alt+Tab 走开这类操作不会往我们窗口里送鼠标事件，只能等激活事件。
    pub fn watch_rename_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut was_active = window.is_window_active();
        cx.observe_window_activation(window, move |this, window, cx| {
            let active = window.is_window_active();
            if was_active && !active {
                this.blur_rename(window, cx);
                // 配置页的改名同样收下（切到别的程序也算把名字敲完了）。
                this.rename_profile_file(window, cx);
                if this.profile_new.is_some() {
                    this.profile_new = None;
                    refresh_ui(window, cx);
                }
            }
            was_active = active;
        })
        .detach();
    }

    /// 关窗时把「边看边调」的东西一起收走：钉住的提示条 + 弹出来预览的面板。
    ///
    /// 这些都属于这一扇设置窗：钉住是为了对着调外观，预览面板是改外观时自动弹的。
    /// 窗口一关就没法再取消 / 再关掉，留它们在屏幕上只能挡住别的窗口。所以这里挂
    /// 一个窗口关闭回调，和用户关窗这个动作同步 —— 提示条解除钉住并淡出，面板收起。
    ///
    /// 订阅要存在自己身上：`Subscription` 一被 drop 回调就失效了。
    pub fn watch_preview_release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_id = window.window_handle().window_id();
        let store = self.config.clone();
        let sub = cx.on_window_closed(move |cx, closed| {
            if closed == window_id {
                // 窗口没了，草稿模式也要收：留着的话以后所有写配置都只进内存、
                // 永远不落盘（托盘菜单里改的东西也会跟着一起丢）。
                if store.borrow_mut().discard_draft() {
                    // 预览出去的东西（主题色、托盘图标、面板宽度）退回生效中的那份。
                    let config = store.borrow().get().clone();
                    crate::gui::apply_theme_extras(&config);
                    crate::gui::refresh_tray_icon(cx);
                    crate::gui::refresh_tray_menu(cx);
                    crate::gui::sync_tray_motion(cx);
                    // 还开着的面板要按退回后的配置重排；关着的那条路自己会返回。
                    crate::gui::refresh_flyout_size(cx);
                    crate::gui::repaint_windows(cx);
                }
                crate::gui::release_osd_pins(cx);
                crate::gui::release_flyout(cx);
            }
        });
        self.window_closed = Some(sub);
    }

    /// 显示器改名：回车或点别处落盘（规则见 `rename_applies`）。
    fn commit_display_rename(&mut self, explicit: bool, window: &mut Window, cx: &mut App) {
        self.text_marked = None;
        self.rename_cursor = 0;
        let Some((key, name)) = self.display_rename.take() else {
            return;
        };
        if !rename_applies(&name, explicit) {
            // 只收掉编辑态，配置一个字都不碰。
            refresh_ui(window, cx);
            return;
        }
        self.rename_commit_at = Some(std::time::Instant::now());
        self.rename_commit_key = Some(key.clone());
        let mut changed = false;
        let _ = self
            .config
            .borrow_mut()
            .update(|config| changed = config.set_display_alias(&key, &name));
        if changed {
            // 亮度窗口那边是另一扇窗，得喊它重画一次。
            crate::gui::refresh_brightness_window(cx);
        }
        refresh_ui(window, cx);
    }

    /// 设备改名：写进配置的 `device_names`（规则同 `rename_applies`）。
    fn commit_device_rename(&mut self, explicit: bool, window: &mut Window, cx: &mut App) {
        self.text_marked = None;
        self.rename_cursor = 0;
        let Some((id, name)) = self.device_rename.take() else {
            return;
        };
        if !rename_applies(&name, explicit) {
            refresh_ui(window, cx);
            return;
        }
        self.rename_commit_at = Some(std::time::Instant::now());
        self.rename_commit_key = Some(id.clone());
        let mut changed = false;
        let _ = self.config.borrow_mut().update(|config| {
            changed = config.set_device_alias(&id, &name);
        });
        if changed {
            // 托盘菜单与悬浮提示都是原生 / 预渲染的，得主动刷一次；
            // 面板每次重画都会重新读配置，不用管。
            crate::gui::refresh_tray_menu(cx);
            crate::gui::refresh_tray_icon(cx);
        }
        refresh_ui(window, cx);
    }

    /// 设备改名的按键：和子菜单改名一套规则，外加**光标**（点哪改哪、按位置删）。
    fn handle_device_rename_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.caret_rename() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        // 输入法正在拼字时全部放行（选候选、取消、删候选）。
        if self.text_marked.is_some() {
            return false;
        }
        if key == "enter" {
            cx.stop_propagation();
            self.commit_rename(window, cx);
            return true;
        }
        if key == "escape" {
            cx.stop_propagation();
            self.device_rename = None;
            self.display_rename = None;
            self.text_marked = None;
            self.rename_cursor = 0;
            cx.notify();
            return true;
        }
        if key == "backspace" || key == "delete" {
            cx.stop_propagation();
            self.delete_rename_at_cursor(key == "delete", cx);
            return true;
        }
        if matches!(key, "left" | "right" | "home" | "end") {
            cx.stop_propagation();
            self.move_rename_cursor(key, cx);
            return true;
        }
        if key == "v" && event.keystroke.modifiers.control {
            cx.stop_propagation();
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()));
            if let Some(text) = text {
                self.insert_device_rename(&text, cx);
            }
            return true;
        }
        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform {
            return false;
        }
        // 英文 / 数字直接落进光标处（中文走输入法那条路，见 EntityInputHandler）。
        if let Some(text) = event.keystroke.key_char.as_ref() {
            cx.stop_propagation();
            self.insert_device_rename(text, cx);
            return true;
        }
        false
    }

    /// 在光标处插入一段文字（设备改名专用）。
    fn insert_device_rename(&mut self, text: &str, cx: &mut Context<Self>) {
        self.push_text_undo();
        let Some((_, buffer)) = self.rename_slot() else {
            return;
        };
        let (next, cursor) =
            rename_insert_at(&buffer, self.rename_cursor, text, MAX_DEVICE_NAME_CHARS);
        self.set_rename_slot(next);
        self.rename_cursor = cursor;
        cx.notify();
    }

    /// 按光标删一个字：`forward` 真 = Delete（删后面），假 = 退格（删前面）。
    fn delete_rename_at_cursor(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.push_text_undo();
        let Some((_, buffer)) = self.rename_slot() else {
            return;
        };
        let Some((next, cursor)) = rename_delete_at(&buffer, self.rename_cursor, forward) else {
            return;
        };
        self.set_rename_slot(next);
        self.rename_cursor = cursor;
        cx.notify();
    }

    /// 左右 / Home / End 挪光标。
    fn move_rename_cursor(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some((_, buffer)) = self.rename_slot() else {
            return;
        };
        let len = utf16_len(&buffer);
        let at = self.rename_cursor.min(len);
        self.rename_cursor = match key {
            "home" => 0,
            "end" => len,
            "left" if at > 0 => at - prev_char_len(&buffer, at),
            "right" if at < len => at + next_char_len(&buffer, at),
            _ => at,
        };
        cx.notify();
    }

    /// 确认重命名（空白名字就当取消）。
    fn commit_tray_rename(&mut self, window: &mut Window, cx: &mut App) {
        self.text_marked = None;
        let Some((id, title)) = self.tray_rename.take() else {
            return;
        };
        let title = title.trim().to_string();
        if !title.is_empty() {
            let _ = self.config.borrow_mut().update(|config| {
                if let Some(node) = config.tray_menu.root.iter_mut().find(|node| node.id == id) {
                    node.title = title;
                }
            });
            crate::gui::refresh_tray_menu(cx);
        }
        refresh_ui(window, cx);
    }

    /// OSD 文字编辑：回车确认，写进配置。
    fn commit_osd_text(&mut self, window: &mut Window, cx: &mut App) {
        self.text_marked = None;
        let Some((slot, text)) = self.osd_text_edit.take() else {
            return;
        };
        let text = text.trim().to_string();
        let part = if slot == 0 {
            OsdPart::Title
        } else {
            OsdPart::Text(u16::from(slot - 1))
        };
        let _ = self.config.borrow_mut().update(|config| {
            // 这一页只有一套文字框，对准音量模板（预览也是它）。
            with_volume_osd(config, |osd| {
                osd.set_text_for(part, text.clone());
                // 填了字就把这个元素打开：标题默认是关着的，不打开会让人以为没生效。
                if !text.is_empty() {
                    osd.set_part_visible(part, true);
                }
            });
        });
        refresh_ui(window, cx);
    }

    /// OSD 文字编辑时的按键（和子菜单改名同一套手感）。
    fn handle_osd_text_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.osd_text_edit.is_none() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        // 输入法正在拼字：这些键都该交给输入法。
        if self.text_marked.is_some() {
            return false;
        }
        if key == "enter" {
            cx.stop_propagation();
            self.commit_osd_text(window, cx);
            return true;
        }
        if key == "escape" {
            cx.stop_propagation();
            self.osd_text_edit = None;
            self.text_marked = None;
            cx.notify();
            return true;
        }
        if key == "backspace" {
            cx.stop_propagation();
            self.backspace_text_edit(cx);
            return true;
        }
        if key == "v" && event.keystroke.modifiers.control {
            cx.stop_propagation();
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()));
            if let Some(text) = text {
                self.insert_rename_text(&text);
                cx.notify();
            }
            return true;
        }
        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform {
            return false;
        }
        if let Some(text) = event.keystroke.key_char.as_ref() {
            cx.stop_propagation();
            self.insert_rename_text(text);
            cx.notify();
            return true;
        }
        false
    }

    /// 黑名单「手动输入 exe 名」：回车或点「添加」才落名单，Esc 放弃。
    ///
    /// 点别处**不算**确认（以前是「失焦即保存」，随手点一下就多出一条）。
    /// 某块名单的手输草稿。
    fn block_draft(&self, list: BlockList) -> &Option<String> {
        match list {
            BlockList::Block => &self.block_name_edit,
            BlockList::Exempt => &self.block_exempt_edit,
        }
    }

    fn block_draft_mut(&mut self, list: BlockList) -> &mut Option<String> {
        match list {
            BlockList::Block => &mut self.block_name_edit,
            BlockList::Exempt => &mut self.block_exempt_edit,
        }
    }

    fn block_focused(&self, list: BlockList) -> bool {
        match list {
            BlockList::Block => self.block_name_focus,
            BlockList::Exempt => self.block_exempt_focus,
        }
    }

    fn set_block_focused(&mut self, list: BlockList, focused: bool) {
        match list {
            BlockList::Block => self.block_name_focus = focused,
            BlockList::Exempt => self.block_exempt_focus = focused,
        }
    }

    /// 正拿着键盘的那块名单（两块不会同时拿着，但顺序写死更省心）。
    fn focused_block_list(&self) -> Option<BlockList> {
        if self.block_name_focus {
            Some(BlockList::Block)
        } else if self.block_exempt_focus {
            Some(BlockList::Exempt)
        } else {
            None
        }
    }

    fn commit_block_name(&mut self, list: BlockList, window: &mut Window, cx: &mut Context<Self>) {
        self.text_marked = None;
        self.set_block_focused(list, false);
        let Some(input) = self.block_draft_mut(list).take() else {
            refresh_ui(window, cx);
            return;
        };
        let input = input.trim().to_string();
        if input.is_empty() {
            refresh_ui(window, cx);
            return;
        }
        let lang = self.config.borrow().get().language;
        let mut outcome = BlockAdd::Invalid;
        let _ = self.config.borrow_mut().update(|config| {
            outcome = match AppBlockEntry::from_input(&input) {
                None => BlockAdd::Invalid,
                Some(entry) => match list {
                    BlockList::Block if config.app_block.contains(&entry) => BlockAdd::Duplicate,
                    BlockList::Block => {
                        config.app_block.entries.push(entry);
                        BlockAdd::Added
                    }
                    BlockList::Exempt if config.app_block.contains_exempt(&entry) => {
                        BlockAdd::Duplicate
                    }
                    BlockList::Exempt => {
                        config.app_block.fullscreen_exempt.push(entry);
                        BlockAdd::Added
                    }
                },
            };
        });
        // 名单变了钩子那边得知道（不然只在设置页里好看，实际不生效）。
        sync_blocklist(&self.config.borrow());
        match outcome {
            BlockAdd::Added => {}
            BlockAdd::Duplicate => self.show_block_notice(
                lang.pick("已经在名单里了", "Already on the list")
                    .to_string(),
                cx,
            ),
            BlockAdd::Invalid => self.show_block_notice(
                lang.pick(
                    "看不出这是哪个程序，写个 exe 名或完整路径",
                    "That does not look like an app — type an exe name or a full path",
                )
                .to_string(),
                cx,
            ),
        }
        refresh_ui(window, cx);
    }

    /// 点别处：只把键盘交回去，草稿留着（想接着写点回输入框就行）。
    fn blur_block_name(&mut self, cx: &mut Context<Self>) {
        let Some(list) = self.focused_block_list() else {
            return;
        };
        self.set_block_focused(list, false);
        self.text_marked = None;
        cx.notify();
    }

    /// 点一下已经有的条目：提示「已存在」，别让它悄无声息地什么都没发生。
    fn notify_block_duplicate(&mut self, cx: &mut Context<Self>) {
        let lang = self.config.borrow().get().language;
        self.show_block_notice(
            lang.pick("已经在名单里了", "Already on the list")
                .to_string(),
            cx,
        );
    }

    /// 黑名单页的一条临时提示：2.6 秒后自己消失。
    fn show_block_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let seq = self.block_notice.as_ref().map(|(_, seq)| *seq).unwrap_or(0) + 1;
        self.block_notice = Some((text, seq));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2600))
                .await;
            let _ = this.update(cx, |this, cx| {
                // 期间又冒出一条新的提示就别清（序号对不上）。
                if this.block_notice.as_ref().is_some_and(|(_, id)| *id == seq) {
                    this.block_notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 手动输入框的按键（和子菜单改名同一套手感）。两块名单共用。
    fn handle_block_name_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(list) = self.focused_block_list() else {
            return false;
        };
        let key = event.keystroke.key.as_str();
        // 输入法正在拼字：这些键都该交给输入法。
        if self.text_marked.is_some() {
            return false;
        }
        if key == "enter" {
            cx.stop_propagation();
            self.commit_block_name(list, window, cx);
            return true;
        }
        if key == "escape" {
            cx.stop_propagation();
            // Esc 连草稿一起丢掉（点别处只是收起，草稿还留着）。
            *self.block_draft_mut(list) = None;
            self.set_block_focused(list, false);
            self.text_marked = None;
            cx.notify();
            return true;
        }
        if key == "backspace" {
            cx.stop_propagation();
            self.backspace_text_edit(cx);
            return true;
        }
        if key == "v" && event.keystroke.modifiers.control {
            cx.stop_propagation();
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()));
            if let Some(text) = text {
                self.insert_rename_text(&text);
                cx.notify();
            }
            return true;
        }
        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform {
            return false;
        }
        if let Some(text) = event.keystroke.key_char.as_ref() {
            cx.stop_propagation();
            self.insert_rename_text(text);
            cx.notify();
            return true;
        }
        false
    }

    /// 改托盘菜单布局：存盘 + 重建原生菜单 + 重画设置页。
    fn edit_tray_menu(
        &self,
        f: impl Fn(&mut crate::config::TrayMenuConfig) + 'static,
    ) -> impl Fn(&mut Window, &mut App) + 'static {
        let store = self.config.clone();
        move |window, cx| {
            let _ = store.borrow_mut().update(|config| f(&mut config.tray_menu));
            crate::gui::refresh_tray_menu(cx);
            refresh_ui(window, cx);
        }
    }

    /// 配置里存下来的设备名套上自定义名：改名之后，旧记录也显示成新名字。
    fn stored_device_label(&self, id: &str, name: &str) -> String {
        let store = self.config.borrow();
        store.get().device_label(id, name)
    }

    /// 这台设备该画的图标：自定义优先，没设就按设备类型猜。
    fn device_icon(&self, id: &str, kind: crate::audio::DeviceKind) -> String {
        let store = self.config.borrow();
        device_icon_resolved(store.get(), id, kind).into_owned()
    }

    fn note_row(&self, text: &'static str) -> AnyElement {
        div()
            .px(px(9.))
            .pb(px(3.))
            .pt(px(1.))
            .text_size(theme::fs(10.5))
            .text_color(theme::text_tertiary())
            .child(text)
            .into_any_element()
    }

    /// 启动名单里的一台设备：名字（没接上的会标出来）+ 启动时启用 / 禁用 + 移除。
    ///
    /// 「记录当前设备开关」是批量照抄现场，这一行是逐个手动改：录制完发现
    /// 有一台记反了，不用整份重录。
    fn startup_device_row(
        &self,
        index: usize,
        state: &crate::config::StartupDeviceState,
        snapshot: &Snapshot,
        mode: crate::config::DeviceStateMode,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let show_flags = mode.per_device_flags();
        let found = snapshot.devices.iter().find(|device| device.id == state.id);
        let kind = found
            .map(|device| device.kind)
            .unwrap_or(crate::audio::DeviceKind::Unknown);
        let missing = found.is_none();
        let enabled = state.enabled;
        // 名单里存的是录制当时的系统名，显示时优先用现在的自定义名。
        let display_name = {
            let store = self.config.borrow();
            let cfg = store.get();
            match found {
                Some(device) => cfg.device_label(&device.id, &device.name),
                None => cfg.device_label(&state.id, &state.name),
            }
        };

        let mode_chip =
            |cx: &mut Context<Self>, slot: &'static str, want: bool, label: &'static str| {
                let store = self.config.clone();
                let selected = enabled == want;
                div()
                    .id(SharedString::from(format!("startup-device-{index}-{slot}")))
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(px(4.))
                    .text_size(theme::fs(11.))
                    .cursor_pointer()
                    .when(selected, |style| {
                        style.bg(theme::accent()).text_color(theme::text_primary())
                    })
                    .when(!selected, |style| style.text_color(theme::text_tertiary()))
                    .on_click(cx.listener(move |_this, _: &ClickEvent, window, cx| {
                        let _ = store.borrow_mut().update(|config| {
                            if let Some(state) = config.startup.device_list_mut(mode).get_mut(index)
                            {
                                state.enabled = want;
                            }
                        });
                        refresh_ui(window, cx);
                    }))
                    .child(label)
            };

        let remove = {
            let store = self.config.clone();
            div()
                .id(SharedString::from(format!("startup-device-{index}-remove")))
                .size(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .text_size(theme::fs(12.))
                .text_color(theme::text_tertiary())
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        let list = config.startup.device_list_mut(mode);
                        if index < list.len() {
                            list.remove(index);
                        }
                    });
                    this.clamp_app_edit();
                    refresh_ui(window, cx);
                }))
                .child("×")
        };

        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(9.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_ROW))
            .child(icon(
                &self.device_icon(&state.id, kind),
                14.0,
                theme::text_tertiary(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(theme::fs(12.))
                            .text_color(if missing {
                                theme::text_tertiary()
                            } else {
                                theme::text_primary()
                            })
                            .child(display_name.clone()),
                    )
                    .when(missing, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .text_size(theme::fs(9.5))
                                .text_color(theme::text_tertiary())
                                .child(lang.pick("未连接", "Not connected")),
                        )
                    }),
            )
            // 黑名单 / 白名单只看成员资格，这两个 chip 摆着只会让人以为选了有用。
            .when(show_flags, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(1.))
                        .p(px(2.))
                        .rounded(px(theme::RADIUS_SMALL))
                        .bg(theme::track())
                        .child(mode_chip(cx, "on", true, lang.pick("启用", "On")))
                        .child(mode_chip(cx, "off", false, lang.pick("禁用", "Off"))),
                )
            })
            .child(remove)
            .into_any_element()
    }

    /// 启动名单里的一个应用：名字 + 音量（点数字改、± 每次 5%）+ 移除。
    fn startup_app_row(
        &self,
        index: usize,
        app: &crate::config::StartupAppVolume,
        _lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let editing = matches!(&self.app_edit, Some((row, _)) if *row == index);
        let text = match (&self.app_edit, editing) {
            (Some((_, buffer)), true) => format!("{buffer}▏"),
            _ => format!("{}%", app.percent),
        };

        let step =
            |cx: &mut Context<Self>, slot: &'static str, glyph: &'static str, direction: i32| {
                let store = self.config.clone();
                div()
                    .id(SharedString::from(format!("startup-app-{index}-{slot}")))
                    .size(px(18.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(3.))
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_secondary())
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(cx.listener(move |_this, _: &ClickEvent, window, cx| {
                        let _ = store.borrow_mut().update(|config| {
                            if let Some(app) = config.startup.app_volumes.get_mut(index) {
                                let next = app.percent as i32 + direction * 5;
                                app.percent = next.clamp(0, 100) as u32;
                            }
                        });
                        refresh_ui(window, cx);
                    }))
                    .child(glyph)
            };

        let value = {
            let _ = self.config.clone();
            div()
                .id(SharedString::from(format!("startup-app-{index}-value")))
                .w(px(48.))
                .flex_none()
                .py(px(1.))
                .rounded(px(4.))
                .cursor_pointer()
                .when(editing, |style| style.bg(theme::accent()))
                .text_size(theme::fs(11.))
                .text_color(theme::text_primary())
                .text_center()
                .truncate()
                .hover(|style| style.opacity(0.8))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.begin_app_edit(index, window, cx)
                }))
                .child(text)
        };

        let remove = {
            let store = self.config.clone();
            div()
                .id(SharedString::from(format!("startup-app-{index}-remove")))
                .size(px(18.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.))
                .cursor_pointer()
                .text_size(theme::fs(12.))
                .text_color(theme::text_tertiary())
                .hover(|style| style.bg(theme::surface_hover()))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        if index < config.startup.app_volumes.len() {
                            config.startup.app_volumes.remove(index);
                        }
                    });
                    this.clamp_app_edit();
                    refresh_ui(window, cx);
                }))
                .child("×")
        };

        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(9.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::fs(12.))
                    .text_color(theme::text_primary())
                    .child(app.name.clone()),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .p(px(2.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .child(step(cx, "down", "−", -1))
                    .child(value)
                    .child(step(cx, "up", "+", 1)),
            )
            .child(remove)
            .into_any_element()
    }

    /// 名单变短之后，正在编辑的行号可能已经越界：直接放弃这次输入。
    fn clamp_app_edit(&mut self) {
        let Some((index, _)) = &self.app_edit else {
            return;
        };
        let len = self.config.borrow().get().startup.app_volumes.len();
        if *index >= len {
            self.app_edit = None;
        }
    }

    fn volume_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        // 第二个页签整页换成响度均衡：两边内容差得远（这边一串开关、那边一长串
        // 应用），拼成一张长页面反而两边都难找。
        if self.volume_tab == 1 {
            let mut out = vec![self.tab_bar(
                "volume-tabs",
                &[("音量", "Volume"), ("响度均衡", "Loudness")],
                self.volume_tab,
                TabTarget::Volume,
                lang,
                cx,
            )];
            out.extend(self.loudness_page(config, lang, snapshot, cx));
            return out;
        }

        let logarithmic = self.toggle_row(
            "toggle-log",
            lang.pick("使用对数音量刻度", "Use logarithmic volume scale"),
            lang.pick(
                "滑条按 dB 等间隔分布，读数同时显示 dB 与百分比",
                "Slider steps evenly in dB; the readout shows both dB and percent",
            ),
            config.use_logarithmic_volume,
            self.bind(|config| config.use_logarithmic_volume = !config.use_logarithmic_volume),
        );

        let min_db = {
            let store = self.config.clone();
            let current = config.logarithmic_min_db;
            self.stepper_row(
                "log-min-db",
                lang.pick("对数刻度下限", "Log scale bottom"),
                format!("{current} dB"),
                move |direction, window, cx| {
                    let next = (current + direction * 10).clamp(-60, -20);
                    if next == current {
                        return;
                    }
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.logarithmic_min_db = next);
                    refresh_ui(window, cx);
                },
            )
        };

        // 滚轮步进有两套算法：按百分比（固定行程）或按分贝数（固定真实 dB 变化）。
        // 选哪套是独立开关 —— 刻度只决定滑条怎么画，不该顺带决定滚轮怎么走。
        let wheel_in_db = self.toggle_row(
            "toggle-wheel-db",
            lang.pick("滚轮按分贝数步进", "Wheel steps in dB"),
            lang.pick(
                "每格按固定 dB 数调整，与「使用对数音量刻度」无关；关闭则按下面的百分比步进",
                "Each notch changes a fixed number of dB, independent of the log scale; \
                 otherwise the percent step below is used",
            ),
            config.scroll_wheel_in_db,
            self.bind(|config| config.scroll_wheel_in_db = !config.scroll_wheel_in_db),
        );

        let percent_step = self.number_row(
            "wheel-step",
            lang.pick("百分比滚轮步进", "Wheel step (percent)"),
            lang.pick(
                "按百分比步进时，每个滚轮格子改变多少个百分点；点数字可直接填",
                "How many percent points one notch moves when stepping by percent",
            ),
            NumberField::WheelStep,
            config,
            lang,
            cx,
        );

        let log_step = self.number_row(
            "wheel-step-log",
            lang.pick("分贝数滚轮步进", "Wheel step (dB)"),
            lang.pick(
                "按分贝数步进时，每个滚轮格子改变多少 dB（真实音量变化），最小 0.1 dB",
                "How many dB one notch changes when stepping in dB, as low as 0.1 dB",
            ),
            NumberField::LogWheelStep,
            config,
            lang,
            cx,
        );

        let release_sound = self.toggle_row(
            "toggle-release-sound",
            lang.pick(
                "松开滑条时播放提示音",
                "Play a sound when releasing the slider",
            ),
            lang.pick(
                "拖动音量条松手时发出的一声轻响，默认开启",
                "A soft beep when you let go of a volume slider",
            ),
            config.release_sound,
            self.bind(|config| config.release_sound = !config.release_sound),
        );
        // 子项：只在主开关开着时出现（关掉主开关以后这一项没有意义，
        // 留着只会让人以为它还能单独生效）。
        let release_sound_osd = if config.release_sound {
            Some(self.compact_toggle_row(
                "toggle-release-sound-osd",
                lang.pick(
                    "屏幕提示（OSD）里也响",
                    "Also in the on-screen display",
                ),
                lang.pick(
                    "拖完那根滑条松手也响一声",
                    "Beep when you let go of the OSD slider",
                ),
                config.release_sound_osd,
                self.bind(|config| config.release_sound_osd = !config.release_sound_osd),
            ))
        } else {
            None
        };

        let tray_wheel = self.toggle_row(
            "toggle-tray-wheel",
            lang.pick(
                "在托盘图标上滚动滚轮调节音量",
                "Scroll on the tray icon to change volume",
            ),
            lang.pick(
                "鼠标停在托盘图标上滚动即可调整音量",
                "Hover the tray icon and scroll to adjust the volume",
            ),
            config.use_scroll_wheel_in_tray,
            self.bind(|config| config.use_scroll_wheel_in_tray = !config.use_scroll_wheel_in_tray),
        );

        let flyout_wheel = self.toggle_row(
            "toggle-flyout-wheel",
            lang.pick(
                "面板内滚动滚轮调节音量",
                "Scroll inside the panel to change volume",
            ),
            lang.pick(
                "在面板的设备行上滚动滚轮即可调整音量",
                "Scroll on the panel to adjust the volume",
            ),
            config.use_global_mouse_wheel_hook,
            self.bind(|config| {
                config.use_global_mouse_wheel_hook = !config.use_global_mouse_wheel_hook
            }),
        );

        let app_wheel = self.toggle_row(
            "toggle-app-wheel",
            lang.pick(
                "在应用行上滚动滚轮调节该应用音量",
                "Scroll on an app row to change its volume",
            ),
            lang.pick(
                "把光标停在某个应用上滚动滚轮，只调整这一个应用",
                "Hover an app row and scroll to adjust only that app",
            ),
            config.use_scroll_wheel_in_apps,
            self.bind(|config| config.use_scroll_wheel_in_apps = !config.use_scroll_wheel_in_apps),
        );

        // 最大音量限制
        let cap_enabled = {
            let store = self.config.clone();
            self.toggle_row(
                "toggle-volume-cap",
                lang.pick("限制最大音量", "Limit the maximum volume"),
                lang.pick(
                    "滑条、滚轮、快捷键和硬件音量键都不会超过上限",
                    "Slider, wheel, hotkeys and hardware keys all stop at the cap",
                ),
                config.volume_cap.enabled,
                move |window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.volume_cap.enabled = !config.volume_cap.enabled);
                    crate::gui::refresh_volume_cap(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        let cap_percent = if config.volume_cap.enabled {
            Some(self.number_row(
                "volume-cap-value",
                lang.pick("音量上限", "Volume cap"),
                lang.pick("点数字可以直接填", "Click the number to type"),
                NumberField::VolumeCap,
                config,
                lang,
                cx,
            ))
        } else {
            None
        };

        let scope = if config.volume_cap.enabled {
            let store = self.config.clone();
            let current_id = snapshot.current_device_id.clone().unwrap_or_default();
            let current_name = snapshot
                .devices
                .iter()
                .find(|device| Some(&device.id) == snapshot.current_device_id.as_ref())
                .map(|device| device.name.clone())
                .unwrap_or_default();
            let scope_options: Vec<(u32, String)> = vec![
                (0, lang.pick("所有设备", "All devices").to_string()),
                (1, lang.pick("指定设备", "One device").to_string()),
            ];
            Some(self.choice_row_owned(
                "volume-cap-scope",
                lang.pick("作用范围", "Applies to"),
                lang.pick(
                    "「指定设备」会把上限记住在那台设备上",
                    "“One device” remembers the cap on that device",
                ),
                scope_options,
                if config.volume_cap.device_id.is_empty() {
                    0
                } else {
                    1
                },
                move |value, window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        if value == 0 {
                            config.volume_cap.device_id.clear();
                            config.volume_cap.device_name.clear();
                        } else if config.volume_cap.device_id.is_empty() {
                            // 头一次绑：直接用当前默认设备，省得还要再选一遍。
                            config.volume_cap.device_id = current_id.clone();
                            config.volume_cap.device_name = current_name.clone();
                        }
                    });
                    crate::gui::refresh_volume_cap(cx);
                    refresh_ui(window, cx);
                },
            ))
        } else {
            None
        };

        // 绑定到哪台设备：只在「指定设备」时才展开，选项来自真实设备列表。
        let cap_device = if config.volume_cap.enabled && !config.volume_cap.device_id.is_empty() {
            Some(self.device_picker_row(
                "volume-cap-device",
                lang.pick("绑定设备", "Bound device"),
                lang.pick(
                    "上限记住在这台设备上",
                    "The cap is remembered on this device",
                ),
                &self.stored_device_label(
                    &config.volume_cap.device_id,
                    &config.volume_cap.device_name,
                ),
                lang.pick("选一台设备", "Pick a device"),
                DevicePicker::BoundDevice,
                cx,
            ))
        } else {
            None
        };

        // 「调音量时解除静音」：总开关 + 方向 × 操作方式（主设备四条、应用三条）。
        let unmute_master = self.toggle_row(
            "toggle-unmute-on-change",
            lang.pick("调音量时解除静音", "Unmute when the volume changes"),
            lang.pick(
                "静音状态下动一下音量就恢复出声",
                "Changing the volume while muted turns the sound back on",
            ),
            config.unmute.enabled,
            self.bind(|config| config.unmute.enabled = !config.unmute.enabled),
        );

        let mut unmute_rows = vec![unmute_master];
        if config.unmute.enabled {
            // 行 = 操作方式，列 = 增大 / 减小。
            //
            // 原来是一格一行、每行都带一句「用这种方式调音量时，顺手把静音解掉」：
            // 14 格就是十四行、十四句同一句话，一个开关被撑成了半页。改成矩阵后
            // 那句话只在主开关下面说一遍，14 个开关压成 7 行，方向交给列头。
            let rows: [(&'static str, UnmuteCell, UnmuteCell); 7] = [
                (
                    lang.pick("快捷键", "Hotkey"),
                    (
                        "toggle-unmute-hotkey-up",
                        config.unmute.increase_hotkey,
                        |config| config.unmute.increase_hotkey = !config.unmute.increase_hotkey,
                    ),
                    (
                        "toggle-unmute-hotkey-down",
                        config.unmute.decrease_hotkey,
                        |config| config.unmute.decrease_hotkey = !config.unmute.decrease_hotkey,
                    ),
                ),
                (
                    lang.pick("悬停滚动", "Hover scroll"),
                    (
                        "toggle-unmute-hover-up",
                        config.unmute.increase_hover,
                        |config| config.unmute.increase_hover = !config.unmute.increase_hover,
                    ),
                    (
                        "toggle-unmute-hover-down",
                        config.unmute.decrease_hover,
                        |config| config.unmute.decrease_hover = !config.unmute.decrease_hover,
                    ),
                ),
                (
                    lang.pick("拖动滑条", "Slider drag"),
                    (
                        "toggle-unmute-drag-up",
                        config.unmute.increase_drag,
                        |config| config.unmute.increase_drag = !config.unmute.increase_drag,
                    ),
                    (
                        "toggle-unmute-drag-down",
                        config.unmute.decrease_drag,
                        |config| config.unmute.decrease_drag = !config.unmute.decrease_drag,
                    ),
                ),
                (
                    lang.pick("托盘滚动", "Tray scroll"),
                    (
                        "toggle-unmute-tray-up",
                        config.unmute.increase_tray,
                        |config| config.unmute.increase_tray = !config.unmute.increase_tray,
                    ),
                    (
                        "toggle-unmute-tray-down",
                        config.unmute.decrease_tray,
                        |config| config.unmute.decrease_tray = !config.unmute.decrease_tray,
                    ),
                ),
                (
                    lang.pick("应用音量条 · 悬停滚动", "App slider · hover scroll"),
                    (
                        "toggle-unmute-app-hover-up",
                        config.unmute.increase_app_hover,
                        |config| config.unmute.increase_app_hover = !config.unmute.increase_app_hover,
                    ),
                    (
                        "toggle-unmute-app-hover-down",
                        config.unmute.decrease_app_hover,
                        |config| config.unmute.decrease_app_hover = !config.unmute.decrease_app_hover,
                    ),
                ),
                (
                    lang.pick("应用音量条 · 拖动", "App slider · drag"),
                    (
                        "toggle-unmute-app-drag-up",
                        config.unmute.increase_app_drag,
                        |config| config.unmute.increase_app_drag = !config.unmute.increase_app_drag,
                    ),
                    (
                        "toggle-unmute-app-drag-down",
                        config.unmute.decrease_app_drag,
                        |config| config.unmute.decrease_app_drag = !config.unmute.decrease_app_drag,
                    ),
                ),
                (
                    lang.pick("应用音量条 · 快捷键", "App slider · hotkey"),
                    (
                        "toggle-unmute-app-hotkey-up",
                        config.unmute.increase_app_hotkey,
                        |config| config.unmute.increase_app_hotkey = !config.unmute.increase_app_hotkey,
                    ),
                    (
                        "toggle-unmute-app-hotkey-down",
                        config.unmute.decrease_app_hotkey,
                        |config| config.unmute.decrease_app_hotkey = !config.unmute.decrease_app_hotkey,
                    ),
                ),
            ];

            let mut matrix: Vec<AnyElement> = vec![self.unmute_matrix_header(lang)];
            for (index, (title, up, down)) in rows.into_iter().enumerate() {
                // 前四行管主音量，后三行管应用音量条：中间一条细线分开。
                if index == 4 {
                    matrix.push(self.unmute_matrix_divider());
                }
                matrix.push(self.unmute_matrix_row(title, up, down));
            }
            unmute_rows.push(self.sub_group(matrix));
        }

        let sound = self.sound_rows(config, lang, cx);
        vec![
            // 页签永远排在第一行，滚出视野也看得见自己在哪一签。
            self.tab_bar(
                "volume-tabs",
                &[("音量", "Volume"), ("响度均衡", "Loudness")],
                self.volume_tab,
                TabTarget::Volume,
                lang,
                cx,
            ),
            self.section(lang.pick("音量", "Volume"), "volume-high", {
                let mut rows = vec![logarithmic, min_db, release_sound];
                if let Some(row) = release_sound_osd {
                    rows.push(self.sub_group(vec![row]));
                }
                rows
            }),
            // 音效紧跟在「音量」后面：它管的就是调音量时的那一下反馈。
            self.section(
                lang.pick("音效", "Sound effects"),
                "volume-arc-high",
                sound,
            ),
            self.section(lang.pick("最大音量", "Volume cap"), "volume-off", {
                let mut rows = vec![cap_enabled];
                let mut expanded = Vec::new();
                if let Some(row) = cap_percent {
                    expanded.push(row);
                }
                if let Some(row) = scope {
                    expanded.push(row);
                }
                if let Some(row) = cap_device {
                    expanded.push(row);
                }
                if !expanded.is_empty() {
                    rows.push(self.sub_group(expanded));
                }
                rows
            }),
            self.section(lang.pick("静音", "Mute"), "volume-off", unmute_rows),
            self.section(
                lang.pick("滚轮", "Scroll wheel"),
                "music",
                vec![
                    wheel_in_db,
                    percent_step,
                    log_step,
                    tray_wheel,
                    flyout_wheel,
                    app_wheel,
                ],
            ),
        ]
    }

    /// 响度均衡这一页：全局开关 + 两个参数 + 已单独设置的应用。
    ///
    /// 算法整块照抄 PotPlayer 的 `CAudioNormalizer`（见 `audio::normalizer`）。
    /// 它内部只有两个旋钮：`+8` 目标峰值百分比（= 这里说的「最大放大级别」）
    /// 与 `+16` 增益的定点小数位数（= 「音量变化级别」，原实现写死 8）。
    fn loudness_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let loud = config.loudness;
        let global_on = loud.enabled;

        let enabled = self.toggle_row(
            "toggle-loudness",
            lang.pick("全局响度均衡", "Global loudness equalization"),
            lang.pick(
                "所有应用都按这一套来；单个应用可以在面板里右键单独开或关",
                "Applies to every app; override any single app from its right-click menu",
            ),
            global_on,
            self.bind_loudness(|config| config.loudness.enabled = !config.loudness.enabled),
        );

        // 原实现里这两个就是它仅有的两个字段，别的都没有 —— 增益怎么走、
        // 什么时候压、什么时候抬，全在算法里，不开放。
        let level = self.number_row(
            "loudness-level",
            lang.pick("最大放大级别", "Max amplification"),
            lang.pick(
                "最多把声音推到满刻度的多少；100% 会落在九成左右，再高就削顶了",
                "How loud the app may get, as a share of full scale; 100% lands around 90% so nothing clips",
            ),
            NumberField::LoudnessLevel,
            config,
            lang,
            cx,
        );

        let smoothness = self.number_row(
            "loudness-smoothness",
            lang.pick("音量变化级别", "Volume change level"),
            lang.pick(
                "越大越稳（一格更细）、越小越跟手；默认 8 就是原实现自己的值",
                "Higher is steadier (finer steps), lower follows faster; 8 is what the original uses",
            ),
            NumberField::LoudnessSmooth,
            config,
            lang,
            cx,
        );

        // 单独设置过的应用：行上点一下就是切换，切回和全局一致时这一行会自己消失
        // （`set_app_loudness` 会把「跟全局一样」的条目删掉）。
        let mut app_rows: Vec<AnyElement> = Vec::new();
        if config.app_loudness.is_empty() {
            app_rows.push(
                div()
                    .px(px(9.))
                    .py(px(5.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "还没有单独设置的应用。在面板里右键任一应用 →「响度均衡」就能单独开关它。",
                        "Nothing set per app yet. Right-click an app in the panel and toggle “Loudness equalization”.",
                    ))
                    .into_any_element(),
            );
        } else {
            for entry in &config.app_loudness {
                let name = snapshot
                    .apps
                    .iter()
                    .find(|app| app.key == entry.key)
                    .map(|app| config.app_label(&entry.key, &app.name))
                    .unwrap_or_else(|| app_key_file_name(&entry.key));
                let hint = match (entry.enabled, global_on) {
                    (true, false) => lang.pick("单独开启（全局是关的）", "On for this app only"),
                    (false, true) => lang.pick("单独关闭（全局是开的）", "Off for this app only"),
                    // 和全局一样：条目只是「记住这个应用的选择」，等全局翻面才起作用。
                    (true, true) => lang.pick("开着（和全局一致）", "On, same as global"),
                    (false, false) => lang.pick("关着（和全局一致）", "Off, same as global"),
                };
                app_rows.push(self.loudness_app_row(&entry.key, name, hint, entry.enabled));
            }
        }

        // 参数一直摆着，开关关着也照样能调：这一页本身就是「响度均衡」，
        // 一进来只看到一个空开关、看不到均衡到底在调什么，反而像是没做完。
        //
        // 以前只在「全局开 || 有应用单独开」时才展开，于是「全局关、只给某个
        // 应用单独开」的人根本找不到这两个参数 —— 明明那一路正在用它们。
        let mut params: Vec<AnyElement> = Vec::new();
        if !global_on {
            params.push(
                div()
                    .px(px(9.))
                    .py(px(2.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "全局是关的：下面这几个参数只对已单独开启的应用生效。",
                        "Global is off; these values apply only to the apps enabled individually below.",
                    ))
                    .into_any_element(),
            );
        }
        params.extend([level, smoothness]);

        let takeover_note = self.sub_group(vec![
            div()
                .px(px(9.))
                .py(px(2.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "需要的放大倍数超过系统音量上限（100% 还不够响）时，会单独接管这个应用的声音补上差额，大约晚 40 毫秒；受保护的内容（DRM）和独占模式的应用接管不了。",
                    "When the app needs more than the system's 100% ceiling, its audio is taken over to supply the rest — about 40 ms later. DRM-protected and exclusive-mode apps cannot be taken over.",
                ))
                .into_any_element(),
        ]);

        vec![
            self.section(
                lang.pick("响度均衡", "Loudness equalization"),
                "levels",
                vec![enabled, self.sub_group(params), takeover_note],
            ),
            self.section(
                lang.pick("单独设置的应用", "Per-app overrides"),
                "apps",
                vec![self.sub_group(app_rows)],
            ),
        ]
    }

    /// 单应用那一行：点一下切换开关，切回和全局一致时条目会被删掉。
    fn loudness_app_row(
        &self,
        key: &str,
        title: String,
        hint: &'static str,
        value: bool,
    ) -> AnyElement {
        let store = self.config.clone();
        let key_owned = key.to_string();
        div()
            .id(SharedString::from(format!("loudness-app-{key_owned}")))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(7.))
            .py(px(3.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(move |_, window, cx| {
                let target = !value;
                let key = key_owned.clone();
                let _ = store.borrow_mut().update(|config| {
                    config.set_app_loudness(&key, Some(target));
                });
                crate::gui::refresh_loudness(cx);
                refresh_ui(window, cx);
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs(12.))
                    .text_color(theme::text_primary())
                    .child(title),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(hint),
            )
            .child(self.mini_switch(value))
            .into_any_element()
    }

    /// 「区域触发」页：目前只有滚轮热区一件事。
    fn triggers_page(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let zone = &config.wheel_zone;

        let master = self.toggle_row(
            "toggle-wheel-zone",
            lang.pick(
                "屏幕边缘 / 指定区域滚轮调音量、亮度",
                "Scroll at a screen edge or zone to change volume or brightness",
            ),
            lang.pick(
                "光标贴在屏幕边上（或落在框出来的区域里）滚一下滚轮就调音量，也能设成亮度；全屏看片、打游戏时也够得着",
                "Hover a screen edge (or a zone you draw) and scroll to change the volume — or the brightness, if you prefer. Works in fullscreen video and games too",
            ),
            zone.enabled,
            self.bind(|config| config.wheel_zone.enabled = !config.wheel_zone.enabled),
        );

        let mut children = vec![master];
        if zone.enabled {
            children.push(self.wheel_zone_card(config, lang, cx));
        }

        vec![self.section(
            lang.pick("滚轮热区", "Scroll zones"),
            "mouse",
            children,
        )]
    }

    /// 滚轮热区那张卡：上面的屏幕画布 + 下面几行参数。
    fn wheel_zone_card(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        use crate::config::WheelZoneMode;

        let zone = &config.wheel_zone;
        let edges_mode = zone.mode == WheelZoneMode::Edges;

        // 形状：贴边 / 框一块。
        let pick_mode = {
            let store = self.config.clone();
            move |value: u32, window: &mut Window, cx: &mut App| {
                let mode = WheelZoneMode::from_index(value);
                let _ = store
                    .borrow_mut()
                    .update(|config| config.wheel_zone.mode = mode);
                refresh_ui(window, cx);
            }
        };
        let mode_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(lang.pick("形状", "Shape")),
            )
            .child(self.segmented(
                "zone-mode",
                vec![
                    (0, lang.pick("屏幕边缘", "Screen edges").to_string()),
                    (1, lang.pick("指定区域", "Custom zone").to_string()),
                ],
                zone.mode.index(),
                pick_mode,
            ));

        let canvas = self.wheel_zone_canvas(config, lang, cx);

        let mut rows: Vec<AnyElement> = vec![mode_row.into_any_element(), canvas];

        if edges_mode {
            rows.push(self.zone_edge_row(lang, zone, cx));
            rows.push(self.number_row(
                "zone-thickness",
                lang.pick("感应厚度", "Edge depth"),
                lang.pick(
                    "从屏幕边往里算多深；也可以在画布上把边往里拖",
                    "How far in from the edge the zone reaches; you can also drag the band inward",
                ),
                NumberField::ZoneThickness,
                config,
                lang,
                cx,
            ));
            if !zone.edges.any() {
                rows.push(
                    div()
                        .px(px(9.))
                        .text_size(px(10.5))
                        .text_color(theme::danger())
                        .child(lang.pick(
                            "一条边都没认，滚轮不会触发 —— 在画布上点一条边",
                            "No edge is selected, so nothing will trigger — click an edge on the canvas",
                        ))
                        .into_any_element(),
                );
            }
        } else {
            // 区域模式：常用摆位是给**选中那一块**用的（好几块的时候，
            // 「把选中的这块摆成右下角」比「把唯一那块摆好」更常用）。
            let regions = zone.regions();
            let selected = self.zone_selected.min(regions.len().saturating_sub(1));
            let pick_preset = {
                let store = self.config.clone();
                move |value: u32, window: &mut Window, cx: &mut App| {
                    let _ = store.borrow_mut().update(|config| {
                        let zone = &mut config.wheel_zone;
                        let current = zone.regions().get(selected).copied().unwrap_or(
                            crate::config::WheelZoneRegion {
                                x: 0.68,
                                y: 0.2,
                                w: 0.3,
                                h: 0.6,
                                target: zone.target,
                            },
                        );
                        let (x, y, w, h) = match value {
                            0 => (0.0, 0.0, 1.0, 1.0),
                            1 => (0.5, 0.0, 0.5, 1.0),
                            2 => (0.5, 0.5, 0.5, 0.5),
                            _ => (0.68, 0.2, 0.3, 0.6),
                        };
                        zone.set_region(
                            selected,
                            crate::config::WheelZoneRegion { x, y, w, h, ..current },
                        );
                    });
                    refresh_ui(window, cx);
                }
            };
            let preset_row = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(9.))
                .py(px(5.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::fs(13.))
                        .text_color(theme::text_primary())
                        .child(lang.pick("常用摆位", "Presets")),
                )
                .child(self.segmented(
                    "zone-preset",
                    vec![
                        (0, lang.pick("整屏", "Whole screen").to_string()),
                        (1, lang.pick("右半边", "Right half").to_string()),
                        (2, lang.pick("右下角", "Bottom right").to_string()),
                        (3, lang.pick("右中竖条", "Right strip").to_string()),
                    ],
                    99,
                    pick_preset,
                ));
            let (rx, ry, rw, rh) = regions
                .get(selected)
                .map(|region| region.rect())
                .unwrap_or((0.0, 0.0, 0.0, 0.0));
            let readout = div()
                .px(px(9.))
                .text_size(px(10.5))
                .text_color(theme::text_tertiary())
                .child(format!(
                    "{}{}：{:.0}% , {:.0}%   {:.0}% × {:.0}%",
                    lang.pick("区域 ", "Zone "),
                    selected + 1,
                    rx * 100.0,
                    ry * 100.0,
                    rw * 100.0,
                    rh * 100.0,
                ));
            rows.push(preset_row.into_any_element());
            rows.push(readout.into_any_element());
        }

        // 调什么。
        //
        // 边缘模式每条边各一档（贴顶调亮度、贴底调音量这种搭配很常见），
        // 区域模式只有一块，就还是那一行。
        if edges_mode {
            use crate::config::{WheelZoneEdge, WheelZoneTarget};
            // 小标题：上面那行是「认哪几条边」，这几行是「每条边调什么」，
            // 不标一句容易看成同一个开关的两半。
            rows.push(
                div()
                    .px(px(9.))
                    .pt(px(4.))
                    .text_size(px(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("每条边调什么", "What each edge changes"))
                    .into_any_element(),
            );
            for edge in WheelZoneEdge::ALL {
                let current = zone.target_of(edge);
                let on = zone.edges.enabled(edge);
                let pick_edge_target = {
                    let store = self.config.clone();
                    move |value: u32, window: &mut Window, cx: &mut App| {
                        let target = WheelZoneTarget::from_index(value);
                        let _ = store
                            .borrow_mut()
                            .update(|config| config.wheel_zone.set_target_of(edge, target));
                        refresh_ui(window, cx);
                    }
                };
                let name = match edge {
                    WheelZoneEdge::Top => lang.pick("上边", "Top"),
                    WheelZoneEdge::Bottom => lang.pick("下边", "Bottom"),
                    WheelZoneEdge::Left => lang.pick("左边", "Left"),
                    WheelZoneEdge::Right => lang.pick("右边", "Right"),
                };
                let row = div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(9.))
                    .py(px(5.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::fs(13.))
                            // 没认的边也摆出来（先设好、点开就生效），但要灰下去，
                            // 免得看着像「设了没反应」。
                            .text_color(if on {
                                theme::text_primary()
                            } else {
                                theme::text_tertiary()
                            })
                            .child(name),
                    )
                    .child(self.segmented(
                        // `segmented` 要的是 `&'static str`（id 要进事件闭包），
                        // 所以按边索引查一张常量表，别在循环里拼 format!。
                        ZONE_EDGE_TARGET_IDS[edge.index() as usize],
                        vec![
                            (0, lang.pick("音量", "Volume").to_string()),
                            (1, lang.pick("亮度", "Brightness").to_string()),
                        ],
                        current.index(),
                        pick_edge_target,
                    ));
                rows.push(row.into_any_element());
            }
        } else {
            use crate::config::{WheelZoneRegion, WheelZoneTarget};

            // 每块区域一行：名字（点一下选中）+ 调什么 + 删掉。
            let regions = zone.regions();
            let selected = self.zone_selected.min(regions.len().saturating_sub(1));
            rows.push(
                div()
                    .px(px(9.))
                    .pt(px(4.))
                    .text_size(px(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("每块区域调什么", "What each zone changes"))
                    .into_any_element(),
            );
            for (index, region) in regions.iter().enumerate() {
                let current = region.target;
                let here = index == selected;
                let pick_region_target = {
                    let store = self.config.clone();
                    move |value: u32, window: &mut Window, cx: &mut App| {
                        let target = WheelZoneTarget::from_index(value);
                        let _ = store.borrow_mut().update(|config| {
                            let zone = &mut config.wheel_zone;
                            let Some(base) = zone.regions().get(index).copied() else {
                                return;
                            };
                            zone.set_region(index, WheelZoneRegion { target, ..base });
                        });
                        refresh_ui(window, cx);
                    }
                };
                let row = div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_ROW))
                    .when(here, |style| style.bg(theme::muted_fill()))
                    .child(
                        div()
                            .id(SharedString::from(format!("zone-region-{index}")))
                            .flex_1()
                            .min_w_0()
                            .text_size(theme::fs(13.))
                            .text_color(if here {
                                theme::text_primary()
                            } else {
                                theme::text_secondary()
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    this.zone_selected = index;
                                    cx.notify();
                                },
                            ))
                            .child(format!(
                                "{} {}",
                                lang.pick("区域", "Zone"),
                                index + 1
                            )),
                    )
                    .child(self.segmented_shared(
                        SharedString::from(format!("zone-region-target-{index}")),
                        vec![
                            (0, lang.pick("音量", "Volume").to_string()),
                            (1, lang.pick("亮度", "Brightness").to_string()),
                        ],
                        current.index(),
                        pick_region_target,
                    ))
                    .child({
                        // 只剩一块时不给删：删光了热区就等于没了，容易以为功能坏了。
                        // 命中区给到 20×20 —— 一个「×」字形太小，不好点。
                        let removable = regions.len() > 1;
                        div()
                            .id(SharedString::from(format!("zone-region-remove-{index}")))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_none()
                            .w(px(20.))
                            .h(px(20.))
                            .rounded(px(4.))
                            .when(removable, |style| {
                                style
                                    .cursor_pointer()
                                    .text_color(theme::text_tertiary())
                                    .hover(|style| {
                                        style
                                            .bg(theme::muted_fill())
                                            .text_color(theme::text_primary())
                                    })
                            })
                            .when(!removable, |style| style.text_color(theme::border_strong()))
                            .on_click(cx.listener(
                                move |this, _: &ClickEvent, _, cx| {
                                    let mut removed = false;
                                    let _ = this.config.borrow_mut().update(|config| {
                                        removed = config.wheel_zone.remove_region(index);
                                    });
                                    crate::platform::hotkey::trace(&format!(
                                        "zone remove click index={index} removed={removed}"
                                    ));
                                    if removed && this.zone_selected >= index {
                                        this.zone_selected = this.zone_selected.saturating_sub(1);
                                    }
                                    cx.notify();
                                },
                            ))
                            .child("×")
                    });
                rows.push(row.into_any_element());
            }
            // 想加几块就加几块：新块错开一点摆在画布中间偏左上。
            rows.push(
                div()
                    .px(px(9.))
                    .py(px(4.))
                    .child(
                        div()
                            .id("zone-region-add")
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .px(px(8.))
                            .py(px(3.))
                            .rounded(px(theme::RADIUS_SMALL))
                            .bg(theme::track())
                            .cursor_pointer()
                            .text_size(theme::fs(12.))
                            .text_color(theme::text_secondary())
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                let mut landed = 0;
                                let _ = this.config.borrow_mut().update(|config| {
                                    landed = config.wheel_zone.add_region();
                                });
                                this.zone_selected = landed;
                                cx.notify();
                            }))
                            .child(lang.pick("+ 加一块区域", "+ Add a zone")),
                    )
                    .into_any_element(),
            );
        }

        // 按住某个修饰键换成另一个目标：一块热区当两块用，屏幕边上不用再多圈一块。
        let pick_swap = {
            let store = self.config.clone();
            move |value: u32, window: &mut Window, cx: &mut App| {
                let swap = crate::config::WheelSwapKey::from_index(value);
                let _ = store
                    .borrow_mut()
                    .update(|config| config.wheel_zone.swap = swap);
                refresh_ui(window, cx);
            }
        };
        let swap_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(match zone.swap {
                        crate::config::WheelSwapKey::Off => {
                            lang.pick("按住一个键换成另一个", "Hold a key for the other one")
                        }
                        _ => lang.pick("按住时换成另一个", "Hold this key for the other one"),
                    }),
            )
            .child(self.segmented(
                "zone-swap",
                vec![
                    (0, lang.pick("不用", "Off").to_string()),
                    (1, "Ctrl".to_string()),
                    (2, "Alt".to_string()),
                    (3, "Shift".to_string()),
                    (4, "Win".to_string()),
                ],
                zone.swap.index(),
                pick_swap,
            ));
        rows.push(swap_row.into_any_element());

        // 步进：音量、亮度各有自己的字段，只把用得着的那个摆出来。
        // 「用不用得着」按**当前认了的边**算（四条边都设成亮度就不必再摆音量步进）；
        // 挂着换目标的键时两个都在用，就分两行、各带名字。
        let brightness_in_play = zone.uses(crate::config::WheelZoneTarget::Brightness)
            || zone.swap != crate::config::WheelSwapKey::Off;
        let volume_in_play = zone.uses(crate::config::WheelZoneTarget::Volume)
            || zone.swap != crate::config::WheelSwapKey::Off;
        let both = volume_in_play && brightness_in_play;

        if volume_in_play {
            rows.push(self.number_row(
                "zone-step",
                if both {
                    lang.pick("音量一格步进", "Volume step")
                } else {
                    lang.pick("一格步进", "Step per notch")
                },
                lang.pick(
                    "滚一格改变多少个百分点；贴着屏幕边滚一般想比面板里粗一些",
                    "How many percent points one notch moves",
                ),
                NumberField::ZoneStep,
                config,
                lang,
                cx,
            ));
        }
        if brightness_in_play {
            rows.push(self.number_row(
                "zone-brightness-step",
                if both {
                    lang.pick("亮度一格步进", "Brightness step")
                } else {
                    lang.pick("一格步进", "Step per notch")
                },
                lang.pick(
                    "和亮度页那个「滚轮步进」是同一个数，在哪儿改都算数",
                    "The same number as the wheel step on the brightness page",
                ),
                NumberField::BrightnessWheelStep,
                config,
                lang,
                cx,
            ));
        }
        // 认哪块屏。
        let mut monitor_options: Vec<(u32, String)> = vec![(
            0,
            lang.pick("全部显示器", "All monitors").to_string(),
        )];
        for (index, name) in self.zone_screens.iter().enumerate() {
            monitor_options.push((
                index as u32 + 1,
                format!("{} {}", index + 1, name),
            ));
        }
        let pick_monitor = {
            let store = self.config.clone();
            move |value: u32, window: &mut Window, cx: &mut App| {
                let _ = store.borrow_mut().update(|config| {
                    let zone = &mut config.wheel_zone;
                    zone.all_monitors = value == 0;
                    zone.monitor = value.saturating_sub(1);
                });
                refresh_ui(window, cx);
            }
        };
        let monitor_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(lang.pick("在哪块屏上认", "Which monitor")),
            )
            .child(self.segmented(
                "zone-monitor",
                monitor_options,
                if zone.all_monitors {
                    0
                } else {
                    zone.monitor + 1
                },
                pick_monitor,
            ));
        rows.push(monitor_row.into_any_element());

        rows.push(self.toggle_row(
            "zone-osd",
            lang.pick("调完弹屏幕提示", "Show the on-screen display"),
            lang.pick(
                "和快捷键调音量 / 亮度弹的是同一组卡片",
                "The same cards the volume and brightness hotkeys show",
            ),
            zone.show_osd,
            self.bind(|config| config.wheel_zone.show_osd = !config.wheel_zone.show_osd),
        ));

        rows.push(self.toggle_row(
            "zone-swallow",
            lang.pick("吞掉这次滚动", "Swallow the scroll"),
            lang.pick(
                "开着时底下的网页、笔记不会跟着滚；关掉就是调的同时也让它们滚",
                "On: the page underneath does not scroll. Off: you adjust it and scroll the page too",
            ),
            zone.swallow,
            self.bind(|config| config.wheel_zone.swallow = !config.wheel_zone.swallow),
        ));

        rows.push(self.toggle_row(
            "zone-invert",
            lang.pick("反向", "Invert direction"),
            lang.pick(
                "往上滚变小、往下滚变大",
                "Scroll up to turn it down, scroll down to turn it up",
            ),
            zone.invert,
            self.bind(|config| config.wheel_zone.invert = !config.wheel_zone.invert),
        ));

        rows.push(self.toggle_row(
            "zone-horizontal",
            lang.pick("横向滚轮也调", "Horizontal wheel too"),
            lang.pick(
                "滚轮左右摆（鼠标支持的话）同样能调",
                "Tilting the wheel left / right adjusts it too, if your mouse does that",
            ),
            zone.horizontal,
            self.bind(|config| config.wheel_zone.horizontal = !config.wheel_zone.horizontal),
        ));

        self.sub_group(rows)
    }

    /// 「认哪几条边」：四个小胶囊，点一下开 / 关。
    ///
    /// 画布上直接点也行，但四条带子在四角会挤在一起，点角落容易落到邻居上；
    /// 这一行是给「我就要左边」这种确定操作准备的。
    fn zone_edge_row(
        &self,
        lang: Lang,
        zone: &crate::config::WheelZone,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let labels = [
            (0u8, lang.pick("上", "Top"), zone.edges.top),
            (1, lang.pick("下", "Bottom"), zone.edges.bottom),
            (2, lang.pick("左", "Left"), zone.edges.left),
            (3, lang.pick("右", "Right"), zone.edges.right),
        ];
        let mut group = div().flex().gap(px(4.));
        for (edge, label, on) in labels {
            let store = self.config.clone();
            group = group.child(
                div()
                    .id(SharedString::from(format!("zone-edge-{edge}")))
                    .px(px(11.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .text_size(theme::fs(11.))
                    .cursor_pointer()
                    .when(on, |style| {
                        style
                            .bg(theme::accent_soft())
                            .text_color(theme::text_primary())
                    })
                    .when(!on, |style| {
                        style
                            .bg(theme::track())
                            .text_color(theme::text_secondary())
                            .hover(|style| style.bg(theme::surface_hover()))
                    })
                    .child(label)
                    .on_click(
                        cx.listener(move |_this, _: &gpui::ClickEvent, window, cx| {
                            let _ = store.borrow_mut().update(|config| {
                                let edges = &mut config.wheel_zone.edges;
                                match edge {
                                    0 => edges.top = !edges.top,
                                    1 => edges.bottom = !edges.bottom,
                                    2 => edges.left = !edges.left,
                                    _ => edges.right = !edges.right,
                                }
                            });
                            refresh_ui(window, cx);
                        }),
                    ),
            );
        }
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(lang.pick("认哪几条边", "Which edges")),
            )
            .child(group)
            .into_any_element()
    }

    /// 触发页那块「屏幕」：贴边 / 区域都在这里画、也在这里拖。
    fn wheel_zone_canvas(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::config::WheelZoneMode;

        let zone = config.wheel_zone.clone();
        let (cw, ch) = zone_canvas_size(self.zone_aspect);
        // 厚度不按真实比例画：2560 宽的屏上 24px 只有 0.9%，折到 320 宽的画布上
        // 才 3px，看不出「这条边开着」。映射见 `zone_thick_px`，拖动时内缘
        // 跟手走 —— 拖到哪，数字就是多少。
        let thick_span = zone_thick_span(cw, ch);
        let thick = zone_thick_px(zone.thickness, thick_span).clamp(2.0, thick_span);
        let bounds = self.zone_bounds.clone();

        let mut screen = div()
            .id("zone-screen")
            .relative()
            .w(px(cw))
            .h(px(ch))
            .flex_none()
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::surface_sunken())
            .border_1()
            .border_color(theme::border_strong())
            .overflow_hidden()
            .child(Self::measure_only_canvas(bounds));

        match zone.mode {
            WheelZoneMode::Edges => {
                // 四条带子：位置、大小、横竖（决定光标形状）。
                // 上下两条让出左右两角：四角重叠时按绘制顺序会被「右」全吃掉，
                // 用户点右上角想开「上」，结果亮的是「右」。
                let bands: [(u8, bool, f32, f32, f32, f32, bool); 4] = [
                    (0, zone.edges.top, thick, 0.0, cw - thick * 2.0, thick, true),
                    (
                        1,
                        zone.edges.bottom,
                        thick,
                        ch - thick,
                        cw - thick * 2.0,
                        thick,
                        true,
                    ),
                    (2, zone.edges.left, 0.0, 0.0, thick, ch, false),
                    (3, zone.edges.right, cw - thick, 0.0, thick, ch, false),
                ];
                for (edge, on, x, y, w, h, horizontal) in bands {
                    // 内缘那条细线：贴边本身和画布底一个色系，没有这条线就看不出
                    // 「感应到哪儿为止」。启用时用强调色，没启用时用边框色。
                    let mut inner = div().absolute().bg(if on {
                        theme::accent()
                    } else {
                        theme::border_strong()
                    });
                    inner = match edge {
                        0 => inner.left_0().bottom_0().w_full().h(px(1.5)),
                        1 => inner.left_0().top_0().w_full().h(px(1.5)),
                        2 => inner.top_0().right_0().h_full().w(px(1.5)),
                        _ => inner.top_0().left_0().h_full().w(px(1.5)),
                    };
                    screen = screen.child(
                        div()
                            .id(SharedString::from(format!("zone-band-{edge}")))
                            .absolute()
                            .left(px(x))
                            .top(px(y))
                            .w(px(w))
                            .h(px(h))
                            .when(on, |style| style.bg(theme::accent_soft()))
                            // 没启用也用 `muted_fill`：和画布底同色的 `track` 会让人
                            // 以为那里没有东西可点。
                            .when(!on, |style| style.bg(theme::muted_fill()))
                            .child(inner)
                            .cursor(if horizontal {
                                gpui::CursorStyle::ResizeUpDown
                            } else {
                                gpui::CursorStyle::ResizeLeftRight
                            })
                            // 只管「按下」：后面的移动 / 抬起由窗口级监听接
                            // （`zone_drag_surface`）—— 鼠标拖出画布也收得到。
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                    let at = this.zone_pointer(event.position);
                                    this.zone_drag = Some(ZoneDrag::PressEdge { edge, at });
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    );
                }
            }
            WheelZoneMode::Rect => {
                let regions = zone.regions();
                let selected = self.zone_selected.min(regions.len().saturating_sub(1));
                for (index, region) in regions.iter().enumerate() {
                    let (rx, ry, rw, rh) = region.rect();
                    let (left, top, width, height) = (rx * cw, ry * ch, rw * cw, rh * ch);
                    let is_selected = index == selected;
                    screen = screen.child(
                        div()
                            .id(SharedString::from(format!("zone-rect-{index}")))
                            .absolute()
                            .left(px(left))
                            .top(px(top))
                            .w(px(width))
                            .h(px(height))
                            .rounded(px(3.))
                            .when(is_selected, |style| style.bg(theme::accent_soft()))
                            .when(!is_selected, |style| style.bg(theme::muted_fill()))
                            .border_1()
                            .border_color(if is_selected {
                                theme::accent()
                            } else {
                                theme::border_strong()
                            })
                            .cursor(gpui::CursorStyle::OpenHand)
                            // 按下这一下同时是「选中它」：好几块的时候先点谁就是谁。
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                                    let start = this.zone_pointer(event.position);
                                    this.zone_selected = index;
                                    this.zone_drag = Some(ZoneDrag::Move {
                                        index,
                                        start,
                                        orig: (rx, ry, rw, rh),
                                    });
                                    cx.stop_propagation();
                                    cx.notify();
                                }),
                            ),
                    );
                    // 四角只画在选中那块上：好几块都画角的话，分不清拖的是谁的。
                    if !is_selected {
                        continue;
                    }
                    let corners = [
                        (0u8, left, top),
                        (1, left + width, top),
                        (2, left, top + height),
                        (3, left + width, top + height),
                    ];
                    for (corner, corner_x, corner_y) in corners {
                        screen = screen.child(
                            div()
                                .id(SharedString::from(format!("zone-corner-{corner}")))
                                .absolute()
                                .left(px(corner_x - 5.0))
                                .top(px(corner_y - 5.0))
                                .w(px(10.))
                                .h(px(10.))
                                .rounded(px(2.))
                                .bg(theme::accent())
                                .border_1()
                                .border_color(theme::surface_elevated())
                                .cursor(gpui::CursorStyle::ResizeLeftRight)
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(
                                        move |this, event: &gpui::MouseDownEvent, _, cx| {
                                            let start = this.zone_pointer(event.position);
                                            this.zone_selected = index;
                                            this.zone_drag = Some(ZoneDrag::Resize {
                                                index,
                                                start,
                                                orig: (rx, ry, rw, rh),
                                                corner,
                                            });
                                            cx.stop_propagation();
                                            cx.notify();
                                        },
                                    ),
                                ),
                        );
                    }
                }
            }
        }

        let hint = if zone.mode == WheelZoneMode::Edges {
            lang.pick(
                "点一下边＝启用 / 关掉，往里拖＝改厚度",
                "Click an edge to toggle it, drag inward to change its depth",
            )
        } else {
            lang.pick(
                "拖方框移动、拖四角改大小；点一下选中，下面可以再加几块",
                "Drag a box to move it, drag a corner to resize; click to select, add more below",
            )
        };

        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .py(px(8.))
            .child(Self::zone_drag_surface(screen, cx))
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(theme::text_tertiary())
                    .child(hint),
            )
            .into_any_element()
    }

    /// 窗口坐标 → 画布上的 0..1 位置。
    fn zone_pointer(&self, position: gpui::Point<Pixels>) -> (f32, f32) {
        let (cw, ch) = zone_canvas_size(self.zone_aspect);
        match self.zone_bounds.get() {
            // **不夹 0..1**：拖动时鼠标会跑到画布外，夹了就等于「指针一到边上，
            // 方框立刻贴死墙面、再往外挪多少都不动」—— 松回来看起来像粘住了。
            // 夹是落点自己该管的事（`WheelZoneRegion::clamped`），不是指针该管的。
            Some(bounds) => (
                (position.x - bounds.origin.x).as_f32() / cw,
                (position.y - bounds.origin.y).as_f32() / ch,
            ),
            None => (0.0, 0.0),
        }
    }

    /// 画布上按住不放时：够 3px 才算拖（不然「点一下切换边」永远触发不了）。
    ///
    /// `pressed` 是这一发移动里左键还按着没有。窗口外松手收不到抬起事件，
    /// 只能等鼠标回到窗口里、下一发 move 带着「没按键」时再收尾。
    fn zone_drag_to(
        &mut self,
        position: gpui::Point<Pixels>,
        pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.zone_drag else {
            return;
        };
        if !pressed {
            self.zone_drag = None;
            cx.notify();
            return;
        }
        let (nx, ny) = self.zone_pointer(position);
        let (cw, ch) = zone_canvas_size(self.zone_aspect);

        match drag {
            ZoneDrag::PressEdge { edge, at } => {
                let dx = (nx - at.0) * cw;
                let dy = (ny - at.1) * ch;
                if (dx * dx + dy * dy).sqrt() < 3.0 {
                    return;
                }
                self.zone_drag = Some(ZoneDrag::Thickness(edge));
                self.zone_apply_thickness(edge, nx, ny, cx);
            }
            ZoneDrag::Thickness(edge) => self.zone_apply_thickness(edge, nx, ny, cx),
            ZoneDrag::Move { index, start, orig } => {
                let (x, y, w, h) = orig;
                let next_x = (x + (nx - start.0)).clamp(0.0, 1.0 - w);
                let next_y = (y + (ny - start.1)).clamp(0.0, 1.0 - h);
                let _ = self.config.borrow_mut().update(|config| {
                    config.wheel_zone.set_region(
                        index,
                        crate::config::WheelZoneRegion {
                            x: next_x,
                            y: next_y,
                            w,
                            h,
                            // 位置跟目标无关，读回来那块的就行。
                            target: config.wheel_zone.regions()[index].target,
                        },
                    );
                });
                cx.notify();
            }
            ZoneDrag::Resize {
                index,
                start,
                orig,
                corner,
            } => {
                let (ox, oy, ow, oh) = orig;
                let dx = nx - start.0;
                let dy = ny - start.1;
                let min = crate::config::WheelZone::MIN_RECT;
                let mut x = ox;
                let mut y = oy;
                let mut w = ow;
                let mut h = oh;
                match corner {
                    // 左上：右下角钉住。
                    0 => {
                        x = (ox + dx).clamp(0.0, ox + ow - min);
                        y = (oy + dy).clamp(0.0, oy + oh - min);
                        w = ox + ow - x;
                        h = oy + oh - y;
                    }
                    // 右上：左下角钉住。
                    1 => {
                        y = (oy + dy).clamp(0.0, oy + oh - min);
                        w = (ow + dx).clamp(min, 1.0 - ox);
                        h = oy + oh - y;
                    }
                    // 左下：右上角钉住。
                    2 => {
                        x = (ox + dx).clamp(0.0, ox + ow - min);
                        w = ox + ow - x;
                        h = (oh + dy).clamp(min, 1.0 - oy);
                    }
                    // 右下：左上角钉住。
                    _ => {
                        w = (ow + dx).clamp(min, 1.0 - ox);
                        h = (oh + dy).clamp(min, 1.0 - oy);
                    }
                }
                let _ = self.config.borrow_mut().update(|config| {
                    config.wheel_zone.set_region(
                        index,
                        crate::config::WheelZoneRegion {
                            x,
                            y,
                            w,
                            h,
                            target: config.wheel_zone.regions()[index].target,
                        },
                    );
                });
                cx.notify();
            }
        }
    }

    /// 拖某条边的内缘：离那条边多远就是多厚（换回逻辑像素存）。
    fn zone_apply_thickness(
        &mut self,
        edge: u8,
        nx: f32,
        ny: f32,
        cx: &mut Context<Self>,
    ) {
        // 画布上「内缘离边多远」按同一套映射换算回逻辑像素，拖动时带子跟着鼠标走。
        let (cw, ch) = zone_canvas_size(self.zone_aspect);
        let thick_span = zone_thick_span(cw, ch);
        let distance = match edge {
            0 => ny * ch,
            1 => (1.0 - ny) * ch,
            2 => nx * cw,
            _ => (1.0 - nx) * cw,
        };
        let thickness = zone_thick_from_px(distance, thick_span);
        let _ = self
            .config
            .borrow_mut()
            .update(|config| config.wheel_zone.thickness = thickness);
        cx.notify();
    }

    /// 画布上松手：没拖动过就是「切换这条边」，拖动过就只收尾。
    fn zone_drag_end(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ZoneDrag::PressEdge { edge, .. }) = self.zone_drag {
            let _ = self.config.borrow_mut().update(|config| {
                let edges = &mut config.wheel_zone.edges;
                match edge {
                    0 => edges.top = !edges.top,
                    1 => edges.bottom = !edges.bottom,
                    2 => edges.left = !edges.left,
                    _ => edges.right = !edges.right,
                }
            });
            cx.notify();
        }
        self.zone_drag = None;
        cx.notify();
    }

    /// 画布外面包一层：把移动 / 抬起挂到**窗口级**。
    ///
    /// gpui 只把 move / up 派给光标底下那个元素：鼠标一离开画布（更别说离开窗口），
    /// 画布和它的角就都收不到了 —— 拖动僵在原地，松手也结束不了，再回来还是
    /// 「正在改大小」。项目里 slider / scrollbar 也是一个路子：paint 阶段挂窗口监听，
    /// gpui 每帧清一次，所以不会越挂越多。
    fn zone_drag_surface(screen: impl IntoElement, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let move_entity = entity.clone();
        let up_entity = entity;
        ZoneDragSurface {
            id: ElementId::Name("zone-surface".into()),
            child: screen.into_any_element(),
            on_move: Rc::new(move |position, pressed, cx| {
                let _ = move_entity.update(cx, |this, cx| {
                    this.zone_drag_to(position, pressed, cx);
                });
            }),
            on_up: Rc::new(move |window, cx| {
                let _ = up_entity.update(cx, |this, cx| {
                    this.zone_drag_end(window, cx);
                });
            }),
        }
        .into_any_element()
    }

    fn shortcuts_page(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let device_db = config.hotkey_step_is_db(crate::config::HotkeyStepTarget::Device);
        let hotkey_step = self.number_row(
            "hotkey-volume-step",
            lang.pick("快捷键音量步进[设备]", "Hotkey volume step [device]"),
            lang.pick(
                "按一次音量键改变多少；点数字可直接填",
                "How much one key press changes; click the number to type",
            ),
            // 单位跟着模式走：dB 模式显示 dB，否则显示 %。
            if device_db {
                NumberField::HotkeyStepDb
            } else {
                NumberField::HotkeyStep
            },
            config,
            lang,
            cx,
        );

        let hotkey_follow_log = self.toggle_row(
            "hotkey-follow-log",
            lang.pick(
                "快捷键跟随对数刻度[设备]",
                "Hotkeys follow the log scale [device]",
            ),
            lang.pick(
                "对数刻度下按 dB 走，关闭则按固定百分点",
                "Steps in dB on the log scale, otherwise fixed percent",
            ),
            config.hotkey_volume_follow_log,
            self.bind(|config| config.hotkey_volume_follow_log = !config.hotkey_volume_follow_log),
        );

        let hotkey_in_db = self.toggle_row(
            "hotkey-in-db",
            lang.pick("切换为固定 dB 模式[设备]", "Fixed dB step [device]"),
            lang.pick(
                "与刻度怎么画无关，每按一次大一档固定 dB",
                "Always moves a fixed number of dB, whatever the slider scale",
            ),
            config.hotkey_volume_in_db,
            self.bind(|config| config.hotkey_volume_in_db = !config.hotkey_volume_in_db),
        );

        let app_db = config.hotkey_step_is_db(crate::config::HotkeyStepTarget::App);
        let app_step = self.number_row(
            "hotkey-app-volume-step",
            lang.pick(
                "快捷键音量步进[当前应用]",
                "Hotkey volume step [current app]",
            ),
            lang.pick(
                "只作用于正在发声的那个应用；点数字可直接填",
                "Only affects the app that is currently playing; click the number to type",
            ),
            if app_db {
                NumberField::AppHotkeyStepDb
            } else {
                NumberField::AppHotkeyStep
            },
            config,
            lang,
            cx,
        );

        let app_follow_log = self.toggle_row(
            "hotkey-app-follow-log",
            lang.pick(
                "快捷键跟随对数刻度[当前应用]",
                "Hotkeys follow the log scale [current app]",
            ),
            lang.pick(
                "对数刻度下按 dB 走，关闭则按固定百分点",
                "Steps in dB on the log scale, otherwise fixed percent",
            ),
            config.hotkey_app_volume_follow_log,
            self.bind(|config| {
                config.hotkey_app_volume_follow_log = !config.hotkey_app_volume_follow_log
            }),
        );

        let app_in_db = self.toggle_row(
            "hotkey-app-in-db",
            lang.pick(
                "切换为固定 dB 模式[当前应用]",
                "Fixed dB step [current app]",
            ),
            lang.pick(
                "与刻度怎么画无关，每按一次大一档固定 dB",
                "Always moves a fixed number of dB, whatever the slider scale",
            ),
            config.hotkey_app_volume_in_db,
            self.bind(|config| config.hotkey_app_volume_in_db = !config.hotkey_app_volume_in_db),
        );

        let rows = vec![
            self.hotkey_row(
                "hotkey-flyout",
                lang.pick("打开 / 收起面板", "Open / close panel"),
                config.hotkey_flyout,
                HotkeySlot::Flyout,
                crate::platform::hotkey::Action::Flyout,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-settings",
                lang.pick("打开设置", "Open settings"),
                config.hotkey_settings,
                HotkeySlot::Settings,
                crate::platform::hotkey::Action::Settings,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-volume-up",
                lang.pick("音量增加[设备]", "Volume up [device]"),
                config.hotkey_volume_up,
                HotkeySlot::VolumeUp,
                crate::platform::hotkey::Action::VolumeUp,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-volume-down",
                lang.pick("音量减少[设备]", "Volume down [device]"),
                config.hotkey_volume_down,
                HotkeySlot::VolumeDown,
                crate::platform::hotkey::Action::VolumeDown,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-app-volume-up",
                lang.pick("音量增加[当前应用]", "Volume up [current app]"),
                config.hotkey_app_volume_up,
                HotkeySlot::AppVolumeUp,
                crate::platform::hotkey::Action::AppVolumeUp,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-app-volume-down",
                lang.pick("音量减少[当前应用]", "Volume down [current app]"),
                config.hotkey_app_volume_down,
                HotkeySlot::AppVolumeDown,
                crate::platform::hotkey::Action::AppVolumeDown,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-media-prev",
                lang.pick("上一曲", "Previous track"),
                config.hotkey_media_prev,
                HotkeySlot::MediaPrev,
                crate::platform::hotkey::Action::MediaPrev,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-media-play-pause",
                lang.pick("播放 / 暂停", "Play / pause"),
                config.hotkey_media_play_pause,
                HotkeySlot::MediaPlayPause,
                crate::platform::hotkey::Action::MediaPlayPause,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-media-next",
                lang.pick("下一曲", "Next track"),
                config.hotkey_media_next,
                HotkeySlot::MediaNext,
                crate::platform::hotkey::Action::MediaNext,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-media-stop",
                lang.pick("停止播放", "Stop"),
                config.hotkey_media_stop,
                HotkeySlot::MediaStop,
                crate::platform::hotkey::Action::MediaStop,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-media-mute",
                lang.pick("静音", "Mute"),
                config.hotkey_media_mute,
                HotkeySlot::MediaMute,
                crate::platform::hotkey::Action::MediaMute,
                lang,
                cx,
            ),
        ];

        // 屏幕亮度这三组单独一页签：它们跟音量不是一个设备类别。
        let screen_rows = vec![
            self.hotkey_row(
                "hotkey-brightness-up",
                lang.pick("亮度增加[当前屏幕]", "Brightness up [current screen]"),
                config.hotkey_brightness_up,
                HotkeySlot::BrightnessUp,
                crate::platform::hotkey::Action::BrightnessUp,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-brightness-down",
                lang.pick("亮度减少[当前屏幕]", "Brightness down [current screen]"),
                config.hotkey_brightness_down,
                HotkeySlot::BrightnessDown,
                crate::platform::hotkey::Action::BrightnessDown,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-brightness-all-up",
                lang.pick("亮度增加[全部屏幕]", "Brightness up [all screens]"),
                config.hotkey_brightness_all_up,
                HotkeySlot::BrightnessAllUp,
                crate::platform::hotkey::Action::BrightnessAllUp,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-brightness-all-down",
                lang.pick("亮度减少[全部屏幕]", "Brightness down [all screens]"),
                config.hotkey_brightness_all_down,
                HotkeySlot::BrightnessAllDown,
                crate::platform::hotkey::Action::BrightnessAllDown,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-brightness-monitor-up",
                lang.pick("亮度增加[指定屏幕]", "Brightness up [set screen]"),
                config.hotkey_brightness_monitor_up,
                HotkeySlot::BrightnessMonitorUp,
                crate::platform::hotkey::Action::BrightnessMonitorUp,
                lang,
                cx,
            ),
            self.hotkey_row(
                "hotkey-brightness-monitor-down",
                lang.pick("亮度减少[指定屏幕]", "Brightness down [set screen]"),
                config.hotkey_brightness_monitor_down,
                HotkeySlot::BrightnessMonitorDown,
                crate::platform::hotkey::Action::BrightnessMonitorDown,
                lang,
                cx,
            ),
        ];

        // 亮度快捷键自己的步进：面板上的 +/− 想细，键盘按一下想大，分开配。
        let brightness_step = self.number_row(
            "hotkey-brightness-step",
            lang.pick("亮度快捷键步进", "Brightness hotkey step"),
            lang.pick(
                "按一次亮度键走多少；「跟随」= 用「显示器」页里的亮度步进",
                "How much one key press changes; Match uses the brightness step on the Display page",
            ),
            NumberField::BrightnessHotkeyStep,
            config,
            lang,
            cx,
        );

        // 「指定屏幕」调第几台：编号就是亮度面板里从左到右的顺序。
        let monitor_index = self.number_row(
            "hotkey-brightness-monitor",
            lang.pick("指定屏幕编号", "Set screen number"),
            lang.pick(
                "「指定屏幕」那两组快捷键调第几台，和亮度面板里的顺序一致",
                "Which screen the “set screen” shortcuts drive, in panel order",
            ),
            NumberField::BrightnessHotkeyMonitor,
            config,
            lang,
            cx,
        );
        let brightness_hint = div()
            .px(px(9.))
            .py(px(2.))
            .text_size(theme::fs(10.5))
            .text_color(theme::text_tertiary())
            .child(lang.pick(
                "「当前屏幕」= 鼠标所在的那块；DDC/CI 不通的屏会被跳过。按键只改亮度、不弹任何窗口。",
                "“Current screen” is the one under the pointer. Screens without DDC/CI are skipped. Keys change the brightness only — no popup.",
            ))
            .into_any_element();

        // 「按下时不发送原始按键」也是**按页签各存一份**：音频页开了只管音量 /
        // 媒体键那一套，屏幕页的组合照旧发给前台。所以两张页签各建一行，
        // 共用同一段文案，切到哪页显示哪份的值。
        let swallow_hint = lang.pick(
            "比如 Ctrl+Alt+方向键：打开后那颗方向键不会落到前台程序，翻页、移动光标都不会发生 —— 这些组合改由键盘钩子拦下，连用 Raw Input 读键盘的游戏也收不到；关掉则照常发给前台程序（音量、播放键除外，它们本来就被接管，放行会重复触发）",
            "With Ctrl+Alt+Arrow, the arrow never reaches the focused app while this is on — no page flip, no caret move, and even games reading Raw Input never see the key. Turn it off and the key is passed through as usual — except the volume and playback keys, which are taken over anyway and would fire twice",
        );
        let swallow_title = lang.pick(
            "按下快捷键时不发送原始按键",
            "Don't pass the original key through",
        );
        let swallow_raw_audio = self.toggle_row(
            "hotkey-swallow-raw",
            swallow_title,
            swallow_hint,
            config.hotkey_swallow_raw,
            self.bind(|config| {
                config.hotkey_swallow_raw = !config.hotkey_swallow_raw;
                crate::platform::hotkey::apply_config(config);
            }),
        );
        let swallow_raw_screen = self.toggle_row(
            "hotkey-screen-swallow-raw",
            swallow_title,
            swallow_hint,
            config.hotkey_screen_swallow_raw,
            self.bind(|config| {
                config.hotkey_screen_swallow_raw = !config.hotkey_screen_swallow_raw;
                crate::platform::hotkey::apply_config(config);
            }),
        );

        // 两页签：音频设备（音量 / 媒体键）/ 屏幕设备（亮度）。
        let tabs = self.tab_bar(
            "shortcut-tabs",
            &[("音频设备", "Audio devices"), ("屏幕设备", "Screens")],
            self.shortcut_tab,
            TabTarget::Shortcuts,
            lang,
            cx,
        );

        let mut out = vec![tabs];
        out.push(self.section(
            lang.pick("按键行为", "Key behaviour"),
            "ban",
            vec![if self.shortcut_tab == 0 {
                swallow_raw_audio
            } else {
                swallow_raw_screen
            }],
        ));
        // 「按住连续触发」那一行和它管辖的勾选框圈成同一个框：开关在最上面、
        // 勾在每行最前面，不放到一起看不出「下面这些勾归上面这个开关管」。
        if self.shortcut_tab == 0 {
            out.push(self.section(
                lang.pick("快捷键", "Shortcuts"),
                "keyboard",
                vec![self.repeat_group(config, lang, rows, false, cx)],
            ));
            out.push(self.section(
                lang.pick("步进", "Step"),
                "volume-low",
                vec![
                    hotkey_step,
                    hotkey_follow_log,
                    hotkey_in_db,
                    app_step,
                    app_follow_log,
                    app_in_db,
                ],
            ));
            out.push(
                div()
                    .px(px(9.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "点任意一格开始录制，按下组合键即保存；Backspace 解除绑定，Esc 放弃。媒体键（播放/暂停、上一曲）可以直接录。鼠标也认：按住 Ctrl / Alt / Shift 再滚轮上下、滚轮中键、侧键、滚轮左右摆（鼠标支持的话）。裸滚轮不记录，否则全系统的滚动都会被它吃掉。",
                        "Click a slot and press the combo to save it. Backspace unbinds it, Esc cancels. Media keys work too. Mice work as well: hold Ctrl / Alt / Shift and then scroll, middle-click, side buttons or tilt the wheel. Bare scrolling is never recorded — it would eat scrolling everywhere.",
                    ))
                    .into_any_element(),
            );
        } else {
            out.push(self.section(
                lang.pick("亮度快捷键", "Brightness shortcuts"),
                "keyboard",
                vec![self.repeat_group(config, lang, screen_rows, true, cx)],
            ));
            out.push(self.section(
                lang.pick("亮度快捷键设置", "Brightness shortcut settings"),
                "sun",
                vec![brightness_step, monitor_index, brightness_hint],
            ));
        }
        out
    }

    /// 「按住连续触发」那一条 + 它管辖的快捷键行，圈成卡片里的一个小框。
    ///
    /// 只并成一张卡还不够：开关在最顶上、勾选框在每一行最前面，中间隔着七八行，
    /// 看着像两回事。给它们共同的一层边框和下沉底色，一眼就知道
    /// 「下面这些勾归上面这个开关管」。
    ///
    /// `screen` 决定写哪一份：音量页用 `hotkey_*`，屏幕页用 `hotkey_screen_*`。
    /// 两个页签的设置互不共用 —— 在音量页把间隔调成 60ms，亮度的节奏不该跟着变。
    fn repeat_group(
        &self,
        config: &Config,
        lang: Lang,
        rows: Vec<AnyElement>,
        screen: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .p(px(3.))
            .rounded(px(theme::RADIUS_ROW))
            .border(px(1.))
            .border_color(theme::border())
            .bg(theme::surface_sunken())
            .child(self.repeat_bar(config, lang, screen, cx))
            .children(rows)
            .into_any_element()
    }

    /// 快捷键卡片顶上那一行：「按住连续触发」总闸 + 间隔 + 忽略系统长按重复。
    ///
    /// 原来这是单独一张卡片（标题一行、开关一行、子项两行），和「快捷键」卡片
    /// 上下叠着看很碎。并进来之后压成一行，具体哪个键连发交给每一行
    /// 最前面那个勾 —— 总闸只负责「全开 / 全关」。
    fn repeat_bar(
        &self,
        config: &Config,
        lang: Lang,
        screen: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_on = self.bind(move |config| {
            if screen {
                config.hotkey_screen_hold_repeat = !config.hotkey_screen_hold_repeat;
            } else {
                config.hotkey_hold_repeat = !config.hotkey_hold_repeat;
            }
            crate::platform::hotkey::apply_config(config);
        });
        let toggle_ignore = self.bind(move |config| {
            if screen {
                config.hotkey_screen_ignore_system_repeat =
                    !config.hotkey_screen_ignore_system_repeat;
            } else {
                config.hotkey_ignore_system_repeat = !config.hotkey_ignore_system_repeat;
            }
            crate::platform::hotkey::apply_config(config);
        });

        let hold_on = if screen {
            config.hotkey_screen_hold_repeat
        } else {
            config.hotkey_hold_repeat
        };
        let knob_x = if hold_on { 16.0 } else { 2.0 };
        let switch = div()
            .w(px(34.))
            .h(px(20.))
            .flex_none()
            .rounded(px(10.))
            .bg(if hold_on {
                theme::accent()
            } else {
                theme::track()
            })
            .relative()
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(knob_x))
                    .size(px(16.))
                    .rounded(px(8.))
                    .bg(theme::text_primary()),
            );

        div()
            .id(if screen {
                "hotkey-screen-repeat-bar"
            } else {
                "hotkey-repeat-bar"
            })
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(9.))
            .py(px(3.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .id(if screen {
                        "hotkey-screen-repeat-toggle"
                    } else {
                        "hotkey-repeat-toggle"
                    })
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.85))
                    .on_click(move |_, window, cx| toggle_on(window, cx))
                    .child(
                        div()
                            .text_size(theme::fs(12.5))
                            .text_color(theme::text_primary())
                            .child(lang.pick("按住连续触发", "Hold to repeat")),
                    )
                    .child(switch),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick("延迟", "Delay")),
                    )
                    .child(self.number_stepper(
                        if screen {
                            "hotkey-screen-repeat-delay"
                        } else {
                            "hotkey-repeat-delay"
                        },
                        if screen {
                            NumberField::ScreenRepeatDelay
                        } else {
                            NumberField::HotkeyRepeatDelay
                        },
                        if screen {
                            config.hotkey_screen_repeat_delay as i32
                        } else {
                            config.hotkey_repeat_delay as i32
                        },
                        lang,
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick("间隔", "Every")),
                    )
                    .child(self.number_stepper(
                        if screen {
                            "hotkey-screen-repeat-interval"
                        } else {
                            "hotkey-repeat-interval"
                        },
                        if screen {
                            NumberField::ScreenRepeatInterval
                        } else {
                            NumberField::HotkeyRepeatInterval
                        },
                        if screen {
                            config.hotkey_screen_repeat_interval as i32
                        } else {
                            config.hotkey_repeat_interval as i32
                        },
                        lang,
                        cx,
                    )),
            )
            .child(
                div()
                    .id(if screen {
                        "hotkey-screen-ignore-system-repeat"
                    } else {
                        "hotkey-ignore-system-repeat"
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|style| style.opacity(0.85))
                    .on_click(move |_, window, cx| toggle_ignore(window, cx))
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick("忽略系统长按重复", "Ignore the system repeat")),
                    )
                    .child(self.mini_switch(if screen {
                        config.hotkey_screen_ignore_system_repeat
                    } else {
                        config.hotkey_ignore_system_repeat
                    })),
            )
            .into_any_element()
    }

    // -----------------------------------------------------------------------
    // 音量音效
    // -----------------------------------------------------------------------

    /// 音量音效那张卡：总开关 + 音效选择 / 试听 / 自定义文件 / 响度 / 生效范围。
    ///
    /// 思路照 Volume2：每变化一档响一下。默认关 —— 这是个「想要的人才会开」的
    /// 功能，新装就让它出声太主动；打开后三种手势默认全勾（那才是它的卖点）。
    fn sound_rows(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let sound = &config.volume_sound;
        let master = self.toggle_row(
            "toggle-volume-sound",
            lang.pick(
                "调节音量时播放音效",
                "Play a sound on every volume step",
            ),
            lang.pick(
                "每变化一档响一下，调的时候不用盯着卡片",
                "A short tick for every step, so you can hear where you are",
            ),
            sound.enabled,
            self.bind(|config| config.volume_sound.enabled = !config.volume_sound.enabled),
        );
        if !sound.enabled {
            return vec![master];
        }

        // 音效：分段选择 + 右边的「试听」。选一下当场听一下 ——
        // 这一行的全部意义就是「哪个顺耳」，听完再选才叫选。
        let options: Vec<(u32, String)> = crate::config::VolumeSoundStyle::ALL
            .iter()
            .map(|style| (style.index(), sound_style_label(*style, lang).to_string()))
            .collect();
        let pick_style = {
            let store = self.config.clone();
            move |value: u32, window: &mut Window, cx: &mut App| {
                let _ = store.borrow_mut().update(|config| {
                    config.volume_sound.style = crate::config::VolumeSoundStyle::from_index(value)
                });
                crate::platform::sound::preview(&store.borrow().get().clone());
                refresh_ui(window, cx);
            }
        };
        let segmented = self.segmented("volume-sound-style", options, sound.style.index(), pick_style);
        let preview = {
            let store = self.config.clone();
            self.preview_button(
                "volume-sound-preview",
                lang,
                !sound.custom_missing(),
                move || crate::platform::sound::preview(&store.borrow().get().clone()),
            )
        };
        let style_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(lang.pick("音效", "Sound")),
            )
            .child(segmented)
            .child(preview)
            .into_any_element();

        let mut rows: Vec<AnyElement> = vec![style_row];

        // 自定义文件：只在选了「自定义」时冒出来，不然这一行永远是空的。
        if sound.style == crate::config::VolumeSoundStyle::Custom {
            rows.push(self.sound_file_row(sound, lang, cx));
        }

        rows.push(self.number_row(
            "volume-sound-gain",
            lang.pick("音效音量", "Sound volume"),
            lang.pick(
                "音效本身有多响（设备音量照旧由音量决定）",
                "How loud the tick itself is; the device volume still does its own job",
            ),
            NumberField::VolumeSound,
            config,
            lang,
            cx,
        ));

        // 生效范围：四种手势并排，一行放下。
        let scope = |id: &'static str, label: &'static str, value: bool, toggle: fn(&mut Config)| {
            let store = self.config.clone();
            self.tick_chip(
                id,
                label,
                value,
                move |window: &mut Window, cx: &mut App| {
                    let _ = store.borrow_mut().update(toggle);
                    refresh_ui(window, cx);
                },
            )
        };
        let scope_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(lang.pick("生效范围", "Where it plays")),
            )
            .child(scope(
                "volume-sound-hotkey",
                lang.pick("快捷键", "Hotkey"),
                sound.on_hotkey,
                |config| config.volume_sound.on_hotkey = !config.volume_sound.on_hotkey,
            ))
            .child(scope(
                "volume-sound-wheel",
                lang.pick("滚轮", "Wheel"),
                sound.on_wheel,
                |config| config.volume_sound.on_wheel = !config.volume_sound.on_wheel,
            ))
            .child(scope(
                "volume-sound-drag",
                lang.pick("拖拽", "Drag"),
                sound.on_drag,
                |config| config.volume_sound.on_drag = !config.volume_sound.on_drag,
            ))
            // 热区单列：贴着屏幕边滚是「随手一直滚」的用法，一分钟几十下，
            // 想让它安静就得有自己的一格，不能跟托盘滚轮捆在一起。
            .child(scope(
                "volume-sound-zone",
                lang.pick("滚轮热区", "Zone"),
                sound.on_zone,
                |config| config.volume_sound.on_zone = !config.volume_sound.on_zone,
            ))
            .into_any_element();
        rows.push(scope_row);

        rows.push(
            div()
                .px(px(9.))
                .py(px(2.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "到顶 / 到底那几下不响；连续拖动时最快 25 下 / 秒，不会糊成一片。",
                    "Nothing at 0% or 100%. While dragging it fires at most 25 ticks a second.",
                ))
                .into_any_element(),
        );

        vec![master, self.sub_group(rows)]
    }

    /// 「自定义音效」那一行：路径 + 选择…。
    ///
    /// 路径写全（程序目录下的就写相对那一截，便携版挪文件夹也不至于看不懂）；
    /// 文件不在了就标红并说明 —— 这时候试听也不出声，见 `sound::build`。
    fn sound_file_row(
        &self,
        sound: &crate::config::VolumeSoundConfig,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let missing = sound.custom_missing();
        let shown = if sound.custom_path().is_empty() {
            lang.pick("还没选文件，先用「轻点」", "No file yet — using Click")
                .to_string()
        } else {
            crate::app_paths::display_path(sound.custom_path())
        };
        let store = self.config.clone();
        let clear_store = self.config.clone();
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(theme::fs(13.))
                                    .text_color(theme::text_primary())
                                    .child(lang.pick("自定义音效文件", "Custom sound file")),
                            )
                            .when(missing, |style| {
                                style.child(
                                    div()
                                        .flex_none()
                                        .text_size(theme::fs(10.5))
                                        .text_color(theme::danger())
                                        .child(lang.pick("找不到文件", "File not found")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(if missing {
                                theme::danger()
                            } else {
                                theme::text_tertiary()
                            })
                            .truncate()
                            .child(shown),
                    ),
            )
            .child(
                div()
                    .id("volume-sound-pick")
                    .flex_none()
                    .px(px(10.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_primary())
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    // 和托盘图标那个「选择…」一样：模态框必须在别的线程上开，
                    // 而且要用 mouse_down 先拦住「点别处」那一层（见 app_pick）。
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, _: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let store = store.clone();
                            let owner = crate::windows::platform::hwnd_of(window)
                                .map(|hwnd| hwnd.0 as isize)
                                .unwrap_or(0);
                            let receiver = crate::platform::app_pick::pick_sound_async(owner);
                            cx.spawn(async move |this, cx| {
                                let Ok(path) = receiver.recv().await else {
                                    return;
                                };
                                let Some(path) = path else {
                                    return;
                                };
                                let _ = store.borrow_mut().update(|config| {
                                    config.volume_sound.custom = path;
                                    config.volume_sound.style =
                                        crate::config::VolumeSoundStyle::Custom;
                                });
                                // 挑完先放一声：不用再点「试听」确认选对了。
                                crate::platform::sound::preview(&store.borrow().get().clone());
                                let _ = this.update_in(cx, |_, window, cx| refresh_ui(window, cx));
                            })
                            .detach();
                        }),
                    )
                    .child(lang.pick("选择…", "Choose…")),
            )
            // 移除：只在真的挑了文件时出现。点掉就回到「轻点」并收起这一行。
            .when(!sound.custom_path().is_empty(), |style| {
                style.child(
                    div()
                        .id("volume-sound-clear")
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(22.))
                        .rounded(px(theme::RADIUS_SMALL))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::surface_hover()))
                        .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                            let _ = clear_store.borrow_mut().update(|config| {
                                config.volume_sound.custom.clear();
                                // 留「自定义」的话这一行只会写着「还没选文件」，
                                // 不如干脆退回去：移除本来就等于「不要这个了」。
                                config.volume_sound.style =
                                    crate::config::VolumeSoundStyle::Click;
                            });
                            refresh_ui(window, cx);
                        }))
                        .child(icon("close", 10.0, theme::text_tertiary())),
                )
            })
            .into_any_element()
    }

    /// 「试听」按钮（音效那一行右边那个小按钮）。
    ///
    /// `enabled = false` 时灰掉、连悬停反馈也没有：自定义文件丢了的那一刻，
    /// 这一下确实没声，按钮就不该还装作能点。
    fn preview_button(
        &self,
        id: &'static str,
        lang: Lang,
        enabled: bool,
        on_click: impl Fn() + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .flex_none()
            .px(px(9.))
            .py(px(2.))
            .rounded(px(4.))
            .text_size(theme::fs(11.))
            .text_color(if enabled {
                theme::text_secondary()
            } else {
                theme::text_tertiary()
            })
            .when(enabled, |style| {
                style
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(move |_, _, _| on_click())
            })
            .child(lang.pick("试听", "Test"))
            .into_any_element()
    }

    /// 一行里并排的小勾选（音效的生效范围就是这么排的三个）。
    fn tick_chip(
        &self,
        id: &'static str,
        label: &'static str,
        on: bool,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(4.))
            .py(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(move |_, window, cx| on_click(window, cx))
            .child(
                div()
                    .flex_none()
                    .size(px(14.))
                    .rounded(px(3.5))
                    .border(px(1.))
                    .border_color(if on {
                        theme::accent()
                    } else {
                        theme::border_strong()
                    })
                    .bg(if on {
                        theme::accent()
                    } else {
                        theme::surface_sunken()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(on, |style| style.child(icon("check", 11.0, theme::text_primary()))),
            )
            .child(
                div()
                    .text_size(theme::fs(11.5))
                    .text_color(if on {
                        theme::text_primary()
                    } else {
                        theme::text_tertiary()
                    })
                    .child(label),
            )
            .into_any_element()
    }

    /// 黑名单页：禁用 Bolume 的应用程序 + 全屏。
    ///
    /// 版式照 Quicker 的黑名单：一张卡片，上面一排动作（拖到窗口 / 添加程序 / 添加目录），
    /// 下面是一条条卡片式的名单。全屏单独一张：开关 + 它管的例外名单。
    fn blocklist_page(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let block = &config.app_block;

        let mut rows = vec![
            self.block_actions(BlockList::Block, lang, cx),
            self.block_name_input(BlockList::Block, lang, cx),
        ];
        // 「已经在名单里了」这类临时提示：加在输入框底下，2.6 秒后自己消失。
        if let Some((text, _)) = &self.block_notice {
            rows.push(
                div()
                    .px(px(9.))
                    .py(px(1.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::danger())
                    .child(text.clone())
                    .into_any_element(),
            );
        }
        rows.push(
            div()
                .px(px(9.))
                .py(px(2.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "这些应用在前面时，快捷键 / 滚轮 / 提示条全部让路，媒体键交还给系统；托盘图标手动点开面板照旧可用。",
                    "While these apps are in front, hotkeys, the wheel and the on-screen card stand aside and media keys go back to the system. The tray icon still opens the panel.",
                ))
                .into_any_element(),
        );
        rows.push(self.block_entry_rows(BlockList::Block, &block.entries, lang, cx));

        let fullscreen = {
            let store = self.config.clone();
            self.toggle_row(
                "block-fullscreen",
                lang.pick("全屏状态禁用", "Disable in fullscreen"),
                lang.pick(
                    "前台是全屏游戏 / 全屏视频时整个 Bolume 让路（打开设置除外）",
                    "Everything stands aside while a fullscreen game or video is in front (opening settings still works)",
                ),
                block.fullscreen,
                move |window: &mut Window, cx: &mut App| {
                    let _ = store.borrow_mut().update(|config| {
                        config.app_block.fullscreen = !config.app_block.fullscreen
                    });
                    sync_blocklist(&store.borrow());
                    refresh_ui(window, cx);
                },
            )
        };

        // 全屏这一张卡：上面一个「全屏状态禁用」，下面的例外名单归它管。
        //
        // 原来是两张卡（开关塞在让路名单末尾、例外另起一张），读起来像两件不相干的
        // 事 —— 其实「这几个例外」说的就是上面那个开关。合并之后开关和它管的名单
        // 圈进同一个框，和快捷键页「按住连续触发」那套版式一致。
        //
        // 例外名单只在开关打开时出现：关着的时候它不生效，摊在那儿只会让人以为
        // 例外名单自己就能让 Bolume 工作。名单数据不动，再打开还在。
        let mut fullscreen_rows = vec![fullscreen];
        if block.fullscreen {
            let mut exempt_rows = vec![
                div()
                    .px(px(9.))
                    .pt(px(2.))
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_secondary())
                    .child(lang.pick(
                        "以下应用全屏时照常启用",
                        "These apps keep working in fullscreen",
                    ))
                    .into_any_element(),
                self.block_actions(BlockList::Exempt, lang, cx),
                self.block_name_input(BlockList::Exempt, lang, cx),
            ];
            exempt_rows.push(
                div()
                    .px(px(9.))
                    .py(px(2.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "这些应用就算全屏也照常启用 Bolume：「全屏状态禁用」对它们不生效（上面那份让路名单仍然算数）。",
                        "These apps keep Bolume working even in fullscreen — the fullscreen switch above does not apply to them (the block list still does).",
                    ))
                    .into_any_element(),
            );
            exempt_rows.push(self.block_entry_rows(
                BlockList::Exempt,
                &block.fullscreen_exempt,
                lang,
                cx,
            ));
            fullscreen_rows.push(self.sub_group(exempt_rows));
        }

        vec![
            self.section(
                lang.pick(
                    "禁用 Bolume 的应用程序",
                    "Apps where Bolume stays out of the way",
                ),
                "ban",
                rows,
            ),
            self.section(
                lang.pick("全屏", "Fullscreen"),
                "maximize",
                fullscreen_rows,
            ),
            div()
                .px(px(9.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "程序按完整路径匹配；只写 exe 名的按文件名匹配（装在哪都算，游戏把窗口交给子进程画时也能命中）；目录覆盖整个目录（含子目录）。",
                    "Apps match by full path. A bare exe name matches that file anywhere (which also covers games that draw their window from a helper process). A folder covers every program inside it, subfolders included.",
                ))
                .into_any_element(),
        ]
    }

    /// 名单页顶部那排动作：拖到窗口 / 添加… / 添加目录（两块名单各来一套）。
    fn block_actions(&self, list: BlockList, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        // `block_simple_button` 要的是 `&'static str`，id 只能按两块各写一遍。
        let (file_id, dir_id) = match list {
            BlockList::Block => ("block-add-file", "block-add-dir"),
            BlockList::Exempt => ("block-add-exempt-file", "block-add-exempt-dir"),
        };
        let add_file = self.block_simple_button(
            file_id,
            lang.pick("添加…", "Add…"),
            "apps",
            cx,
            move |this, _window, cx| this.pick_block_path(list, false, cx),
        );
        let add_dir = self.block_simple_button(
            dir_id,
            lang.pick("添加目录", "Add folder"),
            "folder",
            cx,
            move |this, _window, cx| this.pick_block_path(list, true, cx),
        );
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(5.))
            .pt(px(3.))
            .child(self.block_pick_button(list, lang, cx))
            .child(add_file)
            .child(add_dir)
            .into_any_element()
    }

    /// 一份名单的条目列表（空的就给一句提示）。
    fn block_entry_rows(
        &self,
        list: BlockList,
        entries: &[AppBlockEntry],
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if entries.is_empty() {
            let text = match list {
                BlockList::Block => lang.pick(
                    "名单还是空的：把第一个按钮拖到目标窗口上，或者用「添加…」挑一个程序",
                    "Nothing listed yet: drag the first button onto the target window, or use “Add…”",
                ),
                BlockList::Exempt => lang.pick(
                    "还没有例外：全屏时 Bolume 一律让路",
                    "No exceptions yet: Bolume stands aside for any fullscreen app",
                ),
            };
            return div()
                .px(px(9.))
                .py(px(8.))
                .text_size(theme::fs(11.))
                .text_color(theme::text_tertiary())
                .child(text)
                .into_any_element();
        }
        let prefix = match list {
            BlockList::Block => "block-del",
            BlockList::Exempt => "block-del-exempt",
        };
        let mut column = div().flex().flex_col().gap(px(3.)).px(px(5.)).pb(px(4.));
        for (index, entry) in entries.iter().enumerate() {
            let (kind_label, kind_icon) = match entry.kind {
                AppBlockKind::Dir => (lang.pick("目录", "Folder"), "folder"),
                AppBlockKind::Name => (lang.pick("程序名", "Name"), "apps"),
                AppBlockKind::App => (lang.pick("程序", "App"), "apps"),
            };
            // 名字条目没有路径可写，第二行改说话：只按文件名匹配，装在哪都算。
            let subtitle = if entry.kind == AppBlockKind::Name {
                lang.pick("任意目录下的同名程序", "Same name in any folder")
                    .to_string()
            } else {
                entry.path.clone()
            };
            let store = self.config.clone();
            column = column.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(6.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::surface_elevated())
                    .border_1()
                    .border_color(theme::border_strong())
                    .child(icon(kind_icon, 14.0, theme::text_secondary()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(theme::fs(12.5))
                                    .text_color(theme::text_primary())
                                    .truncate()
                                    .child(entry.name().to_string()),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs(10.))
                                    .text_color(theme::text_tertiary())
                                    .truncate()
                                    .child(subtitle),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::fs(10.))
                            .text_color(theme::text_tertiary())
                            .child(kind_label),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("{prefix}-{index}")))
                            .flex_none()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .cursor_pointer()
                            .text_size(theme::fs(11.))
                            .text_color(theme::text_tertiary())
                            .hover(|style| style.bg(theme::surface_hover()))
                            .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                                let _ = store.borrow_mut().update(|config| match list {
                                    BlockList::Block => config.app_block.remove(index),
                                    BlockList::Exempt => config.app_block.remove_exempt(index),
                                });
                                sync_blocklist(&store.borrow());
                                refresh_ui(window, cx);
                            }))
                            .child("✕"),
                    ),
            );
        }
        column.into_any_element()
    }

    /// 黑名单页第二个入口：手动输入 exe 名（或完整路径），回车添加。
    ///
    /// 拖拽拾取拿到的是「屏幕上那个窗口的进程」—— 有些游戏把界面交给子进程画
    /// （DNF 就是 `CrossProxy.exe` 画窗口），拖上去拾到的就不是主程序。
    /// 那就直接敲名字：只写 `DNF.exe` 时按文件名匹配，装在哪都算。
    fn block_name_input(&self, list: BlockList, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let focused = self.block_focused(list);
        let draft = self.block_draft(list).clone().unwrap_or_default();
        let placeholder = match list {
            BlockList::Block => lang.pick(
                "手动输入 exe 名或完整路径，点「添加」加入（例如 DNF.exe）",
                "Type an exe name or a full path, then press Add (e.g. DNF.exe)",
            ),
            BlockList::Exempt => lang.pick(
                "手动输入全屏也想照常用的 exe 名或路径",
                "Type an exe name or path that should keep working in fullscreen",
            ),
        };
        let add_id = match list {
            BlockList::Block => "block-add-name",
            BlockList::Exempt => "block-add-exempt-name",
        };

        // 有草稿就一直显示草稿；光标只在拿着键盘的时候画。
        let text: AnyElement = if focused {
            let canvas = self.text_edit_canvas(cx);
            div()
                .relative()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(1.))
                .text_size(theme::fs(12.))
                .text_color(theme::text_primary())
                .child(draft.clone())
                .child(
                    div()
                        .w(px(1.5))
                        .h(px(12.))
                        .flex_none()
                        .bg(theme::text_primary()),
                )
                .child(canvas)
                .into_any_element()
        } else if !draft.is_empty() {
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(theme::fs(12.))
                .text_color(theme::text_primary())
                .child(draft.clone())
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_w(px(0.))
                .truncate()
                .text_size(theme::fs(12.))
                .text_color(theme::text_tertiary())
                .child(placeholder.to_string())
                .into_any_element()
        };

        let add = self.block_simple_button(
            add_id,
            lang.pick("添加", "Add"),
            "check",
            cx,
            move |this, window, cx| this.commit_block_name(list, window, cx),
        );

        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(5.))
            .pt(px(3.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .h(px(27.))
                    .px(px(8.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::surface_sunken())
                    .border_1()
                    .border_color(if focused {
                        theme::accent()
                    } else {
                        theme::border_strong()
                    })
                    .cursor_text()
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                            // 别让根节点那条「点别处」把刚拿到的焦点又收回去。
                            cx.stop_propagation();
                            // 两块名单不能同时吃键盘：点这块就把那块松开。
                            this.set_block_focused(
                                match list {
                                    BlockList::Block => BlockList::Exempt,
                                    BlockList::Exempt => BlockList::Block,
                                },
                                false,
                            );
                            // 草稿留着：失焦只是交回键盘，点回来接着写。
                            if this.block_draft(list).is_none() {
                                *this.block_draft_mut(list) = Some(String::new());
                            }
                            this.set_block_focused(list, true);
                            // 键盘事件只派发给焦点元素，没焦点敲字没反应。
                            this.focus.focus(window, cx);
                            cx.notify();
                        }),
                    )
                    .child(text),
            )
            .child(add)
            .into_any_element()
    }

    /// 名单页的第一个按钮：按住它，把鼠标拖到目标窗口上松手。
    fn block_pick_button(&self, list: BlockList, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let active = self.block_pick == Some(list);
        let label: SharedString = if active {
            lang.pick("松开鼠标完成", "Release to finish").into()
        } else {
            match list {
                BlockList::Block => lang.pick(
                    "拖动到要禁用 Bolume 的窗口上",
                    "Drag onto the app to disable Bolume",
                ),
                BlockList::Exempt => lang.pick(
                    "拖动到全屏也要照常用的窗口上",
                    "Drag onto an app that should keep working",
                ),
            }
            .into()
        };
        let id = match list {
            BlockList::Block => "block-pick-window",
            BlockList::Exempt => "block-pick-exempt",
        };
        let mut button = div()
            .id(id)
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                    this.begin_block_pick(list, window, cx)
                }),
            )
            .child(icon("apps", 12.0, theme::text_secondary()))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_secondary())
                    .child(label),
            );
        button = if active {
            button
                .bg(theme::surface_active())
                .border_1()
                .border_color(theme::accent())
        } else {
            button
                .bg(theme::track())
                .hover(|style| style.bg(theme::surface_hover()))
        };
        // 量下自己这块矩形（窗口内逻辑像素）：拖拽状态卡靠它判「拖回按钮上了」。
        // 两块名单各一格，别互相覆盖（见字段注释）。
        let slot = self.block_pick_button[match list {
            BlockList::Block => 0,
            BlockList::Exempt => 1,
        }]
        .clone();
        button
            .relative()
            .child(
                gpui::canvas(
                    move |bounds, _, _| {
                        slot.set(Some((
                            f32::from(bounds.origin.x),
                            f32::from(bounds.origin.y),
                            f32::from(bounds.size.width),
                            f32::from(bounds.size.height),
                        )));
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .left_0()
                .top_0()
                .size_full(),
            )
            .into_any_element()
    }

    /// 黑名单页的次按钮（添加… / 添加目录）。
    fn block_simple_button(
        &self,
        id: &'static str,
        label: &'static str,
        icon_name: &'static str,
        cx: &mut Context<Self>,
        onclick: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(SharedString::from(id))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .text_size(theme::fs(11.))
            .text_color(theme::text_secondary())
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(
                cx.listener(move |this, _: &ClickEvent, window, cx| onclick(this, window, cx)),
            )
            .child(icon(icon_name, 12.0, theme::text_secondary()))
            .child(label)
            .into_any_element()
    }

    /// 按下「拖动到要禁用的窗口上」：自己轮询左键，松手时取光标底下的窗口。
    fn begin_block_pick(&mut self, list: BlockList, window: &mut Window, cx: &mut Context<Self>) {
        if self.block_pick.is_some() {
            return;
        }
        self.block_pick = Some(list);
        refresh_ui(window, cx);
        // 拾取按钮自己的屏幕矩形（物理像素）：后台那条轮询靠它判「拖回按钮上了」。
        // 拿不到就退回整窗判定（至少别把「取消」判成「要加这个程序」）。
        let slot = match list {
            BlockList::Block => &self.block_pick_button[0],
            BlockList::Exempt => &self.block_pick_button[1],
        };
        let button_rect = slot
            .get()
            .and_then(|rect| crate::windows::platform::local_rect_to_screen(window, rect));
        let source = crate::windows::platform::raw_hwnd(window).unwrap_or(0);
        cx.spawn(async move |this, cx| {
            // 先等两拍再看左键：按下和松开挨太近（也就是普通点击）时，
            // 这一轮里读到的已经是「松开了」，接着下面的「光标还在设置窗里」会挡掉。
            let mut waited = 0u32;
            let mut hint: Option<crate::windows::pick_hint::Target> = None;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(30))
                    .await;
                waited += 30;
                if !crate::platform::app_pick::left_button_down() || waited > 20_000 {
                    break;
                }
                // 实时状态卡：拖到浏览器 / 游戏上时设置窗被压住，光看按钮什么都看不出来。
                // 只在内容真的变了才推（`set_target` 自己会比对），没变时它只挪窗口。
                let on_button = match button_rect {
                    Some(rect) => crate::windows::platform::cursor_in_screen_rect(rect),
                    None => crate::windows::platform::cursor_in_hwnd(source),
                };
                let target = crate::windows::pick_hint::Target::of(
                    crate::platform::app_pick::window_under_cursor(),
                    on_button,
                );
                if hint.as_ref() != Some(&target) {
                    hint = Some(target.clone());
                    let _ = cx.update(|cx| crate::gui::show_pick_hint(cx, Some(target)));
                } else {
                    // 内容没变但光标挪了：让卡片跟着走（里面只 set_frame，不重画）。
                    let _ = cx.update(|cx| crate::gui::show_pick_hint(cx, hint.clone()));
                }
            }
            // 松手就收：判定结果由按钮 / 名单去交代，这张卡不留。
            let _ = cx.update(|cx| crate::gui::show_pick_hint(cx, None));
            let picked = crate::platform::app_pick::window_under_cursor();
            let _ = this.update_in(cx, |this, window, cx| {
                this.block_pick = None;
                // 指针还压在自己身上就不算数：那是「点了一下按钮」，不是拖到目标窗口。
                if !crate::windows::platform::cursor_in_window(window) {
                    if let Some(picked) = picked {
                        // 同一个窗口拖两遍：说一声「已存在」，别让人以为拖拽失灵。
                        if this.add_block_entry(list, AppBlockKind::App, picked.path)
                            == BlockAdd::Duplicate
                        {
                            this.notify_block_duplicate(cx);
                        }
                    }
                }
                refresh_ui(window, cx);
            });
        })
        .detach();
    }

    /// 「添加…」/「添加目录」：弹出系统选择框，选完加进名单。
    fn pick_block_path(&mut self, list: BlockList, folder: bool, cx: &mut Context<Self>) {
        let kind = if folder {
            AppBlockKind::Dir
        } else {
            AppBlockKind::App
        };
        let receiver = crate::platform::app_pick::pick_path_async(folder);
        cx.spawn(async move |this, cx| {
            // 对话框在别的线程里显示；这里只是等它把结果送回来，界面照常能画。
            let Ok(path) = receiver.recv().await else {
                return;
            };
            let Some(path) = path else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                if this.add_block_entry(list, kind, path) == BlockAdd::Duplicate {
                    this.notify_block_duplicate(cx);
                }
                refresh_ui(window, cx);
            });
        })
        .detach();
    }

    /// 往名单里加一条，顺带告诉钩子线程名单变了。
    fn add_block_entry(&mut self, list: BlockList, kind: AppBlockKind, path: String) -> BlockAdd {
        let mut added = false;
        let _ = self.config.borrow_mut().update(|config| match list {
            BlockList::Block => added = config.app_block.add(kind, path),
            BlockList::Exempt => {
                added = config.app_block.add_exempt(AppBlockEntry::new(kind, path));
            }
        });
        sync_blocklist(&self.config.borrow());
        if added {
            BlockAdd::Added
        } else {
            BlockAdd::Duplicate
        }
    }

    /// 屏幕提示（OSD）页：开关、可视化布局、位置、外观、动画、交互。
    fn osd_page(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let cfg = &config.osd;

        let enable = self.toggle_row(
            "osd-enabled",
            lang.pick("启用屏幕提示", "Enable the on-screen display"),
            lang.pick(
                "调音量、静音、切歌时闪一下卡片；同时接管键盘上的音量 / 媒体键（不再弹 Windows 自带那条）。关掉就把这些键全部交回系统。",
                "Flash a card on volume, mute or track changes — and take over the volume and media keys so Windows' own flyout stays away. Turn it off to hand those keys back.",
            ),
            cfg.enabled,
            self.bind_osd(|config| config.osd.enabled = !config.osd.enabled),
        );

        let preview = self.osd_preview(config, lang, cx);

        // 「预览屏幕提示」：右边两个按钮 —— 弹一次看效果，或者钉住不消失。
        // 这两件事本来就是「看一眼」的两种做法，分成两行还各带一句说明，
        // 白占一行高度，所以并成一行。
        // 「预览屏幕提示」：先挑要看哪一套（三套模板的大小、位置、内容都不同），
        // 再看效果 —— 弹一次看看，或者钉住不消失、边看边调。
        let previewed = self.osd_preview;
        let preview_fn = match previewed {
            crate::config::OsdTemplate::Volume => OsdFunction::Volume,
            // 媒体键那一套随便挑一个媒体动作即可：四颗键共用同一套模板。
            crate::config::OsdTemplate::Media => OsdFunction::PlayPause,
            crate::config::OsdTemplate::Brightness => OsdFunction::Brightness,
        };
        let pinned = self.osd_pinned;

        let mut preview_row = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("预览屏幕提示", "Preview the card")),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick(
                                "三套模板各弹各的：挑一套看看效果；保持显示则不自动消失，便于对照调整外观",
                                "Each template shows its own card. Pick one to check the look, or keep it on screen while you tweak",
                            )),
                    ),
            );

        // 三颗模板胶囊 + 两个按钮。
        let mut controls = div().flex().items_center().gap(px(4.));
        for (slot, label) in [
            (
                crate::config::OsdTemplate::Volume,
                lang.pick("音量", "Volume"),
            ),
            (
                crate::config::OsdTemplate::Media,
                lang.pick("媒体键", "Media keys"),
            ),
            (
                crate::config::OsdTemplate::Brightness,
                lang.pick("亮度", "Brightness"),
            ),
        ] {
            let on = previewed == slot;
            let function = match slot {
                crate::config::OsdTemplate::Volume => OsdFunction::Volume,
                crate::config::OsdTemplate::Media => OsdFunction::PlayPause,
                crate::config::OsdTemplate::Brightness => OsdFunction::Brightness,
            };
            controls = controls.child(
                div()
                    .id(SharedString::from(format!("osd-preview-{slot:?}")))
                    .flex_none()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .when(on, |style| {
                        style
                            .bg(theme::accent_soft())
                            .text_color(theme::text_primary())
                    })
                    .when(!on, |style| {
                        style
                            .bg(theme::track())
                            .text_color(theme::text_secondary())
                            // 选中的那颗点完鼠标还压在它上面：悬停底色别把选中色盖掉。
                            .hover(|style| style.bg(theme::surface_hover()))
                    })
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        if this.osd_preview == slot {
                            return;
                        }
                        let previous = this.osd_preview;
                        let previous_fn = match previous {
                            crate::config::OsdTemplate::Volume => OsdFunction::Volume,
                            crate::config::OsdTemplate::Media => OsdFunction::PlayPause,
                            crate::config::OsdTemplate::Brightness => OsdFunction::Brightness,
                        };
                        this.osd_preview = slot;
                        // 钉着的时候换一套：先把旧那张收掉，新的这套直接钉上，
                        // 不然屏幕上会同时挂着两张不同的卡片。
                        if this.osd_pinned {
                            crate::gui::set_osd_pinned(cx, false, previous_fn);
                            let request = crate::gui::preview_osd_request(cx, function);
                            crate::gui::show_osd(cx, request);
                            crate::gui::set_osd_pinned(cx, true, function);
                        }
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        preview_row = preview_row.child(
            controls
                .child(div().flex_1())
                .child(
                    div()
                        .id("osd-try-button")
                        .flex_none()
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(theme::RADIUS_SMALL))
                        .bg(theme::track())
                        .cursor_pointer()
                        .text_size(theme::fs(11.))
                        .text_color(theme::text_secondary())
                        .hover(|style| style.bg(theme::surface_hover()))
                        .on_click(cx.listener(move |_, _: &ClickEvent, _window, cx| {
                            let request = crate::gui::preview_osd_request(cx, preview_fn);
                            crate::gui::show_osd(cx, request);
                        }))
                        .child(lang.pick("弹出一次", "Show once")),
                )
                .child(
                    div()
                        .id("osd-pin-button")
                        .flex_none()
                        .px(px(9.))
                        .py(px(3.))
                        .rounded(px(theme::RADIUS_SMALL))
                        .bg(if pinned {
                            theme::accent_soft()
                        } else {
                            theme::track()
                        })
                        .cursor_pointer()
                        .text_size(theme::fs(11.))
                        .text_color(if pinned {
                            theme::text_primary()
                        } else {
                            theme::text_secondary()
                        })
                        .hover(|style| style.bg(theme::surface_hover()))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                            // 状态在设置页自己手里：按钮文案和实际命令永远一致。
                            let next = !this.osd_pinned;
                            if next {
                                let request = crate::gui::preview_osd_request(cx, preview_fn);
                                crate::gui::show_osd(cx, request);
                            }
                            crate::gui::set_osd_pinned(cx, next, preview_fn);
                            this.osd_pinned = next;
                            cx.notify();
                        }))
                        .child(if pinned {
                            lang.pick("收起", "Hide")
                        } else {
                            lang.pick("保持显示", "Keep on screen")
                        }),
                ),
        );
        let preview_row = preview_row.into_any_element();

        let open_editor = self.action_row(
            "osd-open-editor",
            lang.pick("屏幕提示布局编辑", "On-screen display layout"),
            String::new(),
            lang.pick("编辑", "Edit"),
            |window, cx| {
                crate::gui::open_osd_editor(cx);
                let _ = window;
            },
        );

        // 六种操作各一行：本来每种都占两行（标题 + 描述），六项就是半页，
        // 描述也大半重复。现在压成一行一条，提示缩成后面那串小字。
        //
        // 这些小开关同时也是「这颗系统键拦不拦」的判据：开着才接管，关掉就把键
        // 还回系统（见 `hotkey::set_takeover`），所以要走 `bind_osd`。
        let function_toggles: Vec<AnyElement> = vec![
            self.compact_toggle_row(
                "osd-fn-volume",
                OsdFunction::Volume.label(lang),
                lang.pick("音量键 / 托盘滚轮", "Volume keys / tray scroll"),
                config.osd.volume,
                self.bind_osd(|config| config.osd.volume = !config.osd.volume),
            ),
            self.compact_toggle_row(
                "osd-fn-mute",
                OsdFunction::Mute.label(lang),
                lang.pick("静音键", "Mute key"),
                config.osd.mute,
                self.bind_osd(|config| config.osd.mute = !config.osd.mute),
            ),
            self.compact_toggle_row(
                "osd-fn-brightness",
                OsdFunction::Brightness.label(lang),
                lang.pick("亮度键 / 滚轮", "Brightness keys / wheel"),
                config.osd.brightness,
                self.bind(|config| config.osd.brightness = !config.osd.brightness),
            ),
            self.compact_toggle_row(
                "osd-fn-prev",
                OsdFunction::PrevTrack.label(lang),
                lang.pick("媒体键", "Media key"),
                config.osd.prev_track,
                self.bind_osd(|config| config.osd.prev_track = !config.osd.prev_track),
            ),
            self.compact_toggle_row(
                "osd-fn-play",
                OsdFunction::PlayPause.label(lang),
                lang.pick("媒体键", "Media key"),
                config.osd.play_pause,
                self.bind_osd(|config| config.osd.play_pause = !config.osd.play_pause),
            ),
            self.compact_toggle_row(
                "osd-fn-next",
                OsdFunction::NextTrack.label(lang),
                lang.pick("媒体键", "Media key"),
                config.osd.next_track,
                self.bind_osd(|config| config.osd.next_track = !config.osd.next_track),
            ),
            self.compact_toggle_row(
                "osd-fn-stop",
                OsdFunction::Stop.label(lang),
                lang.pick("媒体键", "Media key"),
                config.osd.stop,
                self.bind_osd(|config| config.osd.stop = !config.osd.stop),
            ),
        ];

        let hold = self.number_row(
            "osd-hold",
            lang.pick("停留时长", "Stay visible"),
            lang.pick(
                "完全显示后停留多久开始淡出",
                "How long the card stays before fading out",
            ),
            NumberField::OsdHold,
            config,
            lang,
            cx,
        );
        let hover_hold = self.toggle_row(
            "osd-hover-hold",
            lang.pick("鼠标悬停时不消失", "Keep open on hover"),
            lang.pick(
                "指针停在提示条上时它会一直留着",
                "The card stays as long as the pointer is on it",
            ),
            config.osd.hover_hold,
            self.bind(|config| config.osd.hover_hold = !config.osd.hover_hold),
        );
        let interactive = self.toggle_row(
            "osd-interactive",
            lang.pick("悬停时可操作", "Interactive on hover"),
            lang.pick(
                "拖动音量条调音量，点喇叭图标切换静音 / 播放暂停",
                "Drag the bar to change volume, click the speaker icon to mute or play/pause",
            ),
            config.osd.interactive,
            self.bind(|config| config.osd.interactive = !config.osd.interactive),
        );
        // 滚轮悬浮调节：整张卡片都认滚轮，不必把指针精确压在细细的音量条上。
        let wheel_hover = self.toggle_row(
            "osd-wheel-hover",
            lang.pick("滚轮悬浮调节", "Scroll to adjust on hover"),
            lang.pick(
                "光标停在提示条上任意位置，滚动滚轮就能调音量。关掉后提示条不响应滚轮（拖音量条、点图标照旧）。",
                "Scroll anywhere on the card to change the volume. Turn it off and the card ignores the wheel; dragging the bar and clicking the icon still work.",
            ),
            config.osd.wheel_hover,
            self.bind(|config| config.osd.wheel_hover = !config.osd.wheel_hover),
        );

        // 应用过滤：黑名单 / 白名单（只管提示条弹不弹；「整个 Bolume 让路」在黑名单页）。
        let filter_options: &'static [(u32, &'static str)] = if lang.is_en() {
            &[(0, "Off"), (1, "Blacklist"), (2, "Whitelist")]
        } else {
            &[(0, "不过滤"), (1, "黑名单"), (2, "白名单")]
        };
        let filter_mode = {
            let store = self.config.clone();
            self.choice_row(
                "osd-filter-mode",
                lang.pick("按应用过滤", "Filter by app"),
                lang.pick(
                    "黑名单：名单里的应用不弹；白名单：只有名单里的应用才弹",
                    "Blacklist hides the card in the listed apps; whitelist shows it only there",
                ),
                filter_options,
                config.osd.filter_mode.index(),
                move |value, window, cx| {
                    let mode = OsdFilterMode::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.osd.filter_mode = mode);
                    refresh_ui(window, cx);
                },
            )
        };

        let mut filter_rows = vec![filter_mode];
        if config.osd.filter_mode.uses_list() {
            let current_app = crate::platform::fullscreen::foreground_process_name();
            let add_app = current_app.clone();
            filter_rows.push(self.action_row(
                "osd-filter-add",
                lang.pick("添加当前前台应用", "Add the app in front"),
                if add_app.is_empty() {
                    lang.pick(
                        "取不到前台窗口的进程名（先切到那个应用再回来）",
                        "Could not read the front window's process (switch to it and come back)",
                    )
                    .to_string()
                } else {
                    format!(
                        "{} · {add_app}",
                        lang.pick("把前台进程加进名单", "Add the process in front")
                    )
                },
                lang.pick("添加", "Add"),
                self.bind(move |config| {
                    if !add_app.is_empty()
                        && !config
                            .osd
                            .filter_apps
                            .iter()
                            .any(|app| app.eq_ignore_ascii_case(&add_app))
                    {
                        config.osd.filter_apps.push(add_app.clone());
                        config.osd.filter_apps.sort();
                    }
                }),
            ));

            if config.osd.filter_apps.is_empty() {
                filter_rows.push(
                    div()
                        .px(px(9.))
                        .py(px(3.))
                        .text_size(theme::fs(11.))
                        .text_color(theme::text_tertiary())
                        .child(lang.pick("名单还是空的", "The list is empty yet"))
                        .into_any_element(),
                );
            } else {
                for app in &config.osd.filter_apps {
                    let name = app.clone();
                    let shown = name.clone();
                    filter_rows.push(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .px(px(9.))
                            .py(px(3.))
                            .rounded(px(theme::RADIUS_ROW))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(theme::fs(12.))
                                    .text_color(theme::text_primary())
                                    .child(shown),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("osd-filter-del-{name}")))
                                    .flex_none()
                                    .px(px(7.))
                                    .py(px(2.))
                                    .rounded(px(4.))
                                    .cursor_pointer()
                                    .text_size(theme::fs(11.))
                                    .text_color(theme::text_tertiary())
                                    .hover(|style| style.bg(theme::surface_hover()))
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            let name = name.clone();
                                            let _ = this.config.borrow_mut().update(|config| {
                                                config.osd.filter_apps.retain(|app| app != &name);
                                            });
                                            refresh_ui(window, cx);
                                        },
                                    ))
                                    .child("✕"),
                            )
                            .into_any_element(),
                    );
                }
            }
        }

        vec![
            self.section(
                lang.pick("屏幕提示", "On-screen display"),
                "monitor",
                vec![enable, preview_row],
            ),
            self.section(
                lang.pick("布局与样式", "Layout and style"),
                "palette",
                vec![open_editor, preview],
            ),
            self.section(
                lang.pick("显示内容", "Content"),
                "info",
                vec![self.sub_group(function_toggles)],
            ),
            self.section(
                lang.pick("应用过滤", "App filter"),
                "apps",
                filter_rows,
            ),
            self.section(
                lang.pick("显示时长", "Display time"),
                "power",
                vec![hold],
            ),
            self.section(
                lang.pick("鼠标", "Mouse"),
                "apps",
                vec![hover_hold, interactive, wheel_hover],
            ),
            div()
                .px(px(9.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "提示条不会抢焦点：全屏游戏和视频上照样能弹，游戏也不会被切到后台。\n上面每一项都管两件事：弹不弹卡片，以及那颗系统键拦不拦。关掉哪一项，对应的键就交回系统处理（比如关掉「静音」，静音键会出现 Windows 自带那条）。",
                    "The card never takes focus, so it can appear over fullscreen games without pulling them out of the foreground.\nEach switch above does two jobs: whether to show the card, and whether to take the key over. Turn one off and its key goes back to Windows (e.g. with Mute off, its own volume flyout appears).",
                ))
                .into_any_element(),
        ]
    }

    /// OSD 的缩略预览：三套模板各一张，点一下打开布局编辑器。
    ///
    /// 只画音量那一套的话，改完媒体键 / 亮度在这里根本看不出差别（而三套本来就各存各的）。
    /// 真正调位置 / 大小还在那扇独立的、可以放大的窗口里做 —— 这里只要
    /// 能一眼看出三套大概长什么样就够了。
    fn osd_preview(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        use crate::config::OsdTemplate;
        use crate::windows::osd;

        // 顺序与编辑器里的模板按钮一致：音量 / 媒体键 / 亮度。
        // 样例操作各取常见的那一次（音量、播放 / 暂停、亮度）。
        let samples = [
            (OsdTemplate::Volume, OsdFunction::Volume),
            (OsdTemplate::Media, OsdFunction::PlayPause),
            (OsdTemplate::Brightness, OsdFunction::Brightness),
        ];
        let cfgs: Vec<OsdConfig> = samples
            .iter()
            .map(|(_, function)| config.osd.for_function(*function))
            .collect();
        // 尺寸按**转后的包围盒**算：卡片转 45° 之后是它占的地方变大，不是卡片变大。
        let boxes: Vec<(f32, f32)> = cfgs.iter().map(osd::rotated_bounds).collect();
        let pads: Vec<f32> = cfgs.iter().map(osd::shadow_margin).collect();

        // 三张横排放进内容区（大约 520px），按**同一个比例**缩：
        // 三套模板的尺寸大小关系才跟真机一致，不会一张 1:1、一张缩一半。
        const GAP: f32 = 14.0;
        const AVAIL: f32 = 520.0;
        // 缩略图上的影子不用留满：真机上离得远，这里挨得近，留四分之一到一半就够。
        const PAD_MAX: f32 = 12.0;
        let pad_max = pads.iter().copied().fold(0.0f32, f32::max).min(PAD_MAX);
        let total_w: f32 = boxes.iter().map(|(w, _)| *w).sum();
        let scale = ((AVAIL - GAP * (samples.len() - 1) as f32 - pad_max * 2.0 * samples.len() as f32)
            / total_w)
            .min(1.0)
            .max(0.3);

        let mut cells: Vec<AnyElement> = Vec::new();
        for (index, &(template, function)) in samples.iter().enumerate() {
            let cfg = &cfgs[index];
            let (box_w, box_h) = boxes[index];
            let pad = pads[index].min(PAD_MAX);
            let sample = preview_osd_state(lang, cfg, function);
            let content = osd::card_visual(
                cfg,
                &sample,
                scale,
                None,
                &osd::TextMeasure::approx(),
                lang,
            );
            // 背景卡的旋转靠 `card_frame` 套一层（外面按包围盒留位置，本体居中转），
            // 元素自己的旋转在 `card_visual` 里就转了 —— 两处都得走同一条路，
            // 预览才不会比真机少转一层。
            let card = osd::card_frame(cfg, scale, content);
            cells.push(
                div()
                    .id(SharedString::from(format!("osd-preview-{index}")))
                    .flex()
                    .flex_none()
                    .flex_col()
                    .items_center()
                    .gap(px(5.))
                    .cursor_pointer()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .justify_center()
                            // 转后的包围盒 + 影子该占的一点地方。
                            .w(px(box_w * scale + pad * 2.0))
                            .h(px(box_h * scale + pad * 2.0))
                            .child(card),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(template_label(template, lang)),
                    )
                    // 点哪一张就进哪一套：先把编辑器指到这套模板，再开窗口。
                    // 不 stop 的话外层的「点预览开编辑器」也会触发一次（重复开）。
                    .on_click(cx.listener(move |this, _: &ClickEvent, _window, cx| {
                        let _ = this
                            .config
                            .borrow_mut()
                            .update(|config| config.osd.set_template(template));
                        crate::gui::open_osd_editor(cx);
                        cx.stop_propagation();
                    }))
                    .into_any_element(),
            );
        }

        div()
            .id("osd-preview")
            .mx(px(5.))
            .my(px(4.))
            .px(px(10.))
            .py(px(8.))
            .flex()
            .items_end()
            .justify_center()
            .gap(px(GAP))
            .rounded(px(theme::RADIUS_SMALL))
            // 预览底色比卡片再暗一档：浅色主题下白卡片贴在浅底上也得有边。
            .bg(theme::surface_sunken())
            .border_1()
            .border_color(theme::border())
            .cursor_pointer()
            .on_click(cx.listener(|_this, _: &ClickEvent, _window, cx| {
                crate::gui::open_osd_editor(cx);
            }))
            .children(cells)
            .into_any_element()
    }

    /// OSD 文字：标题 + 三条额外文字，点一下就地编辑（走输入法那一套）。
    ///
    /// 入口已经搬到布局编辑器（`windows/osd_editor.rs`）里了 —— 那里能一边改一边看到
    /// 卡片上的实际效果。这里保留实现，设置页不再挂出来。
    #[allow(dead_code)]
    fn osd_text_rows(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut rows: Vec<AnyElement> = Vec::new();
        for slot in 0..4u8 {
            let editing = self.osd_text_edit.as_ref().map(|(slot, _)| *slot) == Some(slot);
            let part = if slot == 0 {
                OsdPart::Title
            } else {
                OsdPart::Text(u16::from(slot - 1))
            };
            let current = config.osd.text_for(part).to_string();
            let title: &'static str = match slot {
                0 => lang.pick("标题", "Title"),
                1 => lang.pick("文字 1", "Text 1"),
                2 => lang.pick("文字 2", "Text 2"),
                _ => lang.pick("文字 3", "Text 3"),
            };
            let id = match slot {
                0 => "osd-text-title",
                1 => "osd-text-1",
                2 => "osd-text-2",
                _ => "osd-text-3",
            };
            let placeholder = if slot == 0 {
                lang.pick(
                    "自动（音量 / 已静音 / 下一曲）",
                    "Automatic (Volume / Muted / Next)",
                )
            } else {
                lang.pick("（空，点这里输入）", "(empty — click to type)")
            };

            let value: AnyElement = if editing {
                let buffer = self
                    .osd_text_edit
                    .as_ref()
                    .map(|(_, text)| text.clone())
                    .unwrap_or_default();
                let canvas = self.text_edit_canvas(cx);
                div()
                    .relative()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .text_size(theme::fs(12.))
                    .text_color(theme::text_primary())
                    .child(buffer)
                    .child(
                        div()
                            .w(px(1.5))
                            .h(px(12.))
                            .flex_none()
                            .bg(theme::text_primary()),
                    )
                    .child(canvas)
                    .into_any_element()
            } else {
                let typed = current.clone();
                let empty = current.is_empty();
                div()
                    .id(SharedString::from(id))
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::fs(12.))
                    .text_color(if empty {
                        theme::text_tertiary()
                    } else {
                        theme::text_primary()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.osd_text_edit = Some((slot, typed.clone()));
                        // 键盘事件只在焦点元素上派发：没焦点的话敲字没反应。
                        this.focus.focus(window, cx);
                        cx.notify();
                    }))
                    .child(if empty {
                        placeholder.to_string()
                    } else {
                        current.clone()
                    })
                    .into_any_element()
            };

            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_ROW))
                    .child(
                        div()
                            .w(px(44.))
                            .flex_none()
                            .text_size(theme::fs(12.))
                            .text_color(theme::text_secondary())
                            .child(title),
                    )
                    .child(value)
                    .into_any_element(),
            );
        }
        rows
    }

    /// 自选颜色：一行预设色块，点一下立刻换。
    ///
    /// 只做预设不做色轮：这里的色块是按「当底色 / 当强调色都好看」挑过的，
    /// 用户点两下就能得到一套协调的配色，比调 HSV 轮快得多。
    fn color_row(
        &self,
        id: &'static str,
        title: &'static str,
        description: &'static str,
        target: ColorTarget,
        config: &Config,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = target.current(config).to_ascii_lowercase();
        let swatches = self.color_swatches(id, target, config, cx);

        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(9.))
            .py(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                div()
                                    .text_size(theme::fs(13.))
                                    .text_color(theme::text_primary())
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(theme::fs(10.5))
                                    .text_color(theme::text_tertiary())
                                    .child(description),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(if current.is_empty() {
                                // 强调色空着 = 跟随 Windows 的强调色：把真正生效的那个色号
                                // 显示出来，用户能对上系统设置里的颜色（"—" 看不出跟到了什么）。
                                // 图标颜色空着是「跟随任务栏深浅」，没有色号可给。
                                // 数字底色空着也不是「没有」，是回默认朱红。
                                if matches!(target, ColorTarget::TrayNumberBackground) {
                                    crate::config::DEFAULT_TRAY_NUMBER_BG.to_uppercase()
                                } else if target.is_surface() || matches!(target, ColorTarget::Tray) {
                                    "—".to_string()
                                } else {
                                    theme::accent_hex().to_uppercase()
                                }
                            } else {
                                current.to_uppercase()
                            }),
                    ),
            )
            .child(swatches)
            .into_any_element()
    }

    /// 一行色块：「跟随系统」（只有强调色有）+ 预设色 + 自选（色轮）。
    ///
    /// 抽出来是因为「跟随系统」的亮 / 暗两档各有一行底色、一行强调色，
    /// 但它们要的不是整块标题 + 描述的排版，而是两行紧凑的色块。
    fn color_swatches(
        &self,
        id: &str,
        target: ColorTarget,
        config: &Config,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = target.current(config).to_ascii_lowercase();
        let store = self.config.clone();

        // 「跟随主题」：半深半浅那一块（`ui::follow_swatch`），和编辑器里同一份 ——
        // 它跟右边那些实色方块长得不一样，不看文字也知道这一格是「跟主题走」。
        let follow_selected = current.is_empty();
        let follow = {
            let store = store.clone();
            crate::ui::follow_swatch(22.0, 6.0, follow_selected)
                .id(SharedString::from(format!("{id}-follow")))
                .cursor_pointer()
                .hover(|style| style.border_color(theme::text_tertiary()))
                .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| target.apply(config, String::new()));
                    let cfg = store.borrow().get().clone();
                    crate::gui::apply_theme_extras(&cfg);
                    // 图标颜色改的是任务栏上那张位图，得让托盘单独重画一张；
                    // 主题那几项由 `repaint_theme` 管。
                    refresh_tray_for(target, cx);
                    repaint_theme(window, cx);
                }))
                .into_any_element()
        };

        // 「跟随系统」只留给强调色。底色的「跟随」就是打底模板自己那一档 ——
        // 点掉已选中的色块就能回去，再摆一个空心块只是多占一格。
        let mut swatches: Vec<AnyElement> = Vec::new();
        if target.has_follow() {
            swatches.push(follow);
        }
        for hex in target.presets() {
            let selected = current == hex.to_ascii_lowercase();
            let color = theme::parse_hex(hex).unwrap_or_else(theme::accent);
            // 选中的那块除描边再加一个对比色圆点：22px 的小方块光靠一圈描边
            // 在深色主题里不够显眼，一眼扫过去分不出选的是哪一块。
            let dot = dot_on(color);
            let value = hex.to_string();
            let store = store.clone();
            swatches.push(
                div()
                    .id(SharedString::from(format!("{id}-{hex}")))
                    .size(px(22.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(6.))
                    .bg(color)
                    .border_1()
                    .border_color(if selected {
                        theme::accent()
                    } else {
                        theme::border()
                    })
                    .cursor_pointer()
                    .hover(|style| style.border_color(theme::text_tertiary()))
                    .when(selected, |style| {
                        style.child(div().size(px(6.)).flex_none().rounded(px(3.)).bg(dot))
                    })
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        // 再点一次已选中的色块 = 取消（底色回模板、强调色回跟随系统）。
                        let next = if selected {
                            String::new()
                        } else {
                            value.clone()
                        };
                        let _ = store
                            .borrow_mut()
                            .update(|config| target.apply(config, next));
                        let cfg = store.borrow().get().clone();
                        crate::gui::apply_theme_extras(&cfg);
                        refresh_tray_for(target, cx);
                        repaint_theme(window, cx);
                    }))
                    .into_any_element(),
            );
        }

        // 最后一格：平时是个「+」，点开色轮自己挑任意色号。
        //
        // 已经用色轮挑过一个（不在预设里）时，这一格直接显示那个颜色 + 圆点 ——
        // 否则自选色在整行色块里根本看不见，用户会以为「没生效」。
        let wheel_open = self.color_wheel.as_ref().map(|wheel| wheel.target) == Some(target);
        let custom_color = if current.is_empty()
            || target
                .presets()
                .iter()
                .any(|hex| hex.eq_ignore_ascii_case(&current))
        {
            None
        } else {
            theme::parse_hex(&current)
        };
        let custom_dot = custom_color.map(dot_on);
        swatches.push(
            div()
                .id(SharedString::from(format!("{id}-wheel")))
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .bg(custom_color.unwrap_or_else(theme::surface_elevated))
                .border_1()
                .border_color(if wheel_open || custom_color.is_some() {
                    theme::accent()
                } else {
                    theme::border_strong()
                })
                .cursor_pointer()
                .hover(|style| style.border_color(theme::text_tertiary()))
                // 用 mouse_down 而不是 click：根节点那条「点别处」会先把数值输入确认掉，
                // 这里要先拦住，不然色轮刚开就被关。
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.toggle_color_wheel(
                            target,
                            event.position.x.as_f32(),
                            event.position.y.as_f32(),
                            window,
                            cx,
                        );
                    }),
                )
                .child(match custom_dot {
                    Some(dot) => div()
                        .size(px(6.))
                        .flex_none()
                        .rounded(px(3.))
                        .bg(dot)
                        .into_any_element(),
                    None => div()
                        .text_size(theme::fs(13.))
                        .text_color(theme::text_secondary())
                        .child("+")
                        .into_any_element(),
                })
                .into_any_element(),
        );

        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .children(swatches)
            .into_any_element()
    }

    /// 打开 / 收起某一行颜色的取色器。
    fn toggle_color_wheel(
        &mut self,
        target: ColorTarget,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 同一时刻只留一个输入框。
        self.commit_edit(window, cx);
        self.commit_app_edit(window, cx);
        if self.color_wheel.as_ref().map(|wheel| wheel.target) == Some(target) {
            self.color_wheel = None;
        } else {
            // 空串（跟随）就拿当前生效的那一项当起点，别用写死的默认色。
            let stored = target.current(self.config.borrow().get()).to_string();
            // 这格现在摆的是预设色 → 翻出上次在色轮里调的那一色（点预设不该把
            // 调好的颜色冲掉）；当前就是自选色时以它为准。
            let remembered = crate::ui::picker::resume_value(
                target.presets(),
                &stored,
                self.color_memory.get(&target).map(String::as_str),
            );
            let value = if let Some(hex) = remembered {
                hex
            } else if stored.is_empty() {
                // 空串（跟随）时色轮的起点：底色 / 强调色取当前生效的那一档；
                // 图标颜色没有「当前生效」的色号（跟着任务栏深浅走），从默认亮墨起步。
                match target {
                    ColorTarget::Tray => "#f8f8f8".to_string(),
                    _ if target.is_surface() => theme::surface_hex(),
                    _ => theme::accent_hex(),
                }
            } else {
                stored
            };
            self.color_wheel = Some(ColorWheel::new(target, x, y, &value));
        }
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 写回自选色（空串 = 跟随），并让所有窗口立刻按新配色重画。
    fn set_custom_color(
        &mut self,
        target: ColorTarget,
        hex: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if crate::ui::picker::remembers_value(target.presets(), &hex) {
            self.color_memory.insert(target, hex.clone());
        }
        let _ = self
            .config
            .borrow_mut()
            .update(|config| target.apply(config, hex));
        let cfg = self.config.borrow().get().clone();
        crate::gui::apply_theme_extras(&cfg);
        refresh_tray_for(target, cx);
        // 换了配色是整窗（还有音量面板 / OSD）一起换，只 notify 自己不够。
        repaint_theme(window, cx);
    }

    /// 色轮上拖出新颜色。
    fn apply_wheel_hsv(
        &mut self,
        h: f32,
        s: f32,
        v: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self.color_wheel.as_ref().map(|wheel| wheel.target) else {
            return;
        };
        let hex = hex_of(hsv_to_rgb(h, s, v));
        if let Some(wheel) = self.color_wheel.as_mut() {
            wheel.picker.set_hsv(h, s, v);
            wheel.picker.hex = hex.clone();
        }
        self.set_custom_color(target, hex, window, cx);
    }

    /// 手输 / 粘贴色号时的按键；返回 true 表示这一键归取色器。
    ///
    /// 文本一变成合法色号就**立刻**应用 —— 原来非得回车才生效，粘贴完看着没反应，
    /// 很容易以为没粘上。改动的落盘不归这里：设置页是草稿模式，攒到用户点底部
    /// 「应用 / 保存」（或关窗时选「保存」）才算数，所以框里没有自己的「保存」。
    /// 回车 / Esc 都只是**收起**这行输入，颜色该生效的早就生效了。
    ///
    /// 这一版还带光标和选区：点哪站哪、按住拖一段、`Ctrl+A / C / X / V`。
    /// 色号只有七个字符，可以前「改中间一位」得删到那儿再重打。
    fn handle_color_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(mut edit) = self
            .color_wheel
            .as_ref()
            .and_then(|wheel| wheel.picker.edit.clone())
        else {
            return false;
        };
        let key = event.keystroke.key.as_str();
        let command = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;
        let typed = event
            .keystroke
            .key_char
            .as_ref()
            .is_some_and(|text| text.chars().count() == 1);

        // 刚点开：第一下打字 / 退格 / 粘贴整串换掉，不用先删七个字符。
        if edit.fresh && (typed || matches!(key, "backspace" | "delete" | "v" | "x")) {
            edit.select_all();
            edit.fresh = false;
        }

        match key {
            // 回车 / Esc：收起这行输入。没有「确认」这一步 —— 该生效的字母一进来
            // 就生效了，剩下的事（写进配置）归底部那两颗按钮。
            "enter" | "escape" => {
                self.finish_color_edit(window, cx);
            }
            "backspace" => {
                edit.backspace();
                self.store_color_edit(edit, window, cx);
            }
            "delete" => {
                edit.delete();
                self.store_color_edit(edit, window, cx);
            }
            "left" => {
                edit.left(shift);
                self.store_color_edit(edit, window, cx);
            }
            "right" => {
                edit.right(shift);
                self.store_color_edit(edit, window, cx);
            }
            "home" => {
                edit.home(shift);
                self.store_color_edit(edit, window, cx);
            }
            "end" => {
                edit.end(shift);
                self.store_color_edit(edit, window, cx);
            }
            "a" if command => {
                edit.select_all();
                self.store_color_edit(edit, window, cx);
            }
            "c" if command => {
                if let Some(text) = edit.selected_text() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                }
                refresh_ui(window, cx);
            }
            "x" if command => {
                if let Some(text) = edit.selected_text() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                    edit.delete();
                    self.store_color_edit(edit, window, cx);
                } else {
                    refresh_ui(window, cx);
                }
            }
            "v" if command => {
                if let Some(text) = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text().map(|text| text.to_string()))
                {
                    edit.insert(&text);
                    self.store_color_edit(edit, window, cx);
                } else {
                    refresh_ui(window, cx);
                }
            }
            _ => {
                if typed {
                    if let Some(text) = event.keystroke.key_char.as_ref() {
                        edit.insert(text);
                    }
                    self.store_color_edit(edit, window, cx);
                } else {
                    refresh_ui(window, cx);
                }
            }
        }
        true
    }

    /// 把编辑状态写回去，顺手实时预览：合法的色号当场生效（写进草稿），
    /// 不合法就先只留在框里，等用户接着打。
    fn store_color_edit(&mut self, edit: HexEdit, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rgb) = parse_rgb(&edit.text) {
            let (h, s, v) = rgb_to_hsv(rgb.0, rgb.1, rgb.2);
            self.apply_wheel_hsv(h, s, v, window, cx);
        }
        if let Some(wheel) = self.color_wheel.as_mut() {
            wheel.picker.edit = Some(edit);
        }
        refresh_ui(window, cx);
    }

    /// 收起色号编辑框：框里那一串已经实时生效了，收起后显示回色号读数。
    fn finish_color_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(wheel) = self.color_wheel.as_mut() {
            wheel.picker.edit = None;
        }
        refresh_ui(window, cx);
    }

    /// 点了弹层外面：直接收起。色号框没有自己的「保存」—— 颜色早就实时写进
    /// 草稿了，落不落盘由底部「应用 / 保存」说了算，这里再问一遍只会多一道。
    fn close_color_wheel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.color_wheel = None;
        refresh_ui(window, cx);
    }

    /// 屏幕取色：把设置窗藏起来 → 等一次左键 → 采样 → 露回来。
    fn start_color_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(raw) = crate::windows::platform::raw_hwnd(window) else {
            return;
        };
        let Some(target) = self.color_wheel.as_ref().map(|wheel| wheel.target) else {
            return;
        };
        if self
            .color_wheel
            .as_ref()
            .map(|wheel| wheel.picking)
            .unwrap_or(false)
        {
            return;
        }
        if let Some(wheel) = self.color_wheel.as_mut() {
            wheel.picking = true;
            wheel.picker.edit = None;
        }
        crate::windows::platform::show_raw(raw, false);
        cx.notify();

        let (tx, rx) = std::sync::mpsc::channel::<Option<String>>();
        std::thread::spawn(move || {
            // 先等按在按钮上的那一发松开，否则会立刻当成「取色点击」。
            while crate::windows::platform::mouse_left_down() {
                std::thread::sleep(COLOR_PICK_TICK);
            }
            let mut picked = None;
            // 最多等 20 秒：用户按了取色又改主意时，窗口必须自己回来。
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while std::time::Instant::now() < deadline {
                if crate::windows::platform::escape_down() {
                    break;
                }
                if crate::windows::platform::mouse_left_down() {
                    let (x, y) = crate::windows::platform::cursor_screen();
                    picked = crate::windows::platform::screen_color(x, y);
                    break;
                }
                std::thread::sleep(COLOR_PICK_TICK);
            }
            // 无论如何先把窗口放回来，不能让用户面对一扇消失的设置窗。
            crate::windows::platform::show_raw(raw, true);
            let hex =
                picked.map(|value| hex_of(((value >> 16) as u8, (value >> 8) as u8, value as u8)));
            let _ = tx.send(hex);
        });

        cx.spawn(async move |this, cx| {
            let mut result = None;
            for _ in 0..1500 {
                match rx.try_recv() {
                    Ok(value) => {
                        result = value;
                        break;
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                        cx.background_executor().timer(COLOR_PICK_TICK).await;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                let rgb = result.as_ref().and_then(|text| parse_rgb(text));
                if let Some(wheel) = this.color_wheel.as_mut() {
                    wheel.picking = false;
                    if let Some(rgb) = rgb {
                        wheel.picker.set_hex(hex_of(rgb));
                    }
                }
                if let Some(rgb) = rgb {
                    // 这里拿不到 Window，所以不走 `set_custom_color`：
                    // 自己写配置 + 叠主题色的那两步，最后 notify 一次就够。
                    let hex = hex_of(rgb);
                    let _ = this
                        .config
                        .borrow_mut()
                        .update(|config| target.apply(config, hex));
                    let cfg = this.config.borrow().get().clone();
                    crate::gui::apply_theme_extras(&cfg);
                    cx.refresh_windows();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 主题：一排三个小图标（各自用那套配色画出来），点一下即时换肤。
    ///
    /// 原来是「一行一个名字」，三套主题就吃掉三行高度；改成并排三格之后
    /// 一屏能多看见下面两项，而且不用先读名字就知道哪个是黑的、哪个是白的。
    ///
    /// 打开「跟随系统亮暗」后那一排收起来，换成两行下拉：亮色用哪套、深色用哪套 ——
    /// 一排三格代表的是「固定用这一套」，和「跟着系统切」是互斥的两种模式。
    fn theme_rows(&self, config: &Config, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let lang = config.language;
        let mut rows = Vec::new();

        // 外观模式：固定一套 / 跟着 Windows 的亮暗自动切。
        let mode = {
            let store = self.config.clone();
            let options = vec![
                (0_u32, lang.pick("固定主题", "Fixed theme").to_string()),
                (1_u32, lang.pick("跟随系统", "Follow Windows").to_string()),
            ];
            let description = if !config.theme_follow_system {
                lang.pick(
                    "固定用深色底；切成「跟随系统」后按 Windows 的亮暗换下面两套",
                    "Always dark; switch to Follow Windows to use the two sets below",
                )
            } else if crate::platform::system_theme::is_dark() {
                lang.pick(
                    "Windows 现在是深色，用下面「深色主题」那一套",
                    "Windows is dark right now; the dark set below is in use",
                )
            } else {
                lang.pick(
                    "Windows 现在是亮色，用下面「亮色主题」那一套",
                    "Windows is light right now; the light set below is in use",
                )
            };
            self.choice_row_owned(
                "theme-follow-system",
                lang.pick("外观模式", "Appearance mode"),
                description,
                options,
                u32::from(config.theme_follow_system),
                move |picked, window, cx| {
                    let follow = picked == 1;
                    if store.borrow().get().theme_follow_system == follow {
                        return;
                    }
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.theme_follow_system = follow);
                    // 先套主题、再叠用户自选的底色 / 强调色（`apply_theme_extras`
                    // 里就是这个顺序），否则一换模式自定义色就没了。
                    crate::gui::apply_theme_extras(&store.borrow().get().clone());
                    repaint_theme(window, cx);
                },
            )
        };
        rows.push(mode);

        if config.theme_follow_system {
            rows.push(section_row(
                lang.pick("亮色主题", "Light theme"),
                lang.pick(
                    "Windows 切到亮色时用这一套",
                    "Used when Windows switches to its light mode",
                ),
            ));
            rows.push(self.slot_colors_block(
                "theme-light-color",
                ThemeSlot::Light,
                lang,
                config,
                cx,
            ));
            rows.push(section_row(
                lang.pick("深色主题", "Dark theme"),
                lang.pick(
                    "Windows 切到深色时用这一套",
                    "Used when Windows switches to its dark mode",
                ),
            ));
            rows.push(self.slot_colors_block(
                "theme-dark-color",
                ThemeSlot::Dark,
                lang,
                config,
                cx,
            ));
        }

        rows
    }

    /// 「跟随系统」某一档自己的自选配色：两行色块（背景色 / 强调色）。
    ///
    /// 每档各存一套（见 `Config::theme_light_surface`）：共用一份自选色的话，
    /// 系统在亮暗之间切来切去界面一模一样，跟随就没意义了。
    /// 底色点掉已选中的那格 = 回到模板自己的底色；强调色第一格 = 跟随系统强调色。
    fn slot_colors_block(
        &self,
        id: &str,
        slot: ThemeSlot,
        lang: Lang,
        config: &Config,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (surface, accent) = match slot {
            ThemeSlot::Light => (ColorTarget::LightSurface, ColorTarget::LightAccent),
            ThemeSlot::Dark => (ColorTarget::DarkSurface, ColorTarget::DarkAccent),
        };
        // 左边一列固定宽度的标签，两行的色块起止位置才对得上。
        let line = |label: &'static str, swatches: AnyElement| {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    div()
                        .flex_none()
                        .w(px(46.))
                        .text_size(theme::fs(11.))
                        .text_color(theme::text_secondary())
                        .child(label),
                )
                .child(swatches)
                .into_any_element()
        };
        let surface_line = line(
            lang.pick("背景色", "Background"),
            self.color_swatches(&format!("{id}-surface"), surface, config, cx),
        );
        let accent_line = line(
            lang.pick("强调色", "Accent"),
            self.color_swatches(&format!("{id}-accent"), accent, config, cx),
        );
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(9.))
            .pt(px(2.))
            .pb(px(8.))
            .child(surface_line)
            .child(accent_line)
            .into_any_element()
    }

    /// 页脚编辑器要改配置时走它 —— 写配置、让开着的面板立刻重画、设置页重绘。
    ///
    /// 返回两个回调：`edit` 收编辑器抛出来的改动；`refresh` 只重画不碰配置
    /// （拖动时跟着光标走的落点竖条、悬停显形的那个 × 都靠它）。
    #[allow(clippy::type_complexity)]
    fn footer_edit(
        &self,
        cx: &mut Context<Self>,
    ) -> (
        Rc<dyn Fn(FooterEdit, &mut Window, &mut App)>,
        Rc<dyn Fn(&mut Window, &mut App)>,
    ) {
        // 窗口级监听是纯闭包，拿不到实体，只能给弱引用：设置窗关掉以后
        // 别把它吊着不放。
        let weak = cx.entity().downgrade();
        let refresh: Rc<dyn Fn(&mut Window, &mut App)> = {
            let weak = weak.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                if let Some(this) = weak.upgrade() {
                    let _ = this.update(cx, |_, cx| cx.notify());
                }
                // × 是整块出现 / 消失的，光 notify 不够。
                window.refresh();
            })
        };
        let store = self.config.clone();
        let after = refresh.clone();
        let edit: Rc<dyn Fn(FooterEdit, &mut Window, &mut App)> =
            Rc::new(move |edit, window, cx| {
                let _ = store.borrow_mut().update(|config| match edit {
                    FooterEdit::Hide(id) => config.footer.set_visible(&id, false),
                    FooterEdit::Place { id, side, before } => {
                        config.footer.place(&id, side, before.as_deref(), true);
                    }
                    // 放回来 = 回到它原来待的位置。竖排面板不画左边那一组，
                    // 从「未放置」里点回来就是搬到右边去。
                    FooterEdit::Restore(id) => {
                        let on_left = config
                            .footer
                            .items
                            .iter()
                            .find(|item| item.id == id)
                            .is_some_and(|item| item.side.is_left());
                        if config.panel_layout.is_vertical() && on_left {
                            config.footer.place(&id, FooterSide::Right, None, true);
                        } else {
                            config.footer.set_visible(&id, true);
                        }
                    }
                });
                // 面板开着就立刻重画；关着的话下次弹出自然就是新的。
                crate::gui::refresh_flyout_footer(cx);
                after(window, cx);
                refresh_ui(window, cx);
            });
        (edit, refresh)
    }

    /// 「页脚按钮」这一整块：面板底边的 1:1 预览 + 没放上去的那些。
    fn footer_section(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let (edit, refresh) = self.footer_edit(cx);
        let mut rows = vec![crate::ui::footer_preview::footer_preview(
            config,
            &self.footer_preview,
            lang,
            edit.clone(),
            refresh,
        )];
        if let Some(tray) = crate::ui::footer_preview::unplaced_tray(config, lang, edit) {
            rows.push(tray);
        }
        // 图标大小：13 是原来的尺寸；图标是矢量现画的，放大不会糊。
        rows.push(self.number_row(
            "footer-icon-size",
            lang.pick("图标大小", "Icon size"),
            lang.pick(
                "页脚图标的边长（像素，11–22）；图标是矢量画的、按目标尺寸重新绘制，调大也是清晰的，不会像位图那样发虚。一行放不下时把光标放在页脚上用滚轮横向滚动。竖排面板太窄，固定用 13",
                "Edge length of the footer icons in pixels (11–22). Icons are vector-drawn at the target size, so they stay sharp instead of turning blurry like a scaled bitmap. When the row gets wider than the panel, hover the footer and scroll to move it sideways. Vertical panels are too narrow and always use 13",
            ),
            NumberField::FooterIconSize,
            config,
            lang,
            cx,
        ));
        rows.push(self.note_row(lang.pick(
            "上面那条就是面板底边的实际大小：拖按钮换位置（拖到空着的另一半就是搬到那一组），点右上角的 × 收起来，收起来的在「未放置」里点一下就能放回去。按钮上只有图标，鼠标停一会儿会浮出名字。竖排面板太窄，只画右侧一组",
            "The strip above is the panel footer at actual size: drag a button to move it (drop it on the empty half to switch sides), click the × to take it off; anything taken off waits under “Not shown” and one click puts it back. Buttons are icon-only — rest the cursor on one to see its name. Vertical panels are too narrow and only show the right group",
        )));
        self.section(lang.pick("页脚按钮", "Footer buttons"), "pin", rows)
    }

    /// 外观 / 面板 / 托盘三页共用的一次性构建：一页的行交错写在一起（共用一份
    /// `config` 与 `cx`），拆开要搬几百行，所以照旧一起建、返回给三页各取一组。
    fn appearance_groups(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> (Vec<AnyElement>, Vec<AnyElement>, Vec<AnyElement>) {
        let mut palette_rows = self.theme_rows(config, cx);
        // 跟随系统时，自选色是「每档各一套」，已经跟着上面两档槽位一起摆出来了；
        // 这两行全局色只在「固定主题」下才有意义（跟随时它们不参与配色）。
        if !config.theme_follow_system {
            palette_rows.push(self.color_row(
                "theme-surface",
                lang.pick("背景色", "Background"),
                lang.pick(
                    "选一个底色，文字和描边会自动换成对比色；再点一次已选的色块就回到默认底色",
                    "Pick a base colour; text and borders flip to stay readable. Click the selected swatch again to go back to the default",
                ),
                ColorTarget::Surface,
                config,
                cx,
            ));
            palette_rows.push(self.color_row(
                "theme-accent",
                lang.pick("强调色", "Accent"),
                lang.pick(
                    "选中态、滑条、应用角标用的颜色；第一个色块 = 跟随 Windows 的强调色",
                    "Used for selections, sliders and the per-app route badge; the first swatch follows the Windows accent",
                ),
                ColorTarget::Accent,
                config,
                cx,
            ));
        }

        let font_size = self.number_row(
            "ui-font-size",
            lang.pick("设置窗字号", "Settings font size"),
            lang.pick(
                "整个设置窗口的正文大小，其他文字按同一比例跟着变",
                "Body text size in this window; every other text follows the same scale",
            ),
            NumberField::UiFontSize,
            config,
            lang,
            cx,
        );
        let ui_opacity = self.number_row(
            "ui-opacity",
            lang.pick("界面不透明度", "Interface opacity"),
            lang.pick(
                "设置窗和音量面板的通透程度，100% 完全不透明",
                "How solid the settings window and volume panel are; 100% is fully opaque",
            ),
            NumberField::UiOpacity,
            config,
            lang,
            cx,
        );

        // 托盘数字的字体族：一个下拉按钮，点开才是列表。
        // 数字是按托盘尺寸原生光栅化的，不再画大图缩小，所以换字体立刻生效。
        let number_fonts = self.font_picker_row(config, lang, FontTarget::TrayNumber, cx);
        // 整个设置窗的字体：和「设置窗字号」摆在一起。
        let ui_font = self.font_picker_row(config, lang, FontTarget::Ui, cx);

        // 界面字重：三档（细 / 常规 / 粗），只影响整窗文字。
        let ui_weight = {
            let store = self.config.clone();
            let weight_options = Self::weight_options(lang);
            self.choice_row(
                "ui-font-weight",
                lang.pick("界面字重", "Interface weight"),
                lang.pick(
                    "设置窗口里文字的笔画粗细（只对指定了「界面字体」时更明显）",
                    "Stroke weight of the texts in this window",
                ),
                weight_options,
                config.ui_font_weight,
                move |value, window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| FontTarget::Ui.set_weight(config, value));
                    crate::gui::apply_theme_extras(&store.borrow().get().clone());
                    cx.refresh_windows();
                    refresh_ui(window, cx);
                },
            )
        };

        // 对比度：只拉次级文字 / 描边 / 悬停层的浓度，底色和强调色不动。
        let ui_contrast = self.number_row(
            "ui-contrast",
            lang.pick("界面对比度", "Interface contrast"),
            lang.pick(
                "拉开次级文字和描边的明暗差，100% 是主题原样",
                "Spacing between secondary text and borders; 100% is the theme as designed",
            ),
            NumberField::UiContrast,
            config,
            lang,
            cx,
        );

        // 抗锯齿方式：照 Photoshop 字符面板底部那七档。
        let antialias = {
            let store = self.config.clone();
            let options: &'static [(u32, &'static str)] = if lang.is_en() {
                &[
                    (0, "None"),
                    (1, "Sharp"),
                    (2, "Crisp"),
                    (3, "Strong"),
                    (4, "Smooth"),
                    (5, "Windows LCD"),
                    (6, "Windows"),
                ]
            } else {
                &[
                    (0, "无"),
                    (1, "锐利"),
                    (2, "犀利"),
                    (3, "浑厚"),
                    (4, "平滑"),
                    (5, "Windows LCD"),
                    (6, "Windows"),
                ]
            };
            self.choice_row(
                "tray-number-antialias",
                lang.pick("数字抗锯齿", "Digit antialiasing"),
                lang.pick(
                    "和 Photoshop 字符面板那七档一致；「无」是硬边，小尺寸下最清楚",
                    "The same seven levels as the Photoshop character panel; None is hard-edged",
                ),
                options,
                config.tray_number_antialias.index(),
                move |value, window, cx| {
                    let style = crate::config::TrayAntialias::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.tray_number_antialias = style);
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 三档位数各一套字号 / 宽度 / 高度 / 字距：一位数只有「5」的时候可以放大，
        // 三位数「100」需要更小的字号才不会挤成一团 —— 分开存正是为这个。
        let digit_one = self.digit_metrics_group(
            1,
            lang.pick("一位数（0–9）", "One digit (0–9)"),
            config,
            lang,
            cx,
        );
        let digit_two = self.digit_metrics_group(
            2,
            lang.pick("两位数（10–99）", "Two digits (10–99)"),
            config,
            lang,
            cx,
        );
        let digit_three = self.digit_metrics_group(
            3,
            lang.pick("三位数（100）", "Three digits (100)"),
            config,
            lang,
            cx,
        );

        // 数字位置微调：左右 / 上下各一格，只挪数字（底色块始终居中）。
        let digit_offset = self.digit_offset_row(config, lang, cx);

        // 底色块：可选。关着时下面三项都不出现 —— 它们只在有底的时候有意义。
        let mut background_rows: Vec<AnyElement> = Vec::new();
        {
            let store = self.config.clone();
            let on = config.tray_number_background.enabled;
            background_rows.push(self.toggle_row(
                "tray-number-bg",
                lang.pick("底色块", "Background tile"),
                lang.pick(
                    "数字压在一块圆角底色上，像自带的小徽章；数字的颜色会自动跟底色取对比",
                    "Puts the digits on a rounded tile; the ink switches to contrast with it",
                ),
                on,
                move |window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        config.tray_number_background.enabled = !config.tray_number_background.enabled
                    });
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            ));
        }
        if config.tray_number_background.enabled {
            background_rows.push(self.color_row(
                "tray-number-bg-color",
                lang.pick("底色", "Tile colour"),
                lang.pick(
                    "数字的墨色跟着底色深浅自动换；自己挑了「图标颜色」就按自己的来",
                    "The digits pick light or dark ink to match; a chosen icon colour wins",
                ),
                ColorTarget::TrayNumberBackground,
                config,
                cx,
            ));
            background_rows.push(self.number_row(
                "tray-number-bg-size",
                lang.pick("底色大小", "Tile size"),
                lang.pick(
                    "色块占图标的多大；只动色块，数字不变",
                    "How much of the icon the tile takes; the digits stay put",
                ),
                NumberField::TrayNumberBgSize,
                config,
                lang,
                cx,
            ));
            background_rows.push(self.number_row(
                "tray-number-bg-round",
                lang.pick("底色圆角", "Tile corners"),
                lang.pick(
                    "半边长度的百分比：0 是方角，100 是正圆",
                    "Percent of half the tile: 0 is square, 100 is a circle",
                ),
                NumberField::TrayNumberBgRound,
                config,
                lang,
                cx,
            ));
        }

        // 托盘图标样式：五档全部摊开，每张卡一张真图 + 标题，默认喇叭。
        let icon_style = {
            let store = self.config.clone();
            let picker = self.tray_style_picker(config, lang, move |value, window, cx| {
                let style = match value {
                    1 => TrayIconStyle::Number,
                    2 => TrayIconStyle::App,
                    3 => TrayIconStyle::Dynamic,
                    4 => TrayIconStyle::Custom,
                    _ => TrayIconStyle::Arcs,
                };
                let _ = store
                    .borrow_mut()
                    .update(|config| config.tray_icon_style = style);
                // 动态模式要顺手把音频线程提频 / 降频。
                crate::gui::sync_tray_motion(cx);
                crate::gui::refresh_tray_icon(cx);
                refresh_ui(window, cx);
            });
            div()
                .flex()
                .flex_col()
                .gap(px(9.))
                .px(px(9.))
                .py(px(8.))
                .rounded(px(theme::RADIUS_ROW))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .text_color(theme::text_primary())
                                .child(lang.pick("图标样式", "Icon style")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(lang.pick(
                                    "缩略图就是托盘上会显示的样子；选「数字」才会展开字体设置",
                                    "Each thumbnail is what the tray will show; Number reveals font options",
                                )),
                        ),
                )
                .child(picker)
                .into_any_element()
        };

        // 软件图标配色：只在选了「软件图标」时出现。
        // exe 文件本身的图标是编译时定的浅底，这一项只管托盘和窗口。
        let app_icon_tint = matches!(config.tray_icon_style, TrayIconStyle::App).then(|| {
            let store = self.config.clone();
            // 两套配色**同时**摆出来（各画一张真图），点哪个用哪个。
            // 用分段按钮时只看得到文字，看不出红底到底红成什么样。
            let options: [(AppIconStyle, &'static str); 2] = if lang.is_en() {
                [(AppIconStyle::Cream, "Cream"), (AppIconStyle::Red, "Red")]
            } else {
                [(AppIconStyle::Cream, "浅底"), (AppIconStyle::Red, "红底")]
            };
            let mut row = div().flex().items_center().gap(px(8.));
            for (candidate, label) in options {
                let selected = config.app_icon_style == candidate;
                let thumbnail: AnyElement =
                    match self.tray_preview_image(TrayIconStyle::App, candidate, config) {
                        Some(image) => img(image).w(px(16.)).h(px(16.)).into_any_element(),
                        None => icon("pencil", 15., theme::text_tertiary()).into_any_element(),
                    };
                let store = store.clone();
                row = row.child(
                    div()
                        .id(SharedString::from(format!("app-icon-{label}")))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(5.))
                        .w(px(74.))
                        .h(px(56.))
                        .rounded(px(theme::RADIUS_ROW))
                        .border_1()
                        .border_color(if selected {
                            theme::accent()
                        } else {
                            theme::border()
                        })
                        .bg(if selected {
                            theme::accent_soft()
                        } else {
                            theme::surface()
                        })
                        .cursor_pointer()
                        .active(|style| style.opacity(0.72))
                        .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                            let _ = store
                                .borrow_mut()
                                .update(|config| config.app_icon_style = candidate);
                            // 窗口 / 任务栏按钮上的图标也换：换了配色却只有托盘变，看着像没生效。
                            crate::platform::app_icon::set_style(candidate);
                            crate::windows::platform::refresh_app_icons();
                            crate::gui::refresh_tray_icon(cx);
                            refresh_ui(window, cx);
                        }))
                        .child(
                            div()
                                .h(px(16.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(thumbnail),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(if selected {
                                    theme::text_primary()
                                } else {
                                    theme::text_secondary()
                                })
                                .child(label),
                        ),
                );
            }
            div()
                .flex()
                .flex_col()
                .gap(px(7.))
                .px(px(9.))
                .py(px(8.))
                .rounded(px(theme::RADIUS_ROW))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .text_color(theme::text_primary())
                                .child(lang.pick("软件图标配色", "App icon colors")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(lang.pick(
                                    "两套都在这儿，点一张就用它；exe 文件本身的图标始终是浅底",
                                    "Both are right here — click one. The .exe icon itself stays cream",
                                )),
                        ),
                )
                .child(row)
                .into_any_element()
        });

        // 图标颜色：单色墨迹（喇叭 / 数字 / 动态图案）换个色就是换墨色。
        // 软件图标和自定义 ico 是彩色原图，染色会毁掉它 —— 选它们时这一行不出现。
        let icon_color = config.tray_icon_style.is_monochrome().then(|| {
            self.color_row(
                "tray-icon-color",
                lang.pick("图标颜色", "Icon color"),
                lang.pick(
                    "留空跟随任务栏深浅；喇叭、数字、动态三种样式都会换色",
                    "Empty follows the taskbar shade; applies to the speaker, number and motion icons",
                ),
                ColorTarget::Tray,
                config,
                cx,
            )
        });

        // 自定义图标：选「自定义图标」才出现，选完立刻换掉托盘上那张图。
        let custom_icon = matches!(config.tray_icon_style, TrayIconStyle::Custom).then(|| {
            let store = self.config.clone();
            let path = config.tray_icon_custom.trim().to_string();
            let label = if path.is_empty() {
                lang.pick("还没选文件", "No file chosen").to_string()
            } else {
                std::path::Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.clone())
            };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(9.))
                .py(px(6.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .text_color(theme::text_primary())
                                .child(lang.pick("图标文件", "Icon file")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(label),
                        ),
                )
                .child(
                    div()
                        .id("tray-icon-custom-pick")
                        .flex_none()
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(theme::RADIUS_SMALL))
                        .bg(theme::track())
                        .text_size(theme::fs(11.))
                        .text_color(theme::text_primary())
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::surface_hover()))
                        // 用 mouse_down：根节点那条「点别处」会先把别的编辑提交掉，
                        // 这里要先拦住，不然对话框刚开就被关。
                        //
                        // 对话框必须在**别的线程**上开：模态框会在调用线程里跑消息
                        // 循环，把消息灌进 gpui 的 WndProc，而这里状态还借着 ——
                        // 见 `app_pick::pick_icon_async`。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_, _: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let store = store.clone();
                                // 认主：对话框锁在设置窗前面（模态），不会被叠出第二个。
                                let owner = crate::windows::platform::hwnd_of(window)
                                    .map(|hwnd| hwnd.0 as isize)
                                    .unwrap_or(0);
                                let receiver = crate::platform::app_pick::pick_icon_async(owner);
                                cx.spawn(async move |this, cx| {
                                    let Ok(path) = receiver.recv().await else {
                                        return;
                                    };
                                    let Some(path) = path else {
                                        return;
                                    };
                                    let _ = store
                                        .borrow_mut()
                                        .update(|config| config.tray_icon_custom = path);
                                    let _ = this.update_in(cx, |_, window, cx| {
                                        crate::gui::refresh_tray_icon(cx);
                                        refresh_ui(window, cx);
                                    });
                                })
                                .detach();
                            }),
                        )
                        .child(lang.pick("选择…", "Choose…")),
                )
                .into_any_element()
        });

        // 律动灵敏度：跟律动效果是一回事 —— 效果决定「怎么动」，灵敏度决定
        // 「动多大」，所以贴在四张律动卡下面，不另起一个区块。
        let motion_gain = self.number_row(
            "tray-motion-gain",
            lang.pick("律动灵敏度", "Motion sensitivity"),
            lang.pick(
                "把峰值放大多少倍；安静的歌也能动起来就往上调",
                "How much the peak level is amplified; raise it for quiet tracks",
            ),
            NumberField::TrayMotionGain,
            config,
            lang,
            cx,
        );

        // 律动效果 + 灵敏度：只在「动态」图标下才有意义。
        // 律动四张卡紧跟着「动态」那张卡 —— 选了动态就在样式行下面直接展开，
        // 不用滚到另一个区块里去找。
        let motion_effect = matches!(config.tray_icon_style, TrayIconStyle::Dynamic).then(|| {
            let store = self.config.clone();
            let picker = self.motion_picker(config, lang, move |value, window, cx| {
                let effect = TrayMotion::from_index(value);
                let _ = store
                    .borrow_mut()
                    .update(|config| config.tray_motion = effect);
                crate::gui::sync_tray_motion(cx);
                refresh_ui(window, cx);
            });
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(picker)
                .child(motion_gain)
                .into_any_element()
        });

        // 彩色律动只在单色墨迹上画得出来：软件图标 / 自定义 ico 是彩色原图，
        // 染上去只会把原样毁掉，所以这两种样式下整行都不出现。
        let icon_color_by_level = config.tray_icon_style.is_monochrome().then(|| {
            let store = self.config.clone();
            self.toggle_row(
                "tray-icon-color-level",
                lang.pick("彩色律动", "Colour pulse"),
                lang.pick(
                    "颜色跟着响度走：安静偏蓝，越响越往红走",
                    "Hue follows the level: cool when quiet, red when loud",
                ),
                config.tray_color_by_level,
                move |window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.tray_color_by_level = !config.tray_color_by_level);
                    crate::gui::sync_tray_motion(cx);
                    crate::gui::refresh_tray_icon(cx);
                    refresh_ui(window, cx);
                },
            )
        });

        // 音量条上的发声特效：画在填充之上，满音量也看得见谁在响。
        let activity_effect = {
            let store = self.config.clone();
            let options: &'static [(u32, &'static str)] = if lang.is_en() {
                &[
                    (0, "Off"),
                    (1, "Level"),
                    (2, "Shimmer"),
                    (3, "Pulse"),
                    (4, "Gradient"),
                    (5, "Drift"),
                ]
            } else {
                &[
                    (0, "关闭"),
                    (1, "电平"),
                    (2, "流光"),
                    (3, "呼吸"),
                    (4, "渐变"),
                    (5, "浮光"),
                ]
            };
            self.choice_row(
                "activity-effect",
                lang.pick("发声特效", "Activity effect"),
                lang.pick(
                    "叠在音量条上方，满音量也能看出谁在发声",
                    "Drawn on top of the volume bar, visible even at full volume",
                ),
                options,
                config.activity_effect.index(),
                move |value, window, cx| {
                    let effect = ActivityEffect::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.activity_effect = effect);
                    refresh_ui(window, cx);
                },
            )
        };

        // 设备名字号：原来是 11/12/13/14 四档，改成数字框 —— 点数字直接手输，
        // 其他值（比如 10 或 15）也能填。
        let device_name_size = self.number_row(
            "device-name-size",
            lang.pick("设备名字号", "Device name size"),
            lang.pick(
                "括号里的型号会自动换到第二行",
                "The part in brackets wraps to a second line",
            ),
            NumberField::DeviceNameSize,
            config,
            lang,
            cx,
        );

        // 面板宽度：所有行都跟着它走；亮度面板默认也取这个宽度。
        let panel_width = self.number_row(
            "flyout-width",
            lang.pick("面板宽度", "Panel width"),
            lang.pick(
                "音量面板有多宽（像素）；亮度面板默认跟随这个宽度",
                "How wide the volume panel is, in pixels; the brightness panel matches it by default",
            ),
            NumberField::FlyoutWidth,
            config,
            lang,
            cx,
        );

        // 滑条的粗细：面板里所有音量条 / 亮度条一起变。
        let bar_thickness = self.number_row(
            "panel-bar-thickness",
            lang.pick("滑条粗细", "Bar thickness"),
            lang.pick(
                "面板里音量条与亮度条有多粗（像素）；屏幕提示条（OSD）的条高在布局编辑器里调",
                "How thick the volume and brightness bars are, in pixels. The on-screen display's bar size lives in the layout editor",
            ),
            NumberField::PanelBarThickness,
            config,
            lang,
            cx,
        );

        // 滑条的圆角：按「条高的一半」算百分比，跟 OSD 的条圆角一个口径。
        let bar_round = self.number_row(
            "panel-bar-round",
            lang.pick("滑条圆角", "Bar corner"),
            lang.pick(
                "按条高的一半算：100% = 全圆头（胶囊形），0% = 方角",
                "Measured against half the bar height: 100% is a full pill, 0% is square",
            ),
            NumberField::PanelBarRound,
            config,
            lang,
            cx,
        );

        // 排版：横排（一路一行）/ 竖排（一路一条立起来的推子）。
        let layout_options: &'static [(u32, &'static str)] = if lang.is_en() {
            &[(0, "Horizontal"), (1, "Vertical")]
        } else {
            &[(0, "横向"), (1, "竖向")]
        };
        let layout_row = {
            let store = self.config.clone();
            self.choice_row(
                "flyout-layout",
                lang.pick("面板排版", "Panel layout"),
                lang.pick(
                    "横向是一路一行；竖向是一路一条立起来的推子（像调音台），面板宽度由路数决定",
                    "Horizontal gives each app its own row; vertical gives each one an upright fader like a mixing desk, and the width follows the number of channels",
                ),
                layout_options,
                config.panel_layout.index(),
                move |value, window, cx| {
                    let layout = PanelLayout::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.panel_layout = layout);
                    crate::gui::refresh_flyout_size(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 竖向排版的面板高度：0 = 自动（按内容算），写数字推子就跟着长。
        let vertical_height = self.number_row(
            "flyout-vertical-height",
            lang.pick("竖向高度", "Vertical height"),
            lang.pick(
                "竖向排版时面板有多高（像素），多出来的都给推子；0 = 自动按内容算",
                "How tall the panel is in vertical layout, in pixels; the extra space goes to the faders. 0 = fit the content",
            ),
            NumberField::FlyoutVerticalHeight,
            config,
            lang,
            cx,
        );

        // 竖向排版下要不要写应用名：默认不写，列只有四十来像素宽。
        let vertical_names = {
            let store = self.config.clone();
            self.toggle_row(
                "flyout-vertical-names",
                lang.pick("竖向时显示应用名", "Show app names in vertical layout"),
                lang.pick(
                    "关闭时竖向只显示图标和推子；打开会在读数下面加一行小字",
                    "Off keeps only the icon and the fader; on adds a small name line under the readout",
                ),
                config.vertical_app_names,
                move |window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        config.vertical_app_names = !config.vertical_app_names
                    });
                    crate::gui::refresh_flyout_size(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        let animation = {
            let store = self.config.clone();
            self.toggle_row(
                "popup-animation",
                lang.pick("弹出动画", "Popup animation"),
                lang.pick(
                    "从任务栏后面滑出来，或原地淡入淡出",
                    "Slide out from behind the taskbar, or cross-fade in place",
                ),
                config.popup_animation,
                move |window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.popup_animation = !config.popup_animation);
                    refresh_ui(window, cx);
                },
            )
        };

        // 应用图标：从 exe / .ico 里按这一档取，也按这一档画。
        let app_icon = {
            let store = self.config.clone();
            let engine = self.engine.clone();
            self.choice_row(
                "app-icon-size",
                lang.pick("应用图标大小", "App icon size"),
                lang.pick(
                    "按这一档从图标资源里取图，也按这个尺寸显示",
                    "Extract the icon at this size and draw it at the same size",
                ),
                &[(16, "16px"), (32, "32px"), (64, "64px")],
                config.app_icon_size,
                move |value, window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.app_icon_size = value);
                    // 音频线程按新尺寸重新提取一遍图标。
                    engine.send(AudioCommand::SetIconSize(value));
                    refresh_ui(window, cx);
                },
            )
        };

        // 应用名首字母大写：进程名就是 exe 文件名，一水儿小写（chrome / cloudmusic），
        // 列在面板里像命令行。默认开着，认不出是哪个应用时可以直接关掉看原名。
        let app_name_capitalize = {
            let store = self.config.clone();
            let engine = self.engine.clone();
            self.toggle_row(
                "app-name-capitalize",
                lang.pick("应用名首字母大写", "Capitalize app names"),
                lang.pick(
                    "进程名是文件名（chrome.exe → chrome），打开后第一个字母大写",
                    "Process names come from the file name (chrome.exe → chrome); on, the first letter is upper-cased",
                ),
                config.app_name_capitalize,
                move |window, cx| {
                    let next = !store.borrow().get().app_name_capitalize;
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.app_name_capitalize = next);
                    // 音频线程按新规则重新解析名字。
                    engine.send(AudioCommand::SetNameCapitalize(next));
                    refresh_ui(window, cx);
                },
            )
        };

        // 弹出方式：照系统音量面板整块滑进来，还是原地淡入淡出。
        let animation_style = {
            let store = self.config.clone();
            self.choice_row_owned(
                "popup-anim-style",
                lang.pick("弹出方式", "Popup style"),
                lang.pick(
                    "「跟随系统」和 Windows 自己的音量面板一样整块从任务栏后面滑进来；「淡入淡出」是原地淡出淡入",
                    "\"Follow system\" slides the whole panel in from behind the taskbar, \"Fade\" just cross-fades in place",
                ),
                vec![
                    (0, lang.pick("跟随系统", "Follow system").to_string()),
                    (1, lang.pick("淡入淡出", "Fade").to_string()),
                ],
                config.popup_anim_style.index(),
                move |value, window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        config.popup_anim_style = PopupAnimStyle::from_index(value)
                    });
                    refresh_ui(window, cx);
                },
            )
        };

        // 收起动画：关掉就瞬间消失（默认开）。
        let close_animation = {
            let store = self.config.clone();
            self.toggle_row(
                "panel-close-animation",
                lang.pick("收起动画", "Close animation"),
                lang.pick(
                    "关掉的话面板一眨眼就没了",
                    "Turn off to make the panel disappear instantly",
                ),
                config.panel_close_animation,
                move |window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        config.panel_close_animation = !config.panel_close_animation
                    });
                    refresh_ui(window, cx);
                },
            )
        };

        // 弹出速度：三档通用的数字框，毫秒随便填。
        // 「跟随系统」也吃这一项 —— 缩放的是系统那条曲线的时间常数，形状不变。
        let animation_speed = self.number_row(
            "popup-animation-ms",
            lang.pick("弹出速度（毫秒）", "Popup speed (ms)"),
            lang.pick(
                "从按下到完全展开的时长，数值越小越快；「跟随系统」按同一比例缩放系统节奏",
                "Time from the hotkey to fully open; smaller is faster. With \"Follow system\" it scales the system timing",
            ),
            NumberField::PopupAnimation,
            config,
            lang,
            cx,
        );

        // 界面动效：切换设置页面（左栏分页、页内页签）时内容淡入 + 轻微上浮。
        let ui_motion = self.toggle_row(
            "toggle-ui-motion",
            lang.pick("界面动效", "Interface motion"),
            lang.pick(
                "切换设置页面时的淡入动效；关掉后新页面直接出现",
                "Fade-in when switching settings pages; off makes the new page appear right away",
            ),
            config.ui_motion,
            self.bind(|config| config.ui_motion = !config.ui_motion),
        );

        // 面板自己的字体 / 字号 / 字距 / 行高 / 字重：和设置窗那几项分开存，两个窗口互不影响。
        let panel_font = self.font_picker_row(config, lang, FontTarget::Panel, cx);
        let panel_font_size = self.number_row(
            "panel-font-size",
            lang.pick("面板字号", "Panel font size"),
            lang.pick(
                "面板里所有文字的字号（像素）；只改字号，面板宽高不动 —— 挤不下就调行高或宽度，11.5 是原始大小",
                "Font size of every text in the panel (px). Only the text grows — the panel keeps its size; raise row height or width if it does not fit. 11.5 is the original",
            ),
            NumberField::PanelFontSize,
            config,
            lang,
            cx,
        );
        let panel_letter_spacing = self.number_row(
            "panel-letter-spacing",
            lang.pick("面板字间距", "Panel letter spacing"),
            lang.pick(
                "每个字之间多留（或少留）多少像素，负数收紧；填的是实际像素，不跟字号放大",
                "Extra pixels between characters (negative tightens); absolute, does not follow the font size",
            ),
            NumberField::PanelLetterSpacing,
            config,
            lang,
            cx,
        );
        let panel_line_height = self.number_row(
            "panel-line-height",
            lang.pick("面板行高", "Panel row height"),
            lang.pick(
                "面板里每一行的高度（像素）；0 = 跟着字号自动算，填了就以它为准",
                "Height of each row in the panel (px); 0 lets it follow the font size",
            ),
            NumberField::PanelLineHeight,
            config,
            lang,
            cx,
        );
        let panel_device_height = self.number_row(
            "panel-device-height",
            lang.pick("播放设备高度", "Device block height"),
            lang.pick(
                "面板顶部「播放设备」那一块的高度（像素）；0 = 默认 92",
                "Height of the device block at the top of the panel (px); 0 = default 92",
            ),
            NumberField::DeviceRowHeight,
            config,
            lang,
            cx,
        );
        let panel_font_weight = {
            let store = self.config.clone();
            let weight_options = Self::weight_options(lang);
            self.choice_row(
                "panel-font-weight",
                lang.pick("面板字重", "Panel weight"),
                lang.pick(
                    "面板里文字的笔画粗细（只对指定了「面板字体」时更明显）",
                    "Stroke weight of the texts in the panel",
                ),
                weight_options,
                config.panel_font_weight,
                move |value, window, cx| {
                    let _ = store
                        .borrow_mut()
                        .update(|config| FontTarget::Panel.set_weight(config, value));
                    crate::gui::refresh_flyout_size(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 呼出位置：以前只有「贴任务栏」一种，现在快捷键呼出也能摆到别处。
        let anchor_row = {
            let store = self.config.clone();
            let options: &'static [(u32, &'static str)] = if lang.is_en() {
                &[(0, "Taskbar"), (1, "Screen"), (2, "Cursor"), (3, "Custom")]
            } else {
                &[(0, "任务栏"), (1, "屏幕"), (2, "光标"), (3, "自定义")]
            };
            self.choice_row(
                "panel-anchor",
                lang.pick("呼出位置", "Where it appears"),
                lang.pick(
                    "「任务栏」是原来那样贴着任务栏那头；「屏幕」按九宫格摆（中间就是屏幕中心）；「光标」以鼠标为准；「自定义」直接填百分比",
                    "Taskbar keeps the original corner spot; Screen and Cursor use a 3×3 grid (the middle cell is the screen centre); Custom takes percentages",
                ),
                options,
                config.panel_anchor.index(),
                move |value, window, cx| {
                    let anchor = crate::config::PanelAnchor::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.panel_anchor = anchor);
                    refresh_ui(window, cx);
                },
            )
        };

        // 这套位置只管快捷键那一路：托盘点开的面板本来就该从任务栏出来。
        let anchor_hotkey_only = self.toggle_row(
            "panel-anchor-hotkey-only",
            lang.pick("只对快捷键呼出生效", "Only when opened by hotkey"),
            lang.pick(
                "开着时从托盘点开仍旧贴着任务栏；关掉的话托盘点开也按这里的位置摆",
                "On: clicking the tray icon still opens it at the taskbar corner. Off: the tray uses this position too",
            ),
            config.panel_anchor_hotkey_only,
            self.bind(|config| {
                config.panel_anchor_hotkey_only = !config.panel_anchor_hotkey_only
            }),
        );

        // 九宫格：点哪格面板就摆哪（屏幕档 = 屏幕上的位置，光标档 = 相对鼠标的方向）。
        let slot_row = {
            let store = self.config.clone();
            let current = config.panel_slot;
            let mut grid = div().flex().flex_col().gap(px(3.));
            for row in 0..3u32 {
                let mut line = div().flex().gap(px(3.));
                for col in 0..3u32 {
                    let slot = crate::config::PanelSlot::from_index(row * 3 + col);
                    let on = slot == current;
                    let store = store.clone();
                    line = line.child(
                        div()
                            .id(SharedString::from(format!("panel-slot-{row}-{col}")))
                            .w(px(26.))
                            .h(px(15.))
                            .rounded(px(3.))
                            .cursor_pointer()
                            .when(on, |style| {
                                style
                                    .bg(theme::accent_soft())
                                    .border_1()
                                    .border_color(theme::accent())
                            })
                            .when(!on, |style| {
                                style
                                    .bg(theme::track())
                                    .hover(|style| style.bg(theme::surface_hover()))
                            })
                            .on_click(cx.listener(move |_this, _: &gpui::ClickEvent, window, cx| {
                                let _ = store
                                    .borrow_mut()
                                    .update(|config| config.panel_slot = slot);
                                refresh_ui(window, cx);
                            })),
                    );
                }
                grid = grid.child(line);
            }
            let label = if config.panel_anchor == crate::config::PanelAnchor::Cursor {
                lang.pick("从鼠标往哪边", "Direction from the cursor")
            } else {
                lang.pick("摆在屏幕哪块", "Where on the screen")
            };
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(9.))
                .py(px(5.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::fs(13.))
                        .text_color(theme::text_primary())
                        .child(label),
                )
                .child(grid)
                .into_any_element()
        };

        // 自定义位置：百分比按「面板还能挪多远」摊开 —— 0 是贴左/贴顶，
        // 100 是贴右/贴底，50 正好居中。不是按屏幕宽度算的（那样 50 会偏右）。
        let custom_x = self.number_row(
            "panel-x-percent",
            lang.pick("横向位置", "Horizontal"),
            lang.pick(
                "面板左右位置；0 贴左边、100 贴右边、50 居中",
                "Panel's horizontal position; 0 flush left, 100 flush right, 50 centred",
            ),
            NumberField::PanelXPercent,
            config,
            lang,
            cx,
        );
        let custom_y = self.number_row(
            "panel-y-percent",
            lang.pick("纵向位置", "Vertical"),
            lang.pick(
                "面板上下位置；0 贴顶、100 贴底、50 居中",
                "Panel's vertical position; 0 flush top, 100 flush bottom, 50 centred",
            ),
            NumberField::PanelYPercent,
            config,
            lang,
            cx,
        );

        // 面板紧跟在「界面」后面：它也是「整个面板长什么样」这一类，
        // 中间隔着一整串托盘设置的话，找宽度 / 特效要往下翻很久。
        let panel_section = self.section(lang.pick("面板", "Panel"), "monitor", {
            // 宽度 / 行高只对横排有意义，竖向高度 / 应用名只对竖排有意义 —— 只摆那几条能用的。
            let store = self.config.clone();
            let icon_mute = self.toggle_row(
                "flyout-click-app-icon-mute",
                lang.pick("点击应用图标静音", "Click app icons to mute"),
                lang.pick(
                    "横排和竖排均可左键点击应用图标，再点一次取消静音",
                    "Left-click an app icon in either layout to mute it. Click again to unmute.",
                ),
                config.click_app_icon_mute,
                move |window, cx| {
                    let _ = store.borrow_mut().update(|cfg| {
                        cfg.click_app_icon_mute = !cfg.click_app_icon_mute;
                    });
                    refresh_ui(window, cx);
                },
            );
            let mut rows = vec![layout_row, icon_mute];
            if config.panel_layout.is_vertical() {
                rows.push(vertical_height);
                rows.push(vertical_names);
            } else {
                rows.push(panel_width);
                // 行高挨着宽度：都是「这一块占多大」。竖排是一列一列摆的，没有行高这回事。
                rows.push(panel_line_height);
                // 设备块单独一格高度：想给「播放设备 + 音量条」更多空间就往上调。
                rows.push(panel_device_height);
            }
            // 条的粗细 / 圆角两种排版都有（横排是横条、竖排是立起来的推子），一律摆上。
            rows.push(bar_thickness);
            rows.push(bar_round);
            // 呼出位置：贴着任务栏 / 屏幕九宫格 / 光标九宫格 / 指定坐标。
            rows.push(anchor_row);
            if config.panel_anchor != crate::config::PanelAnchor::Taskbar {
                rows.push(anchor_hotkey_only);
            }
            if config.panel_anchor.uses_slot() {
                rows.push(slot_row);
            }
            if config.panel_anchor == crate::config::PanelAnchor::Custom {
                rows.push(custom_x);
                rows.push(custom_y);
            }
            // 字体那几项紧跟布局：改字号时宽度 / 高度会自动跟着变，摆在一起好对照。
            rows.push(panel_font);
            rows.push(panel_font_size);
            rows.push(panel_letter_spacing);
            rows.push(panel_font_weight);
            rows.push(activity_effect);
            rows.push(device_name_size);
            rows.push(app_icon);
            rows.push(app_name_capitalize);
            rows.push(animation);
            if config.popup_animation {
                rows.push(animation_style);
                rows.push(close_animation);
                // 三档都能调速度：「跟随系统」缩放的是系统曲线的时间常数。
                rows.push(animation_speed);
            }
            rows
        });

        // 页脚那一排按钮单独一张卡：放哪些、摆哪一边、谁在前谁在后。
        let footer_section = self.footer_section(config, lang, cx);

        // 三个页签三组内容：界面 / 面板 / 托盘。
        let interface_sections = vec![
            self.section(lang.pick("主题", "Theme"), "palette", palette_rows),
            self.section(
                lang.pick("界面", "Interface"),
                "settings",
                vec![
                    font_size,
                    ui_font,
                    ui_weight,
                    ui_contrast,
                    ui_opacity,
                    ui_motion,
                ],
            ),
        ];
        let panel_sections = vec![panel_section, footer_section];
        let mut tray_rows = vec![icon_style];
        if let Some(row) = app_icon_tint {
            tray_rows.push(row);
        }
        if let Some(row) = motion_effect {
            tray_rows.push(row);
        }
        if let Some(row) = custom_icon {
            tray_rows.push(row);
        }
        if let Some(color) = icon_color {
            tray_rows.push(color);
        }
        if let Some(row) = icon_color_by_level {
            tray_rows.push(row);
        }
        let mut sections = vec![self.section(
            lang.pick("托盘图标", "Tray icon"),
            "speaker",
            tray_rows,
        )];
        // 字体 / 抗锯齿 / 三档字号宽高只对「数字」图标有意义：选喇叭时整段收起来，
        // 免得摆一堆改了也看不出变化的选项。
        if matches!(config.tray_icon_style, TrayIconStyle::Number) {
            let mut rows = vec![
                number_fonts,
                antialias,
                digit_one,
                digit_two,
                digit_three,
                digit_offset,
            ];
            rows.extend(background_rows);
            sections.push(self.section(
                lang.pick("托盘数字", "Tray digits"),
                "speaker",
                rows,
            ));
        }
        // 菜单外观：跟随主题 = 自绘菜单，原生 = Windows 系统菜单。
        // 宽度那一项只对自绘有意义（原生菜单的宽度由系统按文字算），摆在一起说明清楚。
        let tray_menu_style = {
            let store = self.config.clone();
            let options = vec![
                (0_u32, lang.pick("跟随主题", "Themed").to_string()),
                (
                    1_u32,
                    lang.pick("Windows 原生", "Windows native").to_string(),
                ),
            ];
            let value = match config.tray_menu_style {
                crate::config::TrayMenuStyle::Theme => 0,
                crate::config::TrayMenuStyle::Native => 1,
            };
            self.choice_row_owned(
                "tray-menu-style",
                lang.pick("菜单外观", "Menu look"),
                lang.pick(
                    "跟随主题是自己画的菜单：底色 / 字号 / 强调色都跟界面一致",
                    "Themed draws the menu itself so it follows the app colours",
                ),
                options,
                value,
                move |picked, window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        config.tray_menu_style = if picked == 0 {
                            crate::config::TrayMenuStyle::Theme
                        } else {
                            crate::config::TrayMenuStyle::Native
                        };
                    });
                    // 换回原生要把系统菜单挂回去，换到主题要把它摘掉。
                    crate::gui::refresh_tray_menu(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 托盘右键菜单的布局：条目多，编辑器放进弹层，页面上只留一行入口。
        // 「菜单最大宽度」也搬进弹层了（在那里拖条能立刻看出排版变化）。
        sections.push(self.section(
            lang.pick("托盘右键菜单", "Tray context menu"),
            "settings",
            vec![tray_menu_style, self.tray_menu_entry_row(config, lang, cx)],
        ));

        // 悬浮提示：内容完全由用户写，每行一个模板。
        sections.push(self.section(
            lang.pick("托盘图标悬浮提示", "Tray icon tooltip"),
            "info",
            self.tooltip_rows(config, lang, snapshot, cx),
        ));

        // 这一页原本是「界面 / 面板 / 托盘」三个页签；后两组已经从外观里拆成
        // 独立大类，这里只把三组一起交出去，由三个页各取所需（见下面三个薄函数）。
        (interface_sections, panel_sections, sections)
    }

    /// 外观页：只留「界面」那一组（主题 + 界面）。面板、托盘各自是独立大类了。
    fn appearance_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.appearance_groups(config, lang, snapshot, cx).0
    }

    /// 面板页：面板怎么自动收起、长什么样、页脚放什么、列表里放什么。
    ///
    /// 「失去焦点时收起面板」和「应用列表」那两个开关原在常规页 —— 它们说的是
    /// 这块面板自己的行为，跟着面板走更顺。
    fn panel_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let (_, panel_sections, _) = self.appearance_groups(config, lang, snapshot, cx);

        let hide_focus = self.toggle_row(
            "toggle-focus",
            lang.pick("失去焦点时收起面板", "Close panel when focus is lost"),
            lang.pick(
                "点击面板以外区域时自动隐藏",
                "Hide automatically when you click outside the panel",
            ),
            config.hide_on_focus_lost,
            self.bind(|config| config.hide_on_focus_lost = !config.hide_on_focus_lost),
        );

        let system = self.toggle_row(
            "toggle-system",
            lang.pick("显示系统声音", "Show system sounds"),
            lang.pick(
                "在列表中保留 Windows 的系统提示音会话",
                "Keep the Windows system sounds session in the list",
            ),
            config.show_system_sounds,
            self.bind(|config| config.show_system_sounds = !config.show_system_sounds),
        );

        // 正在发声的应用浮到最前面：只影响面板里的排列，不动音量、不动设备。
        let sounding_first = {
            let store = self.config.clone();
            self.toggle_row(
                "toggle-sounding-first",
                lang.pick("正在播放的应用排最前", "Playing apps first"),
                lang.pick(
                    "打开面板时，正在发声的应用移至列表顶部，之后不再回落",
                    "When the panel opens, apps that are playing move to the top of the list and stay there",
                ),
                config.sounding_apps_first,
                move |window, cx| {
                    let _ = store.borrow_mut().update(|config| {
                        config.sounding_apps_first = !config.sounding_apps_first
                    });
                    // 面板要是正开着，立刻按新规则重排一次。
                    cx.refresh_windows();
                    refresh_ui(window, cx);
                },
            )
        };

        let mut out = vec![self.section(
            lang.pick("行为", "Behaviour"),
            "settings",
            vec![hide_focus],
        )];
        out.extend(panel_sections);
        out.push(self.section(
            lang.pick("应用列表", "App list"),
            "apps",
            vec![system, sounding_first],
        ));
        out
    }

    /// 托盘页：图标长什么样、右键菜单、悬浮提示。
    fn tray_page(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        self.appearance_groups(config, lang, snapshot, cx).2
    }

    /// 字体弹层里当前选中的那一行在第几行（0 = 「默认」行，1.. = 字体族）。
    ///
    /// 打开弹层时用它决定滚到哪儿：两三百个字体铺开，不滚过去等于每次都要自己找。
    fn font_index_of(config: &Config, target: FontTarget) -> usize {
        let current = target.current(config);
        if current.trim().is_empty() {
            return 0;
        }
        crate::platform::fonts::families()
            .iter()
            .position(|family| family.eq_ignore_ascii_case(&current))
            .map(|index| index + 1)
            .unwrap_or(0)
    }

    /// 当前字体在「这次列出来的行」里是第几行。
    ///
    /// 和 `font_index_of` 的区别是**按筛选后的列表算**：搜索词空着时第 0 行是
    /// 「默认（系统字体）」，一有搜索词就只列匹配的字体，那一行不存在了。
    fn font_row_of(fonts: &[String], filtering: bool, current: &str) -> Option<usize> {
        if current.trim().is_empty() {
            return (!filtering).then_some(0);
        }
        let index = fonts
            .iter()
            .position(|family| family.eq_ignore_ascii_case(current))?;
        Some(if filtering { index } else { index + 1 })
    }

    /// 第 `row` 行是哪个字体（行号口径同 `font_row_of`；空串 = 默认字体）。
    fn font_at_row(&self, row: usize) -> Option<String> {
        let filtering = !self.font_filter.trim().is_empty();
        let fonts = self.filtered_fonts();
        if filtering {
            fonts.get(row).cloned()
        } else if row == 0 {
            Some(String::new())
        } else {
            fonts.get(row - 1).cloned()
        }
    }

    /// 方向键在字体列表里挪一格，**立刻**把那个字体应用上去。
    ///
    /// 不要求先回车：挑字体全靠看效果，按一下就在旁边试出来了。挪到的行会
    /// 滚到视野中间，连按十几次也不会跑出框外（高亮 / 打勾跟着配置走）。
    fn step_font_cursor(
        &mut self,
        direction: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((target, _, _)) = self.font_menu else {
            return false;
        };
        let filtering = !self.font_filter.trim().is_empty();
        let fonts = self.filtered_fonts();
        // 空着搜索框时第一行是「默认（系统字体）」。
        let rows = fonts.len() + usize::from(!filtering);
        if rows == 0 {
            // 一个都没筛出来：吃掉按键，别让它落到底下的页面上去滚动。
            return true;
        }
        let current = target.current(&self.config.borrow().get());
        let start = self
            .font_cursor
            .or_else(|| Self::font_row_of(&fonts, filtering, &current))
            .unwrap_or(0)
            .min(rows - 1);
        let next = if direction < 0 {
            start.saturating_sub(1)
        } else {
            (start + 1).min(rows - 1)
        };
        let family = if filtering {
            fonts.get(next).cloned()
        } else if next == 0 {
            Some(String::new())
        } else {
            fonts.get(next - 1).cloned()
        };
        self.font_cursor = Some(next);
        // 交给 overlay 下一帧把这一行滚到中间（这一帧还量不到行边界）。
        self.font_pending_scroll = Some(next);
        if let Some(family) = family {
            self.apply_font(family, target, cx);
        }
        refresh_ui(window, cx);
        true
    }
    /// 搜索框筛出来的字体（不区分大小写，纯包含匹配）。
    fn filtered_fonts(&self) -> Vec<String> {
        let needle = self.font_filter.trim().to_lowercase();
        crate::platform::fonts::families()
            .into_iter()
            .filter(|family| needle.is_empty() || family.to_lowercase().contains(&needle))
            .collect()
    }

    /// 搜索词变了：列表内容整个换了，滚动位置回到顶部 ——
    /// 不重置的话会停在新列表的下半截（甚至一片空白），看着像「没结果」。
    ///
    /// 键盘游标一起清掉：行号是上一份列表的，套到新列表上会指到别的字体。
    fn reset_font_scroll(&mut self) {
        self.font_pending_scroll = None;
        self.font_cursor = None;
        self.font_scroll.set_offset(gpui::point(px(0.), px(0.)));
    }

    /// 收起字体弹层，草稿（搜索词）一起丢掉。
    fn close_font_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.font_menu = None;
        self.font_pending_scroll = None;
        self.font_cursor = None;
        self.font_filter.clear();
        self.text_marked = None;
        refresh_ui(window, cx);
    }

    /// 换一个字体（不关弹层）。方向键挑字体的路径也走这里，所以立刻生效。
    fn apply_font(&mut self, family: String, target: FontTarget, cx: &mut Context<Self>) {
        let store = self.config.clone();
        let current = target.current(&store.borrow().get());
        if current == family {
            return;
        }
        let value = family.clone();
        let _ = store
            .borrow_mut()
            .update(|config| target.set(config, value));
        match target {
            FontTarget::TrayNumber => crate::gui::refresh_tray_icon(cx),
            // 界面字体是全局的：先把新字体装进主题层，再让整窗重画。
            FontTarget::Ui => {
                let cfg = store.borrow().get().clone();
                crate::gui::apply_theme_extras(&cfg);
                cx.refresh_windows();
            }
            // 面板自己读配置、挂在自己根节点上：重排一次尺寸 + 整窗重画就换过来了。
            FontTarget::Panel => crate::gui::refresh_flyout_size(cx),
        }
    }

    /// 选中一个字体：点列表行和搜索框里回车都走这里。
    fn pick_font(
        &mut self,
        family: String,
        target: FontTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_font(family, target, cx);
        self.close_font_menu(window, cx);
    }

    /// 字体弹层搜索框的按键：打字筛、退格删、回车选第一条、Esc 收起。
    ///
    /// 弹层开着时键盘归它 —— 和页面上那些就地改名框是互斥的（同一时刻只会开一个）。
    fn handle_font_filter_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.font_menu.is_none() {
            return false;
        }
        // 输入法正在拼字：这些键都该交给输入法（提交的字走 EntityInputHandler）。
        if self.text_marked.is_some() {
            return false;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close_font_menu(window, cx);
                return true;
            }
            // ↑ / ↓：上下一行，挑到哪个就换哪个（挑字体全靠看效果，不必先回车）。
            "up" => {
                cx.stop_propagation();
                self.step_font_cursor(-1, window, cx);
                return true;
            }
            "down" => {
                cx.stop_propagation();
                self.step_font_cursor(1, window, cx);
                return true;
            }
            "enter" => {
                cx.stop_propagation();
                let target = self.font_menu.map(|(target, _, _)| target);
                if let Some(target) = target {
                    // 方向键挑过就用挑中的那个；没挑过才是列表第一条
                    // （搜索框空着时第一条是「默认（系统字体）」）。
                    let family = self.font_cursor.and_then(|row| self.font_at_row(row));
                    let family = match family {
                        Some(family) => Some(family),
                        None => {
                            let first = self.filtered_fonts().into_iter().next();
                            if self.font_filter.trim().is_empty() {
                                Some(String::new())
                            } else {
                                first
                            }
                        }
                    };
                    if let Some(family) = family {
                        self.pick_font(family, target, window, cx);
                    }
                }
                return true;
            }
            "backspace" => {
                cx.stop_propagation();
                self.push_text_undo();
                self.font_filter.pop();
                self.reset_font_scroll();
                cx.notify();
                return true;
            }
            _ => {}
        }
        if event.keystroke.key.as_str() == "v" && event.keystroke.modifiers.control {
            cx.stop_propagation();
            // 粘一整段字体名（中文名字体用输入法，英文名常常是复制来的）。
            let text = cx
                .read_from_clipboard()
                .and_then(|item| item.text().map(|text| text.to_string()));
            if let Some(text) = text {
                self.insert_rename_text(&text);
                self.reset_font_scroll();
                cx.notify();
            }
            return true;
        }
        if event.keystroke.modifiers.control || event.keystroke.modifiers.platform {
            return false;
        }
        if let Some(text) = event.keystroke.key_char.as_ref() {
            cx.stop_propagation();
            // 字体名都不长，24 个字足够筛了。
            if self.font_filter.chars().count() < 24 {
                self.font_filter.push_str(text);
            }
            self.reset_font_scroll();
            cx.notify();
            return true;
        }
        false
    }

    /// 这个字体族是不是图标字体（Segoe MDL2 Assets / Fluent Icons / Wingdings 这些）。
    ///
    /// 它们没有正常的拉丁字形，用字体本身画名字会整行变成方框 —— 这些行改成用
    /// 界面字体画名字，只留左边的「88」当预览（那排方框本身就是它的样子）。
    fn is_symbol_font(family: &str) -> bool {
        let lower = family.to_lowercase();
        [
            "mdl2",
            "fluent icons",
            "symbol",
            "webding",
            "wingding",
            "marlett",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
    }

    /// 字体行：行尾一个下拉按钮，点开才是字体列表。
    ///
    /// 系统字体族动辄两三百个，全部铺在页面里会把后面几项挤到得滚半天；
    /// 改成弹出层：固定高度、自己的滚动条，选中就收。
    fn font_picker_row(
        &self,
        config: &Config,
        lang: Lang,
        target: FontTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let family = target.current(config);
        let shown = SharedString::from(if family.trim().is_empty() {
            lang.pick("默认（系统字体）", "Default (system)")
                .to_string()
        } else {
            family.clone()
        });
        let open = matches!(self.font_menu, Some((which, _, _)) if which == target);

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(12.5))
                            .text_color(theme::text_primary())
                            .child(target.title(lang)),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .truncate()
                            .child(target.description(lang)),
                    ),
            )
            .child(
                div()
                    .id(SharedString::from(match target {
                        FontTarget::TrayNumber => "tray-font-picker",
                        FontTarget::Ui => "ui-font-picker",
                        FontTarget::Panel => "panel-font-picker",
                    }))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .flex_none()
                    .pl(px(9.))
                    .pr(px(7.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            // 根节点那条「点别处」不该把刚打开的面板又关掉。
                            cx.stop_propagation();
                            if this.font_menu.is_some() {
                                this.font_menu = None;
                                this.font_pending_scroll = None;
                                this.font_cursor = None;
                                this.font_filter.clear();
                            } else {
                                // 每次打开都是空白搜索 + 从顶部重新量一遍。
                                this.font_scroll = gpui::ScrollHandle::new();
                                this.font_filter.clear();
                                this.text_marked = None;
                                // 键盘游标从「当前用的那个字体」开始，第一次按 ↑ / ↓
                                // 才是从旁边往两边试，而不是从列表顶上重头数。
                                this.font_cursor = None;
                                // 打开就滚到当前选中的那个字体。第一帧还量不到行边界，
                                // 记个下标交给下一帧的 overlay 去滚。
                                this.font_pending_scroll = Some(Self::font_index_of(
                                    &this.config.borrow().get().clone(),
                                    target,
                                ));
                                this.font_menu = Some((
                                    target,
                                    event.position.x.as_f32(),
                                    event.position.y.as_f32(),
                                ));
                                // 键盘交给搜索框：`accepts_text_input` 那边跟着打开输入法。
                                this.focus.focus(window, cx);
                            }
                            refresh_ui(window, cx);
                        }),
                    )
                    .child(
                        div()
                            .max_w(px(150.))
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs(11.5))
                            .font_family(shown.clone())
                            .text_color(theme::text_primary())
                            .child(shown),
                    )
                    .child(icon(
                        if open { "chevron-up" } else { "chevron-down" },
                        11.0,
                        theme::text_tertiary(),
                    )),
            )
            .into_any_element()
    }

    /// 字体列表里的一行：左边用这个字体自己画两个数字当预览。
    ///
    /// `family` 为空串表示「跟随系统」—— 那一行不指定字体，预览就是系统默认的样子。
    ///
    /// `own_face` 决定这一行用不用字体自己画字。**只有列表短的时候才开**：
    /// 系统里有三百多个字体族，逐个 `font_family` 会让 DirectWrite 在第一帧里
    /// 加载三百多个字体文件 —— 实测打开弹层要卡好几秒，个别字体（如阿里巴巴
    /// 普惠体这种多 weight 的 OTF）还会在这一步把进程带崩。搜索后结果少
    /// （几十行）才值得预览，那时候打开几乎是瞬间的。
    fn font_menu_row(
        &self,
        family: &str,
        config: &Config,
        lang: Lang,
        target: FontTarget,
        own_face: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = family.eq_ignore_ascii_case(&target.current(config));
        let value = family.to_string();
        let preview = SharedString::from(family.to_string());
        let label = if family.is_empty() {
            lang.pick("默认（系统字体）", "Default (system)")
                .to_string()
        } else {
            family.to_string()
        };

        div()
            .id(SharedString::from(format!(
                "font-row-{}-{family}",
                match target {
                    FontTarget::TrayNumber => "n",
                    FontTarget::Ui => "u",
                    FontTarget::Panel => "p",
                }
            )))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |style| style.bg(theme::accent_soft()))
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.pick_font(value.clone(), target, window, cx);
            }))
            .child(
                div()
                    .w(px(30.))
                    .flex_none()
                    .text_size(theme::fs(13.))
                    .when(own_face, |row| row.font_family(preview.clone()))
                    .text_color(if selected {
                        theme::accent()
                    } else {
                        theme::text_tertiary()
                    })
                    .child("88"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs(11.5))
                    // 图标字体的名字用界面字体画，否则整行都是方框。
                    .when(own_face && !Self::is_symbol_font(family), |row| {
                        row.font_family(preview)
                    })
                    .text_color(if selected {
                        theme::accent()
                    } else {
                        theme::text_primary()
                    })
                    .child(label),
            )
            .when(selected, |style| {
                style.child(icon("check", 13.0, theme::accent()))
            })
            .into_any_element()
    }

    /// 字体弹层顶部的搜索框：左边放大镜、中间搜索词（带光标）、右边清空。
    ///
    /// 弹层开着时键盘就归它（`handle_font_filter_key`），所以输入法通道
    /// 跟着弹层一起开 —— 中文名字体（微软雅黑、思源黑体）也能打进去筛。
    fn font_search_row(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.font_filter.is_empty();
        let text = self.font_filter.clone();
        div()
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(5.))
            .px(px(6.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .child(icon("search", 11.0, theme::text_tertiary()))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(1.))
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_primary())
                    .when(empty, |row| {
                        row.child(
                            div()
                                .text_color(theme::text_tertiary())
                                .child(lang.pick("搜索字体…", "Search fonts…")),
                        )
                    })
                    .child(text)
                    .child(
                        div()
                            .w(px(1.5))
                            .h(px(11.))
                            .flex_none()
                            .bg(theme::text_primary()),
                    ),
            )
            .when(!empty, |row| {
                row.child(
                    div()
                        .id("font-search-clear")
                        .size(px(14.))
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .rounded(px(7.))
                        .cursor_pointer()
                        .hover(|style| style.bg(theme::surface_hover()))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.font_filter.clear();
                            this.reset_font_scroll();
                            cx.notify();
                        }))
                        .child(icon("close", 9.0, theme::text_tertiary())),
                )
            })
            .child(self.text_edit_canvas(cx))
            .into_any_element()
    }

    /// 数字字体弹出层：绝对定位挂在根节点上，所以不会被滚动区剪掉。
    fn font_menu_overlay(
        &mut self,
        config: &Config,
        lang: Lang,
        viewport: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (target, click_x, click_y) = self.font_menu?;
        let width = viewport.width.as_f32();
        let height = viewport.height.as_f32();

        // 按钮在行的右端：让面板右边缘贴着按钮，同时不越出窗口。
        let left =
            (click_x - FONT_MENU_WIDTH + 60.0).clamp(8.0, (width - FONT_MENU_WIDTH - 8.0).max(8.0));

        // 下面塞不下就往上翻；两边都不够高时按空间最高的那侧缩一点，
        // 绝不让它压到标题栏或超出窗口。
        let top_limit = 46.0;
        let bottom_limit = height - 16.0;
        let below = (bottom_limit - (click_y + 10.0)).max(0.0);
        let above = (click_y - 6.0 - top_limit).max(0.0);
        let menu_height = FONT_MENU_HEIGHT.min(below.max(above)).max(140.0);
        let top = if below >= menu_height {
            click_y + 10.0
        } else if above >= menu_height {
            click_y - 6.0 - menu_height
        } else {
            click_y + 10.0
        };

        // 搜索框空着时第一行是「跟随系统」；有搜索词就只列匹配的字体，
        // 那一行（不是字体）也就不该再出现。
        let query = self.font_filter.trim().to_string();
        let filtering = !query.is_empty();
        let fonts = self.filtered_fonts();

        let mut list = div()
            .id("tray-font-menu-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.font_scroll)
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()));
        // 行数少（搜索结果）才逐行用字体自己画：全量列表有三百多行，
        // 每行一个 `font_family` 等于一次性加载三百多个字体文件，打开就卡死。
        let own_face = fonts.len() <= 40;
        if !filtering {
            // 第一行永远是「跟随系统」：不然选了别的字体就回不去了。
            list = list.child(self.font_menu_row("", config, lang, target, own_face, cx));
        }
        for family in &fonts {
            list = list.child(self.font_menu_row(family, config, lang, target, own_face, cx));
        }
        if fonts.is_empty() {
            list = list.child(
                div()
                    .px(px(8.))
                    .py(px(10.))
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("没有匹配的字体", "No matching font")),
            );
        }

        // 打开时滚到当前选中的那个字体。
        //
        // 行边界是绘制时才记进 `ScrollHandle` 的：刚打开这一帧还量不到，
        // 所以先补一帧，等下一帧拿到 `bounds_for_item` 再算偏移量。
        if let Some(index) = self.font_pending_scroll {
            let row_count = fonts.len() + if filtering { 0 } else { 1 };
            if index >= row_count {
                // 下标越界（列表比上次短了）就别硬滚，直接丢掉。
                self.font_pending_scroll = None;
            } else if let Some(row) = self.font_scroll.bounds_for_item(index) {
                let view = self.font_scroll.bounds();
                let max = self.font_scroll.max_offset().y.as_f32();
                if max > 0.0 {
                    // `bounds_for_item` 是内容坐标（还没叠滚动偏移），所以直接按内容坐标算：
                    // 让这一行落在列表可视区的正中间。
                    let centered = (view.top() - row.top()).as_f32()
                        + (view.size.height - row.size.height).as_f32() / 2.0;
                    self.font_scroll
                        .set_offset(gpui::point(px(0.), px(centered.clamp(-max, 0.0))));
                    self.font_pending_scroll = None;
                    cx.notify();
                } else {
                    // 列表根本不够长（全都看得见），不用滚，也别在这里空转。
                    self.font_pending_scroll = None;
                }
            } else {
                // 还没量到：请求下一帧再看一次。
                cx.notify();
            }
        }

        Some(
            div()
                .id("tray-font-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                // 滚轮会派发给「鼠标下所有命中框」，不遮挡的话背后的页面会跟着滚。
                .occlude()
                // 点空白处收起。
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        if this.font_menu.is_some() {
                            this.close_font_menu(window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .id("tray-font-menu")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(FONT_MENU_WIDTH))
                        .h(px(menu_height))
                        // 同上：面板也要挡住，滚轮才只滚列表。
                        .occlude()
                        .rounded(px(theme::RADIUS_ROW))
                        .border_1()
                        .border_color(theme::border())
                        // 用不透明的「浮起」色：`surface` 有 3% 透光，
                        // 底下的控件会隐隐透出来，看着像重影。
                        .bg(theme::surface_elevated())
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        // 点在面板上不算「点空白处」。
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                        )
                        .child(
                            div()
                                .px(px(6.))
                                .py(px(2.))
                                .flex_none()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .child(target.title(lang)),
                        )
                        // 搜索框：两三百个字体靠翻太费劲，打几个字就筛。
                        .child(self.font_search_row(lang, cx))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_h_0()
                                .child(list)
                                // 列表的滚动条也放在内容外面。
                                .child(
                                    div()
                                        .w(px(SCROLLBAR_GUTTER))
                                        .h_full()
                                        .flex_none()
                                        .flex()
                                        .justify_center()
                                        .child(self.scrollbar_column(&self.font_scroll, 2, true)),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 色轮弹出层：饱和度方块 + 色相条 + 色号输入 + 屏幕取色。
    ///
    /// 和 OSD 编辑器里那套是同一套交互（那边是固定面板，这边跟着「+」按钮弹出来）。
    fn color_wheel_overlay(
        &self,
        lang: Lang,
        viewport: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const WHEEL_W: f32 = 216.0;
        const SV_H: f32 = 92.0;
        const HUE_H: f32 = 10.0;
        const PANEL_W: f32 = WHEEL_W + 24.0;
        const PANEL_H: f32 = 196.0;

        let wheel = self.color_wheel.as_ref()?;
        let target = wheel.target;
        let hex = wheel.picker.hex.clone();
        let edit = wheel.picker.edit.clone();
        let picking = wheel.picking;
        let click_x = wheel.x;
        let click_y = wheel.y;
        // 方块 / 色相条：走 `ui::picker`（和 OSD 编辑器同一份），这里只给尺寸和回调。
        let this = cx.entity().downgrade();
        let press = {
            let this = this.clone();
            Rc::new(move |window: &mut Window, cx: &mut App| {
                let _ = this.update(cx, |this, cx| this.focus.focus(window, cx));
            }) as Rc<dyn Fn(&mut Window, &mut App)>
        };
        let sv_press = press.clone();
        let sv_change = {
            let this = this.clone();
            Rc::new(
                move |h: f32, s: f32, v: f32, window: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |this, cx| this.apply_wheel_hsv(h, s, v, window, cx));
                },
            ) as Rc<dyn Fn(f32, f32, f32, &mut Window, &mut App)>
        };
        let hue_press = press.clone();
        let hue_change = sv_change.clone();
        let sv_box =
            crate::ui::picker::sv_box("set", &wheel.picker, WHEEL_W, SV_H, sv_press, sv_change);
        let hue_box =
            crate::ui::picker::hue_box("set", &wheel.picker, WHEEL_W, HUE_H, hue_press, hue_change);

        let width = viewport.width.as_f32();
        let height = viewport.height.as_f32();
        // 按钮在行的右端：面板右边缘贴近按钮，但不越出窗口。
        let left = (click_x - PANEL_W + 22.0).clamp(8.0, (width - PANEL_W - 8.0).max(8.0));
        // 下面放不下就往上翻；两边都不够就贴标题栏下方。
        let below = height - 16.0 - (click_y + 10.0);
        let above = click_y - 10.0 - 46.0;
        let top = if below >= PANEL_H {
            click_y + 10.0
        } else if above >= PANEL_H {
            click_y - 10.0 - PANEL_H
        } else {
            (46.0_f32).min((height - PANEL_H - 8.0).max(8.0))
        };

        // 色号框：编辑中走共用的单行输入框（光标 / 选区 / 右键菜单都有），
        // 不在编辑时就是一行只读的色号。
        let hex_box = {
            let this = this.clone();
            let press_this = this.clone();
            let press = Rc::new(
                move |col: usize, extend: bool, window: &mut Window, cx: &mut App| {
                    let _ = press_this.update(cx, |this, cx| {
                        let hex = this
                            .color_wheel
                            .as_ref()
                            .map(|wheel| wheel.picker.hex.clone())
                            .unwrap_or_default();
                        if let Some(wheel) = this.color_wheel.as_mut() {
                            if wheel.picker.edit.is_none() {
                                // 第一次点进来：整串选中（和浏览器地址栏一样）——
                                // 想换一色直接打字，想改某一位再点一下那个字。
                                let mut edit = HexEdit::new(&hex);
                                edit.select_all();
                                edit.drag = true;
                                wheel.picker.edit = Some(edit);
                            } else if let Some(edit) = wheel.picker.edit.as_mut() {
                                // 已经在编辑：点哪站哪（点第几个字由逐字命中区给）。
                                // 光标既然落到具体位置了，下一键就该插在那儿，
                                // 不能再当「整串换掉」。
                                edit.fresh = false;
                                edit.drag = true;
                                edit.move_to(col, extend);
                            }
                        }
                        this.focus.focus(window, cx);
                        refresh_ui(window, cx);
                    });
                },
            ) as Rc<dyn Fn(usize, bool, &mut Window, &mut App)>;
            let drag_this = this.clone();
            let drag = Rc::new(move |col: usize, window: &mut Window, cx: &mut App| {
                let _ = drag_this.update(cx, |this, cx| {
                    let Some(wheel) = this.color_wheel.as_mut() else {
                        return;
                    };
                    if !wheel.picker.edit.as_ref().is_some_and(|edit| edit.drag) {
                        return;
                    }
                    if let Some(edit) = wheel.picker.edit.as_mut() {
                        edit.move_to(col, true);
                    }
                    refresh_ui(window, cx);
                });
            }) as Rc<dyn Fn(usize, &mut Window, &mut App)>;
            let release_this = this.clone();
            let release = Rc::new(move |cx: &mut App| {
                let _ = release_this.update(cx, |this, _cx| {
                    if let Some(wheel) = this.color_wheel.as_mut() {
                        if let Some(edit) = wheel.picker.edit.as_mut() {
                            edit.drag = false;
                        }
                    }
                });
            }) as Rc<dyn Fn(&mut App)>;
            let menu_this = this.clone();
            let context = Rc::new(move |x: f32, y: f32, window: &mut Window, cx: &mut App| {
                let _ = menu_this.update(cx, |this, cx| {
                    if let Some(wheel) = this.color_wheel.as_mut() {
                        wheel.menu = Some((x, y));
                    }
                    refresh_ui(window, cx);
                });
            }) as Rc<dyn Fn(f32, f32, &mut Window, &mut App)>;

            div()
                .id("set-hex")
                .flex_1()
                .h(px(24.))
                .flex()
                .items_center()
                .rounded(px(4.))
                .bg(theme::track())
                .border_1()
                .border_color(if edit.is_some() {
                    theme::accent()
                } else {
                    theme::border()
                })
                .cursor_text()
                .text_size(theme::fs(11.))
                .text_color(theme::text_primary())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        // 只负责兜底：点在字以外的地方（左侧留白 / 竖条）时把编辑框
                        // 打开并全选。已经在编辑态就别动光标 —— 里面的逐字命中区
                        // 已经把光标放好了，这里再来一次全选会把它抹掉。
                        if let Some(wheel) = this.color_wheel.as_mut() {
                            if wheel.picker.edit.is_none() {
                                let hex = wheel.picker.hex.clone();
                                let mut edit = HexEdit::new(&hex);
                                edit.drag = true;
                                wheel.picker.edit = Some(edit);
                            }
                        }
                        this.focus.focus(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(match &edit {
                    Some(edit) => hex_field(
                        "set",
                        edit,
                        11.0,
                        22.,
                        HexHandlers {
                            press,
                            drag,
                            release,
                            context,
                        },
                    ),
                    None => div()
                        .flex()
                        .items_center()
                        .h(px(22.))
                        .pl(px(6.))
                        .child(hex.clone())
                        .into_any_element(),
                })
        };

        let footer = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(hex_box)
            .child(
                div()
                    .id("set-eyedrop")
                    .h(px(24.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(theme::track())
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .text_color(if picking {
                        theme::accent()
                    } else {
                        theme::text_secondary()
                    })
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.start_color_pick(window, cx);
                    }))
                    .child(lang.pick("取色", "Pick")),
            );

        // 「跟随」放在面板里而不是色块行外，行首那个半深半浅的块就是它；
        // 这里再给一个带字的入口（清空色号 + 回车也行，两个都在）。
        // 强调色回的是「跟随 Windows 的强调色」，底色回的是「跟随这一套主题」。
        let reset = div()
            .id("set-color-reset")
            .flex_none()
            .px(px(6.))
            .py(px(3.))
            .rounded(px(4.))
            .cursor_pointer()
            .text_size(theme::fs(10.5))
            .text_color(theme::text_tertiary())
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.set_custom_color(target, String::new(), window, cx);
                // 面板里的光标 / 色号也回到主题色，否则读数跟行上的「—」对不上。
                let hex = if target.is_surface() {
                    theme::surface_hex()
                } else {
                    theme::accent_hex()
                };
                if let Some(wheel) = this.color_wheel.as_mut() {
                    if parse_rgb(&hex).is_some() {
                        wheel.picker.set_hex(hex.clone());
                    }
                    wheel.picker.edit = None;
                }
                refresh_ui(window, cx);
            }))
            .child(if target.is_surface() {
                lang.pick("跟随主题", "Follow theme")
            } else {
                lang.pick("跟随系统", "Follow Windows")
            });

        // 右键菜单：剪切 / 复制 / 粘贴 / 全选。
        let mut extras: Vec<AnyElement> = Vec::new();
        if let Some((menu_x, menu_y)) = wheel.menu {
            let item = |id: &'static str,
                        label: String,
                        kind: &'static str,
                        lang: Lang| {
                let this = cx.entity().downgrade();
                div()
                    .id(id)
                    .px(px(10.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_primary())
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                        let _ = this.update(cx, |this, cx| {
                            let Some(mut edit) = this
                                .color_wheel
                                .as_ref()
                                .and_then(|wheel| wheel.picker.edit.clone())
                            else {
                                return;
                            };
                            if let Some(wheel) = this.color_wheel.as_mut() {
                                wheel.menu = None;
                            }
                            match kind {
                                "cut" => {
                                    if let Some(text) = edit.selected_text() {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                        edit.delete();
                                    }
                                }
                                "copy" => {
                                    if let Some(text) = edit.selected_text() {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                                    }
                                }
                                "paste" => {
                                    if let Some(text) = cx.read_from_clipboard().and_then(|item| {
                                        item.text().map(|text| text.to_string())
                                    }) {
                                        edit.insert(&text);
                                    }
                                }
                                _ => edit.select_all(),
                            }
                            this.store_color_edit(edit, window, cx);
                        });
                    })
                    .child(label)
                    .into_any_element()
            };
            extras.push(
                div()
                    .id("set-hex-menu")
                    .absolute()
                    // 右键给的是**窗口坐标**，而这块是弹层的孩子（定位基准是弹层
                    // 左上角），不减掉原点菜单会跑到窗口另一头去；减完再按窗口
                    // 尺寸收一下，别让菜单出界。
                    .left(px(menu_x.min(width - 130.0).max(4.0) - left))
                    .top(px(menu_y.min(height - 120.0).max(4.0) - top))
                    .w(px(120.))
                    .p(px(3.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .occlude()
                    .rounded(px(theme::RADIUS_ROW))
                    .bg(theme::opaque(theme::surface_elevated()))
                    .border_1()
                    .border_color(theme::border_strong())
                    // 菜单多半就摆在色块上面：不拦一下，点「复制」会顺手把
                    // 底下的色块拖成那个点的颜色（gpui 的鼠标事件不是独占的）。
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                    )
                    .child(item("set-hex-cut", lang.pick("剪切", "Cut").to_string(), "cut", lang))
                    .child(item(
                        "set-hex-copy",
                        lang.pick("复制", "Copy").to_string(),
                        "copy",
                        lang,
                    ))
                    .child(item(
                        "set-hex-paste",
                        lang.pick("粘贴", "Paste").to_string(),
                        "paste",
                        lang,
                    ))
                    .child(item(
                        "set-hex-all",
                        lang.pick("全选", "Select all").to_string(),
                        "all",
                        lang,
                    ))
                    .into_any_element(),
            );
        }


        Some(
            div()
                .id("set-color-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        // 色号框里还有没保存的改动时先问一句，别让改动悄悄留下或丢掉。
                        this.close_color_wheel(window, cx);
                    }),
                )
                .child(
                    div()
                        .id("set-color-wheel")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(PANEL_W))
                        .p(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .occlude()
                        .rounded(px(theme::RADIUS_ROW))
                        // 浮层要不透明：透光的话底下的色块会隐隐透上来，像重影。
                        .bg(theme::opaque(theme::surface_elevated()))
                        .border_1()
                        .border_color(theme::border_strong())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(theme::fs(11.5))
                                        .text_color(theme::text_primary())
                                        .child(target.label(lang)),
                                )
                                .child(reset),
                        )
                        .child(sv_box)
                        .child(hue_box)
                        .child(footer)
                        .child(
                            div()
                                .text_size(theme::fs(9.5))
                                .text_color(theme::text_tertiary())
                                .child(lang.pick(
                                    "拖色块选色 · 色号可直接编辑",
                                    "Drag to pick · the hex is editable",
                                )),
                        )
                        .children(extras),
                )
                .into_any_element(),
        )
    }

    /// 图标选择器里的一格：图标 + 名字，点一下就把这台设备的图标换成它。
    fn icon_picker_cell(
        &self,
        choice: &'static crate::ui::DeviceIconChoice,
        device_id: &str,
        selected: bool,
        lang: Lang,
        cell_w: f32,
        cell_h: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.config.clone();
        let id = device_id.to_string();
        div()
            .id(SharedString::from(format!("icon-pick-{}", choice.icon)))
            .w(px(cell_w))
            .h(px(cell_h))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |style| style.bg(theme::accent_soft()))
            .hover(|style| style.bg(theme::surface_hover()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                    // 弹层内部的 on_click 会被 `occlude` + 「点别处」吃掉，
                    // 和其它弹层一样挂在按下阶段。
                    cx.stop_propagation();
                    let icon = choice.icon;
                    let _ = store.borrow_mut().update(|config| {
                        config.set_device_icon(&id, icon);
                    });
                    this.icon_picker = None;
                    refresh_ui(window, cx);
                }),
            )
            .child(icon(
                choice.icon,
                20.0,
                if selected {
                    theme::accent()
                } else {
                    theme::text_secondary()
                },
            ))
            .child(
                div()
                    .text_size(theme::fs(9.5))
                    .text_color(if selected {
                        theme::accent()
                    } else {
                        theme::text_tertiary()
                    })
                    .child(lang.pick(choice.zh, choice.en)),
            )
            .into_any_element()
    }

    /// 设备图标选择器：一格一个图标（图标 + 名字），最后一行是「跟随设备类型」。
    ///
    /// 定位规则和别的弹层一样：绝对定位挂在根节点上（不被滚动区剪掉），
    /// 从点击处往下铺，下面放不下就翻到上面。
    fn icon_picker_overlay(
        &self,
        config: &Config,
        lang: Lang,
        viewport: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        const COLS: usize = 3;
        const CELL_W: f32 = 62.0;
        const CELL_H: f32 = 50.0;
        const GAP: f32 = 4.0;
        const PAD: f32 = 6.0;
        const RESET_H: f32 = 24.0;

        let (device_id, click_x, click_y) = self.icon_picker.clone()?;
        let view_w = viewport.width.as_f32();
        let view_h = viewport.height.as_f32();
        let rows = DEVICE_ICON_CHOICES.len().div_ceil(COLS);
        let panel_w = COLS as f32 * CELL_W + (COLS as f32 - 1.0) * GAP + PAD * 2.0;
        let panel_h =
            rows as f32 * CELL_H + (rows as f32 - 1.0) * GAP + PAD * 2.0 + 1.0 + 6.0 + RESET_H;

        let left = (click_x - panel_w * 0.5).clamp(8.0, (view_w - panel_w - 8.0).max(8.0));
        let top = if click_y + 10.0 + panel_h <= view_h - 12.0 {
            click_y + 10.0
        } else {
            (click_y - 10.0 - panel_h).max(46.0)
        };

        // 当前存的是哪个（空 = 跟随设备类型）。
        let current = config.device_icon(&device_id).unwrap_or("").to_string();

        let mut grid = div().flex().flex_col().gap(px(GAP));
        for row in DEVICE_ICON_CHOICES.chunks(COLS) {
            let mut line = div().flex().gap(px(GAP));
            for choice in row {
                let selected = current == choice.icon;
                line = line.child(
                    self.icon_picker_cell(choice, &device_id, selected, lang, CELL_W, CELL_H, cx),
                );
            }
            // 最后一行不满时补空位，格子不会被拉宽。
            for _ in row.len()..COLS {
                line = line.child(div().w(px(CELL_W)).h(px(CELL_H)).flex_none());
            }
            grid = grid.child(line);
        }

        // 「跟随设备类型」：清掉自定义图标，回到按 FormFactor 猜。
        let reset = {
            let store = self.config.clone();
            let id = device_id.clone();
            let active = current.is_empty();
            div()
                .id("icon-pick-auto")
                .h(px(RESET_H))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_SMALL))
                .cursor_pointer()
                .text_size(theme::fs(10.5))
                .text_color(if active {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let _ = store.borrow_mut().update(|config| {
                            config.set_device_icon(&id, "");
                        });
                        this.icon_picker = None;
                        refresh_ui(window, cx);
                    }),
                )
                .child(lang.pick("跟随设备类型", "Match device type"))
        };

        Some(
            div()
                .id("icon-picker-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                // 滚轮 / 点击都别漏给后面的页面。
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        if this.icon_picker.take().is_some() {
                            refresh_ui(window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .id("icon-picker")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(panel_w))
                        .occlude()
                        .rounded(px(theme::RADIUS_ROW))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::surface_elevated())
                        .p(px(PAD))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                        )
                        .child(grid)
                        .child(div().h(px(1.)).flex_none().bg(theme::border()))
                        .child(reset),
                )
                .into_any_element(),
        )
    }

    /// 设备下拉的弹出层：定位规则和字体下拉完全一致（绝对定位挂根节点、上下翻转、带背板）。
    fn device_menu_overlay(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        viewport: gpui::Size<gpui::Pixels>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (which, click_x, click_y) = self.picker?;
        let width = viewport.width.as_f32();
        let height = viewport.height.as_f32();

        let left = (click_x - DEVICE_MENU_WIDTH + 40.0)
            .clamp(8.0, (width - DEVICE_MENU_WIDTH - 8.0).max(8.0));
        let top_limit = 46.0;
        let bottom_limit = height - 16.0;
        let below = (bottom_limit - (click_y + 10.0)).max(0.0);
        let above = (click_y - 6.0 - top_limit).max(0.0);
        let menu_height = DEVICE_MENU_HEIGHT.min(below.max(above)).max(120.0);
        let top = if below >= menu_height {
            click_y + 10.0
        } else if above >= menu_height {
            click_y - 6.0 - menu_height
        } else {
            click_y + 10.0
        };

        let mut list = div()
            .id("device-menu-list")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap(px(2.))
            .overflow_y_scroll()
            .track_scroll(&self.picker_scroll)
            .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()));
        let hint = |text: &'static str| {
            div()
                .px(px(8.))
                .py(px(8.))
                .text_size(theme::fs(11.))
                .text_color(theme::text_tertiary())
                .child(text)
        };

        // 「添加到名单」、选设备共用一套弹出层：选项来源不同而已。
        match which {
            DevicePicker::StartupDefault | DevicePicker::BoundDevice => {
                let current_id = match which {
                    DevicePicker::StartupDefault => config.startup.default_device_id.clone(),
                    _ => config.volume_cap.device_id.clone(),
                };
                let devices: Vec<(String, String, crate::audio::DeviceKind)> = snapshot
                    .devices
                    .iter()
                    .filter(|device| device.enabled)
                    .map(|device| {
                        (
                            device.id.clone(),
                            config.device_label(&device.id, &device.name),
                            device.kind,
                        )
                    })
                    .collect();
                if devices.is_empty() {
                    list = list.child(hint(lang.pick("没有可用设备", "No devices available")));
                } else {
                    for (id, name, kind) in &devices {
                        list = list.child(self.device_menu_row(
                            id,
                            name,
                            *kind,
                            *id == current_id,
                            which,
                            cx,
                        ));
                    }
                }
            }
            DevicePicker::AddDeviceState => {
                let recorded: Vec<&str> = config
                    .startup
                    .device_list(config.startup.device_state_mode)
                    .iter()
                    .map(|state| state.id.as_str())
                    .collect();
                let devices: Vec<(String, String, crate::audio::DeviceKind, bool)> = snapshot
                    .devices
                    .iter()
                    .filter(|device| !recorded.contains(&device.id.as_str()))
                    .map(|device| {
                        (
                            device.id.clone(),
                            config.device_label(&device.id, &device.name),
                            device.kind,
                            device.enabled,
                        )
                    })
                    .collect();
                if devices.is_empty() {
                    list = list.child(hint(lang.pick(
                        "名单里已经有全部设备了",
                        "Every device is already in the list",
                    )));
                } else {
                    for (id, name, kind, enabled) in &devices {
                        list = list
                            .child(self.add_device_menu_row(id, name, *kind, *enabled, lang, cx));
                    }
                }
            }
            DevicePicker::AddAppVolume => {
                let recorded: Vec<&str> = config
                    .startup
                    .app_volumes
                    .iter()
                    .map(|app| app.key.as_str())
                    .collect();
                // 一个应用可能挂好几个会话（Chromium 系常见），按名字去重。
                let mut seen: Vec<String> = Vec::new();
                let apps: Vec<(String, String, u32)> = snapshot
                    .apps
                    .iter()
                    .filter(|app| !app.is_system)
                    .filter(|app| !recorded.contains(&app.key.as_str()))
                    .filter(|app| {
                        if seen.iter().any(|name| name == &app.name) {
                            return false;
                        }
                        seen.push(app.name.clone());
                        true
                    })
                    .map(|app| {
                        (
                            app.key.clone(),
                            app.name.clone(),
                            (app.volume * 100.0).round().clamp(0.0, 100.0) as u32,
                        )
                    })
                    .collect();
                if apps.is_empty() {
                    let no_sessions = !snapshot.apps.iter().any(|app| !app.is_system);
                    list = list.child(hint(if no_sessions {
                        lang.pick("当前没有应用会话", "No audio sessions right now")
                    } else {
                        lang.pick(
                            "没有可添加的应用（列表里已经有全部会话）",
                            "No apps left to add (all sessions are listed)",
                        )
                    }));
                } else {
                    for (key, name, percent) in &apps {
                        list = list.child(self.add_app_menu_row(key, name, *percent, cx));
                    }
                }
            }
        }

        Some(
            div()
                .id("device-menu-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                // 滚轮会派发给「鼠标下所有命中框」，不遮挡的话背后的页面会跟着滚。
                .occlude()
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        if this.picker.take().is_some() {
                            refresh_ui(window, cx);
                        }
                    }),
                )
                .child(
                    div()
                        .id("device-menu")
                        .absolute()
                        .left(px(left))
                        .top(px(top))
                        .w(px(DEVICE_MENU_WIDTH))
                        .h(px(menu_height))
                        .occlude()
                        .rounded(px(theme::RADIUS_ROW))
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::surface_elevated())
                        .p(px(4.))
                        .flex()
                        .flex_col()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
                        )
                        .child(
                            div().flex().flex_1().min_h_0().min_w_0().child(list).child(
                                div()
                                    .w(px(SCROLLBAR_GUTTER))
                                    .h_full()
                                    .flex_none()
                                    .flex()
                                    .justify_center()
                                    .child(self.scrollbar_column(&self.picker_scroll, 3, true)),
                            ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn device_menu_row(
        &self,
        id: &str,
        name: &str,
        kind: crate::audio::DeviceKind,
        selected: bool,
        which: DevicePicker,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.config.clone();
        let device_id = id.to_string();
        let device_name = name.to_string();
        let shown = name.to_string();
        let key = SharedString::from(format!("device-pick-{id}"));

        div()
            .id(key)
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .when(selected, |style| style.bg(theme::accent_soft()))
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let (id, name) = (device_id.clone(), device_name.clone());
                let _ = store.borrow_mut().update(|config| match which {
                    DevicePicker::StartupDefault => {
                        config.startup.default_device_id = id.clone();
                        config.startup.default_device_name = name.clone();
                    }
                    DevicePicker::BoundDevice => {
                        config.volume_cap.device_id = id.clone();
                        config.volume_cap.device_name = name.clone();
                    }
                    // 「添加」那两行各有各的入口，都走不到这里。
                    DevicePicker::AddDeviceState | DevicePicker::AddAppVolume => {}
                });
                if which == DevicePicker::BoundDevice {
                    crate::gui::refresh_volume_cap(cx);
                }
                // 选完就收起来，不用再点一下。
                this.picker = None;
                refresh_ui(window, cx);
            }))
            .child(icon(
                &self.device_icon(id, kind),
                14.0,
                theme::text_tertiary(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs(11.5))
                    .text_color(if selected {
                        theme::accent()
                    } else {
                        theme::text_primary()
                    })
                    .child(shown),
            )
            .when(selected, |style| {
                style.child(icon("check", 13.0, theme::accent()))
            })
            .into_any_element()
    }

    /// 下拉里「加进设备开关名单」的一行：图标 + 名字 + 它当前是开还是关。
    fn add_device_menu_row(
        &self,
        id: &str,
        name: &str,
        kind: crate::audio::DeviceKind,
        enabled: bool,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.config.clone();
        let device_id = id.to_string();
        let device_name = name.to_string();
        let shown = name.to_string();

        div()
            .id(SharedString::from(format!("add-device-{id}")))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let (id, name) = (device_id.clone(), device_name.clone());
                let _ = store.borrow_mut().update(|config| {
                    let mode = config.startup.device_state_mode;
                    let list = config.startup.device_list_mut(mode);
                    if !list.iter().any(|state| state.id == id) {
                        // 黑名单 = 加进来就是「要禁用」的，白名单 = 「要保留」的；
                        // 手动模式才按它现在真实的状态落库。
                        let enabled = match mode {
                            crate::config::DeviceStateMode::Blacklist => false,
                            crate::config::DeviceStateMode::Whitelist => true,
                            _ => enabled,
                        };
                        list.push(crate::config::StartupDeviceState { id, name, enabled });
                    }
                });
                this.picker = None;
                refresh_ui(window, cx);
            }))
            .child(icon(
                &self.device_icon(id, kind),
                14.0,
                theme::text_tertiary(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_primary())
                    .child(shown),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::fs(9.5))
                    .text_color(theme::text_tertiary())
                    .child(if enabled {
                        lang.pick("当前启用", "On now")
                    } else {
                        lang.pick("当前禁用", "Off now")
                    }),
            )
            .into_any_element()
    }

    /// 下拉里「加进应用音量名单」的一行：名字 + 它现在的音量。
    fn add_app_menu_row(
        &self,
        key: &str,
        name: &str,
        percent: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = self.config.clone();
        let app_key = key.to_string();
        let app_name = name.to_string();
        let shown = name.to_string();

        div()
            .id(SharedString::from(format!("add-app-{key}")))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                let (key, name) = (app_key.clone(), app_name.clone());
                let _ = store.borrow_mut().update(|config| {
                    if !config.startup.app_volumes.iter().any(|app| app.key == key) {
                        config
                            .startup
                            .app_volumes
                            .push(crate::config::StartupAppVolume { key, name, percent });
                    }
                });
                this.picker = None;
                refresh_ui(window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_primary())
                    .child(shown),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::fs(9.5))
                    .text_color(theme::text_tertiary())
                    .child(format!("{percent}%")),
            )
            .into_any_element()
    }

    /// 调不动的原因，做成一颗小标签：和右边的百分比读数一眼分得开。
    ///
    /// 开着 HDR 的时候 DDC/CI 读数是有的，但写下去画面被系统的色调映射吃掉，
    /// 所以两种原因都写清楚，别只丢一个「不支持」让人去猜。
    fn display_flag(&self, display: &DisplayInfo, lang: Lang) -> AnyElement {
        let text = if display.hdr {
            lang.pick("HDR 已开启，不能调", "HDR on, can't adjust")
        } else {
            lang.pick("不支持 DDC/CI，不能调", "No DDC/CI, can't adjust")
        };
        div()
            .flex_none()
            .px(px(5.))
            .py(px(1.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .text_size(theme::fs(9.5))
            .text_color(theme::text_tertiary())
            .child(text)
            .into_any_element()
    }

    /// 显示器列表里的一行：图标 + 名字（可就地改名）+ 亮度读数 + 「改名」。
    ///
    /// 交互和音频设备行是同一套：点「改名」从空白开始输入，回车或点别处落盘。
    fn display_row(
        &self,
        display: &DisplayInfo,
        index: usize,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = display.key.clone();
        let (label, aliased) = {
            let store = self.config.borrow();
            let config = store.get();
            (
                config.display_label(&key, &display.name),
                config.display_alias(&key).is_some(),
            )
        };
        let renaming = self
            .display_rename
            .as_ref()
            .is_some_and(|(other, _)| *other == key);

        let rename = {
            let key = key.clone();
            div()
                .id(SharedString::from(format!(
                    "settings-display-rename-{index}"
                )))
                .flex_none()
                .px(px(8.))
                .py(px(4.))
                .rounded(px(4.))
                .text_size(theme::fs(10.5))
                .cursor_pointer()
                .text_color(if renaming {
                    theme::accent()
                } else {
                    theme::text_tertiary()
                })
                .hover(|style| style.bg(theme::surface_hover()))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        // 已经在改名（点的是同一个「改名」）：别把刚敲的字清空重来。
                        // 换一行点的时候这里已经是 `None` 了 —— 那一下在捕获相位
                        // 就替上一行落了盘（见 `rename_text_field`）。
                        if this.display_rename.is_some() || this.rename_just_committed(&key) {
                            return;
                        }
                        // 和音频设备一样从空白开始：原来的名字留在灰色占位里。
                        this.display_rename = Some((key.clone(), String::new()));
                        this.rename_cursor = 0;
                        this.text_marked = None;
                        this.focus.focus(window, cx);
                        cx.notify();
                    }),
                )
                .child(lang.pick("改名", "Rename"))
        };

        div()
            .id(SharedString::from(format!("settings-display-{index}")))
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .rounded(px(theme::RADIUS_ROW))
            .hover(|style| style.bg(theme::surface_hover()))
            .child(icon("monitor", 14.0, theme::text_secondary()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(1.))
                    // 名字本身也点得动：一整块热区，比右边那个小字好瞄准。
                    // 已经在改名时不要再接一次（不然点字里会把刚设的编辑态顶掉）。
                    .when(!renaming, |row| {
                        let key = key.clone();
                        row.on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                // 换一行点：上一行已经在捕获相位落过盘了。
                                if this.display_rename.is_some() {
                                    return;
                                }
                                this.display_rename = Some((key.clone(), String::new()));
                                this.rename_cursor = 0;
                                this.text_marked = None;
                                this.focus.focus(window, cx);
                                cx.notify();
                            }),
                        )
                    })
                    .cursor_pointer()
                    .child(if renaming {
                        self.rename_text_field(label.clone(), cx)
                    } else {
                        div()
                            .text_size(theme::fs(12.5))
                            .text_color(theme::text_primary())
                            .truncate()
                            .child(label.clone())
                            .into_any_element()
                    })
                    // 改过名字之后把系统原名当副标题露出来（只在设置页里）。
                    .when(aliased, |row| {
                        row.child(
                            div()
                                .text_size(theme::fs(10.5))
                                .text_color(theme::text_tertiary())
                                .truncate()
                                .child(format!(
                                    "{}{}",
                                    lang.pick("原名：", "Original: "),
                                    display.name
                                )),
                        )
                    }),
            )
            .child(match display.brightness {
                Some(percent) if !display.hdr => div()
                    .flex_none()
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_secondary())
                    .child(format!("{percent}%"))
                    .into_any_element(),
                // 开着 HDR 的读数是真有的，但调了画面不变；DDC/CI 不通的连读数都没有。
                _ => self.display_flag(display, lang),
            })
            .child(rename)
            .into_any_element()
    }

    /// 显示器页：亮度调节总开关、步进、预设管理。
    ///
    /// 亮度窗口本身在音量面板旁边，这里只管「开不开」和「存了哪些预设」。
    /// 对比度之类的调节将来会挂在这一页下面（VCP 0x12 常量已经在 display 里留好）。
    fn display_page(&self, config: &Config, lang: Lang, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let store = self.config.clone();
        let enabled = config.brightness.enabled;

        // 显示器列表：名字能就地改（和音频设备同款），亮度读数顺带露一眼。
        let display_list = crate::gui::displays_snapshot(cx);
        // 一台调的都没有（全是 HDR、或者根本没接 DDC/CI）时，下面两个开关没有意义：
        // 点了也只是翻一下配置，面板不会出现 —— 直接置灰，并在说明里写清原因。
        let adjustable = display_list.iter().any(|display| display.adjustable());
        let mut display_rows: Vec<AnyElement> = Vec::new();
        if display_list.is_empty() {
            display_rows.push(
                div()
                    .px(px(9.))
                    .py(px(6.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("还没有枚举到显示器", "No displays detected yet"))
                    .into_any_element(),
            );
        }
        for (index, display) in display_list.iter().enumerate() {
            display_rows.push(self.display_row(display, index, lang, cx));
        }

        let merged = config.brightness.merged;
        let toggle = self.toggle_row_when(
            "display-brightness",
            lang.pick("启用显示器亮度面板", "Enable display brightness panel"),
            if !adjustable {
                lang.pick(
                    "没有能调的显示器：DDC/CI 不通、或者开着 HDR 的都不行",
                    "No display can be adjusted: DDC/CI is unreachable, and HDR screens can't be",
                )
            } else if merged {
                lang.pick(
                    "亮度块长在音量面板里（DDC/CI）",
                    "The brightness block lives inside the volume panel (DDC/CI)",
                )
            } else {
                lang.pick(
                    "开启后，音量面板旁边会多出一个亮度面板（DDC/CI）",
                    "Adds a brightness panel beside the volume panel (DDC/CI)",
                )
            },
            enabled,
            adjustable,
            move |window, cx| {
                let _ = store.borrow_mut().update(|config| {
                    config.brightness.enabled = !config.brightness.enabled;
                });
                // 立刻生效：面板正开着的话亮度窗口马上出现 / 消失。
                crate::gui::refresh_brightness(cx);
                refresh_ui(window, cx);
            },
        );

        // 融合：亮度块不再是旁边一扇小窗，而是长进音量面板里，排版跟着音频走。
        let merge_store = self.config.clone();
        let merge_toggle = self.toggle_row_when(
            "display-brightness-merge",
            lang.pick("与音量面板融合", "Merge with the volume panel"),
            lang.pick(
                "亮度块长在音量面板里，排版跟随音频：横排铺在上下，竖排贴在左右",
                "The brightness block lives inside the volume panel and follows its layout: a strip above or below when horizontal, a column beside it when vertical",
            ),
            merged,
            adjustable,
            move |window, cx| {
                let _ = merge_store.borrow_mut().update(|config| {
                    config.brightness.merged = !config.brightness.merged;
                });
                crate::gui::refresh_merged_brightness(cx);
                refresh_ui(window, cx);
            },
        );

        let step = self.number_row(
            "brightness-step",
            lang.pick("亮度步进", "Brightness step"),
            lang.pick(
                "每按一次 + / − 改变多少个百分点",
                "How many percent each + / − click changes",
            ),
            NumberField::BrightnessStep,
            config,
            lang,
            cx,
        );

        // 面板宽度：滑条长度直接跟着它走 —— 宽度一改，「1 像素 = 多少个百分点」也变。
        let width_row = self.number_row(
            "brightness-width",
            lang.pick("面板宽度", "Panel width"),
            lang.pick(
                "0 / 跟随 = 和音量面板一样宽；写具体像素就自己说了算",
                "0 / Match = same width as the volume panel; type a pixel value to override",
            ),
            NumberField::BrightnessWidth,
            config,
            lang,
            cx,
        );

        // 竖向高度：默认跟音频面板一样高，两个面板并排看着齐。
        let vertical_height_row = self.number_row(
            "brightness-vertical-height",
            lang.pick("竖向高度", "Vertical height"),
            lang.pick(
                "竖向排版时面板有多高（像素），多出来的都给推子；0 / 跟随 = 和音频面板一样高",
                "How tall the panel is in vertical layout, in pixels; the extra space goes to the faders. 0 / Match = same height as the volume panel",
            ),
            NumberField::BrightnessVerticalHeight,
            config,
            lang,
            cx,
        );

        // 贴在音量面板的哪一侧：上下左右四选一。
        let placement_options: &'static [(u32, &'static str)] = if lang.is_en() {
            &[(0, "Left"), (1, "Right"), (2, "Above"), (3, "Below")]
        } else {
            &[(0, "左侧"), (1, "右侧"), (2, "上方"), (3, "下方")]
        };
        let placement_row = {
            let store = self.config.clone();
            self.choice_row(
                "brightness-placement",
                lang.pick("相对音量面板", "Around the volume panel"),
                lang.pick(
                    "亮度面板贴在音量面板哪一侧；那一侧贴着屏幕边放不下时会自动翻到对面",
                    "Which side of the volume panel it sits on; if that side runs off screen it flips to the other one",
                ),
                placement_options,
                config.brightness.placement.index(),
                move |value, window, cx| {
                    let placement = BrightnessPlacement::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.brightness.placement = placement);
                    // 位置改了立刻重摆：面板可能得往里去让地方，亮度窗再跟着贴过来。
                    crate::gui::refresh_flyout_size(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 融合时的位置：横排只认上方 / 下方，竖排只认左侧 / 右侧 ——
        // 选项直接按音频面板的朝向出，另一轴那两档根本不出来。
        let audio_vertical = config.panel_layout.is_vertical();
        let merge_options: &'static [(u32, &'static str)] = if audio_vertical {
            if lang.is_en() {
                &[(2, "Left"), (3, "Right")]
            } else {
                &[(2, "左侧"), (3, "右侧")]
            }
        } else if lang.is_en() {
            &[(0, "Above"), (1, "Below")]
        } else {
            &[(0, "上方"), (1, "下方")]
        };
        let merge_side_row = {
            let store = self.config.clone();
            self.choice_row(
                "brightness-merge-side",
                lang.pick("融合位置", "Merged position"),
                lang.pick(
                    "亮度块摆在音频的上侧还是下侧；音频竖向排版时换成左侧还是右侧",
                    "Whether the brightness block sits above or below the audio; when the audio panel is vertical, left or right instead",
                ),
                merge_options,
                config.brightness.merge_side_of(audio_vertical).index(),
                move |value, window, cx| {
                    let side = BrightnessMergeSide::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.brightness.merge_side = side);
                    crate::gui::refresh_merged_brightness(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 排版：横排（一行一台显示器）/ 竖排（一台一条立起来的推子）。
        let layout_options: &'static [(u32, &'static str)] = if lang.is_en() {
            &[(0, "Horizontal"), (1, "Vertical")]
        } else {
            &[(0, "横向"), (1, "竖向")]
        };
        let layout_row = {
            let store = self.config.clone();
            self.choice_row(
                "brightness-layout",
                lang.pick("面板排版", "Panel layout"),
                lang.pick(
                    "横向是一台显示器一行；竖向是一台显示器一条立起来的推子，亮度条长度跟着面板高度走",
                    "Horizontal gives each display its own row; vertical gives each one an upright fader whose length follows the panel height",
                ),
                layout_options,
                config.brightness.panel_layout.index(),
                move |value, window, cx| {
                    let layout = PanelLayout::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.brightness.panel_layout = layout);
                    crate::gui::refresh_flyout_size(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 竖向排版时显示器名写成什么：编号 / 全名（两种都不带括号里的型号）。
        let name_options: &'static [(u32, &'static str)] = if lang.is_en() {
            &[(0, "Number"), (1, "Full name")]
        } else {
            &[(0, "编号"), (1, "全名")]
        };
        let name_row = {
            let store = self.config.clone();
            self.choice_row(
                "brightness-name-mode",
                lang.pick("显示器名", "Display name"),
                lang.pick(
                    "竖向排版时列头写什么：编号只写 1、2；全名去掉括号里的型号，放不下就横向滚动",
                    "What the column header shows in vertical layout: the number only, or the full name without the part in parentheses (scrolls when it does not fit)",
                ),
                name_options,
                config.brightness.name_mode.index(),
                move |value, window, cx| {
                    let mode = DisplayNameMode::from_index(value);
                    let _ = store
                        .borrow_mut()
                        .update(|config| config.brightness.name_mode = mode);
                    crate::gui::refresh_brightness_window(cx);
                    refresh_ui(window, cx);
                },
            )
        };

        // 悬停滚轮：和音量那三项是同一套手感，默认开。
        let scroll_toggle = self.compact_toggle_row(
            "display-scroll-wheel",
            lang.pick(
                "在亮度条上滚动滚轮调亮度",
                "Scroll on a brightness slider to change it",
            ),
            lang.pick(
                "只调整光标停着的那一台",
                "Only the display under the cursor",
            ),
            config.brightness.scroll_wheel,
            self.bind(|config| config.brightness.scroll_wheel = !config.brightness.scroll_wheel),
        );

        let scroll_step = self.number_row(
            "brightness-scroll-step",
            lang.pick("滚轮步进", "Wheel step"),
            lang.pick(
                "在亮度条上滚一格改变多少个百分点；点数字可直接填",
                "How many percent one wheel notch changes on the brightness bar; click the number to type",
            ),
            NumberField::BrightnessScrollStep,
            config,
            lang,
            cx,
        );

        let presets = config.brightness.presets.clone();
        let mut preset_rows: Vec<AnyElement> = Vec::new();
        if presets.is_empty() {
            preset_rows.push(
                div()
                    .px(px(9.))
                    .py(px(6.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "还没有预设：在亮度面板里点「保存预设」即存下当前亮度",
                        "No presets yet — press Save preset in the brightness panel to store the current level",
                    ))
                    .into_any_element(),
            );
        }
        for (index, preset) in presets.iter().enumerate() {
            let store = self.config.clone();
            preset_rows.push(
                div()
                    .id(SharedString::from(format!("brightness-preset-{index}")))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_ROW))
                    .hover(|style| style.bg(theme::surface_hover()))
                    .child(icon("sun", 12.0, theme::text_tertiary()))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .text_size(theme::fs(12.5))
                            .text_color(theme::text_primary())
                            .child(preset.name.clone()),
                    )
                    // 右键删除和亮度窗口里一致；这里再给一个显眼的 ×，鼠标不用猜。
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "brightness-preset-remove-{index}"
                            )))
                            .size(px(18.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(theme::RADIUS_SMALL))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::surface_hover()))
                            .on_click(cx.listener(move |_this, _: &ClickEvent, window, cx| {
                                let _ = store.borrow_mut().update(|config| {
                                    if index < config.brightness.presets.len() {
                                        config.brightness.presets.remove(index);
                                    }
                                });
                                crate::gui::refresh_brightness_window(cx);
                                refresh_ui(window, cx);
                            }))
                            .child(icon("close", 9.0, theme::text_tertiary())),
                    )
                    .into_any_element(),
            );
        }

        // 步进和滚轮都跟着总开关走：没开亮度时调它们没有意义。
        let mut brightness_rows = vec![toggle];
        if enabled {
            let mut rows = vec![merge_toggle];
            if merged {
                // 融合时亮度块排在音量面板里：朝向由音频面板定，宽度 / 高度也跟着音频走，
                // 只剩「贴哪一侧」还要自己选（竖排时顺带还能挑显示器名列头怎么写）。
                rows.push(merge_side_row);
                if audio_vertical {
                    rows.push(name_row);
                }
            } else {
                // 宽度只对横排有意义（竖排的宽度由显示器台数决定），
                // 显示器名只对竖排有意义 —— 各显示各的那一条，别摆一个改不动的选项在这儿。
                rows.push(layout_row);
                if config.brightness.panel_layout.is_vertical() {
                    rows.push(vertical_height_row);
                    rows.push(name_row);
                } else {
                    rows.push(width_row);
                }
                rows.push(placement_row);
            }
            // 亮度窗口里 + / − 按一下走多少：热键页的「跟随」就是跟它。
            rows.push(step);
            rows.push(scroll_toggle);
            rows.push(scroll_step);
            brightness_rows.push(self.sub_group(rows));
        }

        vec![
            self.section(
                lang.pick("显示器", "Displays"),
                "monitor",
                display_rows,
            ),
            self.section(
                lang.pick("亮度", "Brightness"),
                "sun",
                brightness_rows,
            ),
            self.section(
                lang.pick("预设", "Presets"),
                "settings",
                preset_rows,
            ),
            div()
                .px(px(9.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "亮度通过 DDC/CI 直接写给显示器；笔记本内屏或走转接头的显示器通常不支持。\n亮度面板里点数值可以手动填写，点「保存预设」把当前亮度存成预设。预设排在面板底部：左键套给光标所在的显示器，中键套给全部，拖到某台显示器的亮度条上则套给那台，右键删除（需确认）。\n在亮度条上滚动滚轮也能调：一格走多少个百分点可以自己填。",
                    "Brightness is written to the display over DDC/CI; laptop panels and adapters often do not support it.\nClick the value in the brightness panel to type a level, press Save preset to store it. Presets sit along the bottom of the panel: left-click applies one to the display under the cursor, middle-click applies it to every display, drag it onto a display's slider to apply it there, right-click to delete it (with confirmation).\nScrolling on a brightness slider works too: one notch moves a fixed step you can set yourself.",
                ))
                .into_any_element(),
        ]
    }

    // ======================= 配置页 =======================

    /// `config.json` 所在目录：副配置就在它下面的 `Configs/`。
    fn profiles_root(&self) -> PathBuf {
        std::path::Path::new(self.config_path.as_ref())
            .parent()
            .map(|dir| dir.to_path_buf())
            .unwrap_or_default()
    }

    /// 重扫 `Configs/`，把列表缓存换新。
    ///
    /// 进这一页、以及每次增删改导入之后调一次。不在渲染里读目录：那是 IO，
    /// 一帧一次纯属浪费；外面手动改文件的话，切走再切回来就能看到。
    fn reload_profiles(&self) {
        // 老版本把快照塞在 `Configs/主配置.json`，那里现在只该有用户自己的档。
        let root = self.profiles_root();
        crate::profiles::migrate_legacy_backup(&root);
        let list = crate::profiles::list(&root);
        // 「现在用的是哪一份」只认 `Configs/.active` 记下的名字。
        //
        // **不拿内容去比对**：被启用的那一份会跟着主配置一起写（镜像），内容永远
        // 跟 `config.json` 一模一样，一比就会把列表里第一份同内容的副本标成
        // 「正在使用」—— 主配置行于是变成「可以启用」，看着就像被副本夺舍了。
        let stored = crate::profiles::read_active(&root);
        let active = stored.as_deref().and_then(|name| {
            list.iter()
                .find(|profile| profile.name.eq_ignore_ascii_case(name))
                .map(|profile| profile.path.clone())
        });
        // 记着的那份已经不在目录里了（手动删掉 / 改名没跟上）：当作回到主配置。
        if active.is_none() && stored.is_some() {
            let _ = crate::profiles::write_active(&root, None);
        }
        let backup = crate::profiles::main_backup(&root);
        *self.profiles.borrow_mut() = list;
        *self.profile_active.borrow_mut() = active.clone();
        // 主配置行的「启用」= 拿快照切回上一次的主配置：只有离开主配置之后才有意义。
        *self.profile_main_backup.borrow_mut() =
            (active.is_some() && backup.exists()).then_some(backup);
        // 草稿里有没保存的改动时别动镜像：这会儿内容跟谁都对不上，
        // 一改就会让「保存」写不到正确的那份档里去。
        let dirty = self.config.borrow().is_dirty();
        if !dirty {
            self.config.borrow_mut().set_mirror(active);
        }
    }

    /// 更新拖动落点（没在拖就忽略），变了才重画。
    fn set_profile_drop(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.profile_drag.is_none() || self.profile_drop == Some(index) {
            return;
        }
        self.profile_drop = Some(index);
        cx.notify();
    }

    /// 松手：把拖着的那一份挪到落点，并把顺序记进 `Configs/.order`。
    fn finish_profile_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(from), Some(to)) = (self.profile_drag, self.profile_drop) else {
            self.profile_drag = None;
            self.profile_drop = None;
            return;
        };
        self.profile_drag = None;
        self.profile_drop = None;
        let mut list = self.profiles.borrow().clone();
        // 原位放下（放在自己身上 / 自己后面）就不动，免得白写一次顺序文件。
        if from >= list.len() || to == from || to == from + 1 {
            refresh_ui(window, cx);
            return;
        }
        let moved = list.remove(from);
        // 落点是在「第 to 行之前」：移走一行之后，它后面的下标整体前移一格。
        let target = if to > from { to - 1 } else { to };
        list.insert(target.min(list.len()), moved);
        let names: Vec<String> = list.iter().map(|profile| profile.name.clone()).collect();
        if let Err(error) = crate::profiles::write_order(&self.profiles_root(), &names) {
            log::warn!("配置档顺序写不进去：{error}");
        }
        *self.profiles.borrow_mut() = list;
        refresh_ui(window, cx);
    }

    /// 配置页底部那句临时提示（2.6 秒后自己消失）。
    fn set_profile_notice(&mut self, text: String, cx: &mut Context<Self>) {
        self.profile_notice_seq = self.profile_notice_seq.wrapping_add(1);
        let seq = self.profile_notice_seq;
        self.profile_notice = Some((text, seq));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2600))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.profile_notice.as_ref().is_some_and(|(_, id)| *id == seq) {
                    this.profile_notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 关于页那句临时提示（「群号已复制」，2.6 秒后自己消失）。
    fn set_about_notice(&mut self, text: String, cx: &mut Context<Self>) {
        let seq = self
            .about_notice
            .as_ref()
            .map(|(_, seq)| *seq)
            .unwrap_or(0)
            + 1;
        self.about_notice = Some((text, seq));
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(2600))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.about_notice.as_ref().is_some_and(|(_, id)| *id == seq) {
                    this.about_notice = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// 「多久之前」：档列表用这个代替完整日期（这里不引时间库）。
    fn profile_age(age: Option<u64>, lang: Lang) -> String {
        let Some(age) = age else {
            return String::new();
        };
        if age < 60 {
            return lang.pick("刚刚", "just now").to_string();
        }
        if age < 3600 {
            let n = age / 60;
            return if lang.is_en() {
                format!("{n} min ago")
            } else {
                format!("{n} 分钟前")
            };
        }
        if age < 86_400 {
            let n = age / 3600;
            return if lang.is_en() {
                format!("{n} h ago")
            } else {
                format!("{n} 小时前")
            };
        }
        let n = age / 86_400;
        if lang.is_en() {
            format!("{n} d ago")
        } else {
            format!("{n} 天前")
        }
    }

    /// 配置页的一个窄按钮。`primary` 是强调色那颗（「启用」），`enabled` 决定能不能点。
    fn profile_chip(
        &self,
        id: String,
        label: &str,
        primary: bool,
        enabled: bool,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let lit = primary && enabled;
        let base = div()
            .id(SharedString::from(id))
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(theme::RADIUS_SMALL))
            .text_size(theme::fs(11.))
            .bg(if lit { theme::accent() } else { theme::track() })
            .text_color(if lit {
                theme::text_primary()
            } else if enabled {
                theme::text_secondary()
            } else {
                theme::text_tertiary()
            })
            .child(label.to_string());
        if !enabled {
            return base.into_any_element();
        }
        base.cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                action(this, window, cx)
            }))
            .into_any_element()
    }

    /// 主配置那一行：可以切回去（上一次的主配置留着快照），也能生成副本 / 导出。
    fn main_profile_row(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let source = PathBuf::from(self.config_path.as_ref());
        let name = PathBuf::from(self.config_path.as_ref())
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("config.json")
            .to_string();
        // 有没有「上一次的主配置」可以切回去：启用副配置时留下的那份快照，
        // 内容跟现在一样就没意义（灰着）。
        let backup = self.profile_main_backup.borrow().clone();
        let has_backup = backup.is_some();
        // 主配置正在用时这颗按钮也是死的：它切的是「上一次的主配置」快照，
        // 而此刻并没有「上一层」可回。
        let live_is_main = self.profile_active.borrow().is_none();
        let restore_path = backup.unwrap_or_default();
        let activate = self.profile_chip(
            "profile-main-activate".into(),
            lang.pick("启用", "Use"),
            true,
            has_backup && !live_is_main,
            cx,
            move |this, window, cx| this.activate_profile(restore_path.clone(), window, cx),
        );
        let copy = self.profile_chip(
            "profile-main-copy".into(),
            lang.pick("副本", "Copy"),
            false,
            true,
            cx,
            |this, window, cx| this.begin_duplicate_profile(None, window, cx),
        );
        let export = self.profile_chip(
            "profile-main-export".into(),
            lang.pick("导出…", "Export…"),
            false,
            true,
            cx,
            move |this, window, cx| {
                this.export_profile(source.clone(), "config.json".to_string(), window, cx)
            },
        );
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(9.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_ROW))
            .bg(theme::track())
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::fs(12.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("主配置", "Main config")),
                    )
                    .child(
                        div()
                            .flex_none()
                            .truncate()
                            .text_size(theme::fs(10.))
                            .text_color(theme::text_tertiary())
                            .child(name),
                    )
                    .when(self.profile_active.borrow().is_none(), |style| {
                        style.child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(theme::RADIUS_SMALL))
                                .bg(theme::accent_soft())
                                .text_size(theme::fs(9.5))
                                .text_color(theme::accent())
                                .child(lang.pick("正在使用", "In use")),
                        )
                    }),
            )
            .child(activate)
            .child(copy)
            .child(export)
            .into_any_element()
    }

    /// 一份副配置：拖动手柄 + 铅笔 + 名字 + 多久之前 + 五个动作。
    fn profile_row(
        &self,
        index: usize,
        profile: &crate::profiles::Profile,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let path = profile.path.clone();
        let renaming = matches!(&self.profile_rename, Some((target, _)) if *target == path);
        // 有未保存的改动时不许切：切档是整份替换，那些改动会静默消失。
        let dirty = self.config.borrow().is_dirty();
        let key = path.display().to_string();

        // 改名时整格换成输入框（光标 / 拖动选区 / 点哪站哪）；平时就是一行文字，
        // 点一下进改名。
        let rename_path = path.clone();
        let name = if renaming {
            let buffer = self
                .profile_rename
                .as_ref()
                .map(|(_, buffer)| buffer.clone())
                .unwrap_or_default();
            div()
                .relative()
                .flex_1()
                .min_w(px(0.))
                .px(px(4.))
                .rounded(px(theme::RADIUS_SMALL))
                .bg(theme::track())
                .child(self.profile_name_field("rename", &buffer, "", 12., cx))
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(format!("profile-name-{key}")))
                .truncate()
                .text_size(theme::fs(12.))
                .text_color(theme::text_primary())
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.begin_profile_rename(rename_path.clone(), window, cx)
                }))
                .child(profile.name.clone())
                .into_any_element()
        };

        // 「正在使用」和主配置那行长得一模一样、位置也一样：紧挨着名字后头。
        let active = self.profile_active.borrow().as_deref() == Some(path.as_path());
        // 拖动手柄：按住它开始拖，松手重排。放在最前面 —— 拖的是「这一行」，
        // 手柄挨着行首，眼睛不用先找到名字再看左边。
        let handle = div()
            .id(SharedString::from(format!("profile-grip-{key}")))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.opacity(0.72))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.profile_drag = Some(index);
                    this.profile_drop = None;
                    cx.notify();
                }),
            )
            .child(icon("menu", 11., theme::text_tertiary()));
        // 名字前面那支铅笔就是「改名」。以前它在行尾，挤在「导出」「删除」中间，
        // 看着像又一个文件操作；摆在名字前面读起来才是「改这个名字」。
        let pencil_path = path.clone();
        let pencil = div()
            .id(SharedString::from(format!("profile-pencil-{key}")))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .size(px(16.))
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.opacity(0.72))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.begin_profile_rename(pencil_path.clone(), window, cx)
            }))
            .child(icon("pencil", 11., theme::text_tertiary()));
        let title_block = {
            let mut block = div()
                .flex_1()
                .min_w(px(0.))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(handle)
                .child(pencil)
                .child(name);
            if active {
                block = block.child(
                    div()
                        .flex_none()
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(theme::RADIUS_SMALL))
                        .bg(theme::accent_soft())
                        .text_size(theme::fs(9.5))
                        .text_color(theme::accent())
                        .child(lang.pick("正在使用", "In use")),
                );
            }
            block
        };

        let age = div()
            .flex_none()
            .text_size(theme::fs(10.))
            .text_color(theme::text_tertiary())
            .child(Self::profile_age(profile.age_secs(), lang));

        let activate_path = path.clone();
        // 正在用的这一份没什么可「启用」的：灰着，别给一颗点了等于没点的按钮。
        let activate = self.profile_chip(
            format!("profile-activate-{key}"),
            lang.pick("启用", "Use"),
            true,
            !dirty && !active,
            cx,
            move |this, window, cx| this.activate_profile(activate_path.clone(), window, cx),
        );

        let swap_path = path.clone();
        let swap = self.profile_chip(
            format!("profile-swap-{key}"),
            lang.pick("设为主配置", "Make main"),
            false,
            !dirty,
            cx,
            move |this, window, cx| this.begin_main_replace(swap_path.clone(), window, cx),
        );

        let copy_path = path.clone();
        let copy = self.profile_chip(
            format!("profile-copy-{key}"),
            lang.pick("副本", "Copy"),
            false,
            true,
            cx,
            move |this, window, cx| {
                this.begin_duplicate_profile(Some(copy_path.clone()), window, cx)
            },
        );

        let export_path = path.clone();
        let export_name = format!("{}.json", profile.name);
        let export = self.profile_chip(
            format!("profile-export-{key}"),
            lang.pick("导出…", "Export…"),
            false,
            true,
            cx,
            move |this, window, cx| {
                this.export_profile(export_path.clone(), export_name.clone(), window, cx)
            },
        );

        let delete_path = path.clone();
        let delete = self.profile_chip(
            format!("profile-delete-{key}"),
            lang.pick("删除", "Delete"),
            false,
            true,
            cx,
            move |this, window, cx| this.delete_profile(delete_path.clone(), window, cx),
        );

        let dragging = self.profile_drag == Some(index);
        let drop_above = self.profile_drop == Some(index);
        let drag_active = self.profile_drag.is_some();

        let mut row = div()
            .id(SharedString::from(format!("profile-row-{key}")))
            .relative()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(9.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_ROW))
            .when(active, |style| style.bg(theme::track()))
            .when(dragging, |style| style.bg(theme::surface_hover()))
            .child(title_block)
            .child(age)
            .child(activate)
            .child(swap)
            .child(copy)
            .child(export)
            .child(delete);

        // 落点标记：松开就会插到这一行上面。
        if drop_above {
            row = row.child(
                div()
                    .absolute()
                    .left(px(1.))
                    .right(px(1.))
                    .top(px(0.))
                    .h(px(2.))
                    .rounded(px(1.))
                    .bg(theme::accent()),
            );
        }

        // 拖动中把行切成上下两半：上半格 = 插到这一行前面，下半格 = 插到它后面。
        // 这一层盖在按钮上面是有意的 —— 拖着的时候不该还能点到「删除」。
        if drag_active {
            row = row
                .child(
                    div()
                        .id(SharedString::from(format!("profile-drop-top-{key}")))
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .top(px(0.))
                        .h(relative(0.5))
                        .on_mouse_move(cx.listener(move |this, _: &gpui::MouseMoveEvent, _, cx| {
                            this.set_profile_drop(index, cx);
                        })),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("profile-drop-bottom-{key}")))
                        .absolute()
                        .left(px(0.))
                        .right(px(0.))
                        .bottom(px(0.))
                        .h(relative(0.5))
                        .on_mouse_move(cx.listener(move |this, _: &gpui::MouseMoveEvent, _, cx| {
                            this.set_profile_drop(index + 1, cx);
                        })),
                );
        }
        row.into_any_element()
    }

    fn profiles_page(&self, lang: Lang, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let profiles = self.profiles.borrow().clone();
        let dirty = self.config.borrow().is_dirty();

        let mut rows: Vec<AnyElement> = Vec::new();
        rows.push(
            div()
                .px(px(9.))
                .py(px(2.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "主配置和下面这些是平级的一份份配置，只是一份在根目录叫 config.json、其余放在 Configs 里。点「启用」临时切过去，主配置那行能切回来；点「设为主配置」把那份换成主配置（它从 Configs 里消失），原来那份不再保留。",
                    "The main config is one of your setups — it just lives in the program folder as config.json, the rest sit in Configs. “Use” switches to one temporarily and the main config row switches back; “Make main” promotes that profile (it leaves the Configs list) and the old main config is gone.",
                ))
                .into_any_element(),
        );
        rows.push(self.main_profile_row(lang, cx));

        rows.push(
            div()
                .h(px(1.))
                .flex_none()
                .my(px(2.))
                .mx(px(6.))
                .bg(theme::border())
                .into_any_element(),
        );

        if profiles.is_empty() {
            rows.push(
                div()
                    .px(px(9.))
                    .py(px(6.))
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "还没有别的配置。点「新建」另起一套（从出厂设置开始），或者把 .json 文件拖进来。",
                        "No other profiles yet. Use New to start a fresh one from the factory defaults, or drop a .json file here.",
                    ))
                    .into_any_element(),
            );
        } else {
            for (index, profile) in profiles.iter().enumerate() {
                rows.push(self.profile_row(index, profile, lang, cx));
            }
            // 拖到最后一行下面（列表末尾）也要有落点标记。
            if self.profile_drag.is_some() && self.profile_drop == Some(profiles.len()) {
                rows.push(
                    div()
                        .mx(px(6.))
                        .h(px(2.))
                        .rounded(px(1.))
                        .bg(theme::accent())
                        .into_any_element(),
                );
            }
        }

        // 新建时就在列表底下多一行输入框：敲名字、回车。
        if let Some(buffer) = self.profile_new.as_ref() {
            let placeholder = lang.pick("配置名", "Profile name").to_string();
            rows.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(9.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_ROW))
                    .bg(theme::accent_soft())
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .px(px(4.))
                            .rounded(px(theme::RADIUS_SMALL))
                            .bg(theme::track())
                            .child(self.profile_name_field(
                                "new",
                                buffer.as_str(),
                                &placeholder,
                                12.,
                                cx,
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::fs(10.))
                            .text_color(theme::text_secondary())
                            .child(lang.pick("回车保存 · Esc 取消", "Enter to save · Esc to cancel")),
                    )
                    .into_any_element(),
            );
        }

        let new_lang = lang;
        let new_button = self.profile_chip(
            "profile-new".into(),
            lang.pick("＋ 新建", "＋ New"),
            false,
            self.profile_new.is_none(),
            cx,
            move |this, window, cx| this.begin_profile_new(new_lang, window, cx),
        );
        let import = self.profile_chip(
            "profile-import".into(),
            lang.pick("导入…", "Import…"),
            false,
            true,
            cx,
            |this, window, cx| this.import_dialog(window, cx),
        );
        let mut actions = div().flex().items_center().gap(px(8.)).px(px(9.)).pt(px(2.)).child(new_button);
        actions = actions.child(import);
        if dirty {
            actions = actions.child(
                div()
                    .flex_1()
                    .text_size(theme::fs(10.))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "有未保存的更改：先应用或保存，才能切换配置",
                        "Unsaved changes: apply or save before switching the main config",
                    )),
            );
        }
        rows.push(actions.into_any_element());

        let card = self.section(lang.pick("配置档", "Profiles"), "wrench", rows);
        // 拖拽整页都能接：系统把文件拖进来时只有「拖到窗口里」这一个事件，
        // 挂在卡片上更准，挂整页则不会因为正好落在说明文字上就丢掉。
        vec![
            div()
                .flex()
                .flex_col()
                .flex_none()
                .on_drop::<gpui::ExternalPaths>(cx.listener(
                    |this, paths: &gpui::ExternalPaths, window, cx| {
                        let files: Vec<PathBuf> = paths.paths().to_vec();
                        this.import_files(files, window, cx);
                    },
                ))
                // 松手落点：在行外面松开（比如列表底下的空白处）也要收尾，
                // 不然拖到一半松手会一直停在「拖动中」。
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseUpEvent, window, cx| {
                        this.finish_profile_drag(window, cx);
                    }),
                )
                .child(card)
                .into_any_element(),
        ]
    }

    /// 点「新建」：列表底下多一行输入框，默认名已经填好。
    fn begin_profile_new(&mut self, lang: Lang, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_rename = None;
        self.profile_pending_delete = None;
        self.profile_copy = None;
        let stem = lang.pick("配置", "Config");
        let taken: Vec<String> = self
            .profiles
            .borrow()
            .iter()
            .map(|profile| profile.name.to_lowercase())
            .collect();
        let mut candidate = stem.to_string();
        let mut n = 2;
        while taken.contains(&candidate.to_lowercase()) {
            candidate = format!("{stem} {n}");
            n += 1;
        }
        self.profile_new = Some(candidate);
        self.text_marked = None;
        // 默认名整段选中：直接打字就替掉，不用先按一堆退格。
        self.profile_caret = self.profile_new.as_deref().map(utf16_len).unwrap_or(0);
        self.profile_anchor = Some(0);
        self.profile_caret_drag = false;
        // 同上：先拿焦点，输入法才会挂到这一格。
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 点名字开始改名（缓冲从当前名字开始，省得重打）。
    fn begin_profile_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .profiles
            .borrow()
            .iter()
            .find(|profile| profile.path == path)
            .cloned()
        else {
            return;
        };
        self.profile_new = None;
        self.profile_pending_delete = None;
        self.profile_copy = None;
        self.profile_rename = Some((path, profile.name));
        self.text_marked = None;
        // 改名从末尾接着打（和以前一样），不整段选中。
        self.profile_caret = self
            .profile_rename
            .as_ref()
            .map(|(_, text)| utf16_len(text))
            .unwrap_or(0);
        self.profile_anchor = None;
        self.profile_caret_drag = false;
        // 拿到焦点：输入法通道（`window.handle_input`）只对着焦点的输入框注册。
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    fn commit_profile_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.profile_new.is_some() {
            self.commit_profile_new(window, cx);
        } else if self.profile_copy.is_some() {
            self.confirm_duplicate_profile(window, cx);
        } else {
            self.commit_profile_rename(window, cx);
        }
    }

    fn commit_profile_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(buffer) = self.profile_new.take() else {
            return;
        };
        let lang = self.config.borrow().get().language;
        let name = crate::profiles::clean_name(&buffer);
        if name.is_empty() {
            // 空名字不收，留着他接着打。
            self.profile_new = Some(buffer);
            self.set_profile_notice(
                lang.pick("名字不能为空", "Name cannot be empty").to_string(),
                cx,
            );
            return;
        }
        self.profile_pending_delete = None;
        // 新建的一档从**出厂默认**开始，不是当前配置的复印件：
        // 存一份跟现在一模一样的档，再「设为主配置」等于什么都没发生。
        let config = crate::config::Config::default();
        match crate::profiles::create(&self.profiles_root(), &name, &config) {
            Ok(path) => {
                self.reload_profiles();
                let saved = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&name)
                    .to_string();
                let text = if lang.is_en() {
                    format!("Created {saved} (factory defaults)")
                } else {
                    format!("已新建 {saved}（出厂设置）")
                };
                self.set_profile_notice(text, cx);
            }
            Err(error) => self.set_profile_notice(error.to_string(), cx),
        }
        refresh_ui(window, cx);
    }

    /// 名字敲完跟原来一样吗（清洗之后比）。
    ///
    /// 一样就当没改过：不写盘、不刷列表、也不弹「已改名」——点进名字看一眼
    /// 再点出来是最常见的操作，每次都给一句提示反而吵。
    fn profile_name_unchanged(current: &str, buffer: &str) -> bool {
        crate::profiles::clean_name(buffer) == current
    }

    /// 真去改名（文件 + 列表），把要提示的那句话交回给调用方。
    ///
    /// 单独拆出来是因为「窗口失焦」那条回调只有 `App`、拿不到 `Context`，
    /// 发不出提示 —— 但名字照样得存下来。
    fn rename_profile_file(&mut self, window: &mut Window, cx: &mut App) -> Option<String> {
        let (path, buffer) = self.profile_rename.take()?;
        let lang = self.config.borrow().get().language;
        // 名字原样没动：当作什么都没发生，不写盘、不刷列表、也不弹「已改名」。
        // 点进名字看一眼再点出来是最常见的操作，每次都给一句提示反而吵。
        let current = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        if Self::profile_name_unchanged(current, &buffer) {
            refresh_ui(window, cx);
            return None;
        }
        let text = match crate::profiles::rename(&path, &buffer) {
            Ok(moved) => {
                // 改的是「正在用」的那一份：`.active` 得跟着换成新名字，不然
                // 下次刷新列表就按旧名字找不到它（会当成回了主配置），镜像也
                // 还挂着旧路径 —— 再保存一次等于凭空又写出一份旧档。
                if self.profile_active.borrow().as_deref() == Some(path.as_path()) {
                    let root = self.profiles_root();
                    if let Some(stem) = moved.file_stem().and_then(|name| name.to_str()) {
                        let _ = crate::profiles::write_active(&root, Some(stem));
                    }
                }
                self.reload_profiles();
                lang.pick("已改名", "Renamed").to_string()
            }
            Err(error) if error == "empty name" => {
                // 空名字不收：留着他接着打。
                self.profile_rename = Some((path, buffer));
                lang.pick("名字不能为空", "Name cannot be empty").to_string()
            }
            Err(error) if error == "exists" => {
                lang.pick("已经有同名的配置了", "A profile with that name exists").to_string()
            }
            Err(error) => error,
        };
        refresh_ui(window, cx);
        Some(text)
    }

    fn commit_profile_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.rename_profile_file(window, cx) {
            self.set_profile_notice(text, cx);
        }
    }

    /// 「启用」：把这一档整份装进主配置，立刻生效。
    ///
    /// 这一份文件本身不动 —— 想「拿它换掉主配置、把旧的存回来」用「设为主配置」。
    fn activate_profile(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let lang = self.config.borrow().get().language;
        if self.config.borrow().is_dirty() {
            self.set_profile_notice(
                lang.pick(
                    "先应用或保存当前更改，再启用别的配置",
                    "Apply or save your changes before switching",
                )
                .to_string(),
                cx,
            );
            return;
        }
        let source = match crate::profiles::read(&path) {
            Ok(source) => source,
            Err(error) => {
                let text = if lang.is_en() {
                    format!("Cannot read this profile: {error}")
                } else {
                    format!("这份配置读不进来：{error}")
                };
                self.set_profile_notice(text, cx);
                return;
            }
        };
        let before = self.config.borrow().get().clone();
        let root = self.profiles_root();
        let backup_path = crate::profiles::main_backup(&root);
        // `path` 就是快照 = 主配置行的「启用」：这是「切回上一次的主配置」，不是切档。
        let back_to_main = path == backup_path;
        // 启用是「整份盖掉主配置」，盖上就没了 —— 所以**从主配置切走之前**先留一份快照。
        //
        // 只在当前确实还在主配置上时才写：从一份副配置切到另一份时，快照里得一直是
        // 真正的主配置，不能拿上一份副配置把它顶掉 —— 否则主配置行的「启用」切回去
        // 的是另一份副配置，看着就像又一次被夺舍。
        let live_on_main = self.profile_active.borrow().is_none();
        let kept = if back_to_main || !live_on_main {
            None
        } else {
            crate::profiles::write(&backup_path, &before)
                .ok()
                .map(|()| {
                    backup_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("")
                        .to_string()
                })
        };
        // 装之前先摘掉镜像：`install` 会立刻落盘，镜像还挂着旧的那份的话，
        // 就会把新内容写进旧的档文件里（切 A→B 时把 A 冲掉）。
        self.config.borrow_mut().set_mirror(None);
        let installed = self
            .config
            .borrow_mut()
            .install(&source, &UNTOUCHED_FIELDS);
        if let Err(error) = installed {
            self.set_profile_notice(error.to_string(), cx);
            return;
        }
        // 显式记下「现在用的是哪一份」：之后每次落盘写回它，界面也照这个显示。
        // 切回主配置就把记录删掉 —— 别再拿内容去猜了。
        if back_to_main {
            let _ = crate::profiles::write_active(&root, None);
        } else if let Some(stem) = path.file_stem().and_then(|name| name.to_str()) {
            let _ = crate::profiles::write_active(&root, Some(stem));
        }
        // 这套现在属于那份档（切回主配置除外）：之后每次落盘两边一起写。
        self.config
            .borrow_mut()
            .set_mirror((!back_to_main).then(|| path.clone()));
        let after = self.config.borrow().get().clone();
        // 切过去的档可能换了自启方式：只在那三项真变过时才动系统登记。
        let autostart_changed = Self::fields_differ(
            &before,
            &after,
            Some(&["launch_at_login", "launch_method", "run_as_admin"]),
        );
        self.profile_rename = None;
        self.profile_new = None;
        self.profile_pending_delete = None;
        self.profile_swap = None;
        self.profile_copy = None;
        self.close_transient_popups();
        self.apply_everything(&after, None, autostart_changed, window, cx);
        self.reload_profiles();
        let lang = after.language;
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        // 切回主配置时说人话：那颗按钮读的就是快照，提示里不该露出「主配置.json」。
        let text = if path == backup_path {
            lang.pick("已切回主配置", "Switched back to the main config")
                .to_string()
        } else {
            match (&kept, lang.is_en()) {
                (Some(file), true) => {
                    format!("Switched to {name}; the previous setup is kept in {file}")
                }
                (Some(file), false) => format!("已切换到 {name}，原来那套存进了 {file}"),
                (None, true) => format!("Switched to {name}"),
                (None, false) => format!("已切换到 {name}"),
            }
        };
        self.set_profile_notice(text, cx);
        refresh_ui(window, cx);
    }

    /// 「设为主配置」：先弹一句确认。
    ///
    /// 这一步是**直接覆盖**主配置 —— 原来那套不再单独保留，所以不给「点一下就换」。
    fn begin_main_replace(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.config.borrow().get().language;
        if self.config.borrow().is_dirty() {
            self.set_profile_notice(
                lang.pick(
                    "先应用或保存当前更改，再设为主配置",
                    "Apply or save your changes before switching",
                )
                .to_string(),
                cx,
            );
            return;
        }
        self.profile_rename = None;
        self.profile_new = None;
        self.profile_pending_delete = None;
        self.profile_swap = Some(path);
        refresh_ui(window, cx);
    }

    /// 真覆盖：这一份整份装进主配置，原来那套不再单独保留（所以上面要问一句）。
    fn replace_main_with(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile_swap = None;
        let lang = self.config.borrow().get().language;
        let source = match crate::profiles::read(&path) {
            Ok(source) => source,
            Err(error) => {
                let text = if lang.is_en() {
                    format!("Cannot read this profile: {error}")
                } else {
                    format!("这份配置读不进来：{error}")
                };
                self.set_profile_notice(text, cx);
                return;
            }
        };
        let before = self.config.borrow().get().clone();
        self.config.borrow_mut().set_mirror(None);
        let installed = self
            .config
            .borrow_mut()
            .install(&source, &UNTOUCHED_FIELDS);
        if let Err(error) = installed {
            self.set_profile_notice(error.to_string(), cx);
            return;
        }
        // 这一份「变成」了主配置，就不再是副配置：文件从 Configs/ 里移走，
        // 列表里那行随之消失（内容已经整份在 config.json 里，没有另存的必要）。
        // 原来的主配置不保留，连上一次留下的那份快照也一起清掉 —— 别留一份
        // 用户以为已经没了的配置，让主配置行的「启用」还能切回去。
        let root = self.profiles_root();
        let backup_path = crate::profiles::main_backup(&root);
        let removed = crate::profiles::remove(&path);
        if backup_path != path {
            let _ = crate::profiles::remove(&backup_path);
        }
        // 这一份「变成」了主配置：现在用的就是主配置本身，记录一并清掉。
        let _ = crate::profiles::write_active(&root, None);
        let after = self.config.borrow().get().clone();
        // 换过去的档可能换了自启方式：只在那三项真变过时才动系统登记。
        let autostart_changed = Self::fields_differ(
            &before,
            &after,
            Some(&["launch_at_login", "launch_method", "run_as_admin"]),
        );
        self.close_transient_popups();
        self.apply_everything(&after, None, autostart_changed, window, cx);
        self.reload_profiles();
        let lang = after.language;
        let stem = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        let text = match (removed, lang.is_en()) {
            (Ok(()), true) => format!("{stem} is now the main config"),
            (Ok(()), false) => format!("{stem} 已设为主配置"),
            (Err(error), true) => format!(
                "{stem} is now the main config, but {stem}.json was not removed: {error}"
            ),
            (Err(error), false) => format!(
                "{stem} 已设为主配置，但 {stem}.json 没删掉：{error}"
            ),
        };
        self.set_profile_notice(text, cx);
        refresh_ui(window, cx);
    }

    /// 副本的默认名字：`X (1)`、`X (2)`…（挑第一个没被占用的编号）。
    ///
    /// 不叫「X 副本 / X copy」：编号一眼能看出是第几次复制，也不受界面语言影响，
    /// 中英文切来切去文件名不会跟着变。
    fn duplicate_name(from: Option<&Path>, taken: &[String], lang: Lang) -> String {
        let base = match from {
            Some(path) => path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string(),
            None => lang.pick("主配置", "Main config").to_string(),
        };
        let mut n = 1;
        loop {
            let candidate = format!("{base} ({n})");
            if !taken.iter().any(|name| name.eq_ignore_ascii_case(&candidate)) {
                return candidate;
            }
            n += 1;
        }
    }

    /// 现在 `Configs/` 里已有的名字（算副本编号用）。
    fn profile_names(&self) -> Vec<String> {
        self.profiles
            .borrow()
            .iter()
            .map(|profile| profile.name.clone())
            .collect()
    }

    /// 「副本」：先弹框 —— 里面直接就能改名，确认了才真的复制。
    ///
    /// 复制会在 `Configs/` 里多出一个文件，是可以撤销前先看清楚的动作；
    /// 顺手在框里改名，也比「复制完再去点铅笔改一次」少一步。
    fn begin_duplicate_profile(
        &mut self,
        from: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile_rename = None;
        self.profile_new = None;
        self.profile_pending_delete = None;
        self.profile_swap = None;
        // 缓冲留空：打开就能直接打字命名，框里用灰字写着默认名（「X (1)」）。
        // 预填默认名的话这里没有「全选」，用户得先退格删一遍才能改名。
        self.profile_copy = Some((from, String::new()));
        self.text_marked = None;
        self.profile_caret = 0;
        self.profile_anchor = None;
        self.profile_caret_drag = false;
        // 弹窗里的输入框和新建那一行一样要拿焦点：输入法通道只对着焦点的输入区注册。
        self.focus.focus(window, cx);
        refresh_ui(window, cx);
    }

    /// 弹窗确认：把来源整份写成新的一档（名字用弹窗里敲的那个）。
    fn confirm_duplicate_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((from, buffer)) = self.profile_copy.take() else {
            return;
        };
        let lang = self.config.borrow().get().language;
        let source = match from.as_deref() {
            Some(path) => match crate::profiles::read(path) {
                Ok(config) => config,
                Err(error) => {
                    let text = if lang.is_en() {
                        format!("Cannot read this profile: {error}")
                    } else {
                        format!("这份配置读不进来：{error}")
                    };
                    self.set_profile_notice(text, cx);
                    refresh_ui(window, cx);
                    return;
                }
            },
            // `None` = 当前主配置：用内存里这份，含还没落盘的草稿。
            None => self.config.borrow().get().clone(),
        };
        // 名字清空就用默认的「X (n)」：复制本身不该被一个空输入框拦住。
        let mut name = crate::profiles::clean_name(&buffer);
        if name.is_empty() {
            name = Self::duplicate_name(from.as_deref(), &self.profile_names(), lang);
        }
        match crate::profiles::create(&self.profiles_root(), &name, &source) {
            Ok(path) => {
                self.reload_profiles();
                let saved = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&name)
                    .to_string();
                let text = if lang.is_en() {
                    format!("Copied to {saved}")
                } else {
                    format!("已生成副本 {saved}")
                };
                self.set_profile_notice(text, cx);
            }
            Err(error) => self.set_profile_notice(error.to_string(), cx),
        }
        refresh_ui(window, cx);
    }

    /// 删除：先弹框问一句（文件删了找不回来），确认了再动。
    ///
    /// 以前是「原地变成『再点一次确认』」，那颗按钮把整行撑开、还把别处的按钮
    /// 挤走，而且没有退路 —— 现在跟「设为主配置」用同一个确认框。
    fn delete_profile(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_rename = None;
        self.profile_new = None;
        self.profile_swap = None;
        self.profile_copy = None;
        self.profile_pending_delete = Some(path);
        refresh_ui(window, cx);
    }

    /// 确认删除：真把文件删掉。
    fn confirm_delete_profile(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.profile_pending_delete = None;
        let lang = self.config.borrow().get().language;
        // 删掉的是「正在用」的那份：内容就在 `config.json` 里，删了文件等于
        // 回到主配置，记录一并清掉（镜像也必须摘，否则下次保存会把它写回来）。
        // 先取出来再判断：`if self.config.borrow().mirror() == ..` 的临时 `Ref`
        // 会活到整个 if 语句，块里再 `borrow_mut()` 就是 already borrowed。
        let live_is_this = self.profile_active.borrow().as_deref() == Some(path.as_path());
        if live_is_this {
            let _ = crate::profiles::write_active(&self.profiles_root(), None);
        }
        let mirrored = self.config.borrow().mirror() == Some(path.as_path());
        if mirrored {
            self.config.borrow_mut().set_mirror(None);
        }
        match crate::profiles::remove(&path) {
            Ok(()) => {
                self.reload_profiles();
                self.set_profile_notice(lang.pick("已删除", "Deleted").to_string(), cx);
            }
            Err(error) => self.set_profile_notice(error.to_string(), cx),
        }
        refresh_ui(window, cx);
    }

    /// 导出：弹「另存为」，挑好位置再写。
    ///
    /// 主配置导出的是**内存里这一份**（含还没落盘的草稿），副配置导的是文件本身。
    fn export_profile(
        &mut self,
        source: PathBuf,
        default_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = crate::windows::platform::hwnd_of(window)
            .map(|hwnd| hwnd.0 as isize)
            .unwrap_or(0);
        let receiver = crate::platform::app_pick::save_json_async(owner, &default_name);
        let is_main = source == PathBuf::from(self.config_path.as_ref());
        let live = self.config.borrow().get().clone();
        cx.spawn(async move |this, cx| {
            let Ok(picked) = receiver.recv().await else {
                return;
            };
            let Some(picked) = picked else {
                return;
            };
            let dest = PathBuf::from(picked);
            let outcome = if is_main {
                crate::profiles::write(&dest, &live)
            } else {
                crate::profiles::export(&source, &dest)
            };
            let _ = this.update(cx, |this, cx| {
                let lang = this.config.borrow().get().language;
                match outcome {
                    Ok(()) => {
                        this.set_profile_notice(lang.pick("已导出", "Exported").to_string(), cx)
                    }
                    Err(error) => this.set_profile_notice(error.to_string(), cx),
                }
            });
        })
        .detach();
    }

    /// 「导入…」：选文件。
    fn import_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = crate::windows::platform::hwnd_of(window)
            .map(|hwnd| hwnd.0 as isize)
            .unwrap_or(0);
        let receiver = crate::platform::app_pick::pick_json_async(owner);
        cx.spawn(async move |this, cx| {
            let Ok(picked) = receiver.recv().await else {
                return;
            };
            let Some(picked) = picked else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.import_files(vec![PathBuf::from(picked)], window, cx)
            });
        })
        .detach();
    }

    /// 导入一批文件（拖进来的也可能不止一个）。
    fn import_files(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let lang = self.config.borrow().get().language;
        let root = self.profiles_root();
        let mut done = 0usize;
        let mut first_error: Option<String> = None;
        for file in files {
            match crate::profiles::import(&root, &file) {
                Ok(_) => done += 1,
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        if done > 0 {
            self.reload_profiles();
            self.profile_pending_delete = None;
            let text = if lang.is_en() {
                format!("Imported {done} profile(s)")
            } else {
                format!("已导入 {done} 份配置")
            };
            self.set_profile_notice(text, cx);
        } else if let Some(error) = first_error {
            let text = if lang.is_en() {
                format!("Import failed: {error}")
            } else {
                format!("导入失败：{error}")
            };
            self.set_profile_notice(text, cx);
        }
        refresh_ui(window, cx);
    }

    // ======================= 配置档名字输入框 =======================
    //
    // 新建 / 改名 / 副本弹窗三处共用一个输入框：光标、拖动选区、点哪站哪。
    // 做法和屏幕提示那个多行编辑器一致（这套界面自绘、拿不到字形坐标）：
    // 每个字切成左右两半的透明命中区，左半 = 光标落在字前、右半 = 字后，
    // 按住拖过去就是选它。三处同时只会开一处，所以光标 / 选区共用一份状态。

    /// 正在编辑的那份配置档名字。
    fn profile_edit_text(&self) -> Option<&str> {
        if let Some((_, text)) = self.profile_copy.as_ref() {
            return Some(text.as_str());
        }
        if let Some((_, text)) = self.profile_rename.as_ref() {
            return Some(text.as_str());
        }
        self.profile_new.as_deref()
    }

    fn profile_edit_text_mut(&mut self) -> Option<&mut String> {
        if self.profile_copy.is_some() {
            return self.profile_copy.as_mut().map(|(_, text)| text);
        }
        if self.profile_rename.is_some() {
            return self.profile_rename.as_mut().map(|(_, text)| text);
        }
        self.profile_new.as_mut()
    }

    /// 规范化的选区（UTF-16 前 → 后）；没选中东西 = `None`。
    fn profile_selection(&self) -> Option<(usize, usize)> {
        let anchor = self.profile_anchor?;
        let len = self.profile_edit_text().map(utf16_len)?;
        let caret = self.profile_caret.min(len);
        let anchor = anchor.min(len);
        let (start, end) = if anchor <= caret {
            (anchor, caret)
        } else {
            (caret, anchor)
        };
        (start != end).then_some((start, end))
    }

    /// 移动光标；`extend` = Shift / 拖动，锚点不动，只拉另一头。
    fn profile_set_caret(&mut self, at: usize, extend: bool) {
        let len = self.profile_edit_text().map(utf16_len).unwrap_or(0);
        let caret = at.min(len);
        if extend {
            if self.profile_anchor.is_none() {
                self.profile_anchor = Some(self.profile_caret.min(len));
            }
        } else {
            self.profile_anchor = None;
        }
        self.profile_caret = caret;
    }

    /// 按住左键拖过某一格：只挪光标，锚点保持按下时的位置。
    fn profile_drag_to(
        &mut self,
        to: usize,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if !matches!(event.pressed_button, Some(gpui::MouseButton::Left)) {
            if self.profile_caret_drag {
                self.profile_caret_drag = false;
                cx.notify();
            }
            return;
        }
        if !self.profile_caret_drag {
            return;
        }
        cx.stop_propagation();
        if self.profile_caret == to {
            return;
        }
        self.profile_set_caret(to, true);
        cx.notify();
    }

    /// 删掉选区，光标落到选区起点；返回删没删东西。
    fn profile_delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.profile_selection() else {
            self.profile_anchor = None;
            return false;
        };
        let Some(current) = self.profile_edit_text().map(|text| text.to_string()) else {
            return false;
        };
        let len = utf16_len(&current);
        let next = format!(
            "{}{}",
            utf16_slice(&current, 0..start),
            utf16_slice(&current, end..len)
        );
        if let Some(buffer) = self.profile_edit_text_mut() {
            *buffer = next;
        }
        self.profile_caret = start;
        self.profile_anchor = None;
        true
    }

    /// 在光标处插一段文字（有选区就先顶掉选中的内容）。
    fn profile_insert(&mut self, input: &str) {
        self.push_text_undo();
        if self.profile_edit_text().is_none() {
            return;
        }
        self.profile_delete_selection();
        let current = self
            .profile_edit_text()
            .map(|text| text.to_string())
            .unwrap_or_default();
        let (next, caret) = rename_insert_at(&current, self.profile_caret, input, MAX_NAME_CHARS);
        if let Some(buffer) = self.profile_edit_text_mut() {
            *buffer = next;
        }
        self.profile_caret = caret;
        self.profile_anchor = None;
    }

    fn profile_backspace(&mut self) {
        self.push_text_undo();
        if self.profile_delete_selection() {
            return;
        }
        let Some(current) = self.profile_edit_text().map(|text| text.to_string()) else {
            return;
        };
        if let Some((next, caret)) = rename_delete_at(&current, self.profile_caret, false) {
            if let Some(buffer) = self.profile_edit_text_mut() {
                *buffer = next;
            }
            self.profile_caret = caret;
            self.profile_anchor = None;
        }
    }

    fn profile_delete_forward(&mut self) {
        self.push_text_undo();
        if self.profile_delete_selection() {
            return;
        }
        let Some(current) = self.profile_edit_text().map(|text| text.to_string()) else {
            return;
        };
        if let Some((next, caret)) = rename_delete_at(&current, self.profile_caret, true) {
            if let Some(buffer) = self.profile_edit_text_mut() {
                *buffer = next;
            }
            self.profile_caret = caret;
            self.profile_anchor = None;
        }
    }

    /// 左右方向键：没按 Shift 且本来有选区时，先收到靠那一侧的一端。
    fn profile_move_caret(&mut self, delta: isize, extend: bool) {
        let Some(current) = self.profile_edit_text().map(|text| text.to_string()) else {
            return;
        };
        let len = utf16_len(&current);
        if !extend {
            if let Some((start, end)) = self.profile_selection() {
                self.profile_caret = if delta < 0 { start } else { end };
                self.profile_anchor = None;
                return;
            }
        }
        let caret = self.profile_caret.min(len);
        let next = if delta < 0 {
            caret.saturating_sub(prev_char_len(&current, caret))
        } else {
            (caret + next_char_len(&current, caret)).min(len)
        };
        if extend {
            if self.profile_anchor.is_none() {
                self.profile_anchor = Some(caret);
            }
        } else {
            self.profile_anchor = None;
        }
        self.profile_caret = next;
    }

    /// Home / End。
    fn profile_caret_edge(&mut self, end: bool, extend: bool) {
        let len = self.profile_edit_text().map(utf16_len).unwrap_or(0);
        let caret = self.profile_caret.min(len);
        if extend {
            if self.profile_anchor.is_none() {
                self.profile_anchor = Some(caret);
            }
        } else {
            self.profile_anchor = None;
        }
        self.profile_caret = if end { len } else { 0 };
    }

    fn profile_select_all(&mut self) {
        let Some(len) = self.profile_edit_text().map(utf16_len) else {
            return;
        };
        self.profile_anchor = Some(0);
        self.profile_caret = len;
    }

    fn profile_selected_text(&self) -> String {
        let Some((start, end)) = self.profile_selection() else {
            return String::new();
        };
        let Some(text) = self.profile_edit_text() else {
            return String::new();
        };
        utf16_slice(text, start..end)
    }

    /// Ctrl+Z：走和别处共用的撤销栈，撤完把光标放到末尾。
    fn profile_undo(&mut self, cx: &mut Context<Self>) {
        if self.undo_text_edit(cx) {
            self.profile_caret = self.profile_edit_text().map(utf16_len).unwrap_or(0);
            self.profile_anchor = None;
        }
    }

    /// 配置档名字输入框本体：光标 + 选区 + 输入法落点。
    ///
    /// `tag` 只用来让同帧的 id 不撞车（新建 / 改名 / 副本各一）。
    fn profile_name_field(
        &self,
        tag: &'static str,
        text: &str,
        placeholder: &str,
        size: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let len = utf16_len(text);
        let caret = self.profile_caret.min(len);
        let selection = self.profile_selection();
        let row_h = px(size + 5.);
        let caret_bar = || {
            div()
                .flex_none()
                .w(px(1.5))
                .h(px(size + 1.))
                .bg(theme::text_primary())
        };
        let mut row = div()
            .id(SharedString::from(format!("profile-field-{tag}")))
            .relative()
            .flex()
            .items_center()
            .gap(px(1.))
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
            .h(row_h)
            .text_size(theme::fs(size))
            .text_color(theme::text_primary())
            .cursor(gpui::CursorStyle::IBeam)
            // 松手就结束这次拖动：之后鼠标再滑过也不该继续改选区。
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, cx| {
                    if this.profile_caret_drag {
                        this.profile_caret_drag = false;
                        cx.notify();
                    }
                }),
            );

        if text.is_empty() {
            row = row.child(caret_bar()).child(
                div()
                    .flex_none()
                    .text_color(theme::text_tertiary())
                    .child(placeholder.to_string()),
            );
        } else {
            let mut offset = 0usize;
            for ch in text.chars() {
                let before = offset;
                let after = offset + ch.len_utf16();
                offset = after;
                if caret == before {
                    row = row.child(caret_bar());
                }
                let selected = selection.is_some_and(|(start, end)| before >= start && after <= end);
                let mut glyph = div()
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(row_h)
                    .when(selected, |style| style.bg(theme::accent_glow()))
                    .child(ch.to_string());
                // 左半 / 右半两个透明命中区：拖过去就是「选到这一格」。
                for right in [false, true] {
                    let to = if right { after } else { before };
                    glyph = glyph.child(
                        div()
                            .id(SharedString::from(format!(
                                "profile-hit-{tag}-{before}-{}",
                                u8::from(right)
                            )))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(if right { 0.5 } else { 0.0 }))
                            .w(relative(0.5))
                            .cursor(gpui::CursorStyle::IBeam)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.profile_set_caret(to, event.modifiers.shift);
                                        this.profile_caret_drag = true;
                                        cx.notify();
                                    },
                                ),
                            )
                            .on_mouse_move(cx.listener(
                                move |this, event: &gpui::MouseMoveEvent, _, cx| {
                                    this.profile_drag_to(to, event, cx);
                                },
                            )),
                    );
                }
                row = row.child(glyph);
            }
            if caret == len {
                row = row.child(caret_bar());
            }
        }

        // 尾部空白：点它 = 光标放到末尾；拖到框外沿也一样跟着走。
        let tail = len;
        row = row
            .child(
                div()
                    .id(SharedString::from(format!("profile-tail-{tag}")))
                    .flex_1()
                    .min_w(px(0.))
                    .h(row_h)
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(
                            move |this, event: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.profile_set_caret(tail, event.modifiers.shift);
                                this.profile_caret_drag = true;
                                cx.notify();
                            },
                        ),
                    )
                    .on_mouse_move(cx.listener(
                        move |this, event: &gpui::MouseMoveEvent, _, cx| {
                            this.profile_drag_to(tail, event, cx);
                        },
                    )),
            )
            // 输入法通道 + 记下这一格的矩形（「点在框里不算失焦」要用）。
            .child(self.text_edit_canvas_measured(self.rename_bounds.clone(), cx));
        row.into_any_element()
    }

    /// 配置页的键盘：改名 / 新建时按键都属于名字。
    fn handle_profile_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.profile_rename.is_none() && self.profile_new.is_none() && self.profile_copy.is_none()
        {
            return false;
        }
        // 输入法正在拼字：这些键交给输入法。
        if self.text_marked.is_some() {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let shift = event.keystroke.modifiers.shift;
        let command = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        // Ctrl 组合先来：全选 / 复制 / 剪切 / 粘贴 / 撤销。
        if command {
            match key {
                "a" => {
                    cx.stop_propagation();
                    self.profile_select_all();
                    refresh_ui(window, cx);
                    return true;
                }
                "c" | "x" => {
                    cx.stop_propagation();
                    let selected = self.profile_selected_text();
                    if !selected.is_empty() {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(selected));
                        if key == "x" {
                            self.profile_delete_selection();
                        }
                        refresh_ui(window, cx);
                    }
                    return true;
                }
                "v" => {
                    cx.stop_propagation();
                    let text = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text().map(|text| text.to_string()));
                    if let Some(text) = text {
                        self.profile_insert(&text);
                        refresh_ui(window, cx);
                    }
                    return true;
                }
                "z" => {
                    cx.stop_propagation();
                    self.profile_undo(cx);
                    refresh_ui(window, cx);
                    return true;
                }
                _ => return false,
            }
        }
        match key {
            "enter" => {
                cx.stop_propagation();
                self.commit_profile_edit(window, cx);
                return true;
            }
            "escape" => {
                cx.stop_propagation();
                self.profile_rename = None;
                self.profile_new = None;
                self.profile_copy = None;
                self.text_marked = None;
                self.profile_anchor = None;
                refresh_ui(window, cx);
                return true;
            }
            "backspace" => {
                cx.stop_propagation();
                self.profile_backspace();
                refresh_ui(window, cx);
                return true;
            }
            "delete" => {
                cx.stop_propagation();
                self.profile_delete_forward();
                refresh_ui(window, cx);
                return true;
            }
            "left" => {
                cx.stop_propagation();
                self.profile_move_caret(-1, shift);
                refresh_ui(window, cx);
                return true;
            }
            "right" => {
                cx.stop_propagation();
                self.profile_move_caret(1, shift);
                refresh_ui(window, cx);
                return true;
            }
            "home" => {
                cx.stop_propagation();
                self.profile_caret_edge(false, shift);
                refresh_ui(window, cx);
                return true;
            }
            "end" => {
                cx.stop_propagation();
                self.profile_caret_edge(true, shift);
                refresh_ui(window, cx);
                return true;
            }
            _ => {}
        }
        if let Some(text) = event.keystroke.key_char.as_ref() {
            cx.stop_propagation();
            self.profile_insert(text);
            refresh_ui(window, cx);
            return true;
        }
        false
    }

    /// 关于页的「检测更新」那一行：一句状态 + 一排按钮。
    ///
    /// 按钮就是「检测」，按来源分成 GitHub 和 Gitee 两颗：两家的 API 各查各的，
    /// 国内点 Gitee 那颗，海外点 GitHub。查到有新版时左边会多一颗「更新」，
    /// 点了才弹确认卡 —— 卡上再点一次「更新」才真的下载替换。
    fn update_check_row(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        use crate::update::{CheckState, Source};

        let zh = !lang.is_en();
        let state = crate::update::state();
        let checking = matches!(state, CheckState::Checking);
        let available = match &state {
            CheckState::Available(release) => Some(release.clone()),
            _ => None,
        };
        let (status, tone) = match &state {
            CheckState::Idle => (
                lang.pick("还没检测过", "Not checked yet").to_string(),
                theme::text_tertiary(),
            ),
            CheckState::Checking => (
                lang.pick("正在检测…", "Checking…").to_string(),
                theme::text_secondary(),
            ),
            CheckState::Latest(source) => (
                format!(
                    "{} {} · {}",
                    lang.pick("已是最新版本", "Up to date —"),
                    crate::version(),
                    source.name()
                ),
                theme::text_tertiary(),
            ),
            CheckState::Available(release) => (
                format!(
                    "{} {} · {}",
                    lang.pick("发现新版本", "New version"),
                    release.version,
                    release.source.name()
                ),
                theme::text_primary(),
            ),
            CheckState::Failed(error) => (error.message(zh), theme::danger()),
        };

        let mut buttons: Vec<AnyElement> = Vec::new();
        if let Some(release) = available.clone() {
            buttons.push(
                div()
                    .id("update-install")
                    .flex_none()
                    .px(px(12.))
                    .py(px(3.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::accent())
                    .cursor_pointer()
                    .text_size(theme::fs(11.))
                    .text_color(theme::text_primary())
                    .hover(|style| style.opacity(0.85))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        crate::gui::show_update_notice(cx, release.clone());
                    }))
                    .child(lang.pick("更新", "Update"))
                    .into_any_element(),
            );
        }
        for source in [Source::GitHub, Source::Gitee] {
            buttons.push(
                div()
                    .id(SharedString::from(format!(
                        "update-check-{}",
                        source.name().to_lowercase()
                    )))
                    .flex_none()
                    .px(px(9.))
                    .py(px(3.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .when(checking, |style| style.cursor_default())
                    .when(!checking, |style| style.cursor_pointer())
                    .text_size(theme::fs(11.))
                    .text_color(if checking {
                        theme::text_tertiary()
                    } else {
                        theme::text_secondary()
                    })
                    .when(!checking, |style| {
                        style.hover(|style| style.bg(theme::surface_hover()))
                    })
                    .on_click(cx.listener(move |_, _: &ClickEvent, window, cx| {
                        if checking {
                            return;
                        }
                        // 只查这一家：查不到就直说查不到，不偷偷换另一家 ——
                        // 用户点 Gitee 是想知道 Gitee 通不通。
                        crate::gui::check_updates(cx, Some(source));
                        window.refresh();
                    }))
                    .child(format!("{} {}", lang.pick("检测", "Check"), source.name()))
                    .into_any_element(),
            );
        }

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("检测更新", "Check for updates")),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::fs(10.5))
                            .text_color(tone)
                            .child(status),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .children(buttons),
            )
            .into_any_element()
    }

    /// 关于页里「更新用的代理」那一行：地址、端口两个框分开填。
    ///
    /// 拆成两格而不是一个 `host:port`：一个框里既有冒号又有端口，用户很容易只填
    /// 一半、或者把冒号打成全角，最后只看到一句「连不上服务器」，查不出哪儿错了。
    fn proxy_row(&self, lang: Lang, enabled: bool, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(9.))
            .py(px(5.))
            // 关掉代理时整行压暗：填了也不生效，得让人一眼看出来。
            .when(!enabled, |style| style.opacity(0.5))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .text_color(theme::text_primary())
                            .child(lang.pick("更新用的代理", "Proxy for updates")),
                    )
                    .child(
                        div()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick(
                                "地址填 IP 或域名，端口只填数字；两个都留空就跟随系统代理",
                                "IP or host name plus a port; leave both empty to use the system proxy",
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(6.))
                    .child(self.update_value_box(
                        UpdateField::ProxyHost,
                        124.0,
                        lang.pick("地址 / IP", "address"),
                        enabled,
                        cx,
                    ))
                    .child(self.update_value_box(
                        UpdateField::ProxyPort,
                        58.0,
                        lang.pick("端口", "port"),
                        enabled,
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// 一个可以就地编辑的值框：点哪站哪、可拖选、回车落盘、Esc 放弃。
    ///
    /// 自绘文本拿不到每个字的坐标，所以按字铺格子，再给每格切出左右两半当命中区
    /// （左半 = 光标在这个字前面、右半 = 后面），拖动就是选区 —— 和 OSD 那些
    /// 文字框同一套办法。
    fn update_value_box(
        &self,
        field: UpdateField,
        width: f32,
        placeholder: &'static str,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stored = {
            let config = self.config.borrow();
            match field {
                UpdateField::ProxyHost => config.get().update_proxy_host.clone(),
                UpdateField::ProxyPort => config.get().update_proxy_port.clone(),
            }
        };
        let editing = matches!(&self.update_edit, Some(edit) if edit.field == field);

        let value: AnyElement = if editing {
            let edit = self.update_edit.as_ref().unwrap();
            let chars: Vec<char> = edit.text.chars().collect();
            let len = chars.len();
            let caret = edit.caret.min(len);
            let anchor = edit.anchor.min(len);
            let (sel_from, sel_to) = (caret.min(anchor), caret.max(anchor));
            let caret_bar = || {
                div()
                    .w(px(1.5))
                    .h(px(12.))
                    .flex_none()
                    .bg(theme::accent())
                    .into_any_element()
            };
            let mut row = div()
                .flex()
                .items_center()
                .h(px(14.))
                .text_size(theme::fs(11.5))
                .text_color(theme::text_primary());
            // 空框也要看得见光标。
            if len == 0 {
                row = row.child(caret_bar());
            }
            for (index, ch) in chars.iter().enumerate() {
                if index == caret && sel_from == sel_to {
                    row = row.child(caret_bar());
                }
                let selected = sel_from <= index && index < sel_to;
                let mut glyph = div()
                    .id(SharedString::from(format!("{}-glyph-{index}", field.id())))
                    .relative()
                    .flex_none()
                    .flex()
                    .items_center()
                    .h(px(14.))
                    .when(selected, |style| style.bg(theme::accent_glow()))
                    .child(ch.to_string());
                for right in [false, true] {
                    let to = index + usize::from(right);
                    glyph = glyph.child(
                        div()
                            .id(SharedString::from(format!(
                                "{}-hit-{index}-{}",
                                field.id(),
                                u8::from(right)
                            )))
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left(relative(if right { 0.5 } else { 0.0 }))
                            .w(relative(0.5))
                            .cursor(gpui::CursorStyle::IBeam)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(
                                    move |this, event: &gpui::MouseDownEvent, window, cx| {
                                        cx.stop_propagation();
                                        let same = matches!(
                                            &this.update_edit,
                                            Some(edit) if edit.field == field
                                        );
                                        if !same {
                                            // 上一格还开着：先把它的草稿落盘，别悄悄丢掉。
                                            this.commit_update_field(window, cx);
                                        }
                                        this.begin_update_edit(
                                            field,
                                            Some(to),
                                            event.modifiers.shift,
                                        );
                                        this.focus.focus(window, cx);
                                        cx.notify();
                                    },
                                ),
                            )
                            .on_mouse_move(cx.listener(
                                move |this, event: &gpui::MouseMoveEvent, _, cx| {
                                    drag_update_caret(this, field, to, event, cx);
                                },
                            )),
                    );
                }
                row = row.child(glyph);
            }
            if caret == len && sel_from == sel_to {
                row = row.child(caret_bar());
            }
            // 行尾空白：撑满框里剩下的宽度，点它等于按 End。
            row.child(
                div()
                    .id(SharedString::from(format!("{}-tail", field.id())))
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(14.))
                    .when(sel_to == len && sel_from < len, |style| {
                        style.bg(theme::accent_glow())
                    })
                    .cursor(gpui::CursorStyle::IBeam)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let same = matches!(&this.update_edit, Some(edit) if edit.field == field);
                            if !same {
                                this.commit_update_field(window, cx);
                            }
                            this.begin_update_edit(field, None, event.modifiers.shift);
                            this.focus.focus(window, cx);
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(
                        move |this, event: &gpui::MouseMoveEvent, _, cx| {
                            drag_update_caret(this, field, usize::MAX, event, cx);
                        },
                    )),
            )
            .into_any_element()
        } else if stored.is_empty() {
            div()
                .truncate()
                .text_size(theme::fs(11.5))
                .text_color(theme::text_tertiary())
                .child(placeholder)
                .into_any_element()
        } else {
            div()
                .truncate()
                .text_size(theme::fs(11.5))
                .text_color(theme::text_secondary())
                .child(stored)
                .into_any_element()
        };

        let bounds_cell = match field {
            UpdateField::ProxyHost => self.update_host_bounds.clone(),
            UpdateField::ProxyPort => self.update_port_bounds.clone(),
        };
        let mut boxed = div()
            .id(SharedString::from(field.id()))
            .relative()
            .flex_none()
            .w(px(width))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(theme::RADIUS_SMALL))
            .border_1()
            .border_color(if editing {
                theme::accent()
            } else {
                theme::border()
            })
            .bg(theme::surface_elevated())
            .cursor_pointer()
            .child(Self::measure_only_canvas(bounds_cell))
            .child(value);
        if enabled {
            boxed = boxed.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                    // 点在这一格自己身上：别让根节点当成「点别处」把草稿提交了。
                    cx.stop_propagation();
                    // 点在内边距上（字的命中区之外）：光标放到末尾。
                    this.begin_update_edit(field, None, false);
                    this.focus.focus(window, cx);
                    cx.notify();
                }),
            );
        } else {
            // 代理关着：这两格只看不改，点了也不该弹出光标。
            boxed = boxed.cursor_default();
        }
        boxed.into_any_element()
    }

    /// 点进关于页的某一格：没在编辑这一格就先铺一份草稿。
    fn begin_update_edit(&mut self, field: UpdateField, caret: Option<usize>, extend: bool) {
        // 代理关着时这两格是只读的（界面也压暗了）。
        if !self.config.borrow().get().update_proxy_enabled {
            return;
        }
        let fresh = !matches!(&self.update_edit, Some(edit) if edit.field == field);
        if fresh {
            let stored = {
                let config = self.config.borrow();
                match field {
                    UpdateField::ProxyHost => config.get().update_proxy_host.clone(),
                    UpdateField::ProxyPort => config.get().update_proxy_port.clone(),
                }
            };
            self.update_edit = Some(FieldEdit::new(field, stored));
        }
        if let Some(edit) = self.update_edit.as_mut() {
            let to = caret.unwrap_or_else(|| edit.len());
            edit.move_to(to, extend);
            // 从这一刻起鼠标移动就是在拖选区。
            edit.drag = true;
        }
    }

    /// 让「关于」页那个图标弹一下（点击 / 光标移进来）。
    fn pulse_logo(&mut self, (amp, ms): (f32, u64)) {
        self.about_logo_pulse = LogoPulse {
            seq: self.about_logo_pulse.seq.wrapping_add(1),
            amp,
            ms,
        };
    }

    /// 「关于」页顶上那一块：软件图标 + 名字 + 版本号。
    ///
    /// 图标点一下就换一种底 —— 两种底正是 exe 自带的那两张 app 图标 SVG：
    /// 一张红底米线（`bolume-red-64.svg`）、一张米底红线（`bolume-cream-64.svg`）。
    /// 按下和光标移进来都弹一下，曲线见 [`crate::ui::anim::press_bounce`]；
    /// 动画只在 `ElementId` 变化时重播，所以重放靠 `about_logo_pulse.seq` 写进 id。
    fn about_hero(&self, lang: Lang, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        /// 图标边长（逻辑像素）。
        ///
        /// **必须是 64**：位图是按「64 × 屏幕缩放」现画的，这个尺寸下 1 个源像素
        /// 正好落在 1 个屏幕像素上，边是硬的。改成 46 那种不规则尺寸就得重采样，
        /// 缩出来就是一圈锯齿。
        const LOGO: f32 = 64.0;

        let cream = self.about_logo_cream;
        let pulse = self.about_logo_pulse;
        let motion = self.config.borrow().get().ui_motion && !cx.reduce_motion();
        // 位图的物理边长跟着屏幕缩放走：100% 是 64px、150% 是 96px。
        let pixels = (LOGO * window.scale_factor()).round().max(1.0) as u32;

        // 图是 app 图标那张原图（两色：底色 + 线条），不能走 `icon()` —— 那条路会把
        // 整张 SVG 当成蒙版染成一种颜色，红底米线会糊成一块纯色板。
        let art: AnyElement = match crate::ui::assets::logo_image(cream, pixels) {
            Some(image) => {
                // `flex_none` 不能省：弹性动画会把这张图撑到比格子大一点，
                // 而弹性盒默认 `flex_shrink = 1` 会把它压回格子尺寸 ——
                // 表现就是「点了半天，图标一点没长大」。
                let picture = img(image).flex_none().w(px(LOGO)).h(px(LOGO));
                // `seq == 0` 是刚打开设置页那一下：这时候不弹，别让人以为点到了什么。
                if motion && pulse.seq > 0 {
                    picture
                        .with_animation(
                            ElementId::Name(SharedString::from(format!(
                                "about-logo-{}",
                                pulse.seq
                            ))),
                            Animation::new(std::time::Duration::from_millis(pulse.ms.max(1))),
                            move |element, progress| {
                                // 只改这张图自己的边长，外面那个格子尺寸不动 ——
                                // 图胀起来就往两边对称溢出，右边那两行字一动不动。
                                let side =
                                    px(LOGO * crate::ui::anim::press_bounce(progress, pulse.amp));
                                element.w(side).h(side)
                            },
                        )
                        .into_any_element()
                } else {
                    picture.into_any_element()
                }
            }
            // 理论上不会走到（图是编进 exe 的）；真解不出来就留一块底色，别留空白。
            None => div()
                .size(px(LOGO))
                .rounded(px(12.))
                .bg(if cream {
                    rgba(0xf2e5cbff)
                } else {
                    rgba(0xd6402aff)
                })
                .into_any_element(),
        };

        div()
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(11.))
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface_sunken())
            .child(
                div()
                    .id("about-logo")
                    // 格子定死成图标原尺寸：动画只让图在里面胀缩，外面一行字一动不动。
                    .w(px(LOGO))
                    .h(px(LOGO))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _: &ClickEvent, _window, cx| {
                        this.about_logo_cream = !this.about_logo_cream;
                        this.pulse_logo(LogoPulse::press());
                        cx.notify();
                    }))
                    // 光标移进来也弹一下：不用点就知道「这块能按」。幅度只有点击的
                    // 四成、时间也短一截，免得只是路过就被弹一下。
                    // 移出去不重放 —— 那一下没有必要，还会多看一遍回弹。
                    .on_hover(cx.listener(|this, hovered: &bool, _window, cx| {
                        if *hovered {
                            this.pulse_logo(LogoPulse::hover());
                            cx.notify();
                        }
                    }))
                    .child(art),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .child(
                                div()
                                    .text_size(theme::fs(15.))
                                    .text_color(theme::text_primary())
                                    .child("Bolume"),
                            )
                            .child(
                                // 版本号做成一颗小标签：和下面「版本」那行是同一个来源，
                                // 一眼能对上（都读 `CARGO_PKG_VERSION`）。
                                div()
                                    .px(px(5.))
                                    .py(px(1.))
                                    .rounded(px(theme::RADIUS_SMALL))
                                    .bg(theme::accent_soft())
                                    .text_size(theme::fs(9.5))
                                    .text_color(theme::accent())
                                    .child(format!("v{}", crate::version())),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(theme::fs(10.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick(
                                "独立的 WASAPI 音量混合器",
                                "A standalone WASAPI volume mixer",
                            )),
                    ),
            )
            .into_any_element()
    }

    fn about_page(&self, lang: Lang, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let row = |title: &'static str, value: String| -> AnyElement {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(9.))
                .py(px(5.))
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::fs(12.5))
                        .text_color(theme::text_primary())
                        .child(title),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::fs(11.))
                        .text_color(theme::text_tertiary())
                        .truncate()
                        .child(value),
                )
                .into_any_element()
        };

        // 更新那块：开关 + 两个来源的检测 + 两行可手输的设置。整套都读
        // `update::state()`（后台线程写、这里读），检测结束后 gui 那边会 notify
        // 一次把这一页重画。
        let auto_check = self.config.borrow().get().check_updates;
        // 代理开关：开关行和下面那两格读的是同一个值。
        let proxy_on = self.config.borrow().get().update_proxy_enabled;

        let updates = {
            let store = self.config.clone();
            self.section(
                lang.pick("更新", "Updates"),
                "restore",
                vec![
                    self.toggle_row(
                        "check-updates",
                        lang.pick("自动检查更新", "Check for updates automatically"),
                        lang.pick(
                            "启动后和每 12 小时查一次（先 Gitee、再 GitHub；只取版本号，不上传任何东西）",
                            "Once at launch and every 12 hours (Gitee first, then GitHub; version number only, nothing is uploaded)",
                        ),
                        auto_check,
                        move |window, cx| {
                            let on = !store.borrow().get().check_updates;
                            let _ = store.borrow_mut().update(|config| config.check_updates = on);
                            // 刚打开就先查一次：不然得等到下次启动才知道有没有新版。
                            if on {
                                crate::gui::check_updates(cx, None);
                            }
                            refresh_ui(window, cx);
                        },
                    ),
                    self.update_check_row(lang, cx),
                    {
                        let store = self.config.clone();
                        self.toggle_row(
                            "update-proxy-enabled",
                            lang.pick("走代理更新", "Update through a proxy"),
                            lang.pick(
                                "打开后更新走下面填的地址和端口；关着就跟随系统 / IE 代理",
                                "Off means follow the system proxy; on sends updates to the address below",
                            ),
                            proxy_on,
                            move |window, cx| {
                                let on = !store.borrow().get().update_proxy_enabled;
                                let address = {
                                    let _ = store
                                        .borrow_mut()
                                        .update(|config| config.update_proxy_enabled = on);
                                    store.borrow().get().proxy_address()
                                };
                                // 立刻生效：只有更新会联网，改完就能试。
                                crate::platform::http::set_proxy(&address);
                                refresh_ui(window, cx);
                            },
                        )
                    },
                    self.proxy_row(lang, proxy_on, cx),
                    div()
                        .px(px(9.))
                        .py(px(2.))
                        .text_size(theme::fs(10.5))
                        .text_color(theme::text_tertiary())
                        .child(lang.pick(
                            "GitHub 的发布包附件在 objects.githubusercontent.com 上，国内常常连不上；走 Gitee 镜像或自己的代理就能下动。自动检测只会在左下角「关于」上点一个红点，不弹窗；自己点「检测」查到的才弹卡。点「更新」才真的下载替换。",
                            "GitHub serves release assets from objects.githubusercontent.com, which is often unreachable in mainland China — the Gitee mirror or your own proxy gets past it. Automatic checks only light a dot on About in the sidebar, no popup; only a check you start yourself opens the card. Nothing is downloaded until you press Update.",
                        ))
                        .into_any_element(),
                ],
            )
        };

        let mut out = vec![
            self.about_hero(lang, window, cx),
            updates,
            self.section(
                lang.pick("关于", "About"),
                "info",
                vec![
                    row(
                        lang.pick("版本", "Version"),
                        format!("Bolume {}", crate::version()),
                    ),
                    row(
                        lang.pick("配置文件", "Config file"),
                        self.config_path.to_string(),
                    ),
                    // 源码地址写在关于里：软件是绿色版、没有官网，别人想反馈或自己编译
                    // 只能靠这一串。点「打开」用默认浏览器跳过去。
                    self.action_row(
                        "project-home",
                        lang.pick("项目主页", "Project page"),
                        PROJECT_URL.to_string(),
                        lang.pick("打开", "Open"),
                        |_, _| crate::platform::shell::open_url(PROJECT_URL),
                    ),
                    self.action_row(
                        "project-issues",
                        lang.pick("问题反馈", "Report an issue"),
                        format!("{PROJECT_URL}/issues"),
                        lang.pick("打开", "Open"),
                        |_, _| crate::platform::shell::open_url(ISSUES_URL),
                    ),
                    // QQ 群：Issues 要 GitHub 账号，群里张口就能问，两条都留着。
                    // 群号没法用链接直接拉人（得有群 key），所以做成「复制」——
                    // 点完在下面出一行「群号已复制」，不然按下去没有任何反馈。
                    {
                        let this = cx.entity().downgrade();
                        let title = lang.pick("反馈 QQ 群", "Feedback QQ group");
                        let desc = format!(
                            "{QQ_GROUP} · {}",
                            lang.pick("复制群号加入", "copy the number")
                        );
                        let button = lang.pick("复制", "Copy");
                        let copied = lang.pick("群号已复制", "Group number copied");
                        self.action_row("feedback-qq", title, desc, button, move |_, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                QQ_GROUP.to_string(),
                            ));
                            let _ = this.update(cx, |this, cx| {
                                this.set_about_notice(copied.to_string(), cx);
                            });
                        })
                    },
                    // 捐赠打开的是窗口里的收款码浮层，不是外链 —— 收款码是张图，
                    // 得在这儿看。闭包拿不到 `self`，走弱引用回实体里翻开关。
                    self.action_row(
                        "donate",
                        lang.pick("捐赠", "Donate"),
                        lang.pick("微信 / 支付宝", "WeChat Pay / Alipay").to_string(),
                        lang.pick("查看", "Show"),
                        {
                            let this = cx.entity().downgrade();
                            move |window: &mut Window, cx: &mut App| {
                                let _ = this.update(cx, |this, cx| {
                                    this.donate_open = true;
                                    cx.notify();
                                });
                                window.refresh();
                            }
                        },
                    ),
                ],
            ),
        ];
        // 「群号已复制」：紧跟在上面那块下面，2.6 秒后自己消失。
        if let Some((text, _)) = &self.about_notice {
            out.push(
                div()
                    .px(px(9.))
                    .py(px(1.))
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_secondary())
                    .child(text.clone())
                    .into_any_element(),
            );
        }
        out.push(
            div()
                .px(px(9.))
                .text_size(theme::fs(10.5))
                .text_color(theme::text_tertiary())
                .child(lang.pick(
                    "配置随程序目录走，不写注册表。",
                    "Portable config, nothing written to the registry.",
                ))
                .into_any_element(),
        );
        out
    }

    /// 捐赠浮层：整块背板压暗，中间一张收款码卡片。
    ///
    /// 图是 367×232 的横图（微信在左、支付宝在右），按原始像素摆出来最清楚 ——
    /// 缩放插值会让二维码边缘发虚，手机上不一定扫得出来。换图时这张常量要跟着改
    /// （尺寸由 `assets/donate.png` 决定）。
    fn donate_overlay(&self, lang: Lang, cx: &mut Context<Self>) -> Option<AnyElement> {
        const QR_W: f32 = 367.0;
        const QR_H: f32 = 232.0;

        if !self.donate_open {
            return None;
        }
        // 首帧解一次就缓存：这张图 51 KB，解码完接近 340 KB，没必要每次重画都解。
        if self.donate_image.borrow().is_none() {
            *self.donate_image.borrow_mut() = crate::ui::assets::donate_image();
        }
        let qr = self.donate_image.borrow().clone();

        let qr_element: AnyElement = match qr {
            Some(qr) => img(qr)
                .w(px(QR_W))
                .h(px(QR_H))
                .rounded(px(theme::RADIUS_SMALL))
                .into_any_element(),
            // 理论上不会走到（图是编进 exe 的），真解不出来也别留一块空白。
            None => div()
                .w(px(QR_W))
                .h(px(QR_H))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(theme::RADIUS_SMALL))
                .bg(theme::track())
                .text_size(theme::fs(11.))
                .text_color(theme::text_tertiary())
                .child(lang.pick("收款码加载失败", "Could not load the code"))
                .into_any_element(),
        };

        let card = div()
            .id("donate-card")
            .flex_none()
            .w(px(QR_W + 36.))
            .p(px(18.))
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(theme::border())
            .bg(theme::surface_elevated())
            // 卡片上的按下不再往背板传，否则点图也会把浮层关掉。
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(theme::fs(13.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child(lang.pick("捐赠", "Donate")),
                    )
                    .child(
                        div()
                            .id("donate-close")
                            .flex_none()
                            .size(px(20.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(theme::RADIUS_SMALL))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::surface_hover()))
                            // 浮层里的子元素用 `on_mouse_down`：`on_click` 在浮层里
                            // 经常收不到（面板的提示条也踩过这个）。
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                                    this.donate_open = false;
                                    window.refresh();
                                    cx.notify();
                                }),
                            )
                            .child(icon("close", 12.0, theme::text_tertiary())),
                    ),
            )
            .child(qr_element)
            .child(
                div()
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick(
                        "微信或支付宝扫码支持，谢谢。",
                        "Scan with WeChat Pay or Alipay to support the project. Thank you.",
                    )),
            );

        Some(
            div()
                .id("donate-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                // 滚轮 / 点击都别漏给后面的页面；点背板（不是卡片）就收起来。
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgb_to_hsla(rgba(0x00000059)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        // 模态：这一下只用来关浮层，不再传给底下被遮住的那一页
                        // （gpui 的鼠标派发是「所有 listener 都过一遍」，不主动拦就会
                        // 顺手把下面的按钮也点掉）。
                        cx.stop_propagation();
                        if this.donate_open {
                            this.donate_open = false;
                            window.refresh();
                            cx.notify();
                        }
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    /// 标题栏三横杠里那份菜单：恢复更改 / 恢复出厂设置，各自再分「本页 / 全部」。
    ///
    /// 四条都只改草稿（内存），要按底下的「应用 / 保存」才落盘。好处是点错了还能
    /// 撤：参照点一直在，「恢复更改」随时能把草稿退回上一次生效的那一份。
    fn restore_menu_overlay(
        &self,
        config: &Config,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.restore_menu_open {
            return None;
        }
        let base = self.config.borrow().draft_base().cloned();
        // 「关于」页没有配置项：这一页的两条「本页」都该是灰的 —— 否则点了会变成
        // 「整份恢复默认」，改个皮肤都找不到是谁动的。
        let page_keys = page_fields(self.page);
        let page_has_fields = !page_keys.is_empty();
        let page_changed = page_has_fields
            && base
                .as_ref()
                .is_some_and(|base| Self::fields_differ(config, base, Some(page_keys)));
        let all_changed = self.config.borrow().is_dirty();
        // 本页跟出厂默认还差不差。「初始化本页设置」就是把这一页拨回默认值，
        // 已经一致的时候点了也没反应，干脆灰着 —— 跟上面「没有更改就撤不了」一个道理。
        let page_off_default =
            page_has_fields && Self::fields_differ(config, &Config::default(), Some(page_keys));

        // 菜单宽度给一个够用的定值：中文 / 英文的字宽差一倍，量不出一个通用的。
        let width = 208.0_f32;
        // 三颗窗口按钮各 24、间距 8、右边距 14：菜单右边缘对齐三横杠的右边缘，
        // 于是它正好「挂」在那颗按钮下面，不会顶到屏幕外。
        let right = 14.0 + 24.0 * 3.0 + 8.0 * 3.0;

        let caption = |text: &'static str| {
            div()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(2.))
                .text_size(theme::fs(10.))
                .text_color(theme::text_tertiary())
                .child(text)
        };

        Some(
            div()
                .id("restore-menu-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        this.restore_menu_open = false;
                        window.refresh();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .id("restore-menu-panel")
                        .absolute()
                        .right(px(right))
                        .top(px(44.))
                        .w(px(width))
                        .flex()
                        .flex_col()
                        .p(px(5.))
                        .rounded(px(theme::RADIUS_ROW))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::surface_elevated())
                        // 点在面板上不算「点空白处」，否则点一下就关了。
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation()
                            }),
                        )
                        // 最上面一组：把这一页当成刚装上一样重来。放在这儿是因为
                        // 「调乱了想从头调」是打开这个菜单最常见的原因，翻到最后一行
                        // 去找太费劲。
                        .child(caption(lang.pick("初始化", "Initialize")))
                        .child(self.restore_item(
                            "init-page",
                            lang.pick("初始化本页设置", "Initialize this page").to_string(),
                            page_off_default,
                            Restore::factory(false),
                            cx,
                        ))
                        .child(
                            div()
                                .h(px(1.))
                                .flex_none()
                                .my(px(4.))
                                .mx(px(6.))
                                .bg(theme::border()),
                        )
                        .child(caption(lang.pick("恢复更改", "Revert changes")))
                        .child(self.restore_item(
                            "restore-page",
                            lang.pick("恢复本页更改", "Revert this page").to_string(),
                            page_changed,
                            Restore::revert(false),
                            cx,
                        ))
                        .child(self.restore_item(
                            "restore-all",
                            lang.pick("恢复全部更改", "Revert all pages").to_string(),
                            all_changed,
                            Restore::revert(true),
                            cx,
                        ))
                        .child(
                            div()
                                .h(px(1.))
                                .flex_none()
                                .my(px(4.))
                                .mx(px(6.))
                                .bg(theme::border()),
                        )
                        .child(caption(lang.pick("从备份导入", "Import from backup")))
                        .child(self.restore_item(
                            "import-page",
                            lang.pick("只替换本页配置…", "Replace this page only…").to_string(),
                            page_has_fields,
                            Restore::IMPORT,
                            cx,
                        ))
                        .child(
                            div()
                                .h(px(1.))
                                .flex_none()
                                .my(px(4.))
                                .mx(px(6.))
                                .bg(theme::border()),
                        )
                        // 本页那条已经在最上面的「初始化」里了，这里只留整份的。
                        .child(caption(lang.pick("恢复出厂设置", "Factory reset")))
                        .child(self.restore_item(
                            "reset-all",
                            lang.pick("全部恢复出厂设置", "Reset everything").to_string(),
                            true,
                            Restore::factory(true),
                            cx,
                        )),
                )
                .into_any_element(),
        )
    }

    /// 菜单里的一行。`enabled` = 这一条现在有东西可撤（没改过就点不动）。
    fn restore_item(
        &self,
        id: &'static str,
        label: String,
        enabled: bool,
        what: Restore,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = if enabled {
            theme::text_primary()
        } else {
            theme::text_tertiary()
        };
        div()
            .id(SharedString::from(id))
            .px(px(10.))
            .py(px(6.))
            .rounded(px(theme::RADIUS_SMALL))
            .flex()
            .items_center()
            .text_size(theme::fs(12.))
            .text_color(color)
            .when(enabled, |style| {
                style
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
            })
            // 浮层里的行一律挂在按下阶段：`on_click` 会被背板的 `occlude` 吃掉。
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if !enabled {
                        return;
                    }
                    this.restore(what, window, cx);
                }),
            )
            .child(label)
            .into_any_element()
    }

    /// `a` 和 `b` 在 `keys` 这些字段上有没有差别（`None` = 整份比）。
    ///
    /// 只是给菜单决定「这一条能不能点」，顺手比一遍 JSON 就够 ——
    /// `Config` 没派生 `PartialEq`，为了这个去补一个也不值当。
    fn fields_differ(a: &Config, b: &Config, keys: Option<&[&str]>) -> bool {
        let (Ok(a), Ok(b)) = (serde_json::to_value(a), serde_json::to_value(b)) else {
            return true;
        };
        let Some(keys) = keys else {
            return a != b;
        };
        keys.iter().any(|key| a.get(*key) != b.get(*key))
    }

    /// 执行一条恢复：退回到上一次生效的配置，或者退回出厂默认；范围本页或全部。
    ///
    /// 只改草稿 —— 屏幕上立刻能看到结果（预览），但要按「应用 / 保存」才写进文件。
    fn restore(&mut self, what: Restore, window: &mut Window, cx: &mut Context<Self>) {
        if what.from_file {
            self.import_page_from_file(window, cx);
            return;
        }
        let page = self.page;
        let source = if what.factory {
            Config::default()
        } else {
            match self.config.borrow().draft_base().cloned() {
                Some(base) => base,
                // 没在草稿模式里（理论上不会）：没什么可退的。
                None => return,
            }
        };
        // `None` = 整份；本页就是这一页的字段清单（可能为空，比如「关于」——
        // 空清单只代表这一页没有配置项，绝不能当成「整份恢复」）。
        let keys = if what.whole {
            None
        } else {
            let keys = page_fields(page);
            if keys.is_empty() {
                self.restore_menu_open = false;
                window.refresh();
                cx.notify();
                return;
            }
            Some(keys)
        };
        let applied = self
            .config
            .borrow_mut()
            .edit_draft(&source, keys, &UNTOUCHED_FIELDS);

        self.restore_menu_open = false;
        if !applied {
            window.refresh();
            cx.notify();
            return;
        }
        self.close_transient_popups();
        let config = self.config.borrow().get().clone();
        let scope = if what.whole { None } else { Some(page) };
        // 预览不碰系统里的自启登记（那条删了再建、没提权就建不回来）。
        self.apply_everything(&config, scope, false, window, cx);
    }

    /// 菜单里那条「只替换本页配置」：挑一份整份备份，只把属于本页的字段搬进草稿。
    ///
    /// 和「恢复本页」是同一套动作，只是参照点换成了用户手里的文件 ——
    /// 别人发来一份调好的配置，只想借它「外观」这一页，就用这个。
    fn import_page_from_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.page;
        let keys = page_fields(page);
        if keys.is_empty() {
            return;
        }
        let owner = crate::windows::platform::hwnd_of(window)
            .map(|hwnd| hwnd.0 as isize)
            .unwrap_or(0);
        let receiver = crate::platform::app_pick::pick_json_async(owner);
        cx.spawn(async move |this, cx| {
            let Ok(picked) = receiver.recv().await else {
                return;
            };
            let Some(picked) = picked else {
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.restore_menu_open = false;
                let lang = this.config.borrow().get().language;
                let source = match crate::profiles::read(&PathBuf::from(&picked)) {
                    Ok(source) => source,
                    Err(error) => {
                        let text = if lang.is_en() {
                            format!("Cannot read this file: {error}")
                        } else {
                            format!("这份文件读不进来：{error}")
                        };
                        this.set_profile_notice(text, cx);
                        refresh_ui(window, cx);
                        return;
                    }
                };
                let applied = this
                    .config
                    .borrow_mut()
                    .edit_draft(&source, Some(keys), &UNTOUCHED_FIELDS);
                if applied {
                    this.close_transient_popups();
                    let config = this.config.borrow().get().clone();
                    this.apply_everything(&config, Some(page), false, window, cx);
                    let text = lang
                        .pick("已导入本页配置", "Imported this page")
                        .to_string();
                    this.set_profile_notice(text, cx);
                } else {
                    let text = lang
                        .pick("这份文件里这一页和现在一样", "Nothing to import for this page")
                        .to_string();
                    this.set_profile_notice(text, cx);
                }
                refresh_ui(window, cx);
            });
        })
        .detach();
    }

    /// 页面底部那条「确定 / 取消 / 应用」：草稿模式的出口。
    ///
    /// - 确定：落盘并关窗（有改动时按钮用强调色）；
    /// - 取消：草稿整个丢掉，界面推回磁盘上那一份，再关窗；
    /// - 应用：只落盘、留在原页，**没有改动时是灰的、点不动** —— 亮起来就等于
    ///   告诉用户「这里还有东西没存」。
    fn apply_bar(&self, lang: Lang, cx: &mut Context<Self>) -> AnyElement {
        let dirty = self.config.borrow().is_dirty();
        // 临时提示（导入成功之类）借用底栏这块地方：任何一页都看得见，
        // 不用为一句「已导入」再开一条状态栏。
        let hint = match &self.profile_notice {
            Some((text, _)) => text.clone(),
            None if dirty => lang.pick("有未保存的更改", "Unsaved changes").to_string(),
            None => String::new(),
        };
        let button = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .px(px(12.))
                .py(px(4.))
                .rounded(px(theme::RADIUS_SMALL))
                .text_size(theme::fs(11.5))
                .cursor_pointer()
                .hover(|style| style.opacity(0.88))
                // 按下去立刻压暗一档：手指落下就得有回应，不然点没点上全凭猜。
                .active(|style| style.opacity(0.66))
                .child(label)
        };
        div()
            .h(px(40.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(14.))
            .border_t_1()
            .border_color(theme::border())
            .child(
                div()
                    .flex_1()
                    .text_size(theme::fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(hint),
            )
            // 确定：保存并关闭。主操作，一直用强调色；没有改动时它也是「关窗」。
            .child(
                button("settings-ok", lang.pick("确定", "OK"))
                    .bg(theme::accent())
                    .text_color(theme::text_primary())
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.save_draft(true, window, cx)
                    })),
            )
            .child(
                button("settings-cancel", lang.pick("取消", "Cancel"))
                    .bg(theme::track())
                    .text_color(theme::text_secondary())
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.cancel_draft(window, cx)
                    })),
            )
            .child(
                button("settings-apply", lang.pick("应用", "Apply"))
                    .bg(if dirty {
                        theme::accent_soft()
                    } else {
                        theme::track()
                    })
                    .when(dirty, |style| {
                        style
                            .border_1()
                            .border_color(theme::accent())
                            .text_color(theme::text_primary())
                    })
                    .when(!dirty, |style| {
                        // 灰掉：颜色压到三级文字，鼠标也不显示手型 —— 「没东西可应用」。
                        style
                            .text_color(theme::text_tertiary())
                            .cursor_default()
                    })
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        if this.config.borrow().is_dirty() {
                            this.save_draft(false, window, cx);
                        }
                    }))
                    // 亮 → 灰（刚存完）本来就该看见，但直接换底色是「啪」一下切过去；
                    // 换一个动画 id 让它淡进来，看得出是「状态变了」而不是闪了一下。
                    .with_animation(
                        ElementId::Name(
                            format!("settings-apply-{}", u8::from(dirty)).into(),
                        ),
                        Animation::new(std::time::Duration::from_millis(180)),
                        |element, delta| element.opacity(0.45 + 0.55 * delta),
                    )
                    .into_any_element(),
            )
            .into_any_element()
    }

    /// 「应用 / 保存」：草稿写进文件，再把各子系统推一遍。
    ///
    /// `close` = 保存完顺手关窗（「保存」按钮）；否则留在原页（「应用」）。
    fn save_draft(&mut self, close: bool, window: &mut Window, cx: &mut Context<Self>) {
        // 已经在淡出了（刚点过确定 / 取消）：这一下是连点，别再存一遍。
        if self.closing_at.is_some() {
            return;
        }
        // 先把还挂在输入框里的东西落进草稿：gpui 是「最上面的元素先收到事件」，
        // 点在「保存」上时根节点那个「点别处就提交」还没轮到，不补这一下，
        // 最后一次输入（数值 / 改名 / 提示文字）会漏掉。
        self.blur_rename(window, cx);
        self.commit_osd_text(window, cx);
        self.commit_tooltip_edit(window, cx);
        self.commit_app_edit(window, cx);
        self.commit_edit(window, cx);

        // 自启那三项动过才去改系统登记：别的项（颜色、字体……）不该连带把任务
        // 删了重建一遍。
        let autostart_changed = {
            let store = self.config.borrow();
            store.draft_base().is_none_or(|base| {
                Self::fields_differ(
                    store.get(),
                    base,
                    Some(&["launch_at_login", "launch_method", "run_as_admin"]),
                )
            })
        };

        // 写不进去就别装作保存好了：留着草稿、也别关窗，把原因记一笔 ——
        // 否则用户按了「保存」，窗口一关改动全没了，还查不出为什么。
        //
        // 结果必须先落进变量再 match：写成 `if let Err(e) = self.config.borrow_mut().commit_draft()`
        // 的话，那个 `RefMut` 是 if-let 的临时值，活到整个块结束；块里再
        // `self.config.borrow()` 就是「already mutably borrowed」→ panic（release 是
        // abort，用户看到的是点保存就闪退）。configure.json 只读时 100% 走到这条路。
        let committed = self.config.borrow_mut().commit_draft();
        if let Err(error) = committed {
            crate::platform::logfile::append(
                "crash.log",
                &format!("配置保存失败：{error}"),
            );
            let lang = self.config.borrow().get().language;
            self.profile_notice_seq += 1;
            self.profile_notice = Some((
                lang.pick(
                    "保存失败：改动还留在草稿里",
                    "Could not save — your changes are still here",
                )
                .to_string(),
                self.profile_notice_seq,
            ));
            window.refresh();
            cx.notify();
            return;
        }
        let config = self.config.borrow().get().clone();
        // 落盘之后档文件也更新过了（镜像），列表里的「正在使用」与「多久之前」跟着重算。
        self.reload_profiles();
        self.apply_everything(&config, None, autostart_changed, window, cx);
        if close {
            self.close_window(window, cx);
        } else {
            window.refresh();
            cx.notify();
        }
    }

    /// 把一份配置推到各个子系统。
    ///
    /// 平时是「改一项顺手推一次」，这里是一次换掉一整页（或者整份），所以得推全：
    /// 否则托盘图标 / 快捷键 / 主题会停在旧值上，看着像没生效。
    /// `scope` 限定只在某一页动过时跳过有副作用的那几项（亮度会真去写显示器）。
    fn apply_everything(
        &mut self,
        config: &Config,
        scope: Option<Page>,
        sync_autostart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let touches = |page: Page| scope.is_none_or(|only| only == page);
        crate::platform::hotkey::apply_config(config);
        // 滚轮热区：钩子线程不读配置，几何得在这儿按新配置重铺一遍。
        crate::gui::refresh_wheel_zones(config);
        crate::gui::apply_theme_extras(config);
        crate::gui::refresh_tray_icon(cx);
        crate::gui::refresh_tray_menu(cx);
        crate::gui::sync_tray_motion(cx);
        // 软件图标配色：草稿预览 / 点取消退回磁盘那份时，window 图标要跟着退回去，
        // 否则只有托盘变了、任务栏按钮还停在红底上。
        crate::platform::app_icon::set_style(config.app_icon_style);
        crate::windows::platform::refresh_app_icons();
        crate::gui::refresh_volume_cap(cx);
        // 只在面板开着时重排：这里是一次换掉一整页（甚至整份），关着就等下次弹出。
        crate::gui::refresh_flyout_size(cx);
        crate::windows::platform::set_opacity(window, crate::ui::theme::ui_opacity());
        if touches(Page::Volume) {
            crate::gui::refresh_loudness(cx);
        }
        if touches(Page::Devices) {
            // 亮度：配置里那份是「上次写下的值」，刷新一次让显示器那边重新对表。
            crate::gui::refresh_displays(cx);
            crate::gui::refresh_brightness(cx);
        }
        if touches(Page::General) && sync_autostart {
            // 自启是系统里的登记，不是配置里一个布尔：开着就按当前这份重登记，
            // 关着就把两档一起撤干净（`set_enabled` 自己管互斥）。
            //
            // 只在这一项真变过的时候动系统：`set_enabled` 是先删再建，没提权时
            // 建不回去会顺手立一个「需要管理员」的招牌 —— 为了改个颜色就弹这条
            // 提示纯属误伤。「恢复」那种预览更是一次都不碰。
            crate::platform::autostart::set_enabled(
                config.launch_method,
                config.launch_at_login,
                config.run_as_admin,
            );
        }
        repaint_theme(window, cx);
    }

    /// 配置整块换掉之后，依附在具体控件上的弹层全收掉。
    ///
    /// 设备下拉、图标选择器、字体列表、色轮都是按「点在哪一行」定位的，
    /// 那一行可能刚被恢复成别的样子，留着就是个悬空浮层。
    fn close_transient_popups(&mut self) {
        self.picker = None;
        self.icon_picker = None;
        self.font_menu = None;
        self.font_pending_scroll = None;
        self.color_wheel = None;
        self.tray_menu_open = false;
        self.donate_open = false;
        self.capturing = None;
    }

    /// 点 × 的处理：有没保存的改动先问一句，没有就直接关。
    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.config.borrow().is_dirty() {
            self.confirm_close = true;
            window.refresh();
            cx.notify();
        } else {
            self.close_window(window, cx);
        }
    }

    /// 真关窗：草稿模式到此结束（没提交的改动丢掉），窗口自己会触发清理订阅。
    fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.play_close(window, cx, |this, _, _| {
            this.config.borrow_mut().discard_draft();
        });
    }

    /// 「取消」：草稿整个丢掉，界面推回磁盘上那一份，然后关窗。
    ///
    /// 跟点 × 之后选「不保存」是同一条路，只是不再多问一句 —— 按钮上写着
    /// 「取消」，用户已经表达得很清楚了。
    fn cancel_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.play_close(window, cx, |this, window, cx| {
            this.close_transient_popups();
            if this.config.borrow_mut().discard_draft() {
                // 草稿里的改动早就预览出去了（主题、透明度、面板尺寸……），推回去。
                let config = this.config.borrow().get().clone();
                this.apply_everything(&config, None, false, window, cx);
            }
        });
    }

    /// 关窗的统一出口：先播 150ms 淡出，再把窗口摘掉。
    ///
    /// 为什么不直接 `remove_window`：窗口一帧内消失，用户看到的是「点一下就
    /// 没了」，跟闪退一模一样。整扇窗淡出去，才读得出「是正常关掉的」。
    ///
    /// `after` 是真正关窗前要做的事（丢草稿 / 把预览推回磁盘那份）。它必须
    /// 等到淡出**结束之后**才跑：`apply_everything` 里有一句
    /// `set_opacity(界面不透明度)`，在淡出中途执行会把刚暗下去的窗口又点亮一帧。
    fn play_close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        after: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.closing_at.is_some() {
            return;
        }
        // 关掉界面动画（或系统要求减少动态效果）就一帧到位，别硬塞。
        if !(self.config.borrow().get().ui_motion && !cx.reduce_motion()) {
            after(self, window, cx);
            crate::windows::platform::set_opacity(window, 0.0);
            window.remove_window();
            return;
        }
        self.closing_at = Some(std::time::Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(close_fade_ms()))
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.closing_at.is_none() {
                    return;
                }
                after(this, window, cx);
                // `after` 可能刚把窗口点回不透明度；同一帧里摘掉，不会再亮回一帧。
                crate::windows::platform::set_opacity(window, 0.0);
                window.remove_window();
            });
        })
        .detach();
    }

    /// 「设为主配置」的确认框：这一步直接覆盖 config.json，问一句再动。
    fn profile_swap_overlay(&self, lang: Lang, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.profile_swap.clone()?;
        let stem = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        let file = format!("{stem}.json");
        let target = path.clone();
        let confirm = div()
            .id("profile-swap-confirm")
            .px(px(12.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::accent())
            .text_color(theme::text_primary())
            .text_size(theme::fs(11.5))
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.replace_main_with(target.clone(), window, cx);
            }))
            .child(lang.pick("替换", "Replace"));
        let cancel = div()
            .id("profile-swap-cancel")
            .px(px(12.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .text_color(theme::text_secondary())
            .text_size(theme::fs(11.5))
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.profile_swap = None;
                window.refresh();
                cx.notify();
            }))
            .child(lang.pick("取消", "Cancel"));

        Some(
            div()
                .id("profile-swap-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgb_to_hsla(rgba(0x00000059)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.profile_swap = None;
                        window.refresh();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(360.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(16.))
                        .rounded(px(theme::RADIUS_WINDOW))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::opaque(theme::surface_elevated()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation()
                            }),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::text_primary())
                                .child(lang.pick("设为主配置", "Make it the main config")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(11.))
                                .text_color(theme::danger())
                                .child(if lang.is_en() {
                                    format!(
                                        "{file} becomes the main config and its file is removed from Configs. The current main config is not kept."
                                    )
                                } else {
                                    format!(
                                        "{file} 会成为主配置，文件从 Configs 里移走；原来的主配置不再保留。"
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(confirm)
                                .child(cancel),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 「删除」的确认框：删掉的文件找不回来，问一句再动。
    ///
    /// 以前是行内「再点一次确认」，那颗按钮会把整行撑开、把别的按钮挤走，
    /// 而且点错了没有退路（再点一下「删除」又换回来，看不出哪一下算数）。
    fn profile_delete_overlay(&self, lang: Lang, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.profile_pending_delete.clone()?;
        let stem = path
            .file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_string();
        let file = format!("{stem}.json");
        let target = path.clone();
        let confirm = div()
            .id("profile-delete-confirm")
            .px(px(12.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .text_color(theme::danger())
            .text_size(theme::fs(11.5))
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.confirm_delete_profile(target.clone(), window, cx);
            }))
            .child(lang.pick("删除", "Delete"));
        let cancel = div()
            .id("profile-delete-cancel")
            .px(px(12.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .text_color(theme::text_secondary())
            .text_size(theme::fs(11.5))
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.profile_pending_delete = None;
                window.refresh();
                cx.notify();
            }))
            .child(lang.pick("取消", "Cancel"));

        Some(
            div()
                .id("profile-delete-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgb_to_hsla(rgba(0x00000059)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        // 点背板 = 取消，跟「取消」那颗一样。
                        cx.stop_propagation();
                        this.profile_pending_delete = None;
                        window.refresh();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(360.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(16.))
                        .rounded(px(theme::RADIUS_WINDOW))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::opaque(theme::surface_elevated()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation()
                            }),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::text_primary())
                                .child(lang.pick("删除配置", "Delete profile")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(11.))
                                .text_color(theme::text_secondary())
                                .child(if lang.is_en() {
                                    format!("{file} will be deleted. This cannot be undone.")
                                } else {
                                    format!("{file} 会被删掉，删了找不回来。")
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(confirm)
                                .child(cancel),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 「副本」弹窗：复制之前先把名字定了，回车或点「复制」才真的写文件。
    ///
    /// 名字框默认填好「X 副本」，嫌长就直接改，不用复制完再去点铅笔改一遍。
    fn profile_copy_overlay(&self, lang: Lang, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (from, buffer) = self.profile_copy.clone()?;
        let source = match from.as_deref() {
            Some(path) => path
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_string(),
            None => lang.pick("主配置", "Main config").to_string(),
        };
        // 空着就在框里用灰字写默认名：看着是个名字，敲字就直接替掉。
        let placeholder = Self::duplicate_name(from.as_deref(), &self.profile_names(), lang);
        let confirm = div()
            .id("profile-copy-confirm")
            .px(px(12.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::accent())
            .text_color(theme::text_primary())
            .text_size(theme::fs(11.5))
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.confirm_duplicate_profile(window, cx);
            }))
            .child(lang.pick("复制", "Copy"));
        let cancel = div()
            .id("profile-copy-cancel")
            .px(px(12.))
            .py(px(4.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::track())
            .text_color(theme::text_secondary())
            .text_size(theme::fs(11.5))
            .cursor_pointer()
            .hover(|style| style.opacity(0.88))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_profile_copy(window, cx);
            }))
            .child(lang.pick("取消", "Cancel"));

        Some(
            div()
                .id("profile-copy-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgb_to_hsla(rgba(0x00000059)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.close_profile_copy(window, cx);
                    }),
                )
                .child(
                    div()
                        .w(px(360.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(16.))
                        .rounded(px(theme::RADIUS_WINDOW))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::opaque(theme::surface_elevated()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation()
                            }),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::text_primary())
                                .child(lang.pick("复制配置", "Duplicate profile")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(11.))
                                .text_color(theme::text_secondary())
                                .child(if lang.is_en() {
                                    format!(
                                        "A copy of {source} goes into Configs. Type a name below; left empty it becomes “{placeholder}”."
                                    )
                                } else {
                                    format!(
                                        "从 {source} 复制一份放进 Configs，名字在下面直接改；留空就叫「{placeholder}」。"
                                    )
                                }),
                        )
                        .child(
                            div()
                                .w_full()
                                .px(px(8.))
                                .py(px(5.))
                                .rounded(px(theme::RADIUS_SMALL))
                                .bg(theme::track())
                                .child(self.profile_name_field(
                                    "copy",
                                    &buffer,
                                    &placeholder,
                                    12.,
                                    cx,
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(theme::fs(10.))
                                        .text_color(theme::text_tertiary())
                                        .child(lang.pick(
                                            "回车确定 · Esc 取消",
                                            "Enter to copy · Esc to cancel",
                                        )),
                                )
                                .child(confirm)
                                .child(cancel),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 收起副本弹窗，草稿一起丢掉（点背板 / 取消都走这里）。
    fn close_profile_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_copy = None;
        self.text_marked = None;
        refresh_ui(window, cx);
    }

    /// 「有未保存的更改」确认框：保存 / 不保存 / 取消。
    fn confirm_close_overlay(&self, lang: Lang, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.confirm_close {
            return None;
        }
        let button = |id: &'static str,
                      label: &'static str,
                      answer: CloseAnswer,
                      cx: &mut Context<Self>| {
            let primary = answer == CloseAnswer::Save;
            let mut element = div()
                .id(SharedString::from(id))
                .px(px(12.))
                .py(px(4.))
                .rounded(px(theme::RADIUS_SMALL))
                .text_size(theme::fs(11.5))
                .cursor_pointer()
                .hover(|style| style.opacity(0.88))
                // 和底栏那三颗同一套按下反馈。
                .active(|style| style.opacity(0.66));
            element = if primary {
                element.bg(theme::accent()).text_color(theme::text_primary())
            } else {
                element
                    .bg(theme::track())
                    .text_color(theme::text_secondary())
            };
            element
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    match answer {
                        // 取消 = 什么都不做，接着改。
                        CloseAnswer::Cancel => {
                            this.confirm_close = false;
                            window.refresh();
                            cx.notify();
                        }
                        CloseAnswer::Save => {
                            this.confirm_close = false;
                            this.save_draft(true, window, cx);
                        }
                        CloseAnswer::Discard => {
                            this.confirm_close = false;
                            // 不保存 = 把草稿丢掉，界面上预览出去的东西也跟着弹回去。
                            this.cancel_draft(window, cx);
                        }
                    }
                }))
                .child(label)
                .into_any_element()
        };

        Some(
            div()
                .id("close-confirm-backdrop")
                .absolute()
                .left(px(0.))
                .top(px(0.))
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgb_to_hsla(rgba(0x00000059)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                        // 点背板 = 取消（跟「取消」那颗一样），别把窗口关掉。
                        cx.stop_propagation();
                        this.confirm_close = false;
                        window.refresh();
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .w(px(324.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .p(px(16.))
                        .rounded(px(theme::RADIUS_WINDOW))
                        .border_1()
                        .border_color(theme::border_strong())
                        .bg(theme::opaque(theme::surface_elevated()))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|_, _: &gpui::MouseDownEvent, _, cx| {
                                cx.stop_propagation()
                            }),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(13.))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::text_primary())
                                .child(lang.pick("有未保存的更改", "Unsaved changes")),
                        )
                        .child(
                            div()
                                .text_size(theme::fs(11.))
                                .text_color(theme::text_secondary())
                                .child(lang.pick(
                                    "关掉设置窗，这些改动就没了。",
                                    "Closing the settings window discards them.",
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(8.))
                                .child(button(
                                    "close-save",
                                    lang.pick("保存", "Save"),
                                    CloseAnswer::Save,
                                    cx,
                                ))
                                .child(button(
                                    "close-discard",
                                    lang.pick("不保存", "Don't save"),
                                    CloseAnswer::Discard,
                                    cx,
                                ))
                                .child(button(
                                    "close-cancel",
                                    lang.pick("取消", "Cancel"),
                                    CloseAnswer::Cancel,
                                    cx,
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    /// 当前页的内容：每页一个滚动区，滚动位置各自记住。
    fn page_view(
        &self,
        config: &Config,
        lang: Lang,
        snapshot: &Snapshot,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let render_at = std::time::Instant::now();
        let scroll = self.scrolls[self.page.index()].clone();
        // 换页 / 换页签时内容淡入并轻轻上浮一点。开关在「外观 → 界面 → 界面动效」，
        // 关掉就一帧到位，不做任何过渡。
        //
        // 连点导航时不播：上一次的淡入还没收尾，再起一段新的只会让画面一直在半透明
        // 里打转，看着像「点了没反应」。这时直接一帧到位（见 `bump_page_anim`）。
        let motion = self.config.borrow().get().ui_motion
            && !cx.reduce_motion()
            && !self.page_fade_skip.get();
        let anim_id = format!("settings-page-in-{}", self.page_anim.get());
        let build_at = std::time::Instant::now();
        let sections = match self.page {
            Page::General => self.general_page(config, lang, snapshot, cx),
            Page::Devices => self.devices_page(config, lang, snapshot, cx),
            Page::Appearance => self.appearance_page(config, lang, snapshot, cx),
            Page::Volume => self.volume_page(config, lang, snapshot, cx),
            Page::Panel => self.panel_page(config, lang, snapshot, cx),
            Page::Tray => self.tray_page(config, lang, snapshot, cx),
            Page::Shortcuts => self.shortcuts_page(config, lang, cx),
            Page::Triggers => self.triggers_page(config, lang, cx),
            Page::Osd => self.osd_page(config, lang, cx),
            Page::Blocklist => self.blocklist_page(config, lang, cx),
            Page::Profiles => self.profiles_page(lang, cx),
            Page::About => self.about_page(lang, window, cx),
        };
        if fps_probe_enabled() {
            // 累积到下一批 fps 一并报：单次构建的绝对值看不出趋势。
            let ms = build_at.elapsed().as_secs_f64() * 1000.0;
            self.build_ms.set(self.build_ms.get() + ms);
            self.build_n.set(self.build_n.get() + 1);
            // 从 render 进门到这里（≈"我们自己"的部分，不含 gpui 的布局 / 绘制 / 合成）。
            self.render_ms
                .set(self.render_ms.get() + render_at.elapsed().as_secs_f64() * 1000.0);
        }
        let body = div()
            .id("settings-page")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .relative()
            .flex()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "settings-page-scroll-{}",
                        self.page.id()
                    )))
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&scroll)
                    .on_scroll_wheel(cx.listener(|_, _, _, cx| cx.notify()))
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .children(sections),
            )
            // 滚动条单独占一条槽：内容在它左边结束，怎么滚都不会压上来。
            .child(
                div()
                    .w(px(SCROLLBAR_GUTTER))
                    .h_full()
                    .flex_none()
                    .flex()
                    .justify_center()
                    .child(self.scrollbar_column(&scroll, 1, self.font_menu.is_none())),
            );
        if !motion {
            return body.into_any_element();
        }
        // `PAGE_FADE_MS`、三次缓出（`page_easing`）：起手有点速度、结尾慢慢收住，
        // 整段时间里都看得见变化。关窗那段动画就是这一段倒过来播（见 `render`），
        // 所以两处必须共用同一组数值。
        //
        // 位移用 `relative().top()`（只挪画上去的位置，不参与布局），
        // 淡入过程中不会反复折算滚动区高度，不会引发布局抖一下。
        body.with_animation(
            ElementId::Name(anim_id.into()),
            Animation::new(std::time::Duration::from_millis(PAGE_FADE_MS))
                .with_easing(page_easing),
            move |element, delta| {
                element
                    .opacity(delta)
                    .relative()
                    .top(px(PAGE_RISE_PX * (1.0 - delta)))
            },
        )
        .into_any_element()
    }
}

impl Render for Settings {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 帧间隔统计（`dist/settings_fps.on` 存在时才真的记）：记的是「上一帧
        // render 开始 → 这一帧开始」，也就是重绘节奏 —— 用户说「卡」量的就是这个。
        if fps_probe_enabled() {
            let now = std::time::Instant::now();
            if let Some(last) = self.fps_at.replace(Some(now)) {
                self.fps_spans
                    .borrow_mut()
                    .push(now.saturating_duration_since(last).as_secs_f32() * 1000.0);
                self.flush_fps();
            }
        }
        self.remember_size(window, cx);

        // 关窗动画：把打开时那段淡入**倒过来播** —— 同样是 200ms、同样三次缓出，
        // 内容一边淡出一边往下沉 [`PAGE_RISE_PX`]，收尾刚好落到 0（见 `page_easing`）。
        //
        // 淡出压的是整窗 alpha（界面不透明度是基准，用户把它调低过也一样从「现在
        // 这么亮」淡到 0）：窗口本身是分层的（`apply_everything` 一直在用
        // `set_opacity`），这一步不用改布局。下沉只是把画上去的位置往下挪，
        // 也不动布局。
        //
        // alpha 是 Win32 直接设的，不会自己推进 —— 得靠每帧 notify 再跑一次 render。
        let closing = self.closing_at.map(|started| {
            let total = close_fade_ms() as f32 / 1000.0;
            let progress = (started.elapsed().as_secs_f32() / total).clamp(0.0, 1.0);
            page_easing(progress)
        });
        if let Some(eased) = closing {
            crate::windows::platform::set_opacity(
                window,
                crate::ui::theme::ui_opacity() * (1.0 - eased),
            );
            let this = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        }
        let sink = closing.map_or(0.0, |eased| PAGE_RISE_PX * eased);

        let config = self.config.borrow().get().clone();
        let lang = config.language;
        let snapshot = self.snapshot.borrow().clone();
        let viewport = window.viewport_size();

        // 图标切回「喇叭」时数字字体那一整段会收起来，弹出层也得跟着关，
        // 否则会留一个悬空的下拉框。
        if !matches!(config.tray_icon_style, TrayIconStyle::Number)
            && matches!(self.font_menu, Some((FontTarget::TrayNumber, _, _)))
        {
            self.font_menu = None;
            self.font_pending_scroll = None;
            self.font_filter.clear();
        }
        // 设备图标选择器长在设备行上，离开这一页就没地方可依附了。
        if self.page != Page::Devices {
            self.icon_picker = None;
        }
        // 捐赠浮层开在「关于」页，翻到别页还盖着就成了遮面板的一块黑。
        if self.page != Page::About {
            self.donate_open = false;
        }
        // 设备下拉的两行都挂在开关下面：开关一关，行没了，下拉也得收。
        if let Some((which, _, _)) = self.picker {
            let alive = match which {
                DevicePicker::StartupDefault => config.startup.set_default_device,
                DevicePicker::BoundDevice => {
                    config.volume_cap.enabled && !config.volume_cap.device_id.is_empty()
                }
                DevicePicker::AddDeviceState => config.startup.device_state_mode.uses_list(),
                DevicePicker::AddAppVolume => config.startup.set_app_volumes,
            };
            if !alive {
                self.picker = None;
            }
        }

        // 滚动条的尺寸得等布局跑完才有（`bounds` 首帧是空的）。
        // 只要还没拿到就补一帧；拿到之后就不补了，不会一直重绘。
        if self.scrolls[self.page.index()]
            .bounds()
            .size
            .height
            .as_f32()
            <= 1.0
            || (self.font_menu.is_some() && self.font_scroll.bounds().size.height.as_f32() <= 1.0)
        {
            let this = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        }

        // 律动预览是活的：只有停在托盘页、且当前用的是「动态」图标时才逐帧推进，
        // 别的页面上不白白重绘这一整扇窗。
        if matches!(self.page, Page::Tray)
            && matches!(config.tray_icon_style, TrayIconStyle::Dynamic)
            && self.tray_motion_state.borrow().len() == 4
        {
            let this = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
        }

        let sidebar = self.sidebar(lang, cx);
        let page = self.page_view(&config, lang, &snapshot, window, cx);
        let font_menu = self.font_menu_overlay(&config, lang, viewport, cx);
        let color_wheel = self.color_wheel_overlay(lang, viewport, cx);
        let device_menu = self.device_menu_overlay(&config, lang, &snapshot, viewport, cx);
        let icon_picker = self.icon_picker_overlay(&config, lang, viewport, cx);
        let tray_menu = self.tray_menu_overlay(&config, &snapshot.devices, lang, viewport, cx);
        let restore_menu = self.restore_menu_overlay(&config, lang, cx);
        let confirm_close = self.confirm_close_overlay(lang, cx);
        let profile_swap = self.profile_swap_overlay(lang, cx);
        let profile_delete = self.profile_delete_overlay(lang, cx);
        let profile_copy = self.profile_copy_overlay(lang, cx);
        let apply_bar = self.apply_bar(lang, cx);
        let donate = self.donate_overlay(lang, cx);

        // 外层只管占满窗口 + 接事件：**不画底色、也不做位移**。
        // 布局根节点的相对位移会被丢掉（taffy 的根节点没有父级可偏移，`.top()`
        // 落在它身上不生效 —— 实测关窗时内容一动都不动），所以底色和下沉都得
        // 放在里面那层子节点上，见下面 `settings-body`。
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            // 用户自选的界面字体：挂在根节点上，整棵树里没指定字体的文字都跟着变
            // （gpui 的文本样式是往下继承的）。空串 = 跟随系统，这时这一条不生效。
            .when_some(theme::ui_font(), |style, family| style.font_family(family))
            // 界面字重同理：常规（400）时不写这一条，省掉一层对每个文本的覆盖。
            .when_some(theme::ui_font_weight(), |style, weight| {
                style.font_weight(weight)
            })
            // 录快捷键时键盘事件只在有焦点的元素上派发，根节点就是那个焦点宿主；
            // 点别处（鼠标按下冒泡到这里）则视为放弃这一轮录制。
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // Ctrl+Z：撤销当前输入框的上一步（每个输入框自己一份栈）。
                // 放在最前面 —— 不然会被下面各输入框的「接在末尾」逻辑当成普通字符。
                // 多行模板编辑器的撤销在它自己的按键处理里（按行记）。
                if event.keystroke.key == "z"
                    && event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.shift
                    && this.undo_text_edit(cx)
                {
                    cx.stop_propagation();
                    return;
                }
                // 字体弹层的搜索框最先：弹层开着时键盘就是用来筛字体的。
                if this.handle_font_filter_key(event, window, cx) {
                    return;
                }
                // 设备改名 / 子菜单改名最优先：这时候按键都是名字的一部分。
                if this.handle_device_rename_key(event, window, cx) {
                    return;
                }
                if this.handle_tray_rename_key(event, window, cx) {
                    return;
                }
                if this.handle_osd_text_key(event, window, cx) {
                    return;
                }
                // 关于页：Gitee 仓库 / 代理两行的手输。
                if this.handle_update_field_key(event, window, cx) {
                    return;
                }
                // 黑名单的手动输入框：回车把这一行加进名单。
                if this.handle_block_name_key(event, window, cx) {
                    return;
                }
                // 模板编辑器优先：回车是换行，不是确认。
                if this.handle_tooltip_key(event, window, cx) {
                    return;
                }
                // 应用音量名单里的就地输入（数字）。
                if this.handle_app_edit_key(event, window, cx) {
                    return;
                }
                // 配置页：改名 / 新建时就地输入。
                if this.handle_profile_key(event, window, cx) {
                    return;
                }
                // 色号输入框：这时候按键是十六进制字符，不是快捷键。
                if this.handle_color_key(event, window, cx) {
                    return;
                }
                // 手动填数值优先：这时候按键是数字，不是快捷键。
                if this.handle_edit_key(event, window, cx) {
                    return;
                }
                this.handle_capture_key(event, window, cx);
            }))
            // 色轮 / 色相条的拖拽**不在这里**：它挂在 `ui::picker` 的窗口级监听上，
            // 根节点这条会被子控件的 stop_propagation 截断，光标移出方块也会断。
            // 改名失焦落盘挂在**捕获相位**上。
            //
            // 冒泡相位靠不住：子控件只要 `stop_propagation()`（页签、开关、下拉、
            // 滚动条、**别的设备行 / 显示器行**都这么干），这一下就传不到根节点，
            // 于是「点某些地方名字就没存上」—— 尤其常见的是改完 A 的名字直接去点
            // B，A 那格被替换成新的空草稿，敲的字全丢。
            // 捕获相位从根往下走，谁都拦不住。点在输入框自己身上不算失焦。
            .capture_any_mouse_down(cx.listener(
                |this, event: &gpui::MouseDownEvent, window, cx| {
                    // 数值框：点别处就把填的数字收下（当作确认）。
                    //
                    // 放在捕获相位而不是冒泡相位 —— 托盘菜单弹层为了「点面板不算
                    // 点空白」把按下事件 `stop_propagation` 收了，冒泡那条路根本走不到
                    // 根节点，于是弹层里那个宽度框敲完点哪都退不出去、值也不落。
                    // 点在框自己身上不算失焦（拖光标 / 再看一眼都还要接着编）。
                    if this.editing.is_some() {
                        this.commit_number_if_outside(event.position, window, cx);
                    }
                    // 关于页的代理两格同理：点在框里是在放光标 / 拖选区，不算失焦。
                    if this.update_edit.is_some() {
                        let inside = [&this.update_host_bounds, &this.update_port_bounds]
                            .iter()
                            .filter_map(|cell| cell.get())
                            .any(|bounds| bounds.contains(&event.position));
                        if !inside {
                            this.commit_update_field(window, cx);
                        }
                    }
                    // 配置档的三个名字输入框：点在框里是在放光标、拖选区，不能算「点别处」。
                    // 以前这里无条件清 `profile_new`，点一下输入框自己编辑状态就没了。
                    let editing_name = this.profile_rename.is_some()
                        || this.profile_new.is_some()
                        || this.profile_copy.is_some();
                    if editing_name {
                        if let Some(bounds) = this.rename_bounds.get() {
                            if bounds.contains(&event.position) {
                                return;
                            }
                        }
                    }
                    // 配置页的改名：敲完名字随手点别处就该算数（回车只是另一条路）。
                    // 改名没有「占位」概念，缓冲里永远是当前名字，点别处提交不会误清。
                    if this.profile_rename.is_some() {
                        this.commit_profile_rename(window, cx);
                    }
                    // 新建那一行反过来：点到别处就收起来，不能凭一下误点就往
                    // `Configs/` 里多塞一份档；要建还是回车。
                    if this.profile_new.is_some() {
                        this.profile_new = None;
                        this.profile_anchor = None;
                        refresh_ui(window, cx);
                    }
                    if this.device_rename.is_none() && this.display_rename.is_none() {
                        return;
                    }
                    // `rename_bounds` 由输入框的测量画布每帧写回（窗口坐标，
                    // 画布是 `size_full` 的，所以就是整格输入区的矩形）。
                    if let Some(bounds) = this.rename_bounds.get() {
                        if bounds.contains(&event.position) {
                            return;
                        }
                    }
                    this.blur_rename(window, cx);
                },
            ))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseDownEvent, window, cx| {
                    // 点别处：数值照单全收（当作确认），快捷键录制直接放弃。
                    // 改名的落盘在捕获相位已经做过一次（见上面的 `capture_any_mouse_down`），
                    // 这里再兜一次 —— 走冒泡时它多半已经被子控件吞掉了，兜不住就算了。
                    this.blur_rename(window, cx);
                    // 关于页的代理两格：点别处就当作确认（回车只是另一条路）。
                    this.commit_update_field(window, cx);
                    this.commit_osd_text(window, cx);
                    // 黑名单那个框例外：点别处只交回键盘，草稿留着，
                    // 要真加进名单得点「添加」或回车。
                    this.blur_block_name(cx);
                    this.commit_tooltip_edit(window, cx);
                    this.commit_app_edit(window, cx);
                    this.commit_edit(window, cx);
                    this.cancel_capture(window, cx);
                }),
            )
            .child(
                // 内容层：真正画出来的东西都在这里。
                //
                // 单独包一层是为了关窗时的「下沉」—— 布局根节点的相对位移会被丢掉
                // （taffy 的根节点没有父级可偏移，`.top()` 落在它身上不生效），
                // 所以底色和位移都得放在这层子节点上。
                div()
                    .id("settings-body")
                    .size_full()
                    .relative()
                    // 关窗时整体往下沉（`sink` 由已过去的毫秒数算出来，平时是 0）：
                    // 这正是打开时内容「上浮 10px」那一段的镜像。
                    .top(px(sink))
                    .flex()
                    .flex_col()
                    // 这扇窗的底色要不透明：主题的 `surface` 留了 3% 透光，
                    // 不透明度给到 100% 时还会隐隐透出桌面。窗口级透明由 `ui_opacity` 管。
                    .bg(theme::surface_window())
                    .child(
                        div()
                            .h(px(42.))
                            .px(px(14.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .border_b_1()
                            .border_color(theme::border())
                            .child(
                                // 窗口是无边框自绘的，标题区域自己接管拖动（不含关闭按钮）。
                                //
                                // 拖动**等鼠标真动起来才开始**：按下就走系统的标题栏拖动环，
                                // 那个模态环会把双击的第二下吞掉 —— 双击永远收不到 `click_count == 2`。
                                div()
                                    .id("settings-titlebar")
                                    .flex_1()
                                    .h_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .on_mouse_down(
                                        gpui::MouseButton::Left,
                                        cx.listener(|this, event: &gpui::MouseDownEvent, window, _| {
                                            if event.click_count >= 2 {
                                                // 双击标题栏 = 最大化 / 还原，跟系统标题栏一个手感。
                                                this.titlebar_armed = false;
                                                window.zoom_window();
                                            } else {
                                                this.titlebar_armed = true;
                                            }
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(
                                        |this, event: &gpui::MouseMoveEvent, window, _| {
                                            if this.titlebar_armed
                                                && event.pressed_button == Some(gpui::MouseButton::Left)
                                            {
                                                this.titlebar_armed = false;
                                                window.start_window_move();
                                            }
                                        },
                                    ))
                                    .on_mouse_up(
                                        gpui::MouseButton::Left,
                                        cx.listener(|this, _, _, _| this.titlebar_armed = false),
                                    )
                                    .child(icon("settings", 15.0, theme::text_secondary()))
                                    .child(
                                        div()
                                            .text_size(theme::fs(13.))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme::text_primary())
                                            .child(lang.pick("Bolume 设置", "Bolume Settings")),
                                    ),
                            )
                            .child(
                                // 三横杠：恢复更改 / 恢复出厂设置。所有页都在同一个位置
                                // （三颗窗口按钮左边），菜单里的「本页」跟着当前页走。
                                div()
                                    .id("settings-restore-menu")
                                    .size(px(24.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(theme::RADIUS_SMALL))
                                    .cursor_pointer()
                                    .when(self.restore_menu_open, |style| {
                                        style.bg(theme::accent_soft())
                                    })
                                    .hover(|style| style.bg(theme::surface_hover()))
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, window, cx| {
                                            this.restore_menu_open = !this.restore_menu_open;
                                            window.refresh();
                                            cx.notify();
                                        },
                                    ))
                                    .child(icon("menu", 14.0, theme::text_secondary())),
                            )
                            .child(
                                // 窗口按钮：最小化 / 最大化-还原 / 关闭。
                                // 窗口是 `WindowDecorations::Client`（系统标题栏被去掉），
                                // 这三颗都得自己画、自己接。
                                titlebar_button("settings-min", "minimize")
                                    .on_click(|_, window, _| window.minimize_window()),
                            )
                            .child(
                                titlebar_button(
                                    "settings-max",
                                    if window.is_maximized() {
                                        "restore"
                                    } else {
                                        "maximize"
                                    },
                                )
                                .on_click(|_, window, _| window.zoom_window()),
                            )
                            .child(
                                titlebar_button("settings-close", "close")
                                    .on_click(cx.listener(
                                        |this, _: &ClickEvent, window, cx| this.request_close(window, cx),
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h_0()
                            .child(sidebar)
                            // 右半边是「页面 + 底部应用栏」：栏只横跨内容区，
                            // 侧栏那条从标题栏一直通到底，不被切开。
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .child(page)
                                    .child(apply_bar),
                            ),
                    )
                    // 弹出层永远在最后：盖在侧栏和页面上，但不改窗口尺寸。
                    .children(font_menu)
                    .children(device_menu)
                    .children(icon_picker)
                    .children(tray_menu)
                    // 色轮最后挂：它就是当前焦点，别的弹层都该被它盖住。
                    .children(color_wheel)
                    // 恢复菜单挂在模态之下：捐赠浮层开着时不该还能点它。
                    .children(restore_menu)
                    // 捐赠浮层是模态，压在所有弹层之上。
                    .children(donate)
                    // 互换配置的确认框也是模态，压在捐赠浮层之上。
                    .children(profile_swap)
                    // 删除配置的确认框和它同一层（两个不会同时开）。
                    .children(profile_delete)
                    // 复制配置的弹窗（带名字输入）也是同一层。
                    .children(profile_copy)
                    // 「有未保存的更改」是关窗前的最后一问，压在最上面。
                    .children(confirm_close)
            )
    }
}

/// 设置页帧耗时探针开着没有（认哨兵文件，和 `trace.on` 一个路子）。
///
/// 计划任务起的常驻实例拿不到 shell 的环境变量，所以只认文件；判一次就缓存。
fn fps_probe_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("BOLUME_SETTINGS_FPS").is_some()
            || std::path::Path::new("settings_fps.on").exists()
            || std::path::Path::new("dist/settings_fps.on").exists()
    })
}

/// 标题栏上的一颗窗口按钮（最小化 / 最大化 / 关闭）。
///
/// 三颗长得一样，只有图标和动作不同：24×24 的方形热区、悬停浅底，
/// 和面板里的其它小按钮同一套手感。
fn titlebar_button(id: &'static str, name: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(SharedString::from(id))
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(theme::RADIUS_SMALL))
        .cursor_pointer()
        .hover(|style| style.bg(theme::surface_hover()))
        .child(icon(name, 14.0, theme::text_secondary()))
}

/// 子菜单名字最多几个字。
const MAX_NAME_CHARS: usize = 24;
/// 设备名字最多几个字（系统原名经常就很长，给宽一点）。
const MAX_DEVICE_NAME_CHARS: usize = 48;

/// 按 UTF-16 计的长度（输入法 / 平台层用的都是这个单位）。
fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

/// 按 UTF-16 下标切一段字符串（越界自动夹紧）。
fn utf16_slice(text: &str, range: std::ops::Range<usize>) -> String {
    let mut out = String::new();
    let mut index = 0usize;
    for ch in text.chars() {
        let len = ch.len_utf16();
        if index >= range.start && index + len <= range.end {
            out.push(ch);
        }
        index += len;
    }
    out
}

/// 一段文字在给定字号下有多宽（逻辑像素）。
fn text_width(text: &str, size: f32, window: &mut Window) -> f32 {
    if text.is_empty() {
        return 0.0;
    }
    let font = window.text_style().font();
    let run = gpui::TextRun {
        len: text.len(),
        font,
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
        letter_spacing: None,
    };
    window
        .text_system()
        .layout_line(text, px(size), &[run], None)
        .width
        .as_f32()
}

/// 在光标处插入一段文字，返回「新串 + 新光标」（超长按 `max_chars` 截断）。
/// 这一轮改名要不要真写进配置。
///
/// `explicit` = 用户按了回车：空内容算「恢复系统原名」，这是目前唯一能删掉别名的入口。
/// 否则（点别处 / 失焦）：只有真敲了字才写 —— 空着说明用户什么都没表达，
/// 不能因为「点了一下别的地方」就把已有别名抹掉。
fn rename_applies(name: &str, explicit: bool) -> bool {
    explicit || !name.trim().is_empty()
}

fn rename_insert_at(text: &str, cursor: usize, insert: &str, max_chars: usize) -> (String, usize) {
    let len = utf16_len(text);
    let at = cursor.min(len);
    let prefix = utf16_slice(text, 0..at);
    let suffix = utf16_slice(text, at..len);
    let room = max_chars.saturating_sub(prefix.chars().count() + suffix.chars().count());
    let inserted: String = insert
        .chars()
        .filter(|ch| !ch.is_control())
        .take(room)
        .collect();
    let inserted_len = utf16_len(&inserted);
    (format!("{prefix}{inserted}{suffix}"), at + inserted_len)
}

/// 按光标删一个字：`forward` 真 = 删光标后面（Delete），假 = 删前面（退格）。
///
/// 到头了返回 `None`（调用方什么都不用做）。
fn rename_delete_at(text: &str, cursor: usize, forward: bool) -> Option<(String, usize)> {
    let len = utf16_len(text);
    let at = cursor.min(len);
    let (start, end) = if forward {
        if at >= len {
            return None;
        }
        (at, at + next_char_len(text, at))
    } else {
        if at == 0 {
            return None;
        }
        (at - prev_char_len(text, at), at)
    };
    let next = format!(
        "{}{}",
        utf16_slice(text, 0..start),
        utf16_slice(text, end..len)
    );
    Some((next, start))
}

/// 第 `at` 个 UTF-16 位置上那个字占几位（代理对 = 2）。
fn next_char_len(text: &str, at: usize) -> usize {
    let mut index = 0;
    for ch in text.chars() {
        if index >= at {
            return ch.len_utf16();
        }
        index += ch.len_utf16();
    }
    0
}

/// 紧挨在 `at` 前面那个字占几位（退格 / 左移用）。
fn prev_char_len(text: &str, at: usize) -> usize {
    let mut index = 0;
    for ch in text.chars() {
        if index + ch.len_utf16() == at {
            return ch.len_utf16();
        }
        index += ch.len_utf16();
    }
    at.min(1)
}

/// 点击位置（相对文字左端）落在第几个 UTF-16 下标上。
/// 取「离得最近的那个字边界」：点在字的前半格就落到它前面，后半格落到它后面。
fn index_at_x(text: &str, x: f32, size: f32, window: &mut Window) -> usize {
    if x <= 0.0 {
        return 0;
    }
    let mut width = 0.0f32;
    let mut index = 0usize;
    for ch in text.chars() {
        let mut buffer = [0u8; 4];
        let width_of_char = text_width(ch.encode_utf8(&mut buffer), size, window);
        if x < width + width_of_char / 2.0 {
            return index;
        }
        width += width_of_char;
        index += ch.len_utf16();
    }
    index
}

/// 重命名输入框的输入法通道。
///
/// 这套界面是自绘的，`on_key_down` 只能拿到按键（`ToUnicode` 对输入法拼出来的字返回空），
/// 所以中文必须走平台层的 `PlatformInputHandler`：绘制时在名字那一格挂一个
/// `ElementInputHandler`，Windows 的 `WM_IME_COMPOSITION` / `WM_CHAR` 就会落到这里。
///
/// 目标只有一个：`tray_rename` 里那个字符串。光标永远在末尾，没有选区，
/// 正在拼的那一段记在 `text_marked` 里 —— 输入法每更新一次候选就从
/// 那个范围整体替换，提交时再换成最终文字。
impl gpui::EntityInputHandler for Settings {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let buffer = self.text_edit()?;
        let len = utf16_len(buffer);
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        *adjusted_range = Some(start..end);
        Some(utf16_slice(buffer, start..end))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        let buffer = self.text_edit()?;
        let len = utf16_len(buffer);
        // 配置档名字框有选区：告诉输入法整段替换（拼音上屏时直接顶掉选中的字）。
        if let Some((start, end)) = self.profile_selection() {
            return Some(gpui::UTF16Selection {
                range: start..end,
                reversed: self
                    .profile_anchor
                    .is_some_and(|anchor| anchor > self.profile_caret),
            });
        }
        // 设备改名有光标：告诉输入法「就在这一格插入」，中文候选才会落对地方；
        // 其余几个框仍按末尾处理。
        let pos = if self.caret_rename() {
            self.rename_cursor.min(len)
        } else if self.profile_edit_text().is_some() {
            self.profile_caret.min(len)
        } else {
            len
        };
        Some(gpui::UTF16Selection {
            range: pos..pos,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        self.text_marked.clone()
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.text_marked.take().is_some() {
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_rename_range(range, text, false, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<std::ops::Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_rename_range(range, new_text, true, cx);
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: gpui::Bounds<gpui::Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<gpui::Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if !self.caret_rename() && self.profile_edit_text().is_none() {
            return None;
        }
        let buffer = self.text_edit()?.to_string();
        let bounds = self.rename_bounds.get()?;
        let x = point.x.as_f32() - bounds.origin.x.as_f32();
        Some(index_at_x(&buffer, x, theme::fs(12.5).as_f32(), window))
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        match self.text_edit() {
            Some(text) => Some(utf16_len(text)),
            // 关于页那两格不算在 `text_edit()` 里（自己管光标），得单独报长度。
            None => self.update_edit.as_ref().map(|edit| utf16_len(&edit.text)),
        }
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // 只有真的在编辑某个名字时才接管文字输入（其余时候让系统关掉输入法）。
        self.text_edit().is_some() || self.update_edit.is_some()
    }
}

/// 把一段文字换进重命名缓冲，返回新内容与「正在拼的候选字」范围。
///
/// `range` 为空时优先用 `marked`（输入法上一次的候选字范围），再退到末尾；
/// 这样输入法每更新一次候选都是整体替换，不会把拼音字母一个个堆进去。
fn rename_apply(
    current: &str,
    marked: Option<std::ops::Range<usize>>,
    range: Option<std::ops::Range<usize>>,
    text: &str,
    mark: bool,
    max_chars: usize,
) -> (String, Option<std::ops::Range<usize>>) {
    let len = utf16_len(current);
    let range = range.or(marked).unwrap_or(len..len);
    let start = range.start.min(len);
    let end = range.end.min(len).max(start);

    let prefix = utf16_slice(current, 0..start);
    let suffix = utf16_slice(current, end..len);
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    let room = max_chars.saturating_sub(prefix.chars().count() + suffix.chars().count());
    let inserted: String = text.chars().take(room).collect();
    let inserted_len = utf16_len(&inserted);

    let mut next = prefix;
    next.push_str(&inserted);
    next.push_str(&suffix);
    (next, mark.then_some(start..start + inserted_len))
}

impl Settings {
    /// 把一段文字换进重命名缓冲：`mark` 为真表示这是输入法还没提交的候选字。
    fn replace_rename_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        mark: bool,
        cx: &mut Context<Self>,
    ) {
        // 关于页那两格自己按字符算光标 / 选区，走下面那套会错位。
        if let Some(edit) = self.update_edit.as_mut() {
            edit.ime(text, mark);
            cx.notify();
            return;
        }
        // 先复制一份：下面要一边写回缓冲、一边更新光标，借用不能纠缠。
        let Some(current) = self.text_edit().map(|text| text.to_string()) else {
            return;
        };
        let max = if self.font_menu.is_some() {
            24
        } else if self.caret_rename() {
            MAX_DEVICE_NAME_CHARS
        } else if self.osd_text_edit.is_some() {
            // OSD 一行最多几十个字，给 32 够放一整句话了。
            32
        } else if self.block_name_edit.is_some() {
            260
        } else {
            MAX_NAME_CHARS
        };
        let device = self.caret_rename();
        let profile = self.profile_edit_text().is_some();
        let len = utf16_len(&current);
        let at = self.rename_cursor.min(len);
        // 设备改名 / 配置档名字框：没在拼字时插入点就是光标那一格（中文候选也落在这里）。
        let range = if device && self.text_marked.is_none() {
            Some(at..at)
        } else if profile && self.text_marked.is_none() {
            match self.profile_selection() {
                Some((start, end)) => Some(start..end),
                None => {
                    let caret = self.profile_caret.min(len);
                    Some(caret..caret)
                }
            }
        } else {
            range
        };
        let span = range
            .clone()
            .or(self.text_marked.clone())
            .unwrap_or(len..len);
        let start = span.start.min(len);
        let end = span.end.min(len).max(start);
        let (next, marked) =
            rename_apply(&current, self.text_marked.clone(), range, text, mark, max);
        if device {
            // 插入完光标跟到新字后面。
            let inserted = utf16_len(&next).saturating_sub(len - (end - start));
            self.rename_cursor = start + inserted;
        }
        if profile {
            // 配置档名字框同样把光标挪到新字后面，选区收起。
            let inserted = utf16_len(&next).saturating_sub(len - (end - start));
            self.profile_caret = start + inserted;
            self.profile_anchor = None;
        }
        if let Some(buffer) = self.text_edit_mut() {
            *buffer = next;
        }
        self.text_marked = marked;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 关于页输入框的编辑行为：在光标处插字、退格删前一个、Delete 删后一个、
    /// 全选后打字把整段顶掉。这几条是「不像输入框」的重灾区。
    #[test]
    fn field_edit_behaves_like_a_text_box() {
        let mut edit = FieldEdit::new(UpdateField::ProxyHost, "127.0.0.1".to_string());
        assert_eq!(edit.caret, 9, "点进已有的值时，光标停在末尾");
        edit.backspace();
        assert_eq!(edit.text, "127.0.0.");
        edit.move_to(0, false);
        edit.insert("a");
        assert_eq!(edit.text, "a127.0.0.");
        assert_eq!(edit.caret, 1, "插完光标跟着往后走");

        // 光标停在 '2' 前面，按 Delete 删的是 '2' 而不是前一个字符。
        edit.move_to(2, false);
        edit.delete_forward();
        assert_eq!(edit.text, "a17.0.0.");

        // Ctrl+A 之后打字：整段换掉。
        edit.select_all();
        assert_eq!(edit.selected_text(), "a17.0.0.");
        edit.insert("8.8.8.8");
        assert_eq!(edit.text, "8.8.8.8");

        // Shift + Home 只是把选区拉长，文字不动。
        edit.move_to(0, true);
        assert_eq!(edit.selection(), Some((0, 7)));
        assert_eq!(edit.text, "8.8.8.8");
    }

    /// 端口那格只收数字、最多 5 位 —— 粘一整串 `127.0.0.1:7890` 也只留下数字。
    #[test]
    fn port_field_keeps_digits_only() {
        let mut edit = FieldEdit::new(UpdateField::ProxyPort, String::new());
        edit.insert("127.0.0.1:7890");
        assert_eq!(edit.text, "12700", "只留数字，再截到 5 位");
        edit.insert("0");
        assert_eq!(edit.text, "12700", "满了就不再进字");
        edit.select_all();
        edit.insert("80");
        assert_eq!(edit.text, "80", "全选替换不受长度影响");
    }

    /// 每页那份字段清单要把 `Config` 的字段**分完**，且一页只收一次。
    ///
    /// 漏一个，那一页「恢复本页」就会漏掉那一项（点了看着像没反应）；
    /// 两页都收，重置别的页时会顺手把这页也改掉。加字段时这里会直接拦下来。
    #[test]
    fn page_fields_cover_every_config_key() {
        let value = serde_json::to_value(Config::default()).unwrap();
        let object = value.as_object().unwrap();
        for key in object.keys() {
            let owners = Page::ALL
                .iter()
                .filter(|page| page_fields(**page).contains(&key.as_str()))
                .count();
            if UNTOUCHED_FIELDS.contains(&key.as_str()) {
                assert_eq!(owners, 0, "{key} 是不该被重置的字段");
            } else {
                assert_eq!(owners, 1, "{key} 正好要被一页收着，现在是 {owners} 页");
            }
        }
        // 反过来：清单里不该有 `Config` 上不存在的名字（拼错 = 那一条永远不生效）。
        for page in Page::ALL {
            for key in page_fields(page) {
                assert!(
                    object.contains_key(*key),
                    "{page:?} 的 {key} 不是 Config 的字段"
                );
            }
        }
    }

    /// 方向键挑字体：行号要跟「默认」行、搜索筛选这两种列表都对得上。
    #[test]
    fn font_rows_follow_the_filtered_list() {
        let fonts: Vec<String> = ["Arial", "Consolas", "Segoe UI"]
            .iter()
            .map(|name| name.to_string())
            .collect();
        // 没筛选：第 0 行是「默认（系统字体）」，字体从第 1 行起。
        assert_eq!(Settings::font_row_of(&fonts, false, ""), Some(0));
        assert_eq!(Settings::font_row_of(&fonts, false, "Consolas"), Some(2));
        // 不区分大小写：配置里存的名字跟字体族报告的大小写不一定一致。
        assert_eq!(Settings::font_row_of(&fonts, false, "consolas"), Some(2));
        // 筛选后没有「默认」行，下标直接就是字体在结果里的位置。
        assert_eq!(Settings::font_row_of(&fonts, true, "Consolas"), Some(1));
        assert_eq!(Settings::font_row_of(&fonts, true, ""), None);
        // 不在列表里（名字是手改配置写进去的）→ 没有起点，调用方退回第 0 行。
        assert_eq!(Settings::font_row_of(&fonts, false, "Missing"), None);
    }

    /// 位置微调：能填负数、超范围夹回去、显示带正负号。
    #[test]
    fn tray_digit_offset_roundtrip() {
        let mut config = Config::default();
        for field in [NumberField::TrayDigitOffsetX, NumberField::TrayDigitOffsetY] {
            field.apply(&mut config, -3);
            assert_eq!(field.value(&config), -3);
            assert_eq!(field.display(-3, Lang::Zh), "-3 px");
            assert_eq!(field.display(2, Lang::Zh), "+2 px");
            // 手改配置文件写了天文数字，也要夹回能画的范围。
            field.apply(&mut config, 99);
            assert_eq!(field.value(&config), 8);
            field.apply(&mut config, -99);
            assert_eq!(field.value(&config), -8);
        }
    }

    /// 失焦落盘的规则：敲了字就一定写；空着只有按回车才算「恢复原名」。
    #[test]
    fn blur_with_empty_buffer_keeps_alias() {
        // 空着 + 点别处 → 什么都不动（以前这里会把已有别名删掉）。
        assert!(!rename_applies("", false));
        assert!(!rename_applies("   ", false));
        // 空着 + 回车 → 恢复系统原名（删别名的唯一入口）。
        assert!(rename_applies("", true));
        // 有字：怎么结束都写。
        assert!(rename_applies("客厅屏", false));
        assert!(rename_applies("客厅屏", true));
    }

    /// 设备改名：插入落在光标那一格，而不是永远追加到末尾。
    #[test]
    fn device_rename_inserts_at_cursor() {
        let (next, cursor) = rename_insert_at("桌面音箱", 2, "大", 32);
        assert_eq!(next, "桌面大音箱");
        assert_eq!(cursor, 3);
        // 光标在头 / 尾都要成立。
        let (next, cursor) = rename_insert_at("abc", 0, "X", 32);
        assert_eq!((next.as_str(), cursor), ("Xabc", 1));
        let (next, cursor) = rename_insert_at("abc", 3, "X", 32);
        assert_eq!((next.as_str(), cursor), ("abcX", 4));
    }

    /// 退格删光标前一个字，Delete 删后一个字；到头了什么都不做。
    #[test]
    fn device_rename_deletes_both_directions() {
        let (next, cursor) = rename_delete_at("abcdef", 3, false).unwrap();
        assert_eq!((next.as_str(), cursor), ("abdef", 2));
        let (next, cursor) = rename_delete_at("abcdef", 3, true).unwrap();
        assert_eq!((next.as_str(), cursor), ("abcef", 3));
        assert!(rename_delete_at("abc", 0, false).is_none());
        assert!(rename_delete_at("abc", 3, true).is_none());
        // 中文按字删，不会删半个。
        let (next, cursor) = rename_delete_at("桌面音箱", 2, false).unwrap();
        assert_eq!((next.as_str(), cursor), ("桌音箱", 1));
    }

    /// 超长按上限截断，光标停在真正插入的位置。
    #[test]
    fn device_rename_respects_max_chars() {
        let (next, cursor) = rename_insert_at("ab", 2, "xxxx", 4);
        assert_eq!((next.as_str(), cursor), ("abxx", 4));
    }

    /// dB 步进在配置里存的是浮点，在数字框里是「十分之一 dB」的整数，
    /// 来回换一次不能掉精度，也不能把 0.1 变成 0。
    #[test]
    fn log_wheel_step_round_trips_through_tenths() {
        let mut config = Config::default();
        let field = NumberField::LogWheelStep;
        assert_eq!(field.value(&config), 20, "默认 2.0 dB 应该读成 20");

        let stored = field.value(&config);
        field.apply(&mut config, stored);
        assert!((config.log_scroll_wheel_step - 2.0).abs() < 1e-6);

        // 最低 0.1 dB（= 1 个十分之一）。
        field.apply(&mut config, 1);
        assert!((config.log_scroll_wheel_step - 0.1).abs() < 1e-6);
        assert_eq!(field.display(1, Lang::Zh), "0.1 dB");
        assert_eq!(field.display(200, Lang::Zh), "20.0 dB");
    }

    /// 数字框的下限就是这个字段能到的最细步进，不能被 UI 放过更小的值。
    #[test]
    fn log_wheel_step_range_starts_at_one_tenth() {
        let (low, high) = NumberField::LogWheelStep.range();
        assert_eq!(low, 1);
        assert_eq!(high, 200);
        // 按一下就是 0.1 dB，按住不会再往 0 跑。
        assert_eq!(NumberField::LogWheelStep.stepped(1, -1), 1);
        assert_eq!(NumberField::LogWheelStep.stepped(20, 1), 21);
    }

    /// 手动输入：`0.5` → 5（十分之一 dB），`2` → 20，乱输保持原值。
    #[test]
    fn log_wheel_step_parses_decimal_typing() {
        let field = NumberField::LogWheelStep;
        assert_eq!(field.parse_edit("0.5", 20), 5);
        assert_eq!(field.parse_edit("2", 20), 20);
        assert_eq!(field.parse_edit("20.0", 20), 200);
        assert_eq!(field.parse_edit("", 20), 20);
        assert_eq!(field.parse_edit("abc", 20), 20);
        // 百分比字段还是只认整数。
        assert_eq!(NumberField::WheelStep.parse_edit("0.5", 2), 2);
        assert_eq!(NumberField::WheelStep.parse_edit("7", 2), 7);
    }

    /// 设置页那三张缩略预览各按自己那套的样例画：
    /// 音量报百分比 + 分贝并画条，媒体键只报动作，亮度只报百分比。
    #[test]
    fn preview_samples_match_each_template() {
        let cfg = OsdConfig::default();

        let volume = preview_osd_state(Lang::Zh, &cfg, OsdFunction::Volume);
        assert!(volume.show_bar);
        assert!(!volume.percent.is_empty());
        assert!(!volume.db.is_empty());

        let media = preview_osd_state(Lang::Zh, &cfg, OsdFunction::PlayPause);
        assert!(!media.show_bar);
        assert!(media.percent.is_empty());
        assert!(media.db.is_empty());

        let brightness = preview_osd_state(Lang::Zh, &cfg, OsdFunction::Brightness);
        assert!(brightness.show_bar);
        assert!(!brightness.percent.is_empty());
        // 亮度没有分贝这一说。
        assert!(brightness.db.is_empty());
    }

    /// 三张预览各自取自己模板的卡片：亮度那张必须是亮度卡的尺寸，
    /// 不能因为编辑器停在音量模板就拿音量的尺寸去画。
    #[test]
    fn preview_takes_each_template_own_card() {
        let mut cfg = OsdConfig::default();
        cfg.brightness_card = Some(crate::config::OsdCard {
            width: 200,
            height: 90,
            corner: 10,
            opacity: 100,
            color: String::new(),
            rotation: 0,
        });
        let brightness = cfg.for_function(OsdFunction::Brightness);
        assert_eq!(crate::windows::osd::card_size(&brightness), (200.0, 90.0));
        // 另外两套不受影响。
        let volume = cfg.for_function(OsdFunction::Volume);
        assert_ne!(crate::windows::osd::card_size(&volume), (200.0, 90.0));
    }

    /// 滚轮按哪套步进由开关决定，跟刻度开关是两件事。
    #[test]
    fn wheel_step_follows_the_selected_unit() {
        let mut config = Config::default();
        config.scroll_wheel_step = 5;
        config.log_scroll_wheel_step = 1.5;

        // 默认按百分比：一格 5 个百分点（跟对数刻度开不开无关）。
        assert!((config.scroll_display(0.4, 2.0) - 0.5).abs() < 1e-6);
        config.use_logarithmic_volume = true;
        assert!((config.scroll_display(0.4, 2.0) - 0.5).abs() < 1e-6);

        // 打开「按分贝数步进」：对数刻度上一格 1.5 dB，加上两格就是 3 dB。
        config.scroll_wheel_in_db = true;
        assert!((config.scroll_display(0.5, 2.0) - 0.575).abs() < 1e-4);

        // 刻度关掉也照样按 dB：0.5 的幅度是 -6 dB，加 3 dB 到 -3 dB。
        config.use_logarithmic_volume = false;
        let next = config.scroll_display(0.5, 2.0);
        assert!((crate::audio::amplitude_to_db(next) - -3.0).abs() < 0.05);
    }

    /// 静音时按 dB 往上滚一格要能起来，不能被 -140 dB 卡住。
    #[test]
    fn db_step_lifts_off_silence() {
        let mut config = Config::default();
        config.scroll_wheel_in_db = true;
        config.log_scroll_wheel_step = 2.0;
        config.use_logarithmic_volume = true;
        let next = config.scroll_display(0.0, 1.0);
        assert!((next - 2.0 / 40.0).abs() < 1e-4, "{next}");
    }

    fn editor_with(lines: &[&str]) -> TooltipEditor {
        TooltipEditor::new(
            TooltipTarget::Normal,
            lines.iter().map(|line| line.to_string()).collect(),
        )
    }

    /// 拖动选区的两头顺序不重要：从后往前拖和从前往后拖选出来的是同一块。
    #[test]
    fn drag_selection_normalizes_direction() {
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 1, false);
        editor.drag_to(0, 3);
        assert_eq!(editor.selection(), Some(((0, 1), (0, 3))));
        assert_eq!(editor.selected_text(), "bc");

        // 反向拖：光标在锚点左边。
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 3, false);
        editor.drag_to(0, 1);
        assert_eq!(editor.selection(), Some(((0, 1), (0, 3))));
        assert_eq!(editor.selected_text(), "bc");
    }

    /// 只点一下（没拖）不算选区，退格还是照常删一个字。
    #[test]
    fn click_without_drag_is_not_a_selection() {
        let mut editor = editor_with(&["abc"]);
        editor.begin_selection(0, 1, false);
        assert_eq!(editor.selection(), None);
        editor.backspace();
        assert_eq!(editor.lines, vec!["bc".to_string()]);
    }

    /// 退格 / Delete 一次删掉整块选区，光标落到选区起点。
    #[test]
    fn backspace_and_delete_remove_whole_selection() {
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 1, false);
        editor.drag_to(0, 4);
        editor.backspace();
        assert_eq!(editor.lines, vec!["a".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 1));
        assert_eq!(editor.selection(), None);

        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 0, false);
        editor.drag_to(0, 3);
        editor.delete_forward();
        assert_eq!(editor.lines, vec!["d".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 0));
    }

    /// 跨行选区：删掉之后两行接成一行。
    #[test]
    fn selection_across_lines_merges_on_delete() {
        let mut editor = editor_with(&["abc", "def"]);
        editor.begin_selection(0, 1, false);
        editor.drag_to(1, 2);
        assert_eq!(editor.selected_text(), "bc\nde");
        editor.delete_selection();
        assert_eq!(editor.lines, vec!["af".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 1));
    }

    /// 直接打字 / 粘贴：选中的内容被顶替掉。
    #[test]
    fn typing_replaces_the_selection() {
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 1, false);
        editor.drag_to(0, 3);
        editor.insert_char('X');
        assert_eq!(editor.lines, vec!["aXd".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 2));

        // 粘贴多行：第一段顶替选区，其余照常拆行。
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 1, false);
        editor.drag_to(0, 3);
        editor.paste("1\n2");
        assert_eq!(editor.lines, vec!["a1".to_string(), "2d".to_string()]);
    }

    /// 回车：先删选区，再在删除处拆行。
    #[test]
    fn enter_splits_at_the_selection_start() {
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 1, false);
        editor.drag_to(0, 3);
        editor.split_line();
        assert_eq!(editor.lines, vec!["a".to_string(), "d".to_string()]);
        assert_eq!((editor.row, editor.col), (1, 0));
    }

    /// Ctrl+Z：一步步退回去，连光标位置一起还原。
    #[test]
    fn tooltip_undo_steps_back_and_restores_the_caret() {
        let mut editor = editor_with(&["ab"]);
        editor.snapshot();
        editor.insert_char('c');
        editor.snapshot();
        editor.insert_char('d');
        assert_eq!(editor.lines, vec!["abcd".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 4));

        assert!(editor.undo());
        assert_eq!(editor.lines, vec!["abc".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 3));
        assert!(editor.undo());
        assert_eq!(editor.lines, vec!["ab".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 2));
        // 退无可退：内容原样留着。
        assert!(!editor.undo());
        assert_eq!(editor.lines, vec!["ab".to_string()]);
    }

    /// 撤销跨行：拆行 / 删行都能一步退回去。
    #[test]
    fn tooltip_undo_restores_split_lines() {
        let mut editor = editor_with(&["abcd"]);
        editor.set_caret(0, 2);
        editor.snapshot();
        editor.split_line();
        assert_eq!(editor.lines, vec!["ab".to_string(), "cd".to_string()]);
        assert!(editor.undo());
        assert_eq!(editor.lines, vec!["abcd".to_string()]);
        assert_eq!((editor.row, editor.col), (0, 2));
    }

    /// Shift+方向键扩选区；不按 Shift 的方向键先把选区收成一点。
    #[test]
    fn shift_arrows_extend_then_plain_arrows_collapse() {
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 2, false);
        editor.extend_selection();
        editor.move_right();
        editor.move_right();
        assert_eq!(editor.selection(), Some(((0, 2), (0, 4))));

        // 左键收成一头上（往前那个），光标不再动。
        assert!(editor.collapse_selection(false));
        assert_eq!(editor.selection(), None);
        assert_eq!((editor.row, editor.col), (0, 2));
    }

    /// Ctrl+A 全选：从第一行行首到最后一行行尾。
    #[test]
    fn select_all_covers_every_line() {
        let mut editor = editor_with(&["abc", "", "de"]);
        editor.select_all();
        assert_eq!(editor.selection(), Some(((0, 0), (2, 2))));
        assert_eq!(editor.selected_text(), "abc\n\nde");
    }

    /// 重命名缓冲：普通输入追加、输入法候选整体替换、提交后落成文字。
    #[test]
    fn rename_apply_handles_ime_composition() {
        // 普通字符：光标在末尾，直接追加。
        let (text, marked) = rename_apply("声音", None, None, "A", false, MAX_NAME_CHARS);
        assert_eq!(text, "声音A");
        assert!(marked.is_none());

        // 输入法开始拼：先出现候选字 `sheng` 的替换结果。
        let (text, marked) = rename_apply("", None, None, "声", true, MAX_NAME_CHARS);
        assert_eq!(text, "声");
        assert_eq!(marked, Some(0..1));

        // 候选更新：整段替换，不是往后堆。
        let (text, marked) = rename_apply(&text, marked, None, "声音", true, MAX_NAME_CHARS);
        assert_eq!(text, "声音");
        assert_eq!(marked, Some(0..2));

        // 提交：同样的字换掉候选段，标记清空。
        let (text, marked) = rename_apply(&text, marked, None, "声音", false, MAX_NAME_CHARS);
        assert_eq!(text, "声音");
        assert!(marked.is_none());

        // 已经有内容时在末尾拼，前缀不能被吃掉。
        let (text, marked) = rename_apply("菜单", None, None, "a", true, MAX_NAME_CHARS);
        assert_eq!(text, "菜单a");
        assert_eq!(marked, Some(2..3));
        let (text, marked) = rename_apply(&text, marked, None, "ab", true, MAX_NAME_CHARS);
        assert_eq!(text, "菜单ab");
        assert_eq!(marked, Some(2..4));
    }

    /// 控制字符（退格键也会发 WM_CHAR）不进缓冲，长度封在 24 个字。
    #[test]
    fn rename_apply_filters_and_caps() {
        let (text, _) = rename_apply("a", None, None, "\u{8}", false, MAX_NAME_CHARS);
        assert_eq!(text, "a", "退格的 WM_CHAR 不该当成文字");

        let (text, _) = rename_apply("", None, None, &"字".repeat(40), false, MAX_NAME_CHARS);
        assert_eq!(text.chars().count(), 24);

        // 已经满 24 个字时再输不进去，也不能截断原有的字。
        let (text, _) = rename_apply(&text, None, None, "X", false, MAX_NAME_CHARS);
        assert_eq!(text.chars().count(), 24);
    }

    /// Shift+点击不算「重新起点」：锚点留在上一次的地方。
    #[test]
    fn shift_click_keeps_the_original_anchor() {
        let mut editor = editor_with(&["abcd"]);
        editor.begin_selection(0, 1, false);
        editor.begin_selection(0, 3, true);
        assert_eq!(editor.selection(), Some(((0, 1), (0, 3))));
        // 再 shift 一次会接着扩，不会把锚点挪到 3。
        editor.begin_selection(0, 4, true);
        assert_eq!(editor.selection(), Some(((0, 1), (0, 4))));
    }

    /// 名字没动就不算改过：清洗后一致 = 静默退出，不写盘也不弹「已改名」。
    #[test]
    fn renaming_to_the_same_name_is_a_noop() {
        assert!(Settings::profile_name_unchanged("直播", "直播"));
        // 首尾空格、误带的 .json 都会被清洗掉，等同原样 —— 不该当成新名字。
        assert!(Settings::profile_name_unchanged("直播", "  直播  "));
        assert!(Settings::profile_name_unchanged("直播", "直播.json"));
        assert!(!Settings::profile_name_unchanged("直播", "直播 2"));
        // 清空不是「没改」：那是「名字不能为空」，得提示。
        assert!(!Settings::profile_name_unchanged("直播", "   "));
    }

    /// 副本弹窗的默认名字：`X (1)`、`X (2)`…，跳过已经占用的编号。
    #[test]
    fn duplicate_names_number_from_one() {
        let source = Path::new("C:/x/Configs/直播.json");
        assert_eq!(
            Settings::duplicate_name(Some(source), &[], Lang::Zh),
            "直播 (1)"
        );
        let taken = vec!["直播 (1)".to_string(), "直播 (2)".to_string()];
        assert_eq!(
            Settings::duplicate_name(Some(source), &taken, Lang::Zh),
            "直播 (3)"
        );
        // 编号跟界面语言无关：文件名不跟着中英切换变。
        assert_eq!(
            Settings::duplicate_name(Some(source), &taken, Lang::En),
            "直播 (3)"
        );
        assert_eq!(
            Settings::duplicate_name(None, &[], Lang::Zh),
            "主配置 (1)"
        );
        assert_eq!(
            Settings::duplicate_name(None, &[], Lang::En),
            "Main config (1)"
        );
    }

    /// 连点导航时不该再起一段新的淡入：上一段还没收尾就跳过去。
    ///
    /// 这是用户报的那个「动效开着连点切不过去、得等一会儿」的根因 —— 每次点击都
    /// 把 200ms 淡入从头播，画面一直停在半透明里，看着像没反应。
    #[test]
    fn rapid_page_switches_skip_the_fade() {
        let base = std::time::Instant::now();
        // 第一次切换：没有「上一次」，照常播。
        assert!(!super::page_fade_should_skip(None, base));
        // 200ms 淡入跑到一半又点：跳过。
        assert!(super::page_fade_should_skip(Some(base), base + std::time::Duration::from_millis(60)));
        // 刚播完的瞬间（= 淡入时长）也算连点：跳过。
        assert!(super::page_fade_should_skip(
            Some(base),
            base + std::time::Duration::from_millis(super::PAGE_FADE_MS)
        ));
        // 停手够久了：重新有动画。
        assert!(!super::page_fade_should_skip(
            Some(base),
            base + std::time::Duration::from_millis(super::page_fade_rearm_ms())
        ));
        // 时刻倒退（理论上不会）：夹成 0 当作「刚点完」，宁可跳一次淡入也不能 panic。
        assert!(super::page_fade_should_skip(
            Some(base + std::time::Duration::from_millis(500)),
            base
        ));
    }
}
