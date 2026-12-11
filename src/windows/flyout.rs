//! 音量面板：设备列表（常驻平铺，无折叠）+ 应用会话列表。
//!
//! 布局高度完全由内容决定，窗口高度与内容高度严格一致，避免顶部出现空白带。

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt, AnyElement, App, Context, ElementId, IntoElement, MouseButton,
    MouseDownEvent, MouseUpEvent, Pixels, Render, RenderImage, SharedString, TextRun, Window, div,
    img, point, px, size,
};

use crate::windows::platform::TaskbarEdge;
use crate::{
    audio::{
        self, AppInfo, AudioCommand, DeviceInfo, Snapshot, to_display_volume, to_log_volume,
        volume_label,
    },
    config::{Config, ConfigStore},
    i18n::Lang,
    ui::{
        ActivityState, Entrance, EntranceMotion, SliderDragState, VolumeSlider, anim,
        device_icon_resolved, icon, load_png_rgba, theme, wheel_direction,
    },
};

/// 应用图标右上角的「已单独指定设备」标记直径。
const ROUTE_BADGE: f32 = 6.0;
/// 算「正在发声」的电平门槛。
///
/// 比面板整体是否活跃用的 0.004 高一档：底噪（尤其浏览器暂停后）常在 0.005 上下飘，
/// 照那个门槛排会让列表一直微微跳。过了这道门槛的应用会被记住（见 `promoted`），
/// 之后哪怕声音落回去也不再挪位 —— 门槛只决定「什么时候挤进前排」。
const SOUNDING_PEAK: f32 = 0.012;

/// 面板开着时，多久对一次系统的 WiFi / 蓝牙状态（毫秒）。
///
/// 用户改无线电的操作都在面板外面（托盘、快速设置、设置页），我们收不到通知，
/// 只能轮询。1.2 秒是「够快」和「别一直开后台线程跑 COM」之间的折中 ——
/// 每次读都要起一个线程枚举一遍 `Radio::GetRadiosAsync`。
const RADIO_POLL_MS: u64 = 1200;

/// 每几轮 `RADIO_POLL_MS` 对一次「连着谁 / 挂了哪些设备」（约 9.6 秒）。
///
/// 开关状态很轻，连接信息要枚举网络配置 + 蓝牙设备，慢得多；而且 Wi-Fi 换台、
/// 蓝牙设备插拔都不是秒级的事，这个节奏足够。
const LINK_POLL_TICKS: u32 = 8;

/// 每几轮 `RADIO_POLL_MS` 重读一次亮度（约 2.4 秒）。
///
/// 显示器自己的按键、显卡面板、笔记本厂商工具改亮度时**不给任何窗口发消息**，
/// 只能定时问。一次 DDC 读几十毫秒，两秒多一轮既不拖界面也够跟手；只在面板
/// 开着期间跑（这个循环本来就跟着 `visible` 起停）。
const BRIGHTNESS_POLL_TICKS: u32 = 2;

/// 竖向排版（一路一条推子，像调音台）的尺寸。
///
/// 列宽压得很窄：只放图标、一条竖推子和一个百分比。名字默认不写
/// （`config.vertical_app_names` 打开才写一行小字）。
const V_COLUMN_WIDTH: f32 = 46.0;
const V_COLUMN_GAP: f32 = 2.0;
const V_PAD: f32 = 8.0;
/// 推子那一截有多长（触摸区高度）。
const V_FADER_HEIGHT: f32 = 96.0;
const V_ICON_ROW: f32 = 24.0;
const V_READOUT_ROW: f32 = 13.0;
const V_NAME_ROW: f32 = 12.0;
/// 列内各段之间的缝。
const V_GAP: f32 = 4.0;
/// 推子最短也留这么长，否则配一个很矮的面板会把推子压成一条线、拖都拖不动。
const V_FADER_MIN: f32 = 40.0;

/// 面板字号缩放（由 `config.panel_font_size` 和正文基准字号比出来）。
///
/// 竖排那套尺寸是自由函数算的（亮度面板也要读），所以这个也做成自由函数。
/// 上下限只是兜住手改配置文件的极端值（空 / NaN / 天文数字），界面那边有自己的范围。
pub fn panel_scale(cfg: &Config) -> f32 {
    let size = cfg.panel_font_size;
    let size = if size.is_finite() && size > 0.5 {
        size
    } else {
        crate::config::PANEL_BASE_FONT_SIZE
    };
    (size / crate::config::PANEL_BASE_FONT_SIZE).clamp(0.3, 8.0)
}

/// 页脚那一排的尺寸。
///
/// 图标大小跟 `footer.icon_size` 走，按钮自己撑到放得下：36 高的页脚里
/// 按钮最高 30（上下各留 3），所以图标上限压在 22。
/// 双按钮（WiFi / 蓝牙 / 热点）的左半宽、分隔线、展开箭头都跟着同一比例长。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FooterMetrics {
    /// 图标边长（逻辑像素）。
    pub icon: f32,
    /// 纯图标按钮的边长，也是带文字按钮的高度。
    pub button: f32,
    /// 双按钮右半那个展开箭头的边长。
    pub chevron: f32,
}

impl FooterMetrics {
    pub fn of(cfg: &Config) -> Self {
        // 竖排面板的页脚只有一列宽（约 110），四颗按钮本来就刚好铺满：
        // 这里不给放大，否则会把按钮挤出去。横排才跟随配置。
        let icon = if cfg.panel_layout.is_vertical() {
            crate::config::DEFAULT_FOOTER_ICON_SIZE as f32
        } else {
            cfg.footer.icon_size()
        };
        // 图标四周各留 4px；最小 22 保住老尺寸（13 + 8 = 21 → 22）一个像素都不变。
        let button = (icon + 8.0).max(22.0).min(30.0);
        // 13 时正好 11，和以前写死的箭头一样大。
        let chevron = (icon * 11.0 / 13.0).round().clamp(9.0, 18.0);
        Self {
            icon,
            button,
            chevron,
        }
    }

    /// 双按钮右半（展开箭头）那一格的宽度。
    pub fn expand_width(&self) -> f32 {
        (16.0 + (self.icon - 13.0)).max(14.0).round()
    }

    /// 某个页脚图标实际画多大。
    ///
    /// 图标都按同一个边长画，但 SVG 里墨迹占画布的比例差得很远（见 [`FOOTER_ICON_INK`]）：
    /// 蓝牙 / 置顶画到了 90%，wifi 只有 59%，同一个 13 看着就一个胖一个瘦。
    /// 这里按墨迹长边把每颗的绘制尺寸反过来补一下，视觉上才是「一样大」。
    ///
    /// 上限压到 `button - 6`：放大后的图标也得在按钮里留点边，不能顶到框上。
    pub fn draw_size(&self, name: &str) -> f32 {
        let scale = FOOTER_ICON_INK
            .iter()
            .find(|(icon, _)| *icon == name)
            .map(|(_, ink)| FOOTER_ICON_TARGET / ink)
            .unwrap_or(1.0);
        (self.icon * scale)
            .min(self.button - 4.0)
            .max(9.0)
    }
}

/// 页脚图标的墨迹（不透明部分的外接框长边）占画布多少 —— 由 `--probe-icons` 量出来。
///
/// 只列页脚上出现的那些。数字变了（换图标）就重跑一次探针。
const FOOTER_ICON_INK: &[(&str, f32)] = &[
    ("wifi", 0.656),
    ("bluetooth", 0.906),
    ("hotspot", 0.766),
    ("levels", 0.656),
    ("adjustments", 0.750),
    ("settings", 0.844),
    ("pin", 0.906),
];

/// 视觉归一的目标：让每颗图标的墨迹长边都占画布的这么多。
///
/// 取的是上面这组数的中位数（76.6%）—— 微调时不至于让一批图标集体变大变小。
const FOOTER_ICON_TARGET: f32 = 0.766;

/// 页脚左右各留多少内边距。`footer()` 和「放不放得下」的计算共用这一个数。
const FOOTER_PAD_X: f32 = 14.0;
/// 页脚里两个按钮之间的缝。
const FOOTER_GAP: f32 = 2.0;

/// 面板里一行应用的高度（逻辑像素）。
///
/// 用户填了「行高」（`panel_line_height`）就以它为准；没填就跟着图标大小长，
/// 最小 `theme::ROW_HEIGHT`（44）。做成自由函数是因为**亮度块也要读它** ——
/// 融合在面板里的那块亮度，每一行都按这个高度等比伸缩。
pub fn panel_row_height(cfg: &Config) -> f32 {
    let custom = cfg.panel_line_height;
    if custom.is_finite() && custom > 0.5 {
        return custom;
    }
    let icon = cfg.app_icon_size.clamp(16, 64) as f32;
    (icon + 20.0).max(theme::ROW_HEIGHT)
}

/// 面板应用列表**最多**能放几行：只看屏幕工作区能塞下多少，行高越小放得越多。
///
/// 以前这里是死数 `MAX_VISIBLE_APPS`（6）：行高压到 25px 也不多显示一行 —— 用户
/// 把行高调小本来就是为了「一屏多放几个应用」，结果第 7 个照样得上下滚，看着像
/// 行高这个设置根本没生效。现在只受屏幕高度约束（上下各留 `PANEL_MARGIN`），
/// 真放不下才滚。
///
/// `work_height <= 0`（还没量过工作区，第一帧之前）退回 6：拿 0 去算会得出
/// 「只放 1 行」，第一帧的面板会被压成一条。
fn app_row_limit(work_height: f32, row_height: f32, device_height: f32, merge_extra: f32) -> usize {
    if !work_height.is_finite() || work_height <= 0.0 {
        return theme::MAX_VISIBLE_APPS;
    }
    // 行高兜个 8px：填 1 的话「能放几行」会算出几百行，窗口高得离谱。
    let row = row_height.max(8.0);
    let fixed = device_height.max(8.0)
        + theme::APPS_HEADER_HEIGHT
        + theme::FOOTER_HEIGHT
        + 1.0
        + merge_extra.max(0.0)
        + PANEL_MARGIN * 2.0;
    let available = (work_height - fixed).max(row);
    ((available / row).floor() as usize).max(1)
}

/// 面板顶部「播放设备」那一块的高度（逻辑像素）。
///
/// 用户填了 `panel_device_height` 就以它为准（0 = 默认 `theme::DEVICE_ROW_HEIGHT`）。
/// 和 `panel_row_height` 一样做成自由函数：融合的亮度块、OSD 之类也可能要读，
/// 而且窗口高度的每一笔都得从同一个来源算。
pub fn panel_device_height(cfg: &Config) -> f32 {
    let custom = cfg.panel_device_height;
    if custom.is_finite() && custom > 0.5 {
        // 夹一下：手改配置文件写个 10000 上去，面板会整块跑到屏幕外面。
        custom.clamp(8.0, crate::config::PANEL_DEVICE_HEIGHT_MAX as f32)
    } else {
        theme::DEVICE_ROW_HEIGHT
    }
}

/// 面板字体族：空串 = 跟随系统默认字体（`None` 就不写这一条）。
fn panel_font_family(cfg: &Config) -> Option<SharedString> {
    let value = cfg.panel_font.trim();
    (!value.is_empty()).then(|| SharedString::from(value.to_string()))
}

/// 面板字重：400 是常规，不写这一条（少一层逐文本覆盖）。
fn panel_font_weight(cfg: &Config) -> Option<gpui::FontWeight> {
    let weight = cfg.panel_font_weight.clamp(100, 900);
    (weight != 400).then(|| gpui::FontWeight(weight as f32))
}

/// 竖排面板的总高度（只跟配置有关，和路数无关）。
///
/// `config.vertical_height` 写了数字就照它来（推子吃掉多出来的那一截），
/// 写 0（默认）就按内容算。亮度面板选「跟随音频面板」时读的就是这个函数，
/// 所以做成自由函数、不挂在实例上。
pub fn vertical_panel_height(cfg: &Config) -> f32 {
    let fixed = vertical_fixed_height(cfg);
    match cfg.vertical_panel_height() {
        Some(height) => height.max(fixed + V_FADER_MIN),
        None => fixed + V_FADER_HEIGHT,
    }
}

/// 竖排一列里**除推子之外**占掉的高度：内边距 / 图标 / 读数 /（可选名字）/ 分隔线 / 页脚。
///
/// 这些段是固定的布局尺寸，不跟面板字号缩放；推子那截也不缩放（它是交互长度）。
fn vertical_fixed_height(cfg: &Config) -> f32 {
    let name = if cfg.vertical_app_names {
        V_NAME_ROW + V_GAP
    } else {
        0.0
    };
    V_PAD * 2.0 + V_ICON_ROW + V_GAP + V_GAP + V_READOUT_ROW + theme::FOOTER_HEIGHT + 1.0 + name
}

/// 推子那一截多长：面板高度扣掉固定那几段，剩下的都给它。
fn vertical_fader_height(cfg: &Config) -> f32 {
    (vertical_panel_height(cfg) - vertical_fixed_height(cfg)).max(V_FADER_MIN)
}

/// 竖排一共几列：设备一列 + 每路应用一列 + 折叠入口一列（展开后折叠的也各占一列）。
///
/// 抽成纯函数是为了能测。列数算少一列，窗口就比内容窄，最后一列会被裁掉 ——
/// 而最后一列正好是「已折叠」入口，裁掉就等于折叠之后再也点不回来。
fn vertical_columns(visible: usize, hidden: usize, show_hidden: bool) -> usize {
    let visible = visible.clamp(1, theme::MAX_VISIBLE_APPS);
    let folded = if hidden > 0 {
        // 入口本身一列；展开时被折叠的应用各占一列。
        1 + if show_hidden { hidden } else { 0 }
    } else {
        0
    };
    visible + folded + 1
}

// 弹出动画的曲线与状态机在 `ui::anim`：显示器窗口用的是同一套，
// 两扇窗一起弹出来，曲线差一点都会看出「一个先落、一个后落」。

/// 托盘图标那一下点击会先让面板失焦收起、紧接着才轮到 Toggle，
/// 两次事件的时间差在这之内就当成同一次点击，不再重新展开。
const TOGGLE_SUPPRESS: Duration = Duration::from_millis(250);

/// 面板离屏幕工作区边缘留的余量（逻辑像素）：贴任务栏那一档的摆放用它，
/// 列表能放几行（`max_app_rows`）也拿它上下各留一份。
const PANEL_MARGIN: f32 = 12.0;

/// 「先声夺人」的静音覆盖最多撑这么久。
///
/// 正常的交还条件是「快照跟用户要的值对上」，这个上限只是兜底：万一音频那边
/// 始终没切成（设备拒绝 / 写入失败），面板不能一直挂着一个跟系统不符的图标。
/// 留 3 秒是因为写入本身要阻塞约 740ms、连按时还要排队一轮。
const MUTE_OVERRIDE_FOR: Duration = Duration::from_millis(3000);

/// 松手之后「按住用户要的那个音量」多久（只在写入被设备拒绝时才会撞上）。
///
/// 写入之后要绕一圈才回读得到：音频线程 30Hz 一帧快照，面板忙的时候还会更慢。
/// 从前固定 240ms 就交还真实值，快一点的两帧内就追上、慢一拍就会先弹回旧值
/// 再跳回来 —— 按住不动感觉不出来，按下马上抬起就是一次明显的「横跳」。
/// 现在等「快照跟用户要的值对上」再交还，下面的时长只是兜底。
const VOLUME_HOLD_FOR: Duration = Duration::from_millis(1000);

/// 手势之后无条件顶住的时长。
///
/// 这一小段用来吃「命令队列里的中间态」：连点两下静音（静音 → 立刻解除）时，
/// 前一条命令会晚一步生效，快照里先冒出 `true`、再冒回 `false`。手势刚完就认
/// 快照，那一下中间态会先把图标顶回去、下一秒再跳回来 —— 一个可见的显示循环。
///
/// 和 `osd::HOLD_SETTLE` 同一个数、同一个理由。
const HOLD_SETTLE: Duration = Duration::from_millis(260);

/// 松手后继续按用户要的值画的记录。
struct ReleaseNote {
    want: f32,
    at: Instant,
}

impl ReleaseNote {
    fn new(want: f32) -> Self {
        Self {
            want,
            at: Instant::now(),
        }
    }
}

/// 静音图标「先声夺人」的记录，判据和 `ReleaseNote` 一样。
pub(crate) struct MuteNote {
    want: bool,
    at: Instant,
}

impl MuteNote {
    fn new(want: bool) -> Self {
        Self {
            want,
            at: Instant::now(),
        }
    }
}

/// 松手之后这一行画什么：`Some(v)` 继续顶着用户要的 `v`，`None` 交还快照值。
///
/// 判据只有时间：手势之后先无条件顶 `HOLD_SETTLE`（吃掉命令队列里的中间态），
/// 之后顶到上限为止。**不要**拿「快照已经等于目标了」来提前交还 ——
/// 写入在 USB / 蓝牙端点上会晚几百毫秒才落地，中间那段时间快照「看起来已经
/// 到位」是假象，一交还就正好撞上迟到的旧值。
fn resolve_held_volume(note: &mut ReleaseNote, _real: f32) -> Option<f32> {
    if note.at.elapsed() < HOLD_SETTLE {
        return Some(note.want);
    }
    if note.at.elapsed() > VOLUME_HOLD_FOR {
        return None;
    }
    Some(note.want)
}

/// 静音图标这一行画什么：`Some(v)` 顶着，`None` 交还快照。
///
/// 交还判据是「快照已经等于用户要的值」，而不是顶满多久。音频线程处理一条静音
/// 命令要**同步阻塞约 740ms**，连按 N 下时最后一条要排队等前面几条写完才轮到
/// —— 固定时长按秒数去猜，两下够用、三下就露馅（露出来的那段是旧快照）。
///
/// 为什么「对上就交还」不会误判成提前交还：快照只会在引擎**受理**命令时翻
/// （受理前它一直是上一轮的值，跟新意图对不上；受理时连着按的那串命令已经合并
/// 成最后一个意图了），而 `want` 只会被更新的一下改写 —— 对上了就说明那一下
/// 已经被引擎收下，剩下的落地由引擎的 `MuteGuard` 继续管。
fn resolve_muted(note: &mut MuteNote, real: bool) -> Option<bool> {
    if note.want == real && note.at.elapsed() >= HOLD_SETTLE {
        return None;
    }
    if note.at.elapsed() > MUTE_OVERRIDE_FOR {
        return None;
    }
    Some(note.want)
}

/// 这一行现在该按哪种静音态画（顺手清掉过期的记录）。
///
/// 面板和快捷键共用同一张表 —— 快捷键是 toggle，基准必须是「用户最后按下时的
/// 意图」。只看快照的话，快照 30Hz 才回读一次，连按两下时第二下读到的还是旧值，
/// 于是连发两条一样的命令：按两下依旧是静音，用户读作「解除不掉」。
pub(crate) fn shown_muted(
    map: &Rc<RefCell<HashMap<String, MuteNote>>>,
    key: &str,
    real: bool,
) -> bool {
    let mut map = map.borrow_mut();
    let Some(note) = map.get_mut(key) else {
        return real;
    };
    match resolve_muted(note, real) {
        Some(want) => want,
        None => {
            map.remove(key);
            real
        }
    }
}

/// 点静音图标时算「这次要变成什么」，顺手记一笔预测。
///
/// 基准必须是**现在显示的那个值**，不能是闭包里捕获的渲染值：面板 33ms 才重画一帧，
/// 一帧里点两下（手快 / 连点器）时渲染值还是上一帧的，两次会发出同一个目标 ——
/// 用户点两下等于点一下。和快捷键 toggle 走的是同一条基准。
fn toggle_muted(map: &Rc<RefCell<HashMap<String, MuteNote>>>, key: &str, shown: bool) -> bool {
    let want = !shown_muted(map, key, shown);
    note_muted(map, key, want);
    want
}

/// 记一笔「用户要这个静音态」（面板与快捷键共用）。
pub(crate) fn note_muted(map: &Rc<RefCell<HashMap<String, MuteNote>>>, key: &str, want: bool) {
    map.borrow_mut()
        .insert(key.to_string(), MuteNote::new(want));
}

/// 滚轮这一路没有「松手」事件：也记一笔预览，等快照动过自动交还。
///
/// 只写 `release_hold` 不写 `drag_values`：后者是「手还按着」，写了就再也不跟
/// 系统走了（滚轮没有松手可以把它们清掉）。
fn note_scroll(
    hold: &Rc<RefCell<HashMap<String, ReleaseNote>>>,
    muted_slot: &Rc<RefCell<HashMap<String, MuteNote>>>,
    key: &str,
    display: f32,
    unmute: bool,
) {
    hold.borrow_mut()
        .insert(key.to_string(), ReleaseNote::new(display));
    if unmute {
        muted_slot
            .borrow_mut()
            .insert(key.to_string(), MuteNote::new(false));
    }
}

/// 滚轮连滚几格时的基准值。
///
/// 面板要等下一次重绘才会把新值画上去，闭包里捕获的 `display` 还是上一帧的；
/// 连滚三格就会三格都从同一个旧值算，只前进一格。预览表里有值就先按它算。
fn scroll_base(hold: &Rc<RefCell<HashMap<String, ReleaseNote>>>, key: &str, fallback: f32) -> f32 {
    hold.borrow().get(key).map_or(fallback, |note| note.want)
}

/// 滑动方向：底 / 顶任务栏是上下，左右任务栏是左右（`offset` 正数 = 还没归位）。
fn slide_vector(edge: TaskbarEdge, offset: f32) -> (f32, f32) {
    match edge {
        TaskbarEdge::Bottom => (0.0, offset),
        TaskbarEdge::Top => (0.0, -offset),
        TaskbarEdge::Left => (-offset, 0.0),
        TaskbarEdge::Right => (offset, 0.0),
    }
}

/// 一段动画用哪种驱动。
///
/// 两套动作在**单屏**上看起来一模一样，差别只在多屏：整扇窗挪出去时，「屏幕外」
/// 是邻屏上真实存在的像素，整段动画会在旁边那块屏上播一遍。所以默认走挪窗
/// （画面跟着窗口走，观感和以前完全一致），只有窗口会越过屏幕边界、落到邻屏上
/// 的那一次才换成「窗口不动、只挪画面」。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SlideDriver {
    /// 整扇窗跟着动画挪（默认，也是 0.92 及以前的做法）。
    Window,
    /// 窗口停在终位，只平移合成器里的画面（挪出窗口的那截被窗口自己裁掉）。
    Content,
}

/// 正在跑的那段滑动：两种驱动二选一。
#[derive(Clone)]
enum RunningSlide {
    /// 整扇窗在屏幕上平移（独立线程 + 合成帧）。
    Window(crate::windows::platform::SlideHandle),
    /// 窗口不动，画面在窗口里平移。
    Content(ContentSlide),
}

impl RunningSlide {
    /// 此刻停在哪（逻辑像素，正数 = 还没归位）：下一段从这里接力。
    fn offset(&self) -> f32 {
        match self {
            Self::Window(handle) => handle.offset(),
            Self::Content(slide) => slide.offset_at(Instant::now()),
        }
    }

    /// 让它别跑了（不动的那个直接丢掉就行 —— 计时循环发现令牌对不上会自己退）。
    fn cancel(&self) {
        if let Self::Window(handle) = self {
            handle.cancel();
        }
    }

    /// 是不是同一段挪窗动画（判断「这条完成回调是不是已经过期了」）。
    fn same_run(&self, other: &crate::windows::platform::SlideHandle) -> bool {
        match self {
            Self::Window(handle) => handle.same_run(other),
            Self::Content(_) => false,
        }
    }
}

/// 一段「画面在窗口里滑」的动画（窗口本身不动）。
///
/// 只在窗口会滑到邻屏上的时候才用：`SetWindowRgn` 救不了挪窗那条路 —— gpui 的
/// 窗口带 `WS_EX_NOREDIRECTIONBITMAP`，画面由合成器直接输出，窗口形状只影响
/// GDI 那层；一旦合成器提交新帧，内容又按整窗铺满。
///
/// 这里换成窗口停在终位、用合成器把**画面**沿滑动方向平移；挪出窗口的那截被
/// 窗口自己的合成目标裁掉。不重绘、不重新布局，也不跨屏。
#[derive(Clone, Copy)]
struct ContentSlide {
    /// 起点时刻（单调时钟，`saturating_duration_since` 兜住回拨）。
    ///
    /// 同时也是这一段滑动的「身份」：喂给计时循环当令牌，谁手上的令牌跟
    /// `self.slide` 对不上（被新的滑动画顶掉 / 已被收走）谁就自己退。
    start: Instant,
    from: f32,
    end: f32,
    tau_ms: f32,
    total_ms: f32,
    fade_ms: f32,
    from_alpha: f32,
    opacity: f32,
    mode: crate::windows::platform::SlideMode,
}

impl ContentSlide {
    fn offset_at(&self, now: Instant) -> f32 {
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        // 收尾一律精确落在终点：指数曲线在 `ms = total` 时还剩一小截
        // （384 × e^-2 ≈ 52px），不归位的话面板会往边上偏几十像素、边被裁。
        if ms >= self.total_ms {
            return self.end;
        }
        let p = (ms / self.total_ms.max(1.0)).clamp(0.0, 1.0);
        match self.mode {
            // 指数衰减：一上来就走掉大半、尾巴拖长（系统面板实测就是这条）。
            crate::windows::platform::SlideMode::Enter => {
                self.from * (-ms / self.tau_ms.max(1.0)).exp()
            }
            // 出场是加速下沉（系统音量条实测约 140ms）。
            crate::windows::platform::SlideMode::Exit => {
                self.from + (self.end - self.from) * p * p
            }
        }
    }

    fn alpha_at(&self, now: Instant) -> f32 {
        if self.fade_ms <= 0.0 {
            return self.opacity;
        }
        let ms = now.saturating_duration_since(self.start).as_secs_f32() * 1000.0;
        let p = (ms / self.total_ms.max(1.0)).clamp(0.0, 1.0);
        let a = match self.mode {
            crate::windows::platform::SlideMode::Enter => self.from_alpha + (1.0 - self.from_alpha) * p,
            crate::windows::platform::SlideMode::Exit => self.from_alpha * (1.0 - p),
        };
        a * self.opacity
    }

    fn is_done_at(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.start).as_secs_f32() * 1000.0 >= self.total_ms
    }
}

/// 把面板画面按当前偏移摆一次（合成器层，窗口不动）。
fn apply_content_slide(window: &Window, edge: TaskbarEdge, offset: f32) {
    let (dx, dy) = slide_vector(edge, offset);
    window.set_content_offset(dx, dy);
}

/// 逐帧推进一段画面滑动：每跳按合成器偏移摆一次，演完自己收尾。
///
/// 不挂在 gpui 的帧回调上 —— 偏移是合成器层的改动，`Commit` 之后 DWM 下一个
/// vsync 自然就合成出去了，这个窗口**一帧都不用重画**。而 `on_next_frame` 的回调
/// 只在「这一帧真的要绘制」时才会派发：面板静止时没人标脏，等着帧的滑动画会一直
/// 停在起点（实测：回调一次都没来过，面板整块空着）。
///
/// 也不能用 `Window::request_animation_frame()` 来续命：它内部要 `current_view()`
/// （当前正在渲染的视图），帧回调跑在渲染栈之外，一调就 `Option::unwrap()` panic
/// 直接 abort（见 `vendor/gpui-ce/src/window.rs:5013`）。
///
/// **节拍交给独立线程 + `DwmFlush`**，和「整扇窗挪」那条路同一个拍子：
/// `background_executor().timer(4ms)` 在 Windows 上根本走不到 4ms —— 线程池定时器
/// 的粒度固定 15.6ms，`timeBeginPeriod(1)` 也压不下来（Win11 24H2 实测：4ms 的
/// 定时器照样 15～16ms 一跳，`dt` 一串 15.x，等于 60fps）。165Hz 屏上 60fps 的
/// 滑入就是一格一格，用户报的「多屏之间呼出帧数不够」就是它。
///
/// 播放线程只算「这一刻该偏多少」，真正动合成器还是回主线程（渲染器不跨线程借）。
/// 一帧一次 `send_blocking` + 主线程一次唤醒，队列只放 2 帧：主线程一时没空就
/// 自然丢帧（偏移按时刻现算，不会攒出一串过期的位置）。
fn pump_content_slide(cx: &mut Context<Flyout>, window: &Window, slide: ContentSlide) {
    /// 播放线程交出来的一帧：画面偏多少、这一段演完没有。
    struct Frame {
        offset: f32,
        done: bool,
    }

    // 用起点时刻认「这条循环还算不算数」：中途被新的滑动顶掉（收回半路又弹出、
    // 收起半路又被喊出来），旧循环看到 `slide` 已经换人就自己退。
    let token = slide.start;
    let (frames_tx, frames_rx) = async_channel::bounded::<Frame>(2);
    std::thread::spawn(move || {
        // 精度只在演的这一段里提高，guard 一掉就还原（Win10 2004+ 是进程级）。
        // 只给「合成停摆时的兜底睡眠」用，正常节拍靠 DwmFlush。
        let _precision = crate::windows::platform::precise_timers();
        loop {
            let now = Instant::now();
            let offset = slide.offset_at(now);
            let done = slide.is_done_at(now);
            // 接收端没了（新动画顶掉 / 面板已关）就退。
            if frames_tx.send_blocking(Frame { offset, done }).is_err() {
                return;
            }
            if done {
                return;
            }
            // 和挪窗那条路同一个节拍：等下一帧合成完成。
            //
            // 面板在动的时候 DWM 会把这一拍压到屏幕刷新上；合成闲着时 `DwmFlush`
            // 会立刻返回（本机实测：合成器里只改 visual 偏移不算「有活干」），那时
            // 靠下面那个 1ms 睡眠兜住 —— 于是每一跳 ≤3ms，165Hz 的每个 vsync 都能
            // 拿到一个新位置（原来 15.6ms 一跳，等于 60fps，就是一格一格）。
            let before = Instant::now();
            unsafe {
                let _ = windows::Win32::Graphics::Dwm::DwmFlush();
            }
            // 合成停摆（独占全屏、显示器休眠）时 DwmFlush 会立刻返回：兜一个 1ms
            // 的睡眠，别让这个线程空转成 100% 单核。1ms 要真睡到 1ms 得靠上面提升
            // 的定时器精度（默认粒度下这一睡就是 15.6ms，白改）。
            if before.elapsed().as_secs_f32() < 0.0005 {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
    });

    cx.spawn_in(window, async move |this, cx| {
        // 调试：每跳记一个时刻，演完把间隔一次性写进 trace.log —— 帧率不够时
        // 先看这里，别靠肉眼猜「卡在哪一跳」。
        let log = crate::platform::hotkey::trace_enabled();
        let mut stamps: Vec<f32> = Vec::new();
        while let Ok(frame) = frames_rx.recv().await {
            if log {
                stamps.push(token.elapsed().as_secs_f32() * 1000.0);
            }
            let stop = this.update_in(cx, |this, window, _cx| {
                let Some(RunningSlide::Content(current)) = &this.slide else {
                    return true;
                };
                let current = *current;
                if current.start != token {
                    return true;
                }
                let now = Instant::now();
                let offset = frame.offset;
                let done = frame.done;
                this.slide_offset = offset;
                apply_content_slide(window, this.edge, offset);
                // 阴影跟着画面走：它一到位就挂回去，和「面板停稳」是同一帧；
                // 等 `is_done` 再挂会晚一拍（曲线尾巴还要磨几像素）。
                this.set_shadow(window, offset <= 1.0);
                if current.fade_ms > 0.0 {
                    crate::windows::platform::set_opacity(window, current.alpha_at(now));
                }
                if !done {
                    return false;
                }
                // 收尾：位置精确落到终点（指数曲线到点还剩几十像素），
                // 该藏的真藏起来。
                this.slide = None;
                this.anim.finish();
                this.rest_offset = if current.mode == crate::windows::platform::SlideMode::Exit {
                    current.end
                } else {
                    0.0
                };
                if current.mode == crate::windows::platform::SlideMode::Exit {
                    crate::windows::platform::hide_window(window);
                    // 藏完把 alpha 补回满值：淡出那一路停在 0，不补下次弹出是空白。
                    crate::windows::platform::set_opacity(window, crate::ui::theme::ui_opacity());
                    // 窗口已经藏起来了，把画面偏移也归零 —— 不然下一次「在别的屏弹」
                    // 走挪窗那条路时，窗口挪到位、画面还偏在窗外：只剩阴影，还能瞎点。
                    // （隐藏状态下归位画面上不可见，不会闪。）
                    apply_content_slide(window, this.edge, 0.0);
                }
                // 演完画面一定在终位（Enter 收到 0，Exit 刚归零），标志同步清掉。
                this.content_shifted = false;
                // 画面到位了，系统阴影这时候挂回去：它和面板同时出现，不会再先空占一块。
                this.set_shadow(window, true);
                true
            });
            if !matches!(stop, Ok(false)) {
                if log && stamps.len() > 1 {
                    let dts: Vec<String> = stamps
                        .windows(2)
                        .map(|pair| format!("{:.1}", pair[1] - pair[0]))
                        .collect();
                    crate::platform::hotkey::trace(&format!(
                        "content-slide from={:.0} end={:.0} total={:.0} ticks={} stopped={} dt=[{}]",
                        slide.from,
                        slide.end,
                        slide.total_ms,
                        stamps.len(),
                        matches!(stop, Ok(true)),
                        dts.join(" ")
                    ));
                }
                return;
            }
        }
    })
    .detach();
}

/// 页脚横向滚动的动画状态。
///
/// 页脚不是一个原生滚动容器：滚轮来了自己算目标偏移，再用一条 240ms 的缓出曲线
/// 追过去；撞到两头时那一下「鼓出去再回来」由 [`anim::scroll_offset`] 给。
///
/// 全用 `Cell` 是因为渲染的动画闭包里要读、而回调拿不到 `&mut self`；
/// 这些值只影响绘制，不参与布局，改它们不会触发重排。
#[derive(Default)]
struct FooterScroll {
    /// 内容比可视区宽出多少（两个 canvas 量出来的），滚轮的上限就是它。
    max: Cell<f32>,
    /// 这一段的起点 / 终点（逻辑像素，正 = 内容往左移）。
    from: Cell<f32>,
    to: Cell<f32>,
    /// 撞到头那一下往外鼓多少（带方向：滚过头是正、往回顶是负）。
    bulge: Cell<f32>,
    /// 重放计数：写进动画的 `ElementId`，一变动画就从头播。
    seq: Cell<u32>,
}

impl FooterScroll {
    /// 面板每次弹出都回到最左边：上次看到哪儿不该影响这一次。
    fn reset(&self) {
        self.max.set(0.0);
        self.from.set(0.0);
        self.to.set(0.0);
        self.bulge.set(0.0);
        self.seq.set(0);
    }
}

pub struct Flyout {
    pub snapshot: Snapshot,
    pub config: Rc<RefCell<ConfigStore>>,
    pub engine: Rc<crate::audio::AudioEngine>,
    pub on_open_settings: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    /// 面板钉住了没有：钉住时不跟失焦自动收起，一直挂在最前面。
    ///
    /// 和托盘的「点一下收起」不冲突 —— 那是用户主动关，钉住也照收。
    pinned: bool,
    icons: RefCell<HashMap<PathBuf, Arc<RenderImage>>>,
    /// 拖动滑条期间的本地预览值（key → 0..1 显示音量）。
    ///
    /// 音频接口（尤其是 USB DAC、蓝牙）写入音量后回读有延迟，如果滑条位置
    /// 完全等引擎回传再更新，手感会明显滞后。这里在拖动时先用本地值渲染，
    /// 松手后再交还给真实值。
    drag_values: Rc<RefCell<HashMap<String, f32>>>,
    /// 刚被「调音量顺手解除静音」的条目（key → 手势时刻）。
    ///
    /// 解除静音在音频线程里是**立刻**生效的（SetMute(false)），但面板画的是快照里
    /// 回读出来的 `muted`：快照 30Hz 一帧，还要排队，于是耳朵先听到声音、
    /// 图标过一会儿才变。这里记一笔，手势当下就把那一行按「未静音」画，
    /// 等快照真的说「没静音」就把记录删掉 —— 只是提前，不会把状态搞错。
    muted_override: Rc<RefCell<HashMap<String, MuteNote>>>,
    /// 刚松手、还在等快照动起来的那笔音量（key → 记录）。
    ///
    /// `drag_values` 是「手还按着」，这个是「手松了但别急着交还」：
    /// 快照一离开松手时的基准值就删，最多撑 `VOLUME_HOLD_FOR`。
    release_hold: Rc<RefCell<HashMap<String, ReleaseNote>>>,
    drag: SliderDragState,
    /// 音量条电平特效的平滑状态（所有行共用，按元素令牌区分）。
    activity: ActivityState,
    /// 特效补帧循环是否在跑：只在这一帧真有声音时跑，静音就停。
    activity_ticker: bool,
    /// 当前鼠标悬停的应用 key（长名字悬停滚动用）。
    hovered_name: Rc<RefCell<Option<String>>>,
    /// 应用图标上的全名提示（悬停 400ms 后挂出来），`None` = 没在显示。
    hover_tip: Rc<RefCell<Option<HoverTip>>>,
    /// 提示的请求序号：移开 / 换图标就推一格，晚到的定时器看见序号变了就退场。
    hover_tip_seq: Rc<Cell<u64>>,
    /// 设备切换菜单（窗口坐标），None 表示没打开。
    device_menu: Rc<RefCell<Option<DeviceMenu>>>,
    /// 是否把「已折叠」的应用也展开出来。只在本次打开面板期间有效。
    show_hidden: bool,
    /// 上一次设定的窗口高度，避免每帧无条件 SetWindowPos。
    last_height: f32,
    /// 最近一次收起的时间：托盘图标那一下点击先触发失焦收起，
    /// 紧接着才轮到 Toggle，不挡一下就会「收起又立刻打开」。
    last_hidden: Option<Instant>,
    /// 入场动画（与显示器窗口共用 `ui::anim::Entrance`，两扇窗必须同步长出来）。
    anim: Entrance,
    /// 窗口该停的位置（逻辑像素，左上角 + 宽高）：`update_frame` 算好存这儿，
    /// 系统风格的滑入每帧在它上面加位移。
    base_frame: (f32, f32, f32, f32),
    /// 这次弹在哪台显示器的**整块**矩形（逻辑像素）：滑入的起点按它的边算，
    /// 必须和 `base_frame` 是同一次、同一台 —— 中途重新问光标会问到别的屏上去。
    screen: (f32, f32, f32, f32),
    /// 这块屏的**工作区**高度（扣掉任务栏）：列表最多放几行由它算（见 `max_app_rows`）。
    /// `0` / 非数 = 还没量过（第一帧之前），先按老规矩 6 行兜着。
    work_height: f32,
    /// 正在跑的那段滑动（挪窗 / 挪画面二选一）；None = 没动画在跑。
    slide: Option<RunningSlide>,
    /// 这一段用哪种驱动：平时挪窗，只有会越过屏幕边界时才挪画面。
    ///
    /// 在 [`Self::update_frame_parked`] 里按面板摆位一次定下来，整个弹出 / 收起
    /// 周期都用它 —— 中途换驱动会让窗口和画面各挪一半。
    driver: SlideDriver,
    /// 此刻相对终位的偏移（正数 = 还没归位）。
    ///
    /// 挪窗时它就是「窗口挪出去多远」，挪画面时是「画面在窗口里偏了多少」，
    /// 所以接力（演到一半被打断）用同一个数就能接着走。
    slide_offset: f32,
    /// 合成器的画面偏移此刻是不是非零。
    ///
    /// 挪画面那段跑完之后这个偏移还留在 renderer 里（窗口是靠着它「藏」起来的）。
    /// 下一次换成挪窗驱动时必须先把它归零 —— 否则窗口挪到位了、画面还偏在窗外，
    /// 屏幕上就只剩 DWM 那圈窗口阴影，而窗口照旧接收点击（能瞎点）。
    content_shifted: bool,
    /// 此刻窗口是不是挂着系统阴影（DWM 按「圆角窗口」画的那圈）。
    ///
    /// 挪窗驱动时阴影跟着窗口走，没问题；挪画面驱动时窗口不动、阴影钉在终位 ——
    /// 内容还在窗外，它已经孤零零地先出现，看着就是一个空阴影框等面板来填。
    /// 所以那条路动画期间关掉，画面到位再打开（见 [`Self::set_shadow`]）。
    shadow_on: bool,
    /// 静止时画面停在哪：0 = 在位，`slide_distance` = 整个挪到窗外。
    /// 打断时拿它当「上一段停下的位置」。
    rest_offset: f32,
    /// 上一次「因为失焦而收起」的时刻。
    ///
    /// 托盘那一下点击会先让面板失焦收起、几十毫秒后才轮到 Toggle，
    /// 只有这种「刚被失焦收掉」的情况才需要挡一下；快捷键连按是用户明确的
    /// 反复开关，不能被挡住（否则按快一点就变成「只出一次」）。
    blur_hidden_at: Option<Instant>,
    /// 任务栏贴在哪条边：面板贴同一条边，并从那一侧向屏幕内展开。
    edge: crate::windows::platform::TaskbarEdge,
    visible: bool,
    /// 页脚横向滚动的状态（图标调大后一行装不下时用）。
    footer_scroll: Rc<FooterScroll>,
    /// 应用列表的滚动句柄：滚轮要根据它算光标落在第几行。
    apps_scroll: gpui::ScrollHandle,
    /// 上一次处理滚轮的时刻：`on_scroll_wheel` 在 gpui 里可能被同一帧注册多份，
    /// 一格滚轮会连着回调好几次，用时间戳把它压成一次。
    wheel_last_at: Option<Instant>,
    /// 本次打开面板期间「已经靠过前」的应用 key，按首次发声的先后排。
    ///
    /// 一旦进来就不出去：声音小的应用电平常在门槛上下抖，跟着它来回挪会让条目
    /// 在列表里一直窜。这里只增不减，面板每次弹出时清空。
    promoted: RefCell<Vec<String>>,

    /// 面板的键盘焦点：只有「重命名」在用时才真的收键盘，平时面板照旧不参与输入。
    focus: gpui::FocusHandle,
    /// 正在就地改名的应用；`None` = 没有在改名。
    rename: Option<RenameState>,
    /// 输入法还没提交的候选字范围（UTF-16 下标），没在拼字就是 `None`。
    text_marked: Option<std::ops::Range<usize>>,
    /// 改名输入框画在哪：输入法要把候选窗摆到它旁边。
    rename_bounds: Rc<Cell<Option<gpui::Bounds<Pixels>>>>,
    /// 这一次是**快捷键**呼出来的吗。
    ///
    /// 「呼出位置」可以只对快捷键生效（托盘点开仍旧贴着任务栏），所以每次弹出
    /// 之前把来路记下来，摆位时按它决定用哪一套。
    from_hotkey: bool,
    /// WiFi 无线电开关状态；`None` = 还没读过。
    wifi_on: Rc<Cell<Option<bool>>>,
    /// 蓝牙无线电开关状态；同上。
    bt_on: Rc<Cell<Option<bool>>>,
    /// 移动热点状态（开没开、叫什么、连了几台）；`None` = 还没读过。
    ///
    /// 页脚上没有这颗按钮时不读 —— 开一次热点要动网卡和 ICS，没什么好轮询的。
    hotspot: Rc<RefCell<Option<crate::platform::radio::Hotspot>>>,
    /// WiFi 连着谁、蓝牙上挂了哪些设备（悬停卡片用）。`None` = 还没读过。
    ///
    /// 和开关状态分开读：那个 1.2 秒一轮，这个要枚举网络配置和蓝牙设备，
    /// 慢得多，只在弹出时读一次、之后每十几秒对一次。
    link_info: Rc<RefCell<Option<crate::platform::radio::LinkInfo>>>,
    /// 面板可见期间那个「盯系统状态」的循环的代际号。
    ///
    /// 每次弹出都 +1，旧循环下一轮发现号不对就自己退出 —— 不然反复开关面板
    /// 会堆起一堆并行的轮询。
    radio_watch_token: Rc<Cell<u64>>,
    /// 正在等 `SetStateAsync` 落地的操作数。非零时轮询先别插手，
    /// 免得把用户刚点的那一下覆盖回旧值。
    radio_busy: Rc<Cell<u32>>,
    /// 热点那次读取还没回来。
    ///
    /// 读热点要 `GetInternetConnectionProfile` + 建管理器，网络在漫游 / 扫描时
    /// 可能卡上几百毫秒。轮询不会等它，所以用这个标记挡住下一轮 —— 否则
    /// 面板开着几分钟就会堆起一串并行线程。
    hotspot_busy: Rc<Cell<bool>>,
    /// 融合模式下长在面板里的亮度块（`None` = 没开融合，亮度用自己的窗口）。
    ///
    /// 这是一个**子视图**：它自己那份渲染与交互（滑条、预设、手动输入、滚轮）
    /// 原样复用，只是不建窗口、不跑入场动画，尺寸由本面板给。
    brightness: Option<gpui::Entity<crate::windows::brightness::Brightness>>,
    /// 枚举到的显示器（和亮度窗、设置页共用同一份）。
    ///
    /// 面板尺寸要靠台数算（融合块多高、竖排列多宽），所以视图自己也拿一份。
    displays: Rc<RefCell<Vec<crate::display::DisplayInfo>>>,
    /// 融合块给面板额外占的地方：(高, 宽)。没开融合就是 (0, 0)。
    brightness_room: (f32, f32),
    /// DDC/CI 那条线程。面板每次弹出都要它重扫一遍 —— 块还没挂上时也得扫，
    /// 否则开机自启那阵子扫空了就再没有第二次机会（见 [`Self::show_inner`]）。
    display_engine: Rc<crate::display::DisplayEngine>,
}

/// 设备名点开的「更换播放设备」菜单（浮层，不占布局）。
#[derive(Clone)]
struct DeviceMenu {
    x: f32,
    y: f32,
}

/// 面板里就地改名的状态（应用右键 →「重命名」）。
///
/// 名字是照着 `hidden_apps` 那套 key（`exe:<全路径小写>` / `pid:<pid>`）存的，
/// 所以这里也拿 key 当身份：进程重启、换会话之后改的名字照样认得出是哪个应用。
#[derive(Clone)]
struct RenameState {
    key: String,
    /// 正在输入的字。空串 = 还没改过名（输入框里显示占位提示）。
    text: String,
    /// 光标位置（UTF-16 偏移，和平台层 / 输入法用的是同一套计数）。
    cursor: usize,
    /// 输入框为空时显示的灰字（进程原名）：删干净了也知道原来叫什么。
    placeholder: String,
    /// 右键菜单弹出来的位置（窗口坐标）：竖向排版那一列只有 46 宽，输入框摆不进去，
    /// 只能按这个位置浮一张卡片出来。
    x: f32,
    y: f32,
}

/// 设备菜单每行高度、宽度与上下内边距。
const DEVICE_MENU_ROW: f32 = 32.0;
const DEVICE_MENU_WIDTH: f32 = 236.0;
const DEVICE_MENU_PAD: f32 = 4.0;

/// 鼠标停在应用图标上多久才浮出全名提示。
///
/// 400ms 是「确实想看一眼」和「只是路过」的分界：贴着走一圈不会满屏乱闪，
/// 真要认名字时也不至于等得发躁。
const HOVER_TIP_DELAY: Duration = Duration::from_millis(400);
/// 提示条的内边距（左右、上下分开）、标题行高、详情行高（逻辑像素）。
///
/// 这里比面板正文「厚」得多：卡片只有几行字，字号和行高再抠就看着像注释，
/// 连接信息（SSID、IPv4、设备名）也容易挤成一团。上下内边距尤其不能省 ——
/// 贴着边框的字看着就像被裁掉了一半。
const HOVER_TIP_PAD_X: f32 = 14.0;
const HOVER_TIP_PAD_Y: f32 = 11.0;
const HOVER_TIP_TITLE_LINE: f32 = 22.0;
const HOVER_TIP_LINE: f32 = 20.0;
/// 卡片内文字：标题一行、详情若干行。
///
/// 比面板正文（12.5 / 11.5）大一档：这张卡片是「凑近看」的东西，
/// 又只有几行，不放大就还是一团小字。
const HOVER_TIP_TITLE_SIZE: f32 = 14.5;
const HOVER_TIP_LINE_SIZE: f32 = 13.5;
/// 定宽时多留的一点余量：量字宽和真正排版差一两个像素是常态，
/// 少留这一点，最后一个字就会被省略号吃掉（"IPv4 192.168.50.1…"）。
const HOVER_TIP_SLACK: f32 = 10.0;
/// 卡片离面板边缘的最小距离。贴边看着像被裁掉，也给面板描边留出位置。
const HOVER_TIP_MARGIN: f32 = 12.0;

/// 悬停卡片的内容来源：普通提示是一行文字，无线电那张每次渲染现算。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RadioTip {
    Wifi,
    Bluetooth,
    Hotspot,
}

/// 悬停提示：鼠标停够 `HOVER_TIP_DELAY` 后浮出来的小卡片。
///
/// 平时是一行（应用全名）；WiFi / 蓝牙那张会多出几行连接信息。
/// **位置不存死**：`x` / `y` 只是出现那一刻的光标位置，真正画在哪儿每帧按
/// 当前光标重算（见 `hover_tip_layout`）—— 鼠标挪一下卡片就跟着走。
#[derive(Clone)]
struct HoverTip {
    /// 第一行（标题）。
    name: String,
    /// 标题下面的补充行；空 = 老的一行式提示。
    lines: Vec<String>,
    /// 无线电卡片：内容每帧按最新的连接信息现算（后台读到新值就自动变）。
    radio: Option<RadioTip>,
    /// 出现时的光标位置（窗口坐标）。
    x: f32,
    y: f32,
    /// 量出来的最长一行文字宽度：提示条按它定宽，短名字不会拖一条长尾巴。
    text_width: f32,
    /// 换算后实际画出来的尺寸。
    width: f32,
    height: f32,
}

/// 应用自定义名最多几个字（和设置页改名一个量级，面板那一格放得下）。
const MAX_APP_NAME_CHARS: usize = 24;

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

/// UTF-16 偏移 → 字符下标（越界夹到最后）。
fn char_index(text: &str, at: usize) -> usize {
    let mut offset = 0usize;
    for (index, ch) in text.chars().enumerate() {
        if offset >= at {
            return index;
        }
        offset += ch.len_utf16();
    }
    text.chars().count()
}

/// 在 UTF-16 偏移处插一段文字，返回新内容与新光标（超过字数上限就截掉尾巴）。
fn insert_at(text: &str, at: usize, insert: &str, max_chars: usize) -> (String, usize) {
    let mut chars: Vec<char> = text.chars().collect();
    let index = char_index(text, at);
    let room = max_chars.saturating_sub(chars.len());
    let add: Vec<char> = insert
        .chars()
        .filter(|ch| !ch.is_control())
        .take(room)
        .collect();
    let added: usize = add.iter().map(|ch| ch.len_utf16()).sum();
    chars.splice(index..index, add);
    (chars.into_iter().collect(), at + added)
}

/// 删光标前（退格）或后（Delete）的一个字，返回新内容与新光标。
fn delete_at(text: &str, at: usize, forward: bool) -> Option<(String, usize)> {
    let mut chars: Vec<char> = text.chars().collect();
    let index = char_index(text, at);
    let target = if forward {
        index
    } else {
        index.checked_sub(1)?
    };
    if target >= chars.len() {
        return None;
    }
    let removed = chars.remove(target);
    let cursor = if forward {
        at
    } else {
        at - removed.len_utf16()
    };
    Some((chars.into_iter().collect(), cursor))
}

/// 光标左右挪一个字（emoji 这类占两个 UTF-16 单位的算一个字）。
fn step_cursor(text: &str, at: usize, forward: bool) -> usize {
    let chars: Vec<char> = text.chars().collect();
    let index = char_index(text, at);
    if forward {
        match chars.get(index) {
            Some(ch) => at + ch.len_utf16(),
            None => at,
        }
    } else if index == 0 {
        at
    } else {
        at - chars[index - 1].len_utf16()
    }
}

impl Flyout {
    pub(crate) fn new(
        snapshot: Snapshot,
        config: Rc<RefCell<ConfigStore>>,
        engine: Rc<crate::audio::AudioEngine>,
        muted_override: Rc<RefCell<HashMap<String, MuteNote>>>,
        focus: gpui::FocusHandle,
        displays: Rc<RefCell<Vec<crate::display::DisplayInfo>>>,
        display_engine: Rc<crate::display::DisplayEngine>,
    ) -> Self {
        Self {
            snapshot,
            config,
            engine,
            on_open_settings: None,
            pinned: false,
            icons: RefCell::new(HashMap::new()),
            drag_values: Rc::new(RefCell::new(HashMap::new())),
            muted_override,
            release_hold: Rc::new(RefCell::new(HashMap::new())),
            drag: SliderDragState::new(),
            activity: ActivityState::new(),
            activity_ticker: false,
            hovered_name: Rc::new(RefCell::new(None)),
            hover_tip: Rc::new(RefCell::new(None)),
            hover_tip_seq: Rc::new(Cell::new(0)),
            device_menu: Rc::new(RefCell::new(None)),
            show_hidden: false,
            last_height: 0.0,
            last_hidden: None,
            anim: Entrance::new(),
            base_frame: (0.0, 0.0, 0.0, 0.0),
            screen: (0.0, 0.0, 0.0, 0.0),
            work_height: 0.0,
            slide: None,
            driver: SlideDriver::Window,
            rest_offset: 0.0,
            slide_offset: 0.0,
            content_shifted: false,
            shadow_on: true,
            blur_hidden_at: None,
            edge: crate::windows::platform::taskbar_edge(),
            visible: false,
            apps_scroll: gpui::ScrollHandle::new(),
            footer_scroll: Rc::new(FooterScroll::default()),
            wheel_last_at: None,
            promoted: RefCell::new(Vec::new()),
            focus,
            rename: None,
            text_marked: None,
            rename_bounds: Rc::new(Cell::new(None)),
            from_hotkey: false,
            wifi_on: Rc::new(Cell::new(None)),
            bt_on: Rc::new(Cell::new(None)),
            hotspot: Rc::new(RefCell::new(None)),
            link_info: Rc::new(RefCell::new(None)),
            radio_watch_token: Rc::new(Cell::new(0)),
            radio_busy: Rc::new(Cell::new(0)),
            hotspot_busy: Rc::new(Cell::new(false)),
            brightness: None,
            displays,
            brightness_room: (0.0, 0.0),
            display_engine,
        }
    }

    pub fn apply_snapshot(&mut self, snapshot: Snapshot) -> bool {
        if self.snapshot == snapshot {
            return false;
        }
        self.snapshot = snapshot;
        true
    }

    /// 这一行现在按哪种静音状态画。
    ///
    /// `real` 是快照里回读出来的值。手势刚发生的那一下快照还没跟上，而耳朵
    /// 已经听到声音了 —— 就用「期望值」顶上；等快照真的对上了或者超时，
    /// 就把记录删掉，之后完全以系统为准，不会把状态带偏。
    fn muted_for(&self, key: &str, real: bool) -> bool {
        shown_muted(&self.muted_override, key, real)
    }

    fn cfg(&self) -> Config {
        self.config.borrow().get().clone()
    }

    /// 融合模式下这块内容该多大：横排铺满宽度、竖排撑满高度。
    fn brightness_embed(&self) -> Option<crate::windows::brightness::Embed> {
        let cfg = self.cfg();
        if !cfg.brightness.merged_with_audio() {
            return None;
        }
        // 一台调的都没有就不占地方：融合块只画能调的那几台，空着不如不长。
        if self.display_count() == 0 {
            return None;
        }
        let vertical = cfg.panel_layout.is_vertical();
        Some(crate::windows::brightness::Embed {
            vertical,
            width: cfg.flyout_width(),
            // 竖排要跟音频那一排**同样高**：面板总高扣掉页脚，正好是内容的可用高度。
            // 高度从 `column_height` 取，和面板自己算的是同一个数（含「亮度列要更高」的那笔）。
            height: if vertical {
                (self.column_height() - theme::FOOTER_HEIGHT).max(60.0)
            } else {
                0.0
            },
        })
    }

    /// 按当前配置把融合的亮度块挂上 / 摘下、换了尺寸就更新。
    ///
    /// 配置里两个开关（启用亮度、融合）任何一个变了都要调一次；面板尺寸
    /// 跟着变，调用方负责再刷一帧窗口。
    pub fn sync_brightness_embed(&mut self, cx: &mut Context<Self>) {
        let want = self.brightness_embed();
        match (want, &self.brightness) {
            (None, None) => {
                self.set_brightness_room(0.0, 0.0);
            }
            (None, Some(_)) => {
                self.brightness = None;
                self.set_brightness_room(0.0, 0.0);
                cx.notify();
            }
            (Some(embed), Some(view)) => {
                let view = view.clone();
                let _ = view.update(cx, |view, cx| view.set_embed(embed, cx));
                self.measure_brightness_room();
            }
            (Some(embed), None) => {
                let (config, engine, displays, error) =
                    crate::gui::brightness_embed_deps(cx);
                let view = cx.new(|cx| {
                    crate::windows::brightness::Brightness::new_embedded(
                        config, engine, displays, error, embed, cx,
                    )
                });
                self.brightness = Some(view);
                self.measure_brightness_room();
                cx.notify();
            }
        }
        // 调试日志（`trace.on`）：用户报「面板里没有亮度条」时，一眼要能分出是
        // 「一台都没调到」还是「调到了但块没挂上」—— 这两件事的处理完全不同。
        if crate::platform::hotkey::trace_enabled() {
            crate::platform::hotkey::trace(&format!(
                "融合亮度块：可调 {} 台，当前{}",
                self.display_count(),
                if self.brightness.is_some() {
                    "已挂"
                } else {
                    "未挂"
                }
            ));
        }
    }

    /// 量一下融合块要占多少地方（横排占高、竖排占宽），多算 1px 分隔线。
    fn measure_brightness_room(&mut self) {
        let cfg = self.cfg();
        if !cfg.brightness.merged_with_audio() {
            self.set_brightness_room(0.0, 0.0);
            return;
        }
        let count = self.display_count();
        if cfg.panel_layout.is_vertical() {
            self.set_brightness_room(0.0, crate::windows::brightness::embed_width(count) + 1.0);
        } else {
            self.set_brightness_room(
                crate::windows::brightness::embed_height(&cfg, count) + 1.0,
                0.0,
            );
        }
    }

    fn set_brightness_room(&mut self, height: f32, width: f32) {
        self.brightness_room = (height, width);
    }

    /// 亮度读数变了：把融合块和本面板都标脏，让刻度跟着新值重画。
    ///
    /// 融合块是个独立 entity（`self.brightness`），数据是共享的 `Rc<RefCell<..>>`，
    /// 但 gpui 的绘制缓存按 entity 走 —— 不 `notify` 它就不重画。表现就是
    /// 「显示器硬件按键 / 别的软件改了亮度，面板里那条刻度停在旧位置」。
    pub fn notify_brightness_embed(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.brightness.clone() {
            let _ = view.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    /// 本地预览（拖动 / 点预设那一下）到期了就交还给真实回读。
    ///
    /// 融合块自己不跑节拍，只能由父面板在每次收到回读事件时来催一帧；不催的话
    /// 刻度会一直停在写入的那一刻 —— 用户报的就是「点了预设之后，用显示器按键
    /// 改亮度，面板里的刻度再也不会跟着动」。
    pub fn settle_brightness_embed(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.brightness.clone() else {
            return;
        };
        let dropped = std::cell::Cell::new(false);
        let _ = view.update(cx, |view, cx| {
            let gone = view.expire_previews();
            if gone {
                cx.notify();
            }
            dropped.set(gone);
        });
        if dropped.get() {
            cx.notify();
        }
    }

    /// 亮度块里会画几台：和亮度面板同一份口径（调不动的屏不进面板）。
    fn display_count(&self) -> usize {
        self.displays
            .borrow()
            .iter()
            .filter(|display| display.adjustable())
            .count()
    }

    fn display_volume(&self, raw: f32) -> f32 {
        let cfg = self.cfg();
        if cfg.use_logarithmic_volume {
            to_display_volume(raw, cfg.logarithmic_min_db as f32)
        } else {
            raw
        }
    }

    /// 松手之后要不要继续按「用户要的值」画：要就返回它。
    ///
    /// 快照离开松手时的基准值（说明写入已经反映到系统里了）就交还真实值 ——
    /// 这样「按下马上抬起」也不会先弹回旧值再跳回来。
    fn held_volume(&self, key: &str, real: f32) -> Option<f32> {
        let mut map = self.release_hold.borrow_mut();
        let Some(note) = map.get_mut(key) else {
            return None;
        };
        let held = resolve_held_volume(note, real);
        if held.is_none() {
            map.remove(key);
        }
        held
    }

    fn current_device(&self) -> Option<&DeviceInfo> {
        let id = self.snapshot.current_device_id.as_deref()?;
        self.snapshot.devices.iter().find(|device| device.id == id)
    }

    /// 列出的应用会话：默认全部列出（含当前没发声的），只按设置隐藏「系统声音」。
    /// 被右键隐藏的应用不在这里，它们折叠到列表底部的「已隐藏」分组里。
    ///
    /// 打开「正在播放的应用排最前」时按 `promoted` 排：一旦某个应用在面板开着
    /// 的这段时间里发过声，它就固定留在前面那一组，不再因为声音变小而退回去。
    /// 排序只发生在面板重绘这一帧里（快照本来就是面板开着时才按 33ms 刷），
    /// 面板收起后没人碰这份顺序，后台不会为了它多跑一个线程或定时器。
    fn visible_apps(&self) -> Vec<&AppInfo> {
        let cfg = self.cfg();
        let mut apps: Vec<&AppInfo> = self
            .snapshot
            .apps
            .iter()
            .filter(|app| cfg.show_system_sounds || !app.is_system)
            .filter(|app| !cfg.hidden_apps.iter().any(|key| key == &app.key))
            .collect();
        if cfg.sounding_apps_first {
            // 只往队尾追加：先响的排在更前面，已排过的顺序永远不会被打乱。
            let mut promoted = self.promoted.borrow_mut();
            for app in &apps {
                if app.peak > SOUNDING_PEAK && !promoted.iter().any(|key| key == &app.key) {
                    promoted.push(app.key.clone());
                }
            }
            // 稳定排序：没进过 `promoted` 的一律 `usize::MAX`，它们之间保持系统给的
            // 顺序，只有「靠过前 / 没靠过前」跨组时才动，所以不会每帧都抖。
            apps.sort_by_key(|app| {
                promoted
                    .iter()
                    .position(|key| key == &app.key)
                    .unwrap_or(usize::MAX)
            });
        } else {
            // 关掉这个功能时把记忆清掉，下次打开从头开始，不会带着上次的顺序。
            self.promoted.borrow_mut().clear();
        }
        apps
    }

    /// 被隐藏、但当前还在跑的应用（折叠分组里的内容）。
    fn hidden_apps(&self) -> Vec<&AppInfo> {
        let cfg = self.cfg();
        self.snapshot
            .apps
            .iter()
            .filter(|app| cfg.show_system_sounds || !app.is_system)
            .filter(|app| cfg.hidden_apps.iter().any(|key| key == &app.key))
            .collect()
    }

    fn is_hidden(&self, key: &str) -> bool {
        self.cfg().hidden_apps.iter().any(|hidden| hidden == key)
    }

    /// 这个应用能不能改输出设备。
    ///
    /// 系统声音没有自己的进程（pid 0），未公开接口对它无效；
    /// 拿不到 AudioPolicyConfig 的系统上干脆整组不给改。
    fn is_movable(&self, app: &AppInfo) -> bool {
        !app.is_system && self.snapshot.app_routing
    }

    /// 面板页脚那个按钮：一把开关全局响度均衡。
    ///
    /// 和设置页「全局响度均衡」写的是同一个字段（`config.loudness.enabled`），
    /// 两边永远同一份状态；落盘之后再把新的开关推给音频线程。
    fn toggle_global_loudness(&mut self, cx: &mut Context<Self>) {
        let _ = self.config.borrow_mut().update(|config| {
            config.loudness.enabled = !config.loudness.enabled;
        });
        crate::gui::refresh_loudness(cx);
        cx.notify();
    }

    /// WiFi 开关状态（只读字段）。还没读到就按「关」显示。
    ///
    /// 真正的读取在 `show_inner`（弹出时读一次）和 `watch_radios`（开着期间每
    /// 1.2 秒对一次）里 —— render 里不能 spawn，会把 App 重入借用。
    fn wifi_on(&self, _cx: &mut Context<Self>) -> bool {
        self.wifi_on.get().unwrap_or(false)
    }

    /// 蓝牙开关状态（只读字段）。同上。
    fn bt_on(&self, _cx: &mut Context<Self>) -> bool {
        self.bt_on.get().unwrap_or(false)
    }

    /// 移动热点开着没有。还没读到、或者这台机器开不了热点 → 按「关」显示。
    fn hotspot_on(&self, _cx: &mut Context<Self>) -> bool {
        self.hotspot.borrow().as_ref().is_some_and(|info| info.on)
    }

    /// 后台读一次 WiFi / 蓝牙的实际开关状态，回到 UI 线程写进字段。
    ///
    /// 用 `std::thread::spawn`（不是 gpui 的 `background_executor`）：WinRT 的
    /// `.join()` 会跑 COM 消息泵，放 gpui 线程池会把主线程重入、刷屏
    /// `RefCell already borrowed`。结果经 `async_channel` 发回，UI 线程 receive。
    ///
    /// 值没变就不 `notify`：轮询每 1.2 秒跑一次，没必要每次都重画。
    fn refresh_radios(&self, cx: &mut Context<Self>) {
        // 页脚上没有那颗热点按钮就不读它：这条路要碰网卡和 ICS，
        // 比读无线电状态贵得多，不该在没显示的时候白跑。
        // 上一轮还没回来也跳过（见 `hotspot_busy` 的注释）。
        let want_hotspot =
            self.cfg().footer.is_visible("hotspot") && !self.hotspot_busy.get();
        if want_hotspot {
            self.hotspot_busy.set(true);
        }
        let busy = self.hotspot_busy.clone();
        let (tx, rx) =
            async_channel::unbounded::<(bool, bool, Option<crate::platform::radio::Hotspot>)>();
        std::thread::spawn(move || {
            let (wifi, bt) = crate::platform::radio::enabled_both();
            let hotspot = want_hotspot.then(crate::platform::radio::hotspot);
            let _ = tx.try_send((wifi, bt, hotspot));
        });
        cx.spawn(async move |this, cx| {
            // 无论读到没有，都得把这面旗子放下 —— 否则一次失败就再也不刷新了。
            let received = rx.recv().await;
            busy.set(false);
            if let Ok((wifi, bt, hotspot)) = received {
                let _ = this.update(cx, |this, cx| {
                    let mut changed =
                        this.wifi_on.get() != Some(wifi) || this.bt_on.get() != Some(bt);
                    this.wifi_on.set(Some(wifi));
                    this.bt_on.set(Some(bt));
                    if let Some(info) = hotspot {
                        let mut slot = this.hotspot.borrow_mut();
                        // 开着热点时客户端数会变，卡片跟着刷新；关着时只有开关一位。
                        if slot.as_ref() != Some(&info) {
                            *slot = Some(info);
                            changed = true;
                        }
                    }
                    if changed {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// 后台读一次「连着谁 / 挂了哪些设备」，回到 UI 线程写进缓存（悬停卡片用）。
    ///
    /// 和开关状态分开：这里要枚举网络配置和蓝牙设备，慢得多，不能跟着 1.2 秒
    /// 那一轮走。面板弹出时读一次、开着期间每 `LINK_POLL_TICKS` 轮对一次。
    fn refresh_link_info(&self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::unbounded::<crate::platform::radio::LinkInfo>();
        std::thread::spawn(move || {
            let _ = tx.try_send(crate::platform::radio::link_info());
        });
        cx.spawn(async move |this, cx| {
            if let Ok(info) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let changed = this.link_info.borrow().as_ref() != Some(&info);
                    *this.link_info.borrow_mut() = Some(info);
                    // 卡片正挂着的话，内容要跟着变（`radio_tip` 每帧现算）。
                    if changed && this.hover_tip.borrow().is_some() {
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    /// 面板开着的时候盯着系统状态。
    ///
    /// 用户可能从任务栏托盘、快速设置、或者设置页里关掉 WiFi / 蓝牙 ——
    /// 那些都不是我们改的，光在弹出时读一次会一直挂着旧状态（图标亮着，
    /// 实际上早就断了）。所以整个可见期间每 1.2 秒对一次。
    ///
    /// 面板一收起，或者又弹了一次（`token` 变了），这条循环下一轮就自己退出。
    fn watch_radios(&mut self, cx: &mut Context<Self>) {
        let token = self.radio_watch_token.get().wrapping_add(1);
        self.radio_watch_token.set(token);
        cx.spawn(async move |this, cx| {
            let mut ticks: u32 = 0;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(RADIO_POLL_MS))
                    .await;
                ticks = ticks.wrapping_add(1);
                let alive = this.update(cx, |this, cx| {
                    if !this.visible || this.radio_watch_token.get() != token {
                        return false;
                    }
                    // 正在等 SetStateAsync 落地时不插手，免得把用户刚点的覆盖回去。
                    if this.radio_busy.get() == 0 {
                        this.refresh_radios(cx);
                    }
                    if ticks % LINK_POLL_TICKS == 0 {
                        this.refresh_link_info(cx);
                    }
                    // 亮度对表：硬件按键、别的软件改亮度都不会通知我们，只能自己问。
                    // 面板开着期间每两轮（约 2.4 秒）重读一次，一轮 DDC 读几十毫秒。
                    // 亮度功能关着就别问了 —— 白占 I2C，有些屏被高频读还会嗡嗡响。
                    if ticks % BRIGHTNESS_POLL_TICKS == 0 && this.cfg().brightness.enabled {
                        if crate::platform::hotkey::trace_enabled() {
                            crate::platform::hotkey::trace("面板轮询：发 Reread");
                        }
                        this.display_engine
                            .send(crate::display::DisplayCommand::Reread);
                    }
                    true
                });
                if !matches!(alive, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    /// 点 WiFi 双按钮的左半边：翻转开关，完成后按系统实际状态回写。
    fn toggle_wifi(&mut self, cx: &mut Context<Self>) {
        let want = !self.wifi_on(cx);
        self.wifi_on.set(Some(want));
        self.radio_busy.set(self.radio_busy.get() + 1);
        let (tx, rx) = async_channel::unbounded::<bool>();
        std::thread::spawn(move || {
            let ok = crate::platform::radio::set_wifi_sync(want);
            let _ = tx.try_send(ok);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(ok) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.wifi_on.set(Some(ok));
                    this.radio_busy.set(this.radio_busy.get().saturating_sub(1));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 点蓝牙双按钮的左半边：同上。
    fn toggle_bt(&mut self, cx: &mut Context<Self>) {
        let want = !self.bt_on(cx);
        self.bt_on.set(Some(want));
        self.radio_busy.set(self.radio_busy.get() + 1);
        let (tx, rx) = async_channel::unbounded::<bool>();
        std::thread::spawn(move || {
            let ok = crate::platform::radio::set_bluetooth_sync(want);
            let _ = tx.try_send(ok);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(ok) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.bt_on.set(Some(ok));
                    this.radio_busy.set(this.radio_busy.get().saturating_sub(1));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// 点热点双按钮的左半边：开 / 关移动热点。
    ///
    /// 和 WiFi / 蓝牙的区别是**慢**：起一个热点要配置网卡和 ICS，实测 1~4 秒。
    /// 所以先按用户点的把图标点亮（即时反馈），落地后再按系统实际状态回写 ——
    /// 开不起来（没有可共享的连接、驱动不支持）就自己弹回「关」。
    fn toggle_hotspot(&mut self, cx: &mut Context<Self>) {
        let want = !self.hotspot_on(cx);
        if let Some(info) = self.hotspot.borrow_mut().as_mut() {
            info.on = want;
        }
        cx.notify();
        self.radio_busy.set(self.radio_busy.get() + 1);
        let (tx, rx) = async_channel::unbounded::<bool>();
        std::thread::spawn(move || {
            let ok = crate::platform::radio::set_hotspot_sync(want);
            let _ = tx.try_send(ok);
        });
        cx.spawn(async move |this, cx| {
            if let Ok(ok) = rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(info) = this.hotspot.borrow_mut().as_mut() {
                        info.on = ok;
                    }
                    this.radio_busy.set(this.radio_busy.get().saturating_sub(1));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// WiFi 双按钮的右半边：展开系统 WiFi 列表。
    /// 蓝牙双按钮的右半边：展开系统蓝牙设置页。
    ///
    /// 两者都在页脚里内联调 `shell::open_url("ms-availablenetworks:")` /
    /// `shell::settings_page("bluetooth")`，这里不再单独包装。

    // ---------- 就地改名（右键 →「重命名」） ----------
    //
    // 面板平时不吃键盘，只有这一段会临时接管：输入框画在名字那一格，
    // 宽的全给输入用（滑条 / 读数 / 静音按钮这一行先不画，免得一边打字一边被点）。
    // 中文靠 `impl EntityInputHandler for Flyout` 接（和设置窗同一套做法）。

    /// 这一行现在是不是正在改名。
    fn renaming(&self, key: &str) -> bool {
        self.rename.as_ref().is_some_and(|state| state.key == key)
    }

    /// 右键菜单（独立窗口）里点了「重命名」：转进就地改名。
    ///
    /// 菜单在另一扇窗里画，改名还是留在面板里做 —— 输入法焦点、字符提交都在
    /// 面板那扇窗上。所以那边只把 key / 名字 / 点击点传过来。
    pub(crate) fn begin_rename(
        &mut self,
        key: &str,
        name: &str,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.start_rename(key, name.to_string(), x, y, window, cx);
    }

    /// 进入改名：把**自定义名**装进输入框（没改过就是空 + 占位提示），光标放末尾。
    ///
    /// 装自定义名而不是面板上显示的那个名字：改过名再点一次「重命名」，用户要改的是
    /// 自己起的那个；删干净回车就又回到进程原名，和设备改名是同一套规则。
    fn start_rename(
        &mut self,
        key: &str,
        placeholder: String,
        x: f32,
        y: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = self.cfg().app_alias(key).unwrap_or_default().to_string();
        let cursor = utf16_len(&text);
        self.text_marked = None;
        self.rename = Some(RenameState {
            key: key.to_string(),
            text,
            cursor,
            placeholder,
            x,
            y,
        });
        // 打开菜单即视为不再悬停，免得名字继续滚动。
        *self.hovered_name.borrow_mut() = None;
        *self.hover_tip.borrow_mut() = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// 落盘：回车、点别处、面板收起都算提交（空内容 = 恢复进程名）。
    fn commit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_marked = None;
        let Some(state) = self.rename.take() else {
            return;
        };
        let _ = self.config.borrow_mut().update(|config| {
            config.set_app_alias(&state.key, &state.text);
        });
        // 光 `cx.notify()` 在 Windows 上只是置脏，不补一次刷新的话输入框会一直挂在
        // 屏幕上（打字能变是因为输入法那条路自己会刷新）。
        window.refresh();
        cx.notify();
    }

    /// Esc：什么都不写，直接退出编辑态。
    fn cancel_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.text_marked = None;
        if self.rename.take().is_some() {
            window.refresh();
            cx.notify();
        }
    }

    /// 把一段文字插到光标处（输入法提交的字也走这里）。
    fn insert_rename(&mut self, text: &str, cx: &mut Context<Self>) {
        let Some(state) = self.rename.as_mut() else {
            return;
        };
        let (next, cursor) = insert_at(&state.text, state.cursor, text, MAX_APP_NAME_CHARS);
        state.text = next;
        state.cursor = cursor;
        cx.notify();
    }

    /// 按光标删一个字：`forward` 真 = Delete，假 = 退格。
    fn delete_rename(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(state) = self.rename.as_mut() else {
            return;
        };
        if let Some((next, cursor)) = delete_at(&state.text, state.cursor, forward) {
            state.text = next;
            state.cursor = cursor;
            cx.notify();
        }
    }

    /// 左右 / Home / End 挪光标。
    fn move_rename_cursor(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(state) = self.rename.as_mut() else {
            return;
        };
        let len = utf16_len(&state.text);
        let at = state.cursor.min(len);
        state.cursor = match key {
            "home" => 0,
            "end" => len,
            "left" => step_cursor(&state.text, at, false),
            "right" => step_cursor(&state.text, at, true),
            _ => at,
        };
        cx.notify();
    }

    /// 改名期间的按键。文字本身不在这里插 —— 输入法 / `WM_CHAR` 走
    /// `EntityInputHandler`，这里只管确认、取消、光标和删除。
    fn on_rename_key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.rename.is_none() {
            return;
        }
        // 输入法正在拼字：回车 / Esc / 退格都该先给输入法（确认候选、取消、删候选字）。
        if self.text_marked.is_some() {
            return;
        }
        let key = event.keystroke.key.as_str();
        match key {
            "enter" => {
                cx.stop_propagation();
                self.commit_rename(window, cx);
            }
            "escape" => {
                cx.stop_propagation();
                self.cancel_rename(window, cx);
            }
            "backspace" => {
                cx.stop_propagation();
                self.delete_rename(false, cx);
                window.refresh();
            }
            "delete" => {
                cx.stop_propagation();
                self.delete_rename(true, cx);
                window.refresh();
            }
            "left" | "right" | "home" | "end" => {
                cx.stop_propagation();
                self.move_rename_cursor(key, cx);
                window.refresh();
            }
            "v" if event.keystroke.modifiers.control => {
                cx.stop_propagation();
                let text = cx
                    .read_from_clipboard()
                    .and_then(|item| item.text().map(|text| text.to_string()));
                if let Some(text) = text {
                    self.insert_rename(&text, cx);
                    window.refresh();
                }
            }
            _ => {}
        }
    }

    /// 改名输入框：已输入的字 + 光标 +（空的时候）进程原名当占位提示。
    ///
    /// 尾上挂一块 `canvas` 记下真实位置 —— 输入法要把候选窗摆到这里，
    /// 平台层也是靠它算「这一格现在在收字」。
    fn rename_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.rename.as_ref() else {
            return div().into_any_element();
        };
        let empty = state.text.is_empty();
        let len = utf16_len(&state.text);
        let cursor = state.cursor.min(len);
        let before = utf16_slice(&state.text, 0..cursor);
        let after = utf16_slice(&state.text, cursor..len);
        let placeholder = state.placeholder.clone();

        let caret = || {
            div()
                .w(px(1.5))
                .h(px(12.))
                .flex_none()
                .bg(theme::text_primary())
        };
        let focus = self.focus.clone();
        let entity = cx.entity();
        let bounds_cell = self.rename_bounds.clone();

        div()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(1.))
            .overflow_hidden()
            .text_size(self.fs(12.5))
            .text_color(theme::text_primary())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(1.))
                    .whitespace_nowrap()
                    .when(empty, |row| {
                        row.child(caret()).child(
                            div()
                                .text_color(theme::text_tertiary())
                                .child(placeholder),
                        )
                    })
                    .when(!empty, |row| row.child(before).child(caret()).child(after)),
            )
            .child(
                gpui::canvas(
                    |_bounds, _window, _cx| {},
                    move |bounds, _, window, cx| {
                        bounds_cell.set(Some(bounds));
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
                .size_full(),
            )
            .into_any_element()
    }

    /// 竖向排版用的改名卡片：那一列只有 46 宽，输入框塞不进行里，只能浮出来。
    ///
    /// 位置照右键菜单弹出来的地方摆（已经夹在窗口内），宽度按面板宽度来 ——
    /// 竖排面板本身就很窄，卡片贴着两边留 6px。
    fn rename_overlay(&self, state: &RenameState, cx: &mut Context<Self>) -> AnyElement {
        let width = (self.panel_width() - 12.0).clamp(120.0, 260.0);
        let top = state.y.clamp(4.0, (self.panel_size().1 - 34.0).max(4.0));
        div()
            .absolute()
            .left(px(6.))
            .top(px(top))
            .w(px(width))
            .p(px(6.))
            .rounded(px(theme::RADIUS_SMALL + 2.0))
            .bg(theme::surface_elevated())
            .border_1()
            .border_color(theme::border_strong())
            .child(
                div()
                    .h(px(18.))
                    .w_full()
                    .flex()
                    .items_center()
                    .child(self.rename_field(cx)),
            )
            .into_any_element()
    }

    fn icon_for(&self, app: &AppInfo) -> Option<Arc<RenderImage>> {
        let path = app.icon_path.as_ref()?;
        if let Some(image) = self.icons.borrow().get(path) {
            return Some(image.clone());
        }
        let (width, height, mut rgba) = load_png_rgba(path)?;
        for pixel in rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let buffer = image::RgbaImage::from_raw(width, height, rgba)?;
        let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
        self.icons.borrow_mut().insert(path.clone(), image.clone());
        Some(image)
    }

    /// 应用图标的显示边长 = 从 ICO 里取的那一档（1:1 画出来最清楚）。
    fn icon_size(&self) -> f32 {
        self.cfg().app_icon_size.clamp(16, 64) as f32
    }

    /// 面板字号缩放（`panel_font_size / 基准字号`）。
    ///
    /// 直接读配置、不 clone 整份 `Config`：渲染一帧里要用几十次。
    fn font_scale(&self) -> f32 {
        panel_scale(&self.config.borrow().get())
    }

    /// 面板里的**文字大小**，只有它跟着「面板字号」走。
    ///
    /// 字号是唯一还会跟着配置变的尺寸：面板宽高、行高、图标、内边距全部固定 ——
    /// 用户把字调大只是字变大，窗口一个像素都不动（放不下就自己调「行高 / 面板宽度」）。
    fn fs(&self, base: f32) -> Pixels {
        px(base * self.font_scale())
    }

    /// 面板里**固定在布局里的尺寸**都过它（行高、内边距、图标行、页脚……）。
    ///
    /// 不再乘字号缩放：这就是「面板字号不影响面板大小」的落点。
    fn su(&self, base: f32) -> Pixels {
        px(base)
    }

    /// 面板文字的字间距（像素，可负）。
    ///
    /// 不乘缩放：填的就是像素，字号变了字距不变是正常的排版行为
    /// （要把字距也一起放大，就往正数方向再调一点）。
    fn spacing_value(&self) -> f32 {
        let value = self.config.borrow().get().panel_letter_spacing;
        if value.is_finite() { value } else { 0.0 }
    }

    fn letter_spacing(&self) -> Pixels {
        px(self.spacing_value())
    }

    /// 横排那一格读数的宽度：字宽 + 每个字多占的那一份字间距。
    ///
    /// 这一格**跟着字号长**：它夹在滑条和静音图标中间，不让出位置的话
    /// 「100%」会压到图标上。挤掉的是滑条的长度，面板宽度不变（`panel_width()` 不读字号）。
    fn readout_width(&self, log: bool) -> Pixels {
        let (base, chars) = if log { (88.0, 8.0) } else { (34.0, 4.0) };
        px((base * self.font_scale() + self.spacing_value() * chars).max(base * 0.6))
    }

    /// 竖排一列的宽度：同样要给字间距留位置（读数 / 可选的应用名）。
    fn column_width(&self) -> f32 {
        (V_COLUMN_WIDTH + self.spacing_value() * 5.0).max(V_COLUMN_WIDTH * 0.6)
    }

    /// 应用行高：图标选小了还是原来的 44，选大了跟着长高，不然会压到旁边的控件。
    ///
    /// 用户自己填了「行高」就以它为准。**不跟面板字号走**：字号只改文字大小，
    /// 行高不够就自己填一个 —— 这是「面板字号不影响面板大小」的另一半。
    fn row_height(&self) -> f32 {
        panel_row_height(&self.cfg())
    }

    /// 顶部「播放设备」那一块的高度：用户填了就以它为准（`panel_device_height`）。
    fn device_height(&self) -> f32 {
        panel_device_height(&self.cfg())
    }

    /// 列表最多能放几行：按**屏幕工作区高度**算，不再固定 6 行（见 `app_row_limit`）。
    ///
    /// `merge_extra` 是融合进来的亮度块占掉的高度，得先从可用空间里扣掉。
    fn max_app_rows(&self, merge_extra: f32) -> usize {
        app_row_limit(
            self.work_height,
            self.row_height(),
            self.device_height(),
            merge_extra,
        )
    }

    /// 窗口高度 = 内容高度，逐项累加，不留弹性空位。
    ///
    /// 面板只显示当前默认设备一行；切换设备在设置页里做，所以高度恒定。
    pub fn desired_height(&self) -> f32 {
        // 融合的亮度块横排时整条铺在音频上 / 下，占的是高度（竖排时这一项是 0）。
        let merge_extra = self.brightness_room.0;
        if self.cfg().panel_layout.is_vertical() {
            return self.column_height();
        }
        let visible = self.visible_apps().len();
        let hidden = self.hidden_apps().len();
        // 有折叠项时多一行「已折叠」标题；展开后再加上被折叠的行。
        let extra = if hidden > 0 {
            1 + if self.show_hidden { hidden } else { 0 }
        } else {
            0
        };
        // 上限看屏幕高度（`max_app_rows`）：行高越小、屏越大，一屏就装得越多。
        let apps = (visible + extra)
            .max(1)
            .min(self.max_app_rows(merge_extra)) as f32;

        // 固定段：设备块（可调）/ 表头 / 页脚，都不跟面板字号走。
        (self.device_height() + theme::APPS_HEADER_HEIGHT + theme::FOOTER_HEIGHT)
            + 1.0
            + apps * self.row_height()
            + merge_extra
    }

    /// 竖向排版一共几列：设备占一列，其余每路应用一列。
    ///
    /// 有被折叠的应用时还要多算一列「已折叠」的入口（展开后它们各占一列）。
    /// 少算这一列的话窗口会比内容窄，最右边那列直接被裁掉 —— 而那正好是入口。
    pub fn channel_count(&self) -> usize {
        vertical_columns(
            self.visible_apps().len(),
            self.hidden_apps().len(),
            self.show_hidden,
        )
    }

    /// 面板宽度：横排听用户配的（`flyout_width`），竖排由列数算出来。
    /// 两种都**不乘面板字号** —— 字号只改文字，窗口宽度不会跟着变。
    pub fn panel_width(&self) -> f32 {
        if self.cfg().panel_layout.is_vertical() {
            let columns = self.channel_count() as f32;
            // 和渲染那边对齐：左右内边距、列宽都是固定值，列间距也是。
            // 融合的亮度块竖排时再往旁边加一列（宽度 + 那条 1px 分隔线）。
            V_PAD * 2.0
                + columns * self.column_width()
                + (columns - 1.0) * V_COLUMN_GAP
                + self.brightness_room.1
        } else {
            self.cfg().flyout_width()
        }
    }

    /// 竖排的一列有多高：图标 / 推子 / 读数（可选名字）+ 页脚。
    ///
    /// 融合时亮度那一列也在里面：它自己有一份下限（标题 + 名称 + 读数 + 预设 +
    /// 最短一截推子），音频这列矮了就一起抬上去，两列同高、预设也不会被底边裁掉。
    fn column_height(&self) -> f32 {
        let cfg = self.cfg();
        let base = vertical_panel_height(&cfg);
        if cfg.brightness.merged_with_audio() && cfg.panel_layout.is_vertical() {
            base.max(
                crate::windows::brightness::min_embed_height(&cfg, self.display_count())
                    + theme::FOOTER_HEIGHT,
            )
        } else {
            base
        }
    }

    /// 窗口尺寸：(宽, 高)。
    pub fn panel_size(&self) -> (f32, f32) {
        (self.panel_width(), self.desired_height())
    }

    fn mute_button(
        &self,
        id: String,
        muted: bool,
        size: f32,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let color = if muted {
            theme::danger()
        } else {
            theme::text_secondary()
        };
        let name = if muted { "volume-off" } else { "volume-high" };
        div()
            .id(SharedString::from(id))
            .size(px(size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(move |_, window, cx| {
                on_click(window, cx);
                // 图标、灰条、读数颜色都跟着这一下变，别等下一次快照重绘。
                window.refresh();
            })
            .child(icon(name, size * 0.58, color))
            .into_any_element()
    }

    /// 当前默认设备行：图标 + 名称 + 音量条 + 百分比 + 静音。
    /// 面板里不切换设备（设备选择在设置页）。
    fn device_row(&self, device: &DeviceInfo, cx: &mut Context<Self>) -> AnyElement {
        let drag_key = format!("device:{}", device.id);
        // 静音状态的「先声夺人」表：手势当下就按期望值画，不等快照回读。
        let muted_slot = self.muted_override.clone();
        let muted_key = drag_key.clone();
        // 两个闭包各拿一份：Rc / String 都不实现 Copy，不能同时 move 进去。
        let unmute_slot = muted_slot.clone();
        let unmute_key = muted_key.clone();
        let mute_slot = muted_slot.clone();
        let mute_key = muted_key.clone();
        let real = self.display_volume(device.volume);
        let display = match self.drag_values.borrow().get(&drag_key).copied() {
            Some(value) => value,
            // 松手之后还没交还：快照追上来之前继续按用户要的值画。
            None => self.held_volume(&drag_key, real).unwrap_or(real),
        };
        let peak = self.display_volume(device.peak);
        let muted = self.muted_for(&drag_key, device.muted);
        let effect = self.cfg().activity_effect;
        let log = self.cfg().use_logarithmic_volume;
        let min_db = self.cfg().logarithmic_min_db as f32;
        // 设备最大音量限制：滑条拖到头也就停在这里。
        let ceiling = crate::gui::cap_display(
            self.cfg().volume_cap.limit_for(&device.id),
            &self.cfg(),
            min_db,
        );
        let label = volume_readout(display, log, min_db);
        // 开了「拖拽音效」的话这声就不补了：末一格已经响过，
        // 再叠一声系统提示音只是吵。
        let play_sound = {
            let cfg = self.cfg();
            cfg.release_sound
                && !cfg
                    .volume_sound
                    .covers(crate::config::VolumeGesture::Drag)
        };
        // 面板内的滚轮由「面板内滚动滚轮调节音量」控制，步进取设置里的滚轮步进。
        let scroll_cfg = self.cfg();
        let scroll_enabled = scroll_cfg.use_global_mouse_wheel_hook;

        let engine = self.engine.clone();
        let engine_for_slider = engine.clone();
        let id_for_slider = device.id.clone();
        let engine_for_mute = engine.clone();
        let id_for_mute = device.id.clone();
        let id_for_scroll = device.id.clone();
        let engine_for_scroll = engine.clone();
        let drag_values = self.drag_values.clone();
        let drag_values_release = self.drag_values.clone();
        let release_hold_release = self.release_hold.clone();
        let drag_key_change = drag_key.clone();
        let drag_key_release = drag_key.clone();
        // 滚轮那一路没有松手事件：靠同一张预览表把这一格当场画出来。
        let wheel_hold = self.release_hold.clone();
        let wheel_muted = self.muted_override.clone();
        let drag_key_scroll = drag_key.clone();
        // 拖动也要按「增 / 减」分开决定解不解除静音，所以单独克隆一份配置。
        let drag_cfg = self.cfg();

        let slider = VolumeSlider::new(
            SharedString::from(format!("device-volume-{}", device.id)),
            display,
            self.drag.clone(),
        )
        .peak(peak)
        .muted(muted)
        .fill(theme::accent())
        .thickness(self.cfg().panel_bar_thickness())
        .corner(self.cfg().panel_bar_corner())
        .effect(effect)
        .activity(self.activity.clone())
        .limit(ceiling)
        .on_change(move |value, window, _| {
            // 先拿到上一次的位置：方向（增大 / 减小）是拿这两次比出来的。
            let previous = drag_values
                .borrow_mut()
                .insert(drag_key_change.clone(), value);
            window.refresh();
            let raw = if log {
                to_log_volume(value, min_db)
            } else {
                value
            };
            let unmute = slider_unmute(
                &drag_cfg,
                crate::config::VolumeGesture::Drag,
                previous,
                display,
                value,
            );
            if unmute {
                // 耳朵已经听到声音了，面板这一格不该还挂着静音。
                unmute_slot
                    .borrow_mut()
                    .insert(unmute_key.clone(), MuteNote::new(false));
            }
            engine_for_slider.send(AudioCommand::SetDeviceVolume {
                device_id: id_for_slider.clone(),
                volume: raw,
                unmute,
            });
            // 声卡真正写进去之前先响一声：耳朵听到的和看到的是同一格。
            if previous.map_or(true, |was| (was - value).abs() > 0.0001) {
                crate::platform::sound::step(&drag_cfg, crate::config::VolumeGesture::Drag);
            }
        })
        .on_release(move |window, _cx| {
            // 松手别马上交还真实值：写入要过音频线程那 30Hz 的快照才回读得到，
            // 交还早了一步，读数会先弹回旧值、再跳回来 —— 按住不动看不出来，
            // 按下马上抬起就是一次清楚的「横跳」。这里把值挂进 release_hold，
            // 等快照真的追上（或等满 `VOLUME_HOLD_FOR`）再放开。
            let values = drag_values_release.clone();
            let hold = release_hold_release.clone();
            let key = drag_key_release.clone();
            if let Some(value) = values.borrow_mut().remove(&key) {
                hold.borrow_mut().insert(key, ReleaseNote::new(value));
            }
            window.refresh();
            if play_sound {
                crate::platform::sound::tick(window);
            }
        });

        let mute = self.mute_button(
            format!("device-mute-{}", device.id),
            muted,
            26.0,
            move |_, _| {
                let want = toggle_muted(&mute_slot, &mute_key, muted);
                engine_for_mute.send(AudioCommand::SetDeviceMute {
                    device_id: id_for_mute.clone(),
                    muted: want,
                });
            },
        );

        let name_size = self.cfg().device_name_size.clamp(9, 20) as f32;
        // 自定义过名字就只显示自定义名（系统原名只在设置页里看得到）。
        let (name_head, name_tail) =
            split_device_name(&self.cfg().device_label(&device.id, &device.name));

        // 设备名点一下弹出设备菜单（浮层，窗口尺寸不变）。
        let device_menu_slot = self.device_menu.clone();
        let device_count = self
            .snapshot
            .devices
            .iter()
            .filter(|device| device.enabled)
            .count();
        // 行高 / 图标行都是固定尺寸（不跟面板字号走）：浮层要刚好挂在它下面。
        // 高度先算成值再进闭包 —— 闭包是 `'static`，抓 `self` 的借用过不了借用检查。
        let device_row_height = self.device_height();
        let open_device_menu = cx.listener(
            move |_: &mut Self, _: &MouseDownEvent, window: &mut Window, cx| {
                // 再点一下设备名就收起来（同一个按钮一开一关）。
                // 正常路径是菜单的遮罩把这一下吃掉再收（见 `device_menu_view`），
                // 这里留一份兜底：遮罩没盖住这块时也不会「点了没反应」。
                if device_menu_slot.borrow().is_some() {
                    *device_menu_slot.borrow_mut() = None;
                    cx.notify();
                    return;
                }
                let size = window.viewport_size();
                let height = device_count as f32 * DEVICE_MENU_ROW + DEVICE_MENU_PAD * 2.0;
                // 左边对齐设备行自己的 6px 内缩，看着像从设备行里长出来的。
                let x = 6.0;
                // 挂在整条设备行的下方（行内还有滑块，贴在点击处会把自己盖住）；
                // 下方塞不下就往上收，但至少留 6px。
                let y = (device_row_height + 1.0)
                    .min(size.height.as_f32() - height - 6.0)
                    .max(6.0);
                *device_menu_slot.borrow_mut() = Some(DeviceMenu { x, y });
                cx.notify();
            },
        );

        div()
            .id("current-device")
            .h(px(self.device_height()))
            .px(px(8.))
            .mx(px(6.))
            .py(px(10.))
            .flex()
            .flex_col()
            .flex_none()
            .justify_center()
            .gap(px(6.))
            .rounded(px(theme::RADIUS_ROW))
            .on_scroll_wheel(move |event, window, _| {
                if !scroll_enabled {
                    return;
                }
                let steps = wheel_direction(event.delta);
                if steps == 0.0 {
                    return;
                }
                // 连滚时按预览值算，别拿上一帧的读数当基准（否则几格只走一格）。
                let base = scroll_base(&wheel_hold, &drag_key_scroll, display);
                let next = scroll_cfg.scroll_display(base, steps).min(ceiling);
                let raw = if log {
                    to_log_volume(next, min_db)
                } else {
                    next
                };
                let unmute = scroll_cfg
                    .unmute
                    .allows(crate::config::VolumeGesture::HoverScroll, steps > 0.0);
                // 滚轮也「先声夺人」：声音和画面对齐，别让这一格等快照回读。
                note_scroll(&wheel_hold, &wheel_muted, &drag_key_scroll, next, unmute);
                window.refresh();
                engine_for_scroll.send(AudioCommand::SetDeviceVolume {
                    device_id: id_for_scroll.clone(),
                    volume: raw,
                    unmute,
                });
                if (next - base).abs() > 0.0001 {
                    crate::platform::sound::step(
                        &scroll_cfg,
                        crate::config::VolumeGesture::HoverScroll,
                    );
                }
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(icon(
                        &device_icon_resolved(&self.cfg(), &device.id, device.kind),
                        18.0,
                        theme::accent(),
                    ))
                    .child(
                        div()
                            .id("device-name-button")
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .px(px(5.))
                            .mx(px(-5.))
                            .rounded(px(theme::RADIUS_SMALL))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::surface_hover()))
                            .on_mouse_down(MouseButton::Left, open_device_menu)
                            .child(
                                div()
                                    .text_size(self.fs(name_size))
                                    .text_color(theme::text_primary())
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(name_head),
                            )
                            .when_some(name_tail, |style, tail| {
                                style.child(
                                    div()
                                        .text_size(self.fs((name_size - 1.5).max(9.0)))
                                        .text_color(theme::text_tertiary())
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(tail),
                                )
                            }),
                    )
                    .child(mute),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .pl(px(27.))
                    .child(div().flex_1().min_w_0().child(slider))
                    .child(
                        div()
                            .w(self.readout_width(log))
                            .flex_none()
                            .whitespace_nowrap()
                            .text_size(self.fs(11.5))
                            .text_color(if muted {
                                theme::text_tertiary()
                            } else {
                                theme::text_secondary()
                            })
                            .text_right()
                            .child(label),
                    ),
            )
            .into_any_element()
    }

    /// 应用名：放不下就先省略号；鼠标悬停时横向滚一遍，看全名。
    fn app_name(
        &self,
        key: &str,
        name: String,
        color: gpui::Hsla,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 名字区宽度是固定值（不跟面板字号走），只有字间距会给每个字多占一份，
        // 宽度不跟就得少看几个字。
        let visible_width = (104.0 + self.spacing_value() * 4.0).max(72.0);
        // 只在悬停时才量文字宽度，平时不白算。
        let hovered = self.hovered_name.borrow().as_deref() == Some(key);
        let overhang = if hovered {
            (measure_text_width(&name, window) - visible_width).max(0.0)
        } else {
            0.0
        };

        let text = div()
            .whitespace_nowrap()
            .text_size(self.fs(12.5))
            .text_color(color)
            .child(name);

        let inner: AnyElement = if overhang > 0.5 {
            // 前后各留一成时间停顿，中间匀速滚过去（整周期 2.8s）。
            let travel = overhang + 10.0;
            text.with_animation(
                ElementId::Name(format!("name-scroll-{key}").into()),
                Animation::new(std::time::Duration::from_millis(2800)).repeat(),
                move |element, delta| {
                    let progress = ((delta - 0.1) / 0.8).clamp(0.0, 1.0);
                    element.ml(px(-travel * progress))
                },
            )
            .into_any_element()
        } else {
            text.text_ellipsis().into_any_element()
        };

        let hovered_name = self.hovered_name.clone();
        let key_for_hover = key.to_string();
        div()
            .id(ElementId::Name(format!("name-hover-{key}").into()))
            .w(px(visible_width))
            .flex_none()
            .overflow_hidden()
            .on_hover(cx.listener(move |_, is_hovered: &bool, window, cx| {
                let key = key_for_hover.as_str();
                let mut current = hovered_name.borrow_mut();
                if *is_hovered {
                    if current.as_deref() == Some(key) {
                        return;
                    }
                    *current = Some(key.to_string());
                } else {
                    // 从 A 划到 B 时，A 的移出事件可能晚于 B 的移入，别把 B 清掉。
                    if current.as_deref() != Some(key) {
                        return;
                    }
                    *current = None;
                }
                drop(current);
                cx.notify();
                window.refresh();
            }))
            .child(inner)
            .into_any_element()
    }

    fn empty_device_row(&self, lang: Lang) -> AnyElement {
        div()
            .h(px(self.device_height()))
            .px(px(16.))
            .flex()
            .items_center()
            .text_size(self.fs(12.))
            .text_color(theme::text_tertiary())
            .child(lang.pick("没有可用的播放设备", "No playback devices"))
            .into_any_element()
    }

    /// 应用列表上的滚轮：调整光标所在那一行的应用音量。
    ///
    /// 监听挂在列表容器而不是每一行上：行都躺在 `overflow_y_scroll` 里，
    /// 行级 `on_scroll_wheel` 实测收不到（容器把滚轮算作自己的滚动）。
    /// 这里按光标 y 反推行号，命中就吃掉这次滚动，免得列表跟着一起滚。
    /// 应用列表上的滚轮：调整光标所在那一行的应用音量。
    ///
    /// 挂 `apps-list` 这个 div 就行：元素上的监听每帧重建，数量恒定；
    /// 反过来在 `render` 里调 `window.on_mouse_event` 会往下一帧的监听表里
    /// 反复追加（同一帧 render 可能跑好几次），一格滚轮会触发好几档。
    /// 页脚那一条的横向滚轮。
    ///
    /// 只在「内容确实比可视区宽」时才动 —— 默认 13px 图标一行放得下，
    /// 滚轮在页脚上就该什么也不做（别跟面板其它滚轮抢）。
    fn on_footer_wheel(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scroll = &self.footer_scroll;
        let max = scroll.max.get();
        if max <= 0.5 {
            return;
        }
        // 一格滚轮按 24 像素走；触控板给的是像素，直接用。
        let pixels = match event.delta {
            gpui::ScrollDelta::Lines(delta) => f32::from(delta.y) * 24.0,
            gpui::ScrollDelta::Pixels(delta) => f32::from(delta.y),
        };
        if pixels == 0.0 || !pixels.is_finite() {
            return;
        }
        // 滚轮往下 = 内容往左（和列表的直觉一致）。
        let raw = scroll.to.get() - pixels;
        let clamped = raw.clamp(0.0, max);
        // 撞到头之后多滚的那一点变成「鼓包」：多滚越多鼓得越狠，最多 10px。
        scroll.bulge.set(((raw - clamped) * 0.6).clamp(-10.0, 10.0));
        scroll.from.set(scroll.to.get());
        scroll.to.set(clamped);
        scroll.seq.set(scroll.seq.get().wrapping_add(1));
        cx.notify();
    }

    fn on_apps_wheel(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cfg = self.cfg();
        if !(cfg.use_global_mouse_wheel_hook && cfg.use_scroll_wheel_in_apps) {
            return;
        }
        let steps = wheel_direction(event.delta);
        if steps == 0.0 {
            return;
        }
        // 同一次滚轮可能连着重入好几遍，只认第一遍。
        let now = Instant::now();
        if let Some(last) = self.wheel_last_at {
            if now.duration_since(last) < Duration::from_millis(3) {
                return;
            }
        }
        self.wheel_last_at = Some(now);
        let Some(index) = self.app_row_at(event.position.y) else {
            return;
        };
        let app = match self.visible_apps().get(index) {
            Some(app) => (*app).clone(),
            None => return,
        };

        let key = format!("app:{}", app.key);
        // 连滚时按预览值算：面板还没重绘，`app.volume` 是旧的。
        let display = scroll_base(&self.release_hold, &key, self.display_volume(app.volume));
        let min_db = cfg.logarithmic_min_db as f32;
        let next = cfg.scroll_display(display, steps);
        let raw = if cfg.use_logarithmic_volume {
            to_log_volume(next, min_db)
        } else {
            next
        };
        let unmute = cfg
            .unmute
            .allows(crate::config::VolumeGesture::AppHoverScroll, steps > 0.0);
        // 滚轮也「先声夺人」：这一格不等快照回读。
        note_scroll(&self.release_hold, &self.muted_override, &key, next, unmute);
        self.engine.send(AudioCommand::SetAppVolume {
            key: app.key.clone(),
            volume: raw,
            unmute,
        });
        // 音量真的变了才响：到顶 / 到底那几下不该出声（和滑条那边同一个口径）。
        if (next - display).abs() > 0.0001 {
            crate::platform::sound::step_app(
                &cfg,
                crate::config::VolumeGesture::AppHoverScroll,
                raw,
            );
        }
        // 命中某一行就别让列表跟着滚。
        cx.stop_propagation();
        cx.notify();
    }

    /// 光标落在应用列表的第几行（用滚动句柄记下来的行矩形，不靠行高推算）。
    fn app_row_at(&self, y: Pixels) -> Option<usize> {
        let y = y.as_f32();
        let count = self.visible_apps().len();
        (0..count).find(|&ix| {
            self.apps_scroll
                .bounds_for_item(ix)
                .map(|bounds| {
                    y >= bounds.origin.y.as_f32()
                        && y < bounds.origin.y.as_f32() + bounds.size.height.as_f32()
                })
                .unwrap_or(false)
        })
    }

    fn app_row(&self, app: &AppInfo, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let key = app.key.clone();
        let drag_key = format!("app:{key}");
        // 同上：应用这一路也按手势先画。
        let muted_slot = self.muted_override.clone();
        let muted_key = drag_key.clone();
        // 两个闭包各拿一份：Rc / String 都不实现 Copy，不能同时 move 进去。
        let unmute_slot = muted_slot.clone();
        let unmute_key = muted_key.clone();
        let mute_slot = muted_slot.clone();
        let mute_key = muted_key.clone();
        let real = self.display_volume(app.volume);
        let display = match self.drag_values.borrow().get(&drag_key).copied() {
            Some(value) => value,
            // 松手之后还没交还：快照追上来之前继续按用户要的值画。
            None => self.held_volume(&drag_key, real).unwrap_or(real),
        };
        let peak = self.display_volume(app.peak);
        let muted = self.muted_for(&drag_key, app.muted);
        let effect = self.cfg().activity_effect;
        let lang = self.cfg().language;
        let log = self.cfg().use_logarithmic_volume;
        let min_db = self.cfg().logarithmic_min_db as f32;
        let label = volume_readout(display, log, min_db);
        // 开了「拖拽音效」的话这声就不补了：末一格已经响过，
        // 再叠一声系统提示音只是吵。
        let play_sound = {
            let cfg = self.cfg();
            cfg.release_sound
                && !cfg
                    .volume_sound
                    .covers(crate::config::VolumeGesture::Drag)
        };
        let playing = app.state == 1;

        let engine = self.engine.clone();
        let engine_for_slider = engine.clone();
        let engine_for_mute = engine.clone();
        let engine_for_middle = engine.clone();
        let key_for_slider = key.clone();
        let key_for_mute = key.clone();
        let key_for_middle = key.clone();
        let drag_values = self.drag_values.clone();
        let drag_values_release = self.drag_values.clone();
        let release_hold_release = self.release_hold.clone();
        let drag_key_change = drag_key.clone();
        let drag_key_release = drag_key.clone();
        // 拖动要按「增 / 减」决定解不解除静音，所以单独克隆一份配置。
        let drag_cfg = self.cfg();

        let icon_side = self.icon_size();
        let icon_element: AnyElement = match self.icon_for(app) {
            Some(image) => img(image)
                .size(px(icon_side))
                .rounded(px(5.))
                .into_any_element(),
            None => div()
                .size(px(icon_side))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(icon("music", icon_side * 0.85, theme::text_tertiary()))
                .into_any_element(),
        };
        // 被单独指定过播放设备的应用打右上角的点；被**单独开了**响度均衡的，
        // 右下角再打一个电平柱角标（全局开着不算，那样每个图标都会有）。
        let loud_badge = !app.is_system
            && self.config.borrow().get().app_loudness_override(&app.key) == Some(true);
        let icon_element = with_app_badges(icon_element, app.is_routed(), loud_badge);

        let mute = self.mute_button(format!("app-mute-{key}"), muted, 26.0, move |_, _| {
            let want = toggle_muted(&mute_slot, &mute_key, muted);
            engine_for_mute.send(AudioCommand::SetAppMute {
                key: key_for_mute.clone(),
                muted: want,
            });
        });

        let slider = VolumeSlider::new(
            SharedString::from(format!("app-volume-{key}")),
            display,
            self.drag.clone(),
        )
        .peak(peak)
        .muted(muted)
        .fill(theme::accent())
        .thickness(self.cfg().panel_bar_thickness())
        .corner(self.cfg().panel_bar_corner())
        .effect(effect)
        .activity(self.activity.clone())
        .on_change(move |value, window, _| {
            let previous = drag_values
                .borrow_mut()
                .insert(drag_key_change.clone(), value);
            window.refresh();
            let raw = if log {
                to_log_volume(value, min_db)
            } else {
                value
            };
            // 和应用自己的静音按钮分开算：走「拖动应用滑条」那两条开关。
            let unmute = slider_unmute(
                &drag_cfg,
                crate::config::VolumeGesture::AppDrag,
                previous,
                display,
                value,
            );
            if unmute {
                // 耳朵已经听到声音了，面板这一格不该还挂着静音。
                unmute_slot
                    .borrow_mut()
                    .insert(unmute_key.clone(), MuteNote::new(false));
            }
            engine_for_slider.send(AudioCommand::SetAppVolume {
                key: key_for_slider.clone(),
                volume: raw,
                unmute,
            });
            // 和主音量那根一样：真的变了才响。响度跟着这个应用的新音量走 ——
            // 拖应用滑条时听到的应该是「这个应用以后有多响」，不是设备那一声。
            if previous.map_or(true, |was| (was - value).abs() > 0.0001) {
                crate::platform::sound::step_app(
                    &drag_cfg,
                    crate::config::VolumeGesture::AppDrag,
                    raw,
                );
            }
        })
        .on_release(move |window, _cx| {
            // 松手别马上交还真实值：写入要过音频线程那 30Hz 的快照才回读得到，
            // 交还早了一步，读数会先弹回旧值、再跳回来 —— 按住不动看不出来，
            // 按下马上抬起就是一次清楚的「横跳」。这里把值挂进 release_hold，
            // 等快照真的追上（或等满 `VOLUME_HOLD_FOR`）再放开。
            let values = drag_values_release.clone();
            let hold = release_hold_release.clone();
            let key = drag_key_release.clone();
            if let Some(value) = values.borrow_mut().remove(&key) {
                hold.borrow_mut().insert(key, ReleaseNote::new(value));
            }
            window.refresh();
            if play_sound {
                crate::platform::sound::tick(window);
            }
        });

        let name = if app.is_system {
            lang.pick("系统声音", "System sounds").to_string()
        } else {
            app.name.clone()
        };
        // 右键「重命名」改过的名字：面板里只显示它（进程原名留在改名框的占位提示里）。
        let name = self.cfg().app_label(&key, &name);
        let hidden = self.is_hidden(&key);
        let name_color = if hidden || muted || !playing {
            theme::text_secondary()
        } else {
            theme::text_primary()
        };
        let name_element = if self.renaming(&key) {
            self.rename_field(cx)
        } else {
            self.app_name(&key, name.clone(), name_color, window, cx)
        };
        // 名字栏放不下就只剩省略号，图标这边再给一个入口：停 400ms 出全名。
        let icon_element = self.icon_with_tip(
            format!("app-icon-tip-{key}"),
            icon_element,
            Some(name.clone()),
            cx,
        );

        // 右键菜单交给独立小窗画：面板窗口太矮（竖排只有一百多像素），
        // 菜单画在面板自己的浮层里会被窗口裁掉半截。
        let key_for_menu = key.clone();
        let name_for_menu = name.clone();
        let hidden_for_menu = hidden;
        let loudness_for_menu = self.cfg().loudness_for(&key);
        let system_for_menu = app.is_system;
        let device_for_menu = app.device_id.clone();
        let pid_for_menu = app.pid;
        let movable_for_menu = self.is_movable(app);
        let open_menu = cx.listener(
            move |this: &mut Self, event: &MouseDownEvent, window: &mut Window, cx| {
                let anchor = (event.position.x.as_f32(), event.position.y.as_f32());
                let origin = window.bounds().origin;
                crate::gui::open_app_menu(
                    cx,
                    crate::windows::app_menu::MenuTarget {
                        key: key_for_menu.clone(),
                        name: name_for_menu.clone(),
                        pid: pid_for_menu,
                        is_system: system_for_menu,
                        movable: movable_for_menu,
                        device_id: device_for_menu.clone(),
                        loudness: loudness_for_menu,
                        hidden: hidden_for_menu,
                        anchor,
                    },
                    (
                        origin.x.as_f32() + anchor.0,
                        origin.y.as_f32() + anchor.1,
                    ),
                );
                // 打开菜单即视为不再悬停，免得名字继续滚动。
                *this.hovered_name.borrow_mut() = None;
                *this.hover_tip.borrow_mut() = None;
                cx.notify();
            },
        );

        let mut row = div()
            .id(SharedString::from(format!("row-{key}")))
            .h(px(self.row_height()))
            .px(px(8.))
            .mx(px(6.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(theme::RADIUS_ROW))
            .hover(|style| style.bg(theme::surface_hover()))
            .on_mouse_down(MouseButton::Right, open_menu)
            .on_mouse_down(MouseButton::Middle, move |_, _, _| {
                engine_for_middle.send(AudioCommand::SetAppMute {
                    key: key_for_middle.clone(),
                    muted: true,
                });
            });
        if hidden {
            // 被折叠的应用在展开后用弱化样式区分。
            row = row.opacity(0.55);
        }
        // 正在改名：这一行只留图标 + 输入框。滑条 / 读数 / 静音按钮先不画 ——
        // 一边打字一边被点到不算好事，输入框也能占满整行宽度。
        if self.renaming(&key) {
            return row.child(icon_element).child(name_element).into_any_element();
        }
        row.child(icon_element)
            .child(name_element)
            .child(div().flex_1().min_w_0().child(slider))
            .child(
                div()
                    .w(self.readout_width(log))
                    .flex_none()
                    .whitespace_nowrap()
                    .text_size(self.fs(11.5))
                    .text_color(theme::text_tertiary())
                    .text_right()
                    .child(label),
            )
            .child(mute)
            .into_any_element()
    }

    // ---------- 竖向排版（调音台样式） ----------
    //
    // 一路一列：图标在上、竖推子居中、百分比在下。名字默认不写，
    // 因为列只有 46 宽；`config.vertical_app_names` 打开才在读数下面加一行小字。
    // 左右键的分工和横排一致：左键点图标 = 切静音，右键 = 菜单。

    /// 一列的壳子：图标 / 推子 / 读数 /（可选）名字。
    fn channel_shell(
        &self,
        id: String,
        icon_element: AnyElement,
        slider: VolumeSlider,
        label: String,
        name: Option<String>,
    ) -> AnyElement {
        // 面板高度可配（`config.vertical_height`），推子吃掉多出来那一截。
        let fader_height = vertical_fader_height(&self.cfg());
        div()
            .id(SharedString::from(id))
            .w(px(self.column_width()))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .gap(self.su(V_GAP))
            .child(
                div()
                    .h(self.su(V_ICON_ROW))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon_element),
            )
            .child(
                div()
                    .w_full()
                    .h(px(fader_height))
                    .flex_none()
                    .px(px(6.))
                    .child(slider),
            )
            .child(
                div()
                    .h(self.su(V_READOUT_ROW))
                    .w_full()
                    .flex_none()
                    .text_size(self.fs(10.))
                    .text_center()
                    .whitespace_nowrap()
                    .text_color(theme::text_secondary())
                    .child(label),
            )
            .when_some(name, |column, name| {
                column.child(
                    div()
                        .h(self.su(V_NAME_ROW))
                        .w_full()
                        .flex_none()
                        .text_size(self.fs(9.5))
                        .text_color(theme::text_tertiary())
                        .text_center()
                        .truncate()
                        .child(name),
                )
            })
            .into_any_element()
    }

    /// 图标按钮：左键切静音，图标本身按静音状态变色 / 变淡。
    ///
    /// `tip` 是这颗图标对应的**完整名字**：鼠标在上面停够 `HOVER_TIP_DELAY` 就浮一条
    /// 提示出来 —— 横排的名字会被省略号截掉，竖排干脆只留图标，想认全名只能靠它。
    fn channel_icon(
        &self,
        id: String,
        element: AnyElement,
        muted: bool,
        tip: Option<String>,
        on_click: impl Fn(&mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // 悬停监听要拿得到 view 自己（起定时器 + 请求重绘），所以走 `cx.listener`。
        let hover = match tip {
            Some(name) => {
                Some(cx.listener(move |this, hovered: &bool, window, cx| {
                    this.watch_hover_tip(&name, *hovered, window, cx);
                }))
            }
            None => None,
        };

        div()
            .id(SharedString::from(id))
            .size(self.su(V_ICON_ROW))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.))
            .cursor_pointer()
            .when(muted, |style| style.opacity(0.55))
            .hover(|style| style.bg(theme::surface_hover()))
            .when_some(hover, |style, listener| style.on_hover(listener))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                on_click(window, cx);
                // 竖排的图标是自己画的一层，不刷新就要等下一帧快照才变
                // —— 而音频线程写静音时可能正卡着几百毫秒。
                window.refresh();
            })
            .child(element)
            .into_any_element()
    }

    /// 悬停计时：停满 `HOVER_TIP_DELAY` 才把提示挂出来，中途移开就作废。
    ///
    /// 用序号而不是「取消任务」来作废：gpui 的定时器一旦起来就得跑完，与其去
    /// 取消，不如让晚到的那一颗发现序号已经变了、自己悄悄退场。
    fn watch_hover_tip(
        &mut self,
        name: &str,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.watch_hover_tip_lines(name.to_string(), Vec::new(), None, hovered, window, cx);
    }

    /// 无线电按钮上的卡片：**只记来源**，内容留给渲染时现算。
    ///
    /// 悬停那一刻连接信息可能还在读；等它回来时卡片已经挂出来了，这里不存文本
    /// 就能让卡片自己更新，不用再去重挂一次。
    fn watch_radio_tip(
        &mut self,
        kind: RadioTip,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.watch_hover_tip_lines(String::new(), Vec::new(), Some(kind), hovered, window, cx);
    }

    /// 同上，但卡片除了一行标题还能带几行补充信息（WiFi / 蓝牙那张用）。
    ///
    /// 这里只记「出现时光标在哪」；真正画的位置每帧按当前光标重算（见 `render`
    /// 里那次 `hover_tip_layout`），所以鼠标一挪卡片就跟着走。
    fn watch_hover_tip_lines(
        &mut self,
        title: String,
        lines: Vec<String>,
        radio: Option<RadioTip>,
        hovered: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seq = self.hover_tip_seq.get().wrapping_add(1);
        self.hover_tip_seq.set(seq);
        // 移开 / 换到另一颗图标：已经挂出来的那条立刻收掉。
        let showing = self.hover_tip.borrow_mut().take().is_some();
        if !hovered {
            if showing {
                cx.notify();
            }
            return;
        }

        // 位置和宽度都要在**这一刻**取：定时器跑起来时鼠标早挪走了，
        // 而量文字宽度又必须有 window。
        let at = window.mouse_position();
        let title_width =
            measure_text_width_sized(&title, self.fs(HOVER_TIP_TITLE_SIZE).as_f32(), window);
        let text_width = lines.iter().fold(title_width, |widest, line| {
            widest.max(measure_text_width_sized(
                line,
                self.fs(HOVER_TIP_LINE_SIZE).as_f32(),
                window,
            ))
        });
        let tip = HoverTip {
            name: title,
            lines,
            radio,
            x: at.x.as_f32(),
            y: at.y.as_f32(),
            text_width,
            width: 0.0,
            height: 0.0,
        };
        if showing {
            cx.notify();
        }

        let seqs = self.hover_tip_seq.clone();
        let slot = self.hover_tip.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(HOVER_TIP_DELAY).await;
            if seqs.get() != seq {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if seqs.get() != seq {
                    return;
                }
                // 面板已经收起来了就别挂：这条会一直留在那块看不见的窗口里。
                if !this.visible {
                    return;
                }
                // 改名卡片已经弹出来了就别挂：提示条会压在输入框上面。
                if this.rename.is_some() {
                    return;
                }
                // 右键菜单开着也别挂：菜单是另一扇窗，提示条会在它旁边闪一下很怪。
                if crate::gui::app_menu_visible(cx) {
                    return;
                }
                *slot.borrow_mut() = Some(tip);
                cx.notify();
            });
        })
        .detach();
    }

    /// 给一颗图标加「悬停 400ms 显示全名」的监听。
    ///
    /// 只包一层，不加任何内边距 / 尺寸：横排的图标在行里是 flex 的，多一层壳子
    /// 如果自己撑大，整行宽度就会跟着变。
    fn icon_with_tip(
        &self,
        id: String,
        element: AnyElement,
        name: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(name) = name else {
            return element;
        };
        div()
            .id(SharedString::from(id))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.watch_hover_tip(&name, *hovered, window, cx);
            }))
            .child(element)
            .into_any_element()
    }

    /// 收起提示：面板藏起来、或者有菜单弹出来的时候用。
    ///
    /// 序号一起推一格 —— 已经起来但还没到点的那颗定时器醒来会发现序号变了，自己退场。
    fn clear_hover_tip(&mut self, cx: &mut Context<Self>) {
        self.hover_tip_seq
            .set(self.hover_tip_seq.get().wrapping_add(1));
        if self.hover_tip.borrow_mut().take().is_some() {
            cx.notify();
        }
    }

    /// WiFi / 蓝牙卡片上的文字：标题 + 若干行连接信息。
    ///
    /// 全部来自 `link_info` 那份缓存（弹出时读一次、之后每十几秒对一次），
    /// 拿不到就写「正在读取…」—— 宁可空着，不拿「已关闭」冒充。
    fn radio_tip(&self, kind: RadioTip) -> (String, Vec<String>) {
        let zh = !self.cfg().language.is_en();
        let info = self.link_info.borrow();
        let mut lines: Vec<String> = Vec::new();
        let title = match kind {
            RadioTip::Wifi => {
                if !self.wifi_on.get().unwrap_or(false) {
                    lines.push(if zh { "已关闭" } else { "Turned off" }.to_string());
                } else {
                    match info.as_ref() {
                        None => lines.push(
                            if zh {
                                "正在读取连接信息…"
                            } else {
                                "Reading the connection…"
                            }
                            .to_string(),
                        ),
                        Some(info) if info.wifi.connected => {
                            if let Some(ssid) = info.wifi.ssid.as_ref() {
                                lines.push(if zh {
                                    format!("已连接：{ssid}")
                                } else {
                                    format!("Connected to {ssid}")
                                });
                            }
                            if let Some(bars) = info.wifi.signal {
                                lines.push(if zh {
                                    format!("信号 {bars}/5")
                                } else {
                                    format!("Signal {bars}/5")
                                });
                            }
                            if let Some(ip) = info.wifi.ipv4.as_ref() {
                                lines.push(format!("IPv4 {ip}"));
                            }
                            if lines.is_empty() {
                                lines.push(if zh { "已连接" } else { "Connected" }.to_string());
                            }
                        }
                        Some(_) => lines.push(
                            if zh {
                                "未连接任何网络"
                            } else {
                                "Not connected to a network"
                            }
                            .to_string(),
                        ),
                    }
                }
                "WiFi".to_string()
            }
            RadioTip::Bluetooth => {
                if !self.bt_on.get().unwrap_or(false) {
                    lines.push(if zh { "已关闭" } else { "Turned off" }.to_string());
                } else {
                    match info.as_ref() {
                        None => lines.push(
                            if zh {
                                "正在读取连接信息…"
                            } else {
                                "Reading the connection…"
                            }
                            .to_string(),
                        ),
                        Some(info) if !info.bt_present => lines.push(
                            if zh {
                                "这台电脑没有蓝牙"
                            } else {
                                "No Bluetooth on this PC"
                            }
                            .to_string(),
                        ),
                        Some(info) if info.bt_devices.is_empty() => lines.push(
                            if zh {
                                "没有已连接的设备"
                            } else {
                                "No connected devices"
                            }
                            .to_string(),
                        ),
                        Some(info) => {
                            let names = &info.bt_devices;
                            lines.push(if zh {
                                format!("已连接 {} 台设备", names.len())
                            } else {
                                format!("{} connected", names.len())
                            });
                            // 只列前三台：卡片跟着鼠标走，太长反而挡视线。
                            for name in names.iter().take(3) {
                                lines.push(format!("· {name}"));
                            }
                            if names.len() > 3 {
                                lines.push(if zh {
                                    format!("还有 {} 台", names.len() - 3)
                                } else {
                                    format!("and {} more", names.len() - 3)
                                });
                            }
                        }
                    }
                }
                if zh { "蓝牙" } else { "Bluetooth" }.to_string()
            }
            RadioTip::Hotspot => {
                // 热点不看 `link_info`：它有自己的字段（走 Tethering 那套 API）。
                let spot = self.hotspot.borrow();
                match spot.as_ref() {
                    None => lines.push(
                        if zh {
                            "正在读取…"
                        } else {
                            "Reading…"
                        }
                        .to_string(),
                    ),
                    Some(state) if !state.supported => lines.push(
                        if zh {
                            "这台电脑开不了热点"
                        } else {
                            "This PC can't share a hotspot"
                        }
                        .to_string(),
                    ),
                    Some(state) if !state.on => {
                        lines.push(if zh { "已关闭" } else { "Turned off" }.to_string())
                    }
                    Some(state) => {
                        if let Some(ssid) = state.ssid.as_ref() {
                            lines.push(if zh {
                                format!("热点：{ssid}")
                            } else {
                                format!("Network: {ssid}")
                            });
                        }
                        lines.push(if zh {
                            format!("{} 台设备已连接", state.clients)
                        } else {
                            format!("{} connected", state.clients)
                        });
                        // 和蓝牙卡片一个规矩：只列前三台，卡片跟着鼠标走、太长挡视线。
                        lines.extend(hotspot_device_lines(&state.devices, state.clients, zh));
                    }
                }
                if zh { "移动热点" } else { "Mobile hotspot" }.to_string()
            }
        };
        (title, lines)
    }

    /// 无线电卡片每帧现算文字：后台读到新连接信息时，挂着的卡片自己就变了。
    fn resolve_hover_tip(&self, mut tip: HoverTip, window: &mut Window) -> HoverTip {
        let Some(kind) = tip.radio else {
            return tip;
        };
        let (title, lines) = self.radio_tip(kind);
        let title_width =
            measure_text_width_sized(&title, self.fs(HOVER_TIP_TITLE_SIZE).as_f32(), window);
        tip.text_width = lines.iter().fold(title_width, |widest, line| {
            widest.max(measure_text_width_sized(
                line,
                self.fs(HOVER_TIP_LINE_SIZE).as_f32(),
                window,
            ))
        });
        tip.name = title;
        tip.lines = lines;
        tip
    }

    /// 把**当前**光标位置换算成提示条左上角：挂在光标下方，下面放不下就翻到上方，
    /// 左右再夹进面板宽度里（提示条比面板还长时不至于顶出去）。
    ///
    /// 每帧都用最新光标重算，所以卡片会一直跟着鼠标走 —— 这也是它不会挡路的原因：
    /// 卡片是纯 `div`、没有命中框，鼠标该到哪儿还是到哪儿。
    fn hover_tip_layout(&self, mut tip: HoverTip, at: gpui::Point<Pixels>) -> HoverTip {
        let panel_width = self.panel_width();
        let panel_height = self.desired_height();
        // 内边距 / 行高跟着「面板字号」一起走：字调大了卡片也跟着大，
        // 不然就是字变胖、框不变，看着就是「挤」。
        let pad_x = self.fs(HOVER_TIP_PAD_X).as_f32();
        let pad_y = self.fs(HOVER_TIP_PAD_Y).as_f32();
        let title_line = self.fs(HOVER_TIP_TITLE_LINE).as_f32();
        let line = self.fs(HOVER_TIP_LINE).as_f32();
        let margin = self.fs(HOVER_TIP_MARGIN).as_f32();
        let width = (tip.text_width + pad_x * 2.0 + HOVER_TIP_SLACK).min(panel_width - margin * 2.0);
        let lines = 1.0 + tip.lines.len() as f32;
        // 行高是**定死**的（`hover_tip_view` 里也按同一组数值设 `line_height`），
        // 所以这里算出来的高度就是画出来的高度，不会被内容顶出去、也不会截掉最后一行。
        let height = pad_y * 2.0 + title_line + (lines - 1.0) * line;
        let x = at.x.as_f32();
        let y = at.y.as_f32();
        // 横向跟着光标走，但不许贴边：两边各留 `margin`。
        let max_x = (panel_width - width - margin).max(margin);
        tip.x = (x - width / 2.0).clamp(margin, max_x);
        // 竖向优先挂在光标下方；下方放不下就翻到上方；两头都放不下（卡片比面板还高）
        // 就夹进面板内 —— 宁可挡住光标，也不让最后一行掉到窗口外面去。
        let below = y + 14.0;
        let above = y - height - 12.0;
        let max_y = (panel_height - height - margin).max(margin);
        tip.y = if below + height <= panel_height - margin {
            below
        } else if above >= margin {
            above
        } else {
            below.clamp(margin, max_y)
        };
        tip.width = width;
        tip.height = height;
        tip
    }

    /// 悬停提示的浮层：一块小卡片，浮在光标旁边。
    ///
    /// 第一行是标题（应用全名 / WiFi / 蓝牙），后面几行是补充信息。
    ///
    /// 纯 div（不带任何交互）：gpui 只给带监听 / 悬停样式的元素插命中框，
    /// 所以它不会挡住下面那颗图标的悬停 —— 否则提示一出就把自己的触发源顶掉，
    /// 鼠标没动也会开始一闪一闪。
    fn hover_tip_view(&self, tip: HoverTip) -> AnyElement {
        let mut card = div()
            .absolute()
            .left(px(tip.x))
            .top(px(tip.y))
            .w(px(tip.width))
            .h(px(tip.height))
            .flex()
            .flex_col()
            .justify_center()
            .px(self.fs(HOVER_TIP_PAD_X))
            .py(self.fs(HOVER_TIP_PAD_Y))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::surface_elevated())
            .border_1()
            .border_color(theme::border())
            .whitespace_nowrap()
            .overflow_hidden()
            .child(
                div()
                    .flex_none()
                    .text_size(self.fs(HOVER_TIP_TITLE_SIZE))
                    .line_height(self.fs(HOVER_TIP_TITLE_LINE))
                    .text_color(theme::text_primary())
                    .truncate()
                    .child(tip.name),
            );
        if !tip.lines.is_empty() {
            card = card.children(tip.lines.into_iter().map(|line| {
                div()
                    .flex_none()
                    .text_size(self.fs(HOVER_TIP_LINE_SIZE))
                    .line_height(self.fs(HOVER_TIP_LINE))
                    .text_color(theme::text_secondary())
                    .truncate()
                    .child(line)
            }));
        }
        card.into_any_element()
    }

    /// 竖向排版：设备（主音量）那一列。
    fn device_channel(&self, device: &DeviceInfo, cx: &mut Context<Self>) -> AnyElement {
        let drag_key = format!("device:{}", device.id);
        // 静音状态的「先声夺人」表：手势当下就按期望值画，不等快照回读。
        let muted_slot = self.muted_override.clone();
        let muted_key = drag_key.clone();
        // 两个闭包各拿一份：Rc / String 都不实现 Copy，不能同时 move 进去。
        let unmute_slot = muted_slot.clone();
        let unmute_key = muted_key.clone();
        let mute_slot = muted_slot.clone();
        let mute_key = muted_key.clone();
        let real = self.display_volume(device.volume);
        let display = match self.drag_values.borrow().get(&drag_key).copied() {
            Some(value) => value,
            // 松手之后还没交还：快照追上来之前继续按用户要的值画。
            None => self.held_volume(&drag_key, real).unwrap_or(real),
        };
        let peak = self.display_volume(device.peak);
        let muted = self.muted_for(&drag_key, device.muted);
        let log = self.cfg().use_logarithmic_volume;
        let min_db = self.cfg().logarithmic_min_db as f32;
        let ceiling = crate::gui::cap_display(
            self.cfg().volume_cap.limit_for(&device.id),
            &self.cfg(),
            min_db,
        );
        // 列太窄，读数只写一个量（对数模式下写 dB，不并百分比）。
        let label = volume_label(display, log, min_db);
        // 开了「拖拽音效」的话这声就不补了：末一格已经响过，
        // 再叠一声系统提示音只是吵。
        let play_sound = {
            let cfg = self.cfg();
            cfg.release_sound
                && !cfg
                    .volume_sound
                    .covers(crate::config::VolumeGesture::Drag)
        };
        let scroll_cfg = self.cfg();
        let scroll_enabled = scroll_cfg.use_global_mouse_wheel_hook;

        let engine = self.engine.clone();
        let engine_for_slider = engine.clone();
        let engine_for_mute = engine.clone();
        let engine_for_scroll = engine.clone();
        let id_for_slider = device.id.clone();
        let id_for_mute = device.id.clone();
        let drag_values = self.drag_values.clone();
        let drag_values_release = self.drag_values.clone();
        let release_hold_release = self.release_hold.clone();
        let drag_key_change = drag_key.clone();
        let drag_key_release = drag_key.clone();
        // 滚轮那一路没有松手事件：靠同一张预览表把这一格当场画出来。
        let wheel_hold = self.release_hold.clone();
        let wheel_muted = self.muted_override.clone();
        let drag_key_scroll = drag_key.clone();
        let drag_cfg = self.cfg();

        let slider = VolumeSlider::new(
            SharedString::from(format!("device-fader-{}", device.id)),
            display,
            self.drag.clone(),
        )
        .peak(peak)
        .muted(muted)
        .fill(theme::accent())
        .thickness(self.cfg().panel_bar_thickness())
        .corner(self.cfg().panel_bar_corner())
        .effect(self.cfg().activity_effect)
        .activity(self.activity.clone())
        .limit(ceiling)
        .vertical(true)
        .on_change(move |value, window, _| {
            let previous = drag_values
                .borrow_mut()
                .insert(drag_key_change.clone(), value);
            window.refresh();
            let raw = if log {
                to_log_volume(value, min_db)
            } else {
                value
            };
            let unmute = slider_unmute(
                &drag_cfg,
                crate::config::VolumeGesture::Drag,
                previous,
                display,
                value,
            );
            if unmute {
                // 耳朵已经听到声音了，面板这一格不该还挂着静音。
                unmute_slot
                    .borrow_mut()
                    .insert(unmute_key.clone(), MuteNote::new(false));
            }
            engine_for_slider.send(AudioCommand::SetDeviceVolume {
                device_id: id_for_slider.clone(),
                volume: raw,
                unmute,
            });
            // 声卡真正写进去之前先响一声：耳朵听到的和看到的是同一格。
            if previous.map_or(true, |was| (was - value).abs() > 0.0001) {
                crate::platform::sound::step(&drag_cfg, crate::config::VolumeGesture::Drag);
            }
        })
        .on_release(move |window, _cx| {
            // 松手别马上交还真实值：写入要过音频线程那 30Hz 的快照才回读得到，
            // 交还早了一步，读数会先弹回旧值、再跳回来 —— 按住不动看不出来，
            // 按下马上抬起就是一次清楚的「横跳」。这里把值挂进 release_hold，
            // 等快照真的追上（或等满 `VOLUME_HOLD_FOR`）再放开。
            let values = drag_values_release.clone();
            let hold = release_hold_release.clone();
            let key = drag_key_release.clone();
            if let Some(value) = values.borrow_mut().remove(&key) {
                hold.borrow_mut().insert(key, ReleaseNote::new(value));
            }
            window.refresh();
            if play_sound {
                crate::platform::sound::tick(window);
            }
        });

        let icon_side = self.icon_size().min(V_COLUMN_WIDTH - 12.0).max(14.0);
        let icon_color = if muted {
            theme::danger()
        } else {
            theme::accent()
        };
        let icon_element = icon(
            &device_icon_resolved(&self.cfg(), &device.id, device.kind),
            icon_side,
            icon_color,
        )
        .into_any_element();
        let icon_button = self.channel_icon(
            format!("device-icon-{}", device.id),
            icon_element,
            muted,
            // 设备那一格只有一张图标，名字就贴在旁边，不用提示。
            None,
            move |_, _| {
                let want = toggle_muted(&mute_slot, &mute_key, muted);
                engine_for_mute.send(AudioCommand::SetDeviceMute {
                    device_id: id_for_mute.clone(),
                    muted: want,
                });
            },
            cx,
        );

        // 右键弹设备菜单：竖排里没有设备名可点，图标右键是唯一入口（和应用的右键一致）。
        let device_menu_slot = self.device_menu.clone();
        let device_count = self
            .snapshot
            .devices
            .iter()
            .filter(|device| device.enabled)
            .count();
        // 行高 / 图标行都是固定尺寸（不跟面板字号走）：浮层要刚好挂在它下面。
        let open_device_menu = cx.listener(
            move |_: &mut Self, event: &MouseDownEvent, window: &mut Window, cx| {
                cx.stop_propagation();
                let size = window.viewport_size();
                let height = device_count as f32 * DEVICE_MENU_ROW + DEVICE_MENU_PAD * 2.0;
                // 贴着图标往下弹；下方放不下就往上收。
                let x = 4.0;
                let y = V_ICON_ROW + V_PAD.min(size.height.as_f32() - height - 6.0).max(6.0);
                let _ = event;
                *device_menu_slot.borrow_mut() = Some(DeviceMenu { x, y });
                cx.notify();
            },
        );

        let id_for_wheel = device.id.clone();
        div()
            .id(SharedString::from("device-channel"))
            .on_mouse_down(MouseButton::Right, open_device_menu)
            .on_scroll_wheel(move |event, window, _| {
                if !scroll_enabled {
                    return;
                }
                let steps = wheel_direction(event.delta);
                if steps == 0.0 {
                    return;
                }
                // 连滚时按预览值算，别拿上一帧的读数当基准（否则几格只走一格）。
                let base = scroll_base(&wheel_hold, &drag_key_scroll, display);
                let next = scroll_cfg.scroll_display(base, steps).min(ceiling);
                let raw = if log {
                    to_log_volume(next, min_db)
                } else {
                    next
                };
                let unmute = scroll_cfg
                    .unmute
                    .allows(crate::config::VolumeGesture::HoverScroll, steps > 0.0);
                // 滚轮也「先声夺人」：声音和画面对齐，别让这一格等快照回读。
                note_scroll(&wheel_hold, &wheel_muted, &drag_key_scroll, next, unmute);
                window.refresh();
                engine_for_scroll.send(AudioCommand::SetDeviceVolume {
                    device_id: id_for_wheel.clone(),
                    volume: raw,
                    unmute,
                });
                if (next - base).abs() > 0.0001 {
                    crate::platform::sound::step(
                        &scroll_cfg,
                        crate::config::VolumeGesture::HoverScroll,
                    );
                }
            })
            .child(self.channel_shell(
                "device-channel-shell".to_string(),
                icon_button,
                slider,
                label,
                None,
            ))
            .into_any_element()
    }

    /// 竖向排版：一路应用的列。
    fn app_channel(
        &self,
        app: &AppInfo,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = app.key.clone();
        let drag_key = format!("app:{key}");
        // 同上：应用这一路也按手势先画。
        let muted_slot = self.muted_override.clone();
        let muted_key = drag_key.clone();
        // 两个闭包各拿一份：Rc / String 都不实现 Copy，不能同时 move 进去。
        let unmute_slot = muted_slot.clone();
        let unmute_key = muted_key.clone();
        let mute_slot = muted_slot.clone();
        let mute_key = muted_key.clone();
        let real = self.display_volume(app.volume);
        let display = match self.drag_values.borrow().get(&drag_key).copied() {
            Some(value) => value,
            // 松手之后还没交还：快照追上来之前继续按用户要的值画。
            None => self.held_volume(&drag_key, real).unwrap_or(real),
        };
        let peak = self.display_volume(app.peak);
        let muted = self.muted_for(&drag_key, app.muted);
        let log = self.cfg().use_logarithmic_volume;
        let min_db = self.cfg().logarithmic_min_db as f32;
        let label = volume_label(display, log, min_db);
        // 开了「拖拽音效」的话这声就不补了：末一格已经响过，
        // 再叠一声系统提示音只是吵。
        let play_sound = {
            let cfg = self.cfg();
            cfg.release_sound
                && !cfg
                    .volume_sound
                    .covers(crate::config::VolumeGesture::Drag)
        };
        let scroll_cfg = self.cfg();
        let scroll_enabled = scroll_cfg.use_global_mouse_wheel_hook;
        let lang = self.cfg().language;

        let engine = self.engine.clone();
        let engine_for_slider = engine.clone();
        let engine_for_mute = engine.clone();
        let engine_for_scroll = engine.clone();
        let key_for_slider = key.clone();
        let key_for_mute = key.clone();
        let drag_values = self.drag_values.clone();
        let drag_values_release = self.drag_values.clone();
        let release_hold_release = self.release_hold.clone();
        let drag_key_change = drag_key.clone();
        let drag_key_release = drag_key.clone();
        // 滚轮那一路没有松手事件：靠同一张预览表把这一格当场画出来。
        let wheel_hold = self.release_hold.clone();
        let wheel_muted = self.muted_override.clone();
        let drag_key_scroll = drag_key.clone();
        // 拖动要按「增 / 减」决定解不解除静音。
        let drag_cfg = self.cfg();

        let slider = VolumeSlider::new(
            SharedString::from(format!("app-fader-{key}")),
            display,
            self.drag.clone(),
        )
        .peak(peak)
        .muted(muted)
        .fill(theme::accent())
        .thickness(self.cfg().panel_bar_thickness())
        .corner(self.cfg().panel_bar_corner())
        .effect(self.cfg().activity_effect)
        .activity(self.activity.clone())
        .vertical(true)
        .on_change(move |value, window, _| {
            let previous = drag_values
                .borrow_mut()
                .insert(drag_key_change.clone(), value);
            window.refresh();
            let raw = if log {
                to_log_volume(value, min_db)
            } else {
                value
            };
            // 和应用自己的静音按钮分开算：走「拖动应用滑条」那两条开关。
            let unmute = slider_unmute(
                &drag_cfg,
                crate::config::VolumeGesture::AppDrag,
                previous,
                display,
                value,
            );
            if unmute {
                // 耳朵已经听到声音了，面板这一格不该还挂着静音。
                unmute_slot
                    .borrow_mut()
                    .insert(unmute_key.clone(), MuteNote::new(false));
            }
            engine_for_slider.send(AudioCommand::SetAppVolume {
                key: key_for_slider.clone(),
                volume: raw,
                unmute,
            });
            // 和主音量那根一样：真的变了才响。响度跟着这个应用的新音量走 ——
            // 拖应用滑条时听到的应该是「这个应用以后有多响」，不是设备那一声。
            if previous.map_or(true, |was| (was - value).abs() > 0.0001) {
                crate::platform::sound::step_app(
                    &drag_cfg,
                    crate::config::VolumeGesture::AppDrag,
                    raw,
                );
            }
        })
        .on_release(move |window, _cx| {
            // 松手别马上交还真实值：写入要过音频线程那 30Hz 的快照才回读得到，
            // 交还早了一步，读数会先弹回旧值、再跳回来 —— 按住不动看不出来，
            // 按下马上抬起就是一次清楚的「横跳」。这里把值挂进 release_hold，
            // 等快照真的追上（或等满 `VOLUME_HOLD_FOR`）再放开。
            let values = drag_values_release.clone();
            let hold = release_hold_release.clone();
            let key = drag_key_release.clone();
            if let Some(value) = values.borrow_mut().remove(&key) {
                hold.borrow_mut().insert(key, ReleaseNote::new(value));
            }
            window.refresh();
            if play_sound {
                crate::platform::sound::tick(window);
            }
        });

        let icon_side = self.icon_size().min(V_COLUMN_WIDTH - 12.0).max(14.0);
        let icon_element: AnyElement = match self.icon_for(app) {
            Some(image) => img(image)
                .size(px(icon_side))
                .rounded(px(4.))
                .into_any_element(),
            None => icon("music", icon_side, theme::text_tertiary()).into_any_element(),
        };
        let loud_badge = !app.is_system
            && self.config.borrow().get().app_loudness_override(&app.key) == Some(true);
        let icon_element = with_app_badges(icon_element, app.is_routed(), loud_badge);
        // 竖排默认不写名字，全名只能靠悬停提示看 —— 所以这里一定要给。
        let tip_name = if app.is_system {
            lang.pick("系统声音", "System sounds").to_string()
        } else {
            app.name.clone()
        };
        // 竖排默认不写名字，全名只看悬停提示 —— 右键改过的名字也得跟着走，
        // 不然「改完名面板上还是老名字」看着像没生效。
        let tip_name = self.cfg().app_label(&key, &tip_name);
        let icon_button = self.channel_icon(
            format!("app-icon-{key}"),
            icon_element,
            muted,
            Some(tip_name),
            move |_, _| {
                let want = toggle_muted(&mute_slot, &mute_key, muted);
                engine_for_mute.send(AudioCommand::SetAppMute {
                    key: key_for_mute.clone(),
                    muted: want,
                });
            },
            cx,
        );

        let name = if self.cfg().vertical_app_names {
            Some(if app.is_system {
                self.cfg()
                    .app_label(&key, lang.pick("系统声音", "System sounds"))
            } else {
                self.cfg().app_label(&key, &app.name)
            })
        } else {
            None
        };

        // 右键菜单：和横排同一扇独立小窗，位置按点在屏幕上的坐标算。
        let key_for_menu = key.clone();
        let hidden = self.is_hidden(&key);
        let loudness_for_menu = self.cfg().loudness_for(&key);
        let system_for_menu = app.is_system;
        let name_for_menu = name.clone().unwrap_or_else(|| app.name.clone());
        let device_for_menu = app.device_id.clone();
        let pid_for_menu = app.pid;
        let movable_for_menu = self.is_movable(app);
        let open_menu = cx.listener(
            move |this: &mut Self, event: &MouseDownEvent, window: &mut Window, cx| {
                cx.stop_propagation();
                let anchor = (event.position.x.as_f32(), event.position.y.as_f32());
                let origin = window.bounds().origin;
                crate::gui::open_app_menu(
                    cx,
                    crate::windows::app_menu::MenuTarget {
                        key: key_for_menu.clone(),
                        name: name_for_menu.clone(),
                        pid: pid_for_menu,
                        is_system: system_for_menu,
                        movable: movable_for_menu,
                        device_id: device_for_menu.clone(),
                        loudness: loudness_for_menu,
                        hidden,
                        anchor,
                    },
                    (
                        origin.x.as_f32() + anchor.0,
                        origin.y.as_f32() + anchor.1,
                    ),
                );
                *this.hovered_name.borrow_mut() = None;
                *this.hover_tip.borrow_mut() = None;
                cx.notify();
            },
        );

        let id_for_wheel = key.clone();
        div()
            .id(SharedString::from(format!("app-channel-{key}")))
            .when(hidden, |style| style.opacity(0.55))
            .on_mouse_down(MouseButton::Right, open_menu)
            .on_scroll_wheel(move |event, window, _| {
                if !scroll_enabled {
                    return;
                }
                let steps = wheel_direction(event.delta);
                if steps == 0.0 {
                    return;
                }
                // 连滚时按预览值算，别拿上一帧的读数当基准。
                let base = scroll_base(&wheel_hold, &drag_key_scroll, display);
                let next = scroll_cfg.scroll_display(base, steps);
                let raw = if log {
                    to_log_volume(next, min_db)
                } else {
                    next
                };
                let unmute = scroll_cfg
                    .unmute
                    .allows(crate::config::VolumeGesture::AppHoverScroll, steps > 0.0);
                // 滚轮也「先声夺人」：声音和画面对齐，别让这一格等快照回读。
                note_scroll(&wheel_hold, &wheel_muted, &drag_key_scroll, next, unmute);
                window.refresh();
                engine_for_scroll.send(AudioCommand::SetAppVolume {
                    key: id_for_wheel.clone(),
                    volume: raw,
                    unmute,
                });
                if (next - base).abs() > 0.0001 {
                    crate::platform::sound::step(
                        &scroll_cfg,
                        crate::config::VolumeGesture::AppHoverScroll,
                    );
                }
            })
            .child(self.channel_shell(
                format!("app-channel-shell-{key}"),
                icon_button,
                slider,
                label,
                name,
            ))
            .into_any_element()
    }

    /// 竖排版的「已折叠 n」入口：占一列，整列都能点。
    ///
    /// 折叠一列就换成一列入口，面板宽度因此不变（横排那边折叠会让窗口变矮，
    /// 竖排没有「变矮」这回事，只能靠入口列把宽度补回来）。
    fn hidden_column(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let expanded = self.show_hidden;
        let onclick = cx.listener(|this: &mut Self, _, window: &mut Window, cx| {
            this.show_hidden = !this.show_hidden;
            this.update_frame(window, cx);
            cx.notify();
        });

        div()
            .id("hidden-apps-column")
            .w(px(self.column_width()))
            .h(px(
                (self.column_height() - theme::FOOTER_HEIGHT - 1.0 - V_PAD * 2.0).max(48.),
            ))
            .flex_none()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(3.))
            .rounded(px(theme::RADIUS_ROW))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(onclick)
            .child(icon(
                if expanded {
                    "chevron-up"
                } else {
                    "chevron-down"
                },
                10.0,
                theme::text_tertiary(),
            ))
            .child(
                div()
                    .text_size(self.fs(10.5))
                    .text_color(theme::text_tertiary())
                    .child(count.to_string()),
            )
            .into_any_element()
    }

    /// 列表底部的「已折叠 n」标题：点一下展开/收起被折叠的应用。
    fn hidden_toggle_row(&self, count: usize, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.cfg().language;
        let expanded = self.show_hidden;
        let onclick = cx.listener(|this: &mut Self, _, window: &mut Window, cx| {
            this.show_hidden = !this.show_hidden;
            this.update_frame(window, cx);
            cx.notify();
        });

        div()
            .id("hidden-apps-toggle")
            .h(px(28.))
            .mx(px(6.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .rounded(px(theme::RADIUS_ROW))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_click(onclick)
            .child(icon(
                if expanded {
                    "chevron-up"
                } else {
                    "chevron-down"
                },
                11.0,
                theme::text_tertiary(),
            ))
            .child(
                div()
                    .text_size(self.fs(11.))
                    .text_color(theme::text_tertiary())
                    .child(format!(
                        "{} {count}",
                        lang.pick("已折叠的应用", "Collapsed apps")
                    )),
            )
            .into_any_element()
    }

    fn apps_header(&self) -> AnyElement {
        let lang = self.cfg().language;
        let count = self.visible_apps().len();

        // 设置按钮挪到页脚了（音量合成器 · 设置 · 置顶），标题行只留「应用 n」。
        div()
            .h(self.su(theme::APPS_HEADER_HEIGHT))
            .px(px(14.))
            .flex()
            .flex_none()
            .items_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(self.fs(11.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_tertiary())
                            .child(lang.pick("应用", "Apps")),
                    )
                    .child(
                        // 计数与标题同字号：字号不同的话基线对不齐，数字会上下错位。
                        div()
                            .text_size(self.fs(11.))
                            .text_color(theme::text_tertiary())
                            .child(format!("{count}")),
                    ),
            )
            .into_any_element()
    }

    /// 设备名点开的「更换播放设备」菜单：一层可点掉的遮罩 + 浮在上面的小卡片。
    ///
    /// 完全是绝对定位的浮层，不改面板尺寸，也不挤动下面任何一行。
    fn device_menu_view(&self, menu: DeviceMenu, cx: &mut Context<Self>) -> AnyElement {
        let lang = self.cfg().language;

        // 遮罩要把这一下**吃掉**：gpui 的鼠标事件是「所有命中框都收到」，
        // 遮罩虽然盖在设备名上面，设备名那颗按钮照样会收到同一次按下。
        // 只收菜单不吞事件的话，落在设备名上的第二下会「先关（这里）再开（按钮）」，
        // 看起来就是点了没反应。吞掉之后：点别处 = 关闭，点设备名 = 也是关闭，
        // 菜单里那几行自己 stop_propagation，选设备照旧。
        let dismiss = cx.listener(|this: &mut Self, _, _, cx| {
            let was_open = this.device_menu.borrow_mut().take().is_some();
            if was_open {
                cx.stop_propagation();
                cx.notify();
            }
        });

        let mut items = div().flex().flex_col();
        let devices: Vec<&DeviceInfo> = self
            .snapshot
            .devices
            .iter()
            .filter(|device| device.enabled)
            .collect();
        if devices.is_empty() {
            items = items.child(
                div()
                    .h(self.su(DEVICE_MENU_ROW))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .text_size(self.fs(11.5))
                    .text_color(theme::text_tertiary())
                    .child(lang.pick("没有可用的播放设备", "No playback devices")),
            );
        }

        for device in &devices {
            let device_id = device.id.clone();
            let is_default = device.is_default;
            let engine = self.engine.clone();
            let slot = self.device_menu.clone();
            let select = cx.listener(move |_: &mut Self, _, _, cx| {
                engine.send(AudioCommand::SetDefaultDevice {
                    device_id: device_id.clone(),
                });
                *slot.borrow_mut() = None;
                cx.notify();
            });

            let name_color = if is_default {
                theme::accent()
            } else {
                theme::text_primary()
            };
            // 自定义过名字的那台只显示自定义名：描述里往往带着系统原名的型号，
            // 摆出来等于把原名漏回面板。
            let label = self.cfg().device_label(&device.id, &device.name);
            let aliased = self.cfg().device_alias(&device.id).is_some();
            // 描述常常就是设备名的重复，重复时不再占一行。
            let description = (!aliased && device.description != device.name)
                .then(|| device.description.clone())
                .filter(|text| !text.is_empty());

            items = items.child(
                div()
                    .id(SharedString::from(format!("device-pick-{}", device.id)))
                    .h(self.su(DEVICE_MENU_ROW))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(MouseButton::Left, select)
                    .child(icon(
                        &device_icon_resolved(&self.cfg(), &device.id, device.kind),
                        15.0,
                        name_color,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_size(self.fs(12.))
                                    .text_color(name_color)
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label.clone()),
                            )
                            .when_some(description, |style, text| {
                                style.child(
                                    div()
                                        .text_size(self.fs(10.5))
                                        .text_color(theme::text_tertiary())
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(text),
                                )
                            }),
                    )
                    .when(is_default, |style| {
                        style.child(
                            div()
                                .size(px(6.))
                                .flex_none()
                                .rounded_full()
                                .bg(theme::accent()),
                        )
                    }),
            );
        }

        div()
            .absolute()
            .size_full()
            .on_mouse_down(MouseButton::Left, dismiss)
            .child(
                div()
                    .absolute()
                    .left(px(menu.x))
                    .top(px(menu.y))
                    .w(px(DEVICE_MENU_WIDTH))
                    .p(self.su(DEVICE_MENU_PAD))
                    .flex()
                    .flex_col()
                    .rounded(px(theme::RADIUS_SMALL + 2.0))
                    .bg(theme::surface_elevated())
                    .border_1()
                    .border_color(theme::border_strong())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(items),
            )
            .into_any_element()
    }

    /// 底部的小图标按钮（默认 22×22，跟着 `footer.icon_size` 一起长）。
    /// `active` 时图标用强调色、垫一层淡底。
    ///
    /// `tip` 是这个按钮的名字：页脚一律只画图标，名字靠鼠标停一会儿浮出来的
    /// 小卡片交代（和面板里应用图标、WiFi 那几张同一个 `watch_hover_tip`）。
    fn footer_icon_button(
        metrics: FooterMetrics,
        cx: &mut Context<Self>,
        id: &'static str,
        name: &'static str,
        tip: &'static str,
        active: bool,
        onclick: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let color = if active {
            theme::accent()
        } else {
            theme::text_tertiary()
        };
        let mut button = div()
            .id(id)
            .size(px(metrics.button))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .hover(|style| style.bg(theme::surface_hover()))
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.watch_hover_tip(tip, *hovered, window, cx);
            }))
            .on_click(onclick)
            .child(icon(name, metrics.draw_size(name), color));
        if active {
            button = button.bg(theme::accent_soft());
        }
        button.into_any_element()
    }

    /// WiFi / 蓝牙的「双按钮」：左半边开关、右半边展开，中间一条竖分隔线。
    ///
    /// 左半用设备自己的图标（wifi / bluetooth），亮 = 开、灰 = 关；右半是展开箭头。
    ///
    /// 动作一律在**抬起**时执行（`on_mouse_up`），按下只吃掉事件：
    /// 按下即切换太容易被误触，也看不到「点了哪个」。按下那一下仍然要
    /// `stop_propagation`，否则会冒泡到面板本体的监听里（那边管着点空白收起）。
    fn radio_pair_button(
        &self,
        metrics: FooterMetrics,
        cx: &mut Context<Self>,
        id: &'static str,
        icon_name: &'static str,
        which: RadioTip,
        on: bool,
        toggle: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        expand: impl Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let color = if on {
            theme::accent()
        } else {
            theme::text_tertiary()
        };
        // 右半那个展开箭头跟着图标一起长：13px 图标时还是原来那 16 宽。
        let expand_w = metrics.expand_width();
        // 中间那条竖分隔线：跟着高度走，别在大图标旁边缩成一个小点。
        let divider_h = (12.0 * metrics.icon / 13.0).round().clamp(9.0, 18.0);
        div()
            .id(id)
            .h(px(metrics.button))
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(theme::RADIUS_SMALL))
            .cursor_pointer()
            .overflow_hidden()
            // 悬停整颗按钮（图标 + 展开箭头）都算：卡片内容是「当前连接情况」，
            // 不是某一半的功能说明。
            .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
                this.watch_radio_tip(which, *hovered, window, cx);
            }))
            .child(
                div()
                    .h_full()
                    .w(px(metrics.button))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _window, cx| {
                            cx.stop_propagation();
                            toggle(this, cx);
                        }),
                    )
                    .child(icon(icon_name, metrics.draw_size(icon_name), color)),
            )
            .child(
                div()
                    .w(px(1.))
                    .h(px(divider_h))
                    .flex_none()
                    .bg(theme::border()),
            )
            .child(
                div()
                    .h_full()
                    .w(px(expand_w))
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Left, move |event, window, cx| {
                        cx.stop_propagation();
                        expand(event, window, cx);
                    })
                    .child(icon("chevron-down", metrics.chevron, theme::text_tertiary())),
            )
            .into_any_element()
    }

    /// 页脚上的一个按钮：按注册表 id 分派到具体的画法。
    ///
    /// **以后加按钮就在这儿加一个分支**，别的都不用动 —— 显隐、排序、设置页里那张
    /// 列表、老配置的自动补全，全是照 `config::FOOTER_ITEMS` 那张表生成的。
    ///
    /// 页脚一律只画图标（0.99.6 起文字整块删了）：名字由悬停提示交代，
    /// 提示的文案就是注册表里的 `zh` / `en`，不用再单独维护一份。
    fn footer_button(
        &self,
        cx: &mut Context<Self>,
        spec: &'static crate::config::FooterItemSpec,
        lang: Lang,
        metrics: FooterMetrics,
    ) -> AnyElement {
        match spec.id {
            "wifi" => {
                let on = self.wifi_on(cx);
                self.radio_pair_button(
                    metrics,
                    cx,
                    "footer-wifi",
                    "wifi",
                    RadioTip::Wifi,
                    on,
                    |this, cx| this.toggle_wifi(cx),
                    |_, _, _| crate::platform::shell::open_url("ms-availablenetworks:"),
                )
            }
            "bluetooth" => {
                let on = self.bt_on(cx);
                self.radio_pair_button(
                    metrics,
                    cx,
                    "footer-bluetooth",
                    "bluetooth",
                    RadioTip::Bluetooth,
                    on,
                    |this, cx| this.toggle_bt(cx),
                    |_, _, _| crate::platform::shell::bluetooth_panel(),
                )
            }
            // 移动热点。左半开关（开一次要等网卡和 ICS，见 `toggle_hotspot`），
            // 右半跳到系统那一页改热点名 / 密码 —— 那两样这边不重复造。
            "hotspot" => {
                let on = self.hotspot_on(cx);
                self.radio_pair_button(
                    metrics,
                    cx,
                    "footer-hotspot",
                    "hotspot",
                    RadioTip::Hotspot,
                    on,
                    |this, cx| this.toggle_hotspot(cx),
                    |_, _, _| crate::platform::shell::settings_page("network-mobilehotspot"),
                )
            }
            "loudness" => {
                let on = self.cfg().loudness.enabled;
                Self::footer_icon_button(
                    metrics,
                    cx,
                    "footer-loudness",
                    "levels",
                    lang.pick(spec.zh, spec.en),
                    on,
                    cx.listener(|this: &mut Self, _, _window, cx| {
                        this.toggle_global_loudness(cx);
                    }),
                )
            }
            // 走托盘菜单那一条（`sndvol.exe -a <光标位置>`），窗口落在鼠标旁；
            // 不带参数直接起 sndvol 会固定弹在屏幕最左边（实测 x=0）。
            "mixer" => Self::footer_icon_button(
                metrics,
                cx,
                "footer-mixer",
                "adjustments",
                lang.pick(spec.zh, spec.en),
                false,
                |_, _, _| crate::platform::shell::legacy_mixer(),
            ),
            // 没有「打开设置」的回调就不画（OSD 那种独立实例没有设置页）。
            "settings" => match self.on_open_settings.clone() {
                Some(callback) => Self::footer_icon_button(
                    metrics,
                    cx,
                    "footer-settings",
                    "settings",
                    lang.pick(spec.zh, spec.en),
                    false,
                    move |_, window, cx| callback(window, cx),
                ),
                None => div().into_any_element(),
            },
            // 钉住之后提示跟着变成「取消置顶」：那颗按钮点一下是松开，不是再钉一次。
            "pin" => Self::footer_icon_button(
                metrics,
                cx,
                "footer-pin",
                "pin",
                if self.pinned {
                    lang.pick("取消置顶", "Unpin")
                } else {
                    lang.pick(spec.zh, spec.en)
                },
                self.pinned,
                cx.listener(|this: &mut Self, _, window, cx| {
                    this.set_pinned(!this.pinned, window, cx);
                }),
            ),
            // 注册表里有、这里还没画（忘了加分支）或者配置里是个不认识的 id。
            _ => div().into_any_element(),
        }
    }

    fn footer(&self, cx: &mut Context<Self>) -> AnyElement {
        let config = self.cfg();
        let lang = config.language;
        let vertical = config.panel_layout.is_vertical();
        // 图标大小只算一次，这一帧里所有按钮共用同一份尺寸。
        let metrics = FooterMetrics::of(&config);

        // 页脚是两头对齐的：左边一拨（系统状态）、右边一拨（面板自己的动作）。
        // 哪一拨摆在哪儿、谁在前谁在后，全看配置里那份列表 —— 同一侧里保序。
        //
        // 竖排一列只有四十来像素宽：两拨塞不下，
        // 所以沿用老规矩只画右边那拨。
        let mut left = div().flex().items_center().gap(px(FOOTER_GAP));
        let mut right = div().flex().items_center().gap(px(FOOTER_GAP));
        let (mut has_left, mut has_right) = (false, false);
        for item in &config.footer.items {
            if !item.visible {
                continue;
            }
            let Some(spec) = crate::config::footer_spec(&item.id) else {
                continue;
            };
            if vertical && item.side.is_left() {
                continue;
            }
            let element = self.footer_button(cx, spec, lang, metrics);
            if item.side.is_left() {
                left = left.child(element);
                has_left = true;
            } else {
                right = right.child(element);
                has_right = true;
            }
        }

        let mut footer = div()
            .h(self.su(theme::FOOTER_HEIGHT))
            .flex()
            .flex_none()
            .items_center()
            // 按钮多到放不下时从右边裁，不要溢出到旁边的窗格上。
            .overflow_hidden()
            .border_t_1()
            .border_color(theme::border());

        if vertical {
            // 竖排：一列宽，不滚（图标也不跟随大小，见 `FooterMetrics::of`）。
            return footer
                .px(px(FOOTER_PAD_X))
                .justify_end()
                .child(right)
                .into_any_element();
        }

        // 横排：整条是一行「左拨 + 弹性空隙 + 右拨」。图标调大后一行可能比面板宽，
        // 那就变成可以横向滚的一条（滚轮 + 撞到头的回弹）。
        let panel_width = config.flyout_width();
        let scroll = self.footer_scroll.clone();
        let (from, to, bulge, seq) = (
            scroll.from.get(),
            scroll.to.get(),
            scroll.bulge.get(),
            scroll.seq.get(),
        );

        let mut row = div()
            .id("footer-row")
            .relative()
            .h_full()
            // 至少铺满面板，`justify_between` 才分得开两拨；内容更宽时这行自己长出去，
            // 超出的部分就是可滚的那一段。
            .min_w(px(panel_width))
            .flex()
            .flex_none()
            .items_center()
            .gap(px(FOOTER_GAP))
            .px(px(FOOTER_PAD_X))
            // 量内容宽：减掉面板宽就是可滚距离。写在 Cell 里，滚轮那一帧读。
            .child(
                gpui::canvas(
                    |_, _, _| {},
                    {
                        let scroll = scroll.clone();
                        move |bounds, _, _, _| {
                            let over = (f32::from(bounds.size.width) - panel_width).max(0.0);
                            if (over - scroll.max.get()).abs() > 0.5 {
                                scroll.max.set(over);
                                // 内容变窄了（换字号 / 收起按钮）：把偏移夹回来，
                                // 免得停在一片空白上。
                                if scroll.to.get() > over {
                                    scroll.from.set(over);
                                    scroll.to.set(over);
                                    scroll.seq.set(scroll.seq.get().wrapping_add(1));
                                }
                            }
                        }
                    },
                )
                .absolute()
                .left_0()
                .top_0()
                .size_full(),
            );

        row = match (has_left, has_right) {
            // 两拨都在才两头对齐。只剩一拨时别用 `justify_between` ——
            // 它会把孤零零那一拨顶到左边去，看着像「位置被改了」。
            (true, true) => row.justify_between().child(left).child(right),
            (true, false) => row.justify_start().child(left),
            (false, true) => row.justify_end().child(right),
            (false, false) => row,
        };

        let row = row.with_animation(
            ElementId::Name(SharedString::from(format!("footer-scroll-{seq}"))),
            Animation::new(Duration::from_millis(240)),
            move |element, progress| {
                element.ml(px(-anim::scroll_offset(from, to, bulge, progress)))
            },
        );

        footer
            .child(
                div()
                    .flex_1()
                    // `min_w_0` 不能省：不然这一格会被内容顶宽，永远滚不起来。
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .overflow_hidden()
                    .on_scroll_wheel(cx.listener(Self::on_footer_wheel))
                    .child(row),
            )
            .into_any_element()
    }
}

impl Flyout {
    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 记下这次是哪种方式呼出的（快捷键 / 托盘 …），摆位时按它选位置。
    pub fn set_from_hotkey(&mut self, from_hotkey: bool) {
        self.from_hotkey = from_hotkey;
    }

    /// 面板钉住了没有（钉住时失焦不自动收起）。
    pub fn is_pinned(&self) -> bool {
        self.pinned
    }

    /// 钉住 / 取消钉住。
    ///
    /// 钉住时把窗口压在最前（TOPMOST），取消时降回普通层级 —— 和按钮的外观
    /// （强调色 + 淡底）是同一份状态，不存在「看着钉着其实没钉」。
    fn set_pinned(&mut self, pinned: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.pinned = pinned;
        // 页脚那颗按钮的提示写的是「置顶 / 取消置顶」，点完意思就反了：
        // 挂着的那张卡先收掉，鼠标移开再回来会按新状态重新挂。
        self.clear_hover_tip(cx);
        crate::windows::platform::set_topmost(window, pinned);
        if pinned {
            // 已经开着也要重新顶一下：别的置顶窗口可能正压在它上面。
            // 但仍排在任务栏之后 —— 钉住是「别收起」，不是「盖住任务栏」。
            crate::windows::platform::present_behind_taskbar(window);
        }
        cx.notify();
    }

    pub fn apply_and_refresh(
        &mut self,
        snapshot: Snapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.apply_snapshot(snapshot);
        if changed {
            if self.visible {
                let height = self.desired_height();
                // 只在高度真的变了才动窗口：拖动滑条时 snapshot 每 33ms 来一次，
                // 无条件 SetWindowPos 会让面板跟着抖。
                let relayout = (height - self.last_height).abs() > 0.5;
                if crate::platform::hotkey::trace_enabled() {
                    crate::platform::hotkey::trace(&format!(
                        "flyout content apps={} hidden={} desired={height:.1} last={:.1} relayout={relayout}",
                        self.visible_apps().len(),
                        self.hidden_apps().len(),
                        self.last_height
                    ));
                }
                if relayout {
                    self.update_frame(window, cx);
                }
            }
            cx.notify();
        }
        // 快照只有 30Hz，特效要 60Hz 才顺——有声音时补帧，静音自动停。
        self.kick_activity_ticker(cx);
    }

    /// 有没有任何一路在出声。特效层只在有声音时画，没声音就不用补帧。
    fn has_activity(&self) -> bool {
        if !self.config.borrow().get().activity_effect.animates() {
            return false;
        }
        self.snapshot
            .devices
            .iter()
            .any(|device| device.enabled && device.peak > 0.004)
            || self.snapshot.apps.iter().any(|app| app.peak > 0.004)
    }

    /// 特效补帧循环：只在面板可见且有声音时跑，其余时间没有任何定时器。
    ///
    /// 音频线程的快照是 33ms 一帧，直接拿它画，扫光 / 呼吸这类跟时间有关的特效
    /// 会一格一格地动；这里按 ~60Hz 补帧，电平本身也顺带平滑了。
    fn kick_activity_ticker(&mut self, cx: &mut Context<Self>) {
        if self.activity_ticker || !self.visible || !self.has_activity() {
            return;
        }
        self.activity_ticker = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(16))
                    .await;
                let running = this
                    .update(cx, |this, cx| {
                        let running = this.visible && this.has_activity();
                        if !running {
                            this.activity_ticker = false;
                        }
                        cx.notify();
                        running
                    })
                    .unwrap_or(false);
                if !running {
                    break;
                }
            }
        })
        .detach();
    }

    /// 这一轮走哪套动画。
    fn entrance_motion(&self) -> EntranceMotion {
        match self.config.borrow().get().popup_anim_style {
            crate::config::PopupAnimStyle::System => EntranceMotion::System,
            crate::config::PopupAnimStyle::Fade => EntranceMotion::Fade,
        }
    }

    /// 系统风格：画面要从「整块在窗外」平移多远才归位（正数）。
    ///
    /// 起点就是画面贴着屏幕那条边（任务栏在下面时 = 屏幕底）：卡片顶边对齐屏幕底，
    /// 整块卡片正好全在窗外，滑进来的这一路上被任务栏挡住 —— 系统自己就是这么出来的。
    /// 不是「面板高度 + 固定值」：面板高矮差很多时，那种算法会让开口忽高忽低。
    fn slide_distance(&self, cx: &mut Context<Self>) -> f32 {
        // 用摆位时记下的那台屏（不是现问光标）：面板弹在哪台，就从那台的边滑进来。
        let screen = if self.screen.2 > 0.0 && self.screen.3 > 0.0 {
            self.screen
        } else {
            let bounds = crate::gui::display_at_cursor(cx)
                .map(|display| display.bounds())
                .unwrap_or_else(|| {
                    gpui::Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)))
                });
            (
                bounds.origin.x.as_f32(),
                bounds.origin.y.as_f32(),
                bounds.size.width.as_f32(),
                bounds.size.height.as_f32(),
            )
        };
        slide_distance_of(self.base_frame, screen, self.edge)
    }

    /// 把这一段动画摆到 `offset` 处（正数 = 还没归位）。
    ///
    /// 平时是整扇窗挪出去（以前的观感），只有这一段会落到邻屏上时，才改成
    /// 窗口不动、只平移合成器里的画面。
    fn apply_slide(&mut self, window: &Window, offset: f32) {
        self.slide_offset = offset;
        match self.driver {
            SlideDriver::Window => {
                // 挪窗时阴影本来就跟着窗口走，开着就行。
                self.set_shadow(window, true);
                // 上一段如果挪的是**画面**，合成器里的偏移还停在窗外（当初就是靠它
                // 把面板「藏」起来的）。挪窗这条路完全不碰那个偏移，所以这里必须先
                // 归零：不然窗口挪到位了、画面还偏在窗外，屏幕上只剩一圈窗口阴影，
                // 而窗口照旧接收点击 —— 用户看到的就是「不显示，但能瞎点」。
                if self.content_shifted {
                    window.set_content_offset(0.0, 0.0);
                    self.content_shifted = false;
                }
                let (x, y, _, _) = self.base_frame;
                let (dx, dy) = slide_vector(self.edge, offset);
                crate::windows::platform::set_origin(window, x + dx, y + dy, window.scale_factor());
            }
            SlideDriver::Content => {
                apply_content_slide(window, self.edge, offset);
                self.content_shifted = true;
                // 画面还没到位就先别挂系统阴影：窗口是不动的，阴影会钉在终位先出现，
                // 于是「先看到一个空阴影框、再过一会儿面板才滑进来」。
                self.set_shadow(window, offset <= 0.5);
            }
        }
    }

    /// 切换系统阴影，状态没变就不惊动 DWM。
    fn set_shadow(&mut self, window: &Window, on: bool) {
        if self.shadow_on == on {
            return;
        }
        self.shadow_on = on;
        crate::windows::platform::set_window_shadow(window, on);
    }

    /// 这一段滑动的起点（整块贴在屏幕外）会不会压在**别的屏**上。
    ///
    /// 单屏 / 屏幕外边没有别的东西时，挪窗这条老路一点问题都没有；多屏并排
    /// （或者上下叠）时，「屏幕外」是邻屏的真实像素，整段动画会在那儿播一遍 ——
    /// 只有这种情况才换成「窗口不动、只挪画面」。
    ///
    /// 屏的坐标用 gpui 报的同一份（和 `base_frame` 一个坐标系）：跨 DPI 时
    /// Win32 那套物理矩形对不上，不能拿来比。
    fn slide_reaches_neighbor(&self, cx: &gpui::App, distance: f32) -> bool {
        let (x, y, width, height) = self.base_frame;
        if width <= 0.0 || height <= 0.0 || distance <= 0.0 {
            return false;
        }
        let (dx, dy) = slide_vector(self.edge, distance);
        let start = (x + dx, y + dy, width, height);
        cx.displays().iter().any(|display| {
            let bounds = display.bounds();
            let (mx, my) = (bounds.origin.x.as_f32(), bounds.origin.y.as_f32());
            let (mw, mh) = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
            // 起点矩形本来就整块在自己这台屏外面，所以这里根本不用排除「自己」：
            // 和它相交的只可能是邻屏。严格不等号顺带把「刚好贴边」排除掉。
            start.0 < mx + mw && mx < start.0 + start.2 && start.1 < my + mh && my < start.1 + start.3
        })
    }

    /// 算出这一段滑动的参数：`from` → `end`，曲线和时长跟着这一档动画走。
    ///
    /// 三档动作都是「整块平移」（窗口挪 / 画面挪，见 [`SlideDriver`]），
    /// 区别只在曲线和时长：
    /// - `System`：系统的指数曲线（时间常数按用户设的速度等比缩放）；
    /// - `Unfold`：ease-out，走满用户设的时长（以前那种「内容长出来」，
    ///   现在改成整块滑进来 —— 一样是从任务栏那侧冒出来，但没有裁切容器、
    ///   也不碰整窗不透明度）；
    /// - `Fade`：一点位移都不走，只做整窗淡入淡出。
    fn slide_plan(
        &self,
        mode: crate::windows::platform::SlideMode,
        motion: EntranceMotion,
        config_ms: u32,
        from: f32,
        end: f32,
    ) -> crate::windows::platform::SlideRun {
        use crate::windows::platform::{SlideMode, SlideRun};
        let (x, y) = (self.base_frame.0, self.base_frame.1);
        let direction = match self.edge {
            TaskbarEdge::Bottom => (0.0, 1.0),
            TaskbarEdge::Top => (0.0, -1.0),
            TaskbarEdge::Left => (-1.0, 0.0),
            TaskbarEdge::Right => (1.0, 0.0),
        };
        // 用户设的时长；`BOLUME_ANIM_MS` 还能整体放慢，方便逐帧截图核对。
        let total = anim::entrance_duration(config_ms).as_secs_f32() * 1000.0;
        let base = SlideRun {
            mode,
            to: (x, y),
            direction,
            from,
            end,
            tau_ms: 0.0,
            fade_delay_ms: 0.0,
            fade_ms: 0.0,
            total_ms: total,
            opacity: crate::ui::theme::ui_opacity(),
            // 入场从全透明淡进来，出场从实心淡出去（中途接力由调用方改这一项）。
            from_alpha: if mode == SlideMode::Exit { 1.0 } else { 0.0 },
        };
        match motion {
            EntranceMotion::System => {
                let m = anim::SystemMotion::panel_scaled(end.max(from), total);
                let entering = mode == SlideMode::Enter;
                let slides = m.slide > 0.5;
                SlideRun {
                    from: if slides { from } else { 0.0 },
                    end: if slides { end } else { 0.0 },
                    tau_ms: m.tau_ms,
                    fade_delay_ms: m.fade_delay_ms,
                    // 出场也带上这一档的淡出：面板这一档的 `fade_ms` 是 0（纯靠滑出去），
                    // 但「纯淡出档」如果把 fade 抹成 0，整段收起就什么也不做 ——
                    // 窗口留在屏幕里、`visible` 却已是 false，之后怎么点都收不起来。
                    fade_ms: m.fade_ms,
                    total_ms: if entering {
                        m.enter_total_ms()
                    } else {
                        m.exit_ms
                    },
                    ..base
                }
            }
            EntranceMotion::Fade => SlideRun {
                // 原地淡入淡出：一点位移都不走。
                from: 0.0,
                end: 0.0,
                fade_delay_ms: 0.0,
                fade_ms: total,
                total_ms: total,
                ..base
            },
        }
    }

    /// 起一段滑动，跑完自己收尾。
    ///
    /// 平时整扇窗跟着挪（独立线程 + `DwmFlush`，帧率跟着屏幕刷新走，和以前一样）；
    /// 只有这一段会滑到邻屏上时，才换成「窗口不动、只挪画面」——那条路每一跳只
    /// 更新一次合成器偏移（[`pump_content_slide`]），不重绘也不重新布局。
    /// 两种驱动都从 `from` 起步，所以接力（演到一半被收回 / 又弹出）照样成立。
    fn start_slide(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: crate::windows::platform::SlideRun,
    ) {
        if self.driver == SlideDriver::Window {
            use crate::windows::platform::SlideMode;
            let (mode, end) = (run.mode, run.end);
            let handle = crate::windows::platform::run_slide(window, run);
            self.slide = Some(RunningSlide::Window(handle.clone()));
            let view = cx.entity().downgrade();
            cx.spawn(async move |_, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(20))
                        .await;
                    if handle.is_done() {
                        break;
                    }
                }
                let _ = view.update_in(cx, |this, window, cx| {
                    // 被打断后新一轮已经接管：旧线程的收尾不能把新动画的状态抹掉。
                    if this.slide.as_ref().map(|now| now.same_run(&handle)) != Some(true) {
                        return;
                    }
                    this.slide = None;
                    this.anim.finish();
                    this.rest_offset = if mode == SlideMode::Exit { end } else { 0.0 };
                    // `slide_offset` 必须跟着归位：挪窗这条路的每一帧是动画线程直接
                    // `SetWindowPos` 挪的，根本不经过 `apply_slide` —— 字段里留着的还是
                    // `enter` 当初记下的起点（= 整块在窗外那段距离）。不归零的话，
                    // 之后任何一次重排（钉住时改宽度 / 行高 / 字号）都会拿这个旧偏移
                    // 把窗口再挪出去一整段：用户看到的就是「面板消失」（其实还在，
                    // 只是整块跑到屏幕下面去了）。
                    this.slide_offset = if mode == SlideMode::Exit { end } else { 0.0 };
                    if mode == SlideMode::Exit {
                        // 滑出去了就真藏起来（和「关掉动画」那条路一致）：
                        // 光停在屏幕外只是看不见，换一次显示器摆放就可能露馅。
                        crate::windows::platform::hide_window(window);
                        crate::windows::platform::set_opacity(
                            window,
                            crate::ui::theme::ui_opacity(),
                        );
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let slide = ContentSlide {
            start: Instant::now(),
            from: run.from,
            end: run.end,
            tau_ms: run.tau_ms,
            total_ms: run.total_ms,
            fade_ms: run.fade_ms,
            from_alpha: run.from_alpha,
            opacity: run.opacity,
            mode: run.mode,
        };
        self.slide = Some(RunningSlide::Content(slide));
        self.slide_offset = slide.from;
        apply_content_slide(window, self.edge, slide.from);
        self.content_shifted = true;
        // 从「窗外」起步就先关阴影（否则空阴影框先出现）；淡入那档 from 是 0，
        // 窗口本来就该带着阴影出现，不用动。
        self.set_shadow(window, slide.from <= 0.5);
        pump_content_slide(cx, window, slide);
        // 偏移已经摆好，但这一帧的内容还是「上一次绘制」的那一份：
        // 敲一次重绘，让画面在第一跳之前就画到合成表面上。
        crate::windows::platform::post_repaint(window);
    }

    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_inner(window, cx);
    }

    fn show_inner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible = true;
        // 页脚横向滚动回到最左边：上一次看到哪儿不该带到这一次。
        self.footer_scroll.reset();
        // 融合的亮度块：每次弹出都对一次（开关、排版、显示器台数都可能变过），
        // 尺寸算在 `brightness_room` 里，后面 `enter` 用的就是这一份。
        self.sync_brightness_embed(cx);
        // 每次弹出都让 DDC/CI 线程重扫一遍（显示器自己的按钮、游戏切全屏都可能
        // 改过亮度）。**块还没挂上时更要扫**：开机自启那阵子显卡刚上电、显示器
        // 还在打盹，启动时那一次扫描往往是空的，块就挂不上 —— 以前这里只在
        // 「块已经挂着」时才重读，于是那种空扫描之后再也没有第二次机会，用户
        // 看到的是「刚开机的面板里没有亮度条，去设置里点一下才有」（打开设置页
        // 做的正是这一次重扫）。
        self.display_engine
            .send(crate::display::DisplayCommand::Refresh);
        if crate::platform::hotkey::trace_enabled() {
            crate::platform::hotkey::trace("面板弹出：让 DDC/CI 线程重扫亮度");
        }
        self.activity.reset();
        // WiFi / 蓝牙开关状态：弹出时先读一次，之后由 `watch_radios` 在可见期间盯着。
        // 这里不是 render 上下文，`refresh_radios` 里的 spawn 不会把 App 重入借用。
        self.refresh_radios(cx);
        // 连接信息（SSID / 信号 / IPv4 / 蓝牙设备）也顺手读一次：悬停卡片要用，
        // 而且它比开关状态慢，不能等鼠标真停上去才开始读。
        self.refresh_link_info(cx);
        self.watch_radios(cx);
        // 每次弹出都从列表顶部开始，别接着上次的滚动位置。
        self.apps_scroll.scroll_to_item(0);
        // 排序记忆也从头开始：这次一打开就正在响的应用，在下面第一次算列表时
        // 按系统顺序一次性挤到前面，之后新响的再往队尾追加。
        self.promoted.borrow_mut().clear();
        self.engine.send(AudioCommand::SetVisible(true));
        // 动画开关：设置里「弹出动画」关掉，或者系统要求减少动态效果，都直接铺满。
        let animate = self.config.borrow().get().popup_animation && !cx.reduce_motion();
        let config_ms = self.config.borrow().get().popup_animation_ms;
        let motion = self.entrance_motion();
        // 窗口几何变更必须放到本帧绘制结束之后：鼠标事件是在绘制期间派发的，
        // 此时直接 SetWindowPos 会撞上 gpui 内部正在借用的渲染器。
        cx.defer_in(window, move |this, window, cx| {
            this.enter(window, cx, animate, config_ms, motion);
            cx.notify();
        });
        // `defer_in` 要等「下一帧绘制完」才执行；空闲时 gpui 不给帧，
        // 这一段可能一直挂着。主动敲一下重绘，defer 立刻就能跑。
        crate::windows::platform::post_repaint(window);
    }

    /// 真正把面板摆出来：能从半路接力（打断），也能从屏幕外起步。
    fn enter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        animate: bool,
        config_ms: u32,
        motion: EntranceMotion,
    ) {
        use crate::windows::platform::SlideMode;
        // 上一段还在跑（正在收起 / 正在滑入）：从它停下的位置接力，
        // 不重新摆位 —— 这就是「没出完就能收回」和「收回一半又弹出」的底子。
        let resume = self.slide.take().map(|slide| {
            let offset = slide.offset();
            slide.cancel();
            offset
        });
        let from = match resume {
            Some(offset) => offset,
            None => {
                // 滑入那两档要从「整块在窗外」起步：一步落到起点，
                // 中间不留「在目标位置停一帧」的机会（否则会闪一下完整面板）。
                let parked = animate && motion != EntranceMotion::Fade;
                self.update_frame_parked(window, cx, parked);
                if parked {
                    self.slide_distance(cx)
                } else {
                    0.0
                }
            }
        };
        self.anim.begin_with(animate, motion, from);
        // 显示之前先把画面摆到起点：窗口紧接着就要露出来，晚一步就会闪一帧
        // 完整面板（用户看到的就是「先闪一下，然后才开始滑」）。
        self.apply_slide(window, from);
        // 淡入淡出先把不透明度压到 0；滑入那两档**不能**碰整窗 alpha ——
        // 一碰 DWM 就会补一段约 200ms 的出现淡入，动画里卡片一直是半透明的。
        if animate {
            // 只有「淡入淡出」需要先压成全透明；滑入那两档一律不碰整窗 alpha。
            if motion == EntranceMotion::Fade {
                crate::windows::platform::set_opacity(window, 0.0);
            }
        } else {
            // 关掉动画：直接给满（上一次可能是淡出档，窗口还停在 alpha = 0）。
            crate::windows::platform::set_opacity(window, crate::ui::theme::ui_opacity());
        }
        crate::windows::platform::set_visible(window, true);
        // 面板只有「用户自己叫出来」这一条路（托盘 / 快捷键 / 命令行），
        // 所以一律抢焦点：Z 序、滑动、补帧也都按手动打开那一套走。
        crate::windows::platform::activate(window);
        // 一直排在任务栏之后：滑过任务栏的那一段和底部那圈阴影都被任务栏挡住。
        crate::windows::platform::present_behind_taskbar(window);
        if animate {
            let run = self.slide_plan(SlideMode::Enter, motion, config_ms, from, 0.0);
            self.start_slide(window, cx, run);
        } else {
            self.rest_offset = 0.0;
        }
        // 调试（配合上面的 `late_room`）：动画起步 60ms 之后把融合亮度块真挂上、
        // 重排一次 —— 这就是开机那一下的时序。`retarget` 生效的话，动画会改落
        // 新位置；不生效（mode 5）就停在按「矮面板」算出来的旧位置上，底边压进任务栏。
        let late_now = crate::platform::logfile::read_flag("leak_workarea.on");
        if matches!(late_now, Some(4) | Some(5)) {
            let no_retarget = late_now == Some(5);
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(60))
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if !this.visible {
                        return;
                    }
                    // 先把真实尺寸恢复回来（`late_room` 只在 parked 那次动过手脚）。
                    this.measure_brightness_room();
                    this.update_frame(window, cx);
                    crate::platform::hotkey::trace(&format!(
                        "late_room no_retarget={no_retarget} base_frame={:.0},{:.0} {:.0}x{:.0} slide={} offset={:.1}",
                        this.base_frame.0,
                        this.base_frame.1,
                        this.base_frame.2,
                        this.base_frame.3,
                        this.slide.is_some(),
                        this.slide.as_ref().map(|s| s.offset()).unwrap_or(-1.0)
                    ));
                    cx.notify();
                });
            })
            .detach();
        }
    }

    pub fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        self.last_hidden = Some(Instant::now());
        // 收起就解除钉住：下次打开回到普通面板，不会莫名其妙又压在最前面。
        if self.pinned {
            self.pinned = false;
            crate::windows::platform::set_topmost(window, false);
        }
        // 电平状态跟着面板一起清掉，下次打开从头开始量。
        self.activity.reset();
        // 悬停提示也是：面板都收起来了，这块小卡片留着只会挂在看不见的窗口里。
        self.clear_hover_tip(cx);
        // 「等快照追上」的挂起值同理：面板都不在了，留着只会在下次弹出时
        // 压着一条旧读数不放。
        self.release_hold.borrow_mut().clear();
        self.drag_values.borrow_mut().clear();
        // 正在改名时面板被收起（点了托盘 / 快捷键 / 点了别处）：名字照样要落盘，
        // 不然用户刚打的字跟着面板一起消失，还以为是没生效。
        self.commit_rename(window, cx);
        // 独立窗口的右键菜单也要一起收（它不会跟着面板走）。
        crate::gui::hide_app_menu(cx);
        *self.device_menu.borrow_mut() = None;
        self.engine.send(AudioCommand::SetVisible(false));
        let animate = self.config.borrow().get().popup_animation && !cx.reduce_motion();
        let config_ms = self.config.borrow().get().popup_animation_ms;
        let close_anim = self.config.borrow().get().panel_close_animation;
        let motion = self.entrance_motion();
        cx.defer_in(window, move |this, window, cx| {
            this.leave(window, cx, animate && close_anim, config_ms, motion);
            cx.notify();
        });
        // 同上：别让收起也白等一帧。
        crate::windows::platform::post_repaint(window);
    }

    /// 让面板退场。
    ///
    /// **怎么出就怎么回**：滑入的那两档收回也是滑出去（同一套曲线、同一个方向），
    /// 淡入的那一档收回就是淡出。正在滑入时接到收起，就从当前位置接着往下滑，
    /// 不会先跳回起点。
    fn leave(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        animate: bool,
        config_ms: u32,
        motion: EntranceMotion,
    ) {
        use crate::windows::platform::SlideMode;
        let from = match self.slide.take() {
            Some(slide) => {
                let offset = slide.offset();
                slide.cancel();
                offset
            }
            None => self.rest_offset,
        };
        if !animate {
            // 关掉收起动画：直接把画面藏到窗外，再清掉这一轮的参数。
            self.park_window(window, cx);
            self.anim.finish();
            return;
        }
        let end = if motion == EntranceMotion::Fade {
            0.0
        } else {
            self.slide_distance(cx)
        };
        let run = self.slide_plan(SlideMode::Exit, motion, config_ms, from, end);
        self.start_slide(window, cx, run);
    }

    /// 启动时先把画面藏到窗外、把窗口「显示」出来一次，然后立刻真隐藏。
    ///
    /// 显示那一下是为了把第一帧合成掉（表面创建 / 首帧绘制都在这儿用完），
    /// 用户第一次打开面板时不至于先白一下。**显示完必须藏回去**：一个「可见的」
    /// 窗口哪怕画面已经挪到窗外，它也占着屏幕上的那块地方（还吃点击）。
    pub fn warm_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            return;
        }
        self.update_frame(window, cx);
        let slide = self.slide_distance(cx);
        self.anim.begin_with(false, self.entrance_motion(), 0.0);
        self.rest_offset = slide;
        // 先摆到「藏起来」的那一档（挪窗 / 挪画面，看这一段会落到哪儿），
        // 预热这一步既把首帧合成掉，又不会在屏幕上露出任何东西。
        crate::windows::platform::set_opacity(window, crate::ui::theme::ui_opacity());
        self.apply_slide(window, slide);
        crate::windows::platform::set_visible(window, true);
        crate::windows::platform::present_behind_taskbar(window);
        // 首帧合成完了就真藏起来，下次 `enter` 从画面偏移的起点滑进来。
        crate::windows::platform::hide_window(window);
        cx.notify();
    }

    /// 把面板停到「屏幕外」（或整窗全透明），**然后真隐藏**。
    ///
    /// 光把画面挪出去是不够的：`WS_VISIBLE` 一直亮着、窗口就是那块矩形，
    /// 屏幕摆放一变那块地方就可能落进别人的可见区，面板会自己冒出来。
    /// 所以最后一步一律 `SW_HIDE`（见 [`crate::windows::platform::hide_window`]）。
    ///
    /// 距离**按面板此刻的摆位现算**，不读 `anim.slide()`：关掉弹出动画时
    /// `begin_with` 会把起点归零，读它就成了「挪 0px」—— 面板逻辑上收起了、
    /// 画面上还杵在那儿，失焦和点别处都收不掉。
    fn park_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        match self.anim.motion() {
            EntranceMotion::Fade => {
                crate::windows::platform::set_opacity(window, 0.0);
                self.rest_offset = 0.0;
                self.apply_slide(window, 0.0);
            }
            _ => {
                let slide = self.slide_distance(cx);
                self.apply_slide(window, slide);
                self.rest_offset = slide;
            }
        }
        crate::windows::platform::hide_window(window);
        // 藏好之后把 alpha 补满：淡出那一路会把窗口留在 0，
        // 而「滑入」那一档不碰整窗 alpha —— 不补的话下次弹出是一片空白。
        crate::windows::platform::set_opacity(window, crate::ui::theme::ui_opacity());
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            // 正在滑入也没关系：`leave` 会从当前位置接着往下收。
            self.hide(window, cx);
            return;
        }
        // 托盘图标那一下点击：失焦先把面板收起来，紧接着 Toggle 才到，
        // 此时 visible 已经是 false，不再挡一下就会「收不起来、又弹回去」。
        // 只挡这种「刚被失焦收掉」的；快捷键连按（上一次是 toggle 收的）不挡。
        if let Some(hidden) = self.blur_hidden_at {
            if hidden.elapsed() < TOGGLE_SUPPRESS {
                return;
            }
        }
        // 从半路弹回来（收起动画还没播完就再按一次）：`enter` 接着当前位置往上滑。
        self.show(window, cx);
    }

    /// 失焦收起（托盘点击 / 点到别处）。
    ///
    /// 打一个时间戳：紧跟其后的 Toggle 是「同一次点击」的回声，要挡住；
    /// 键盘连按则是真的想反复开关，走 `toggle` 不经过这里。
    pub fn hide_from_blur(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.blur_hidden_at = Some(Instant::now());
        self.hide(window, cx);
    }

    /// 面板贴右下角（任务栏上沿）定位，高度随内容精确变化。
    pub fn update_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.update_frame_parked(window, cx, false);
    }

    /// 页脚按钮的配置变了（放哪些、摆哪边、什么顺序）：面板开着就立刻重画，
    /// 关着什么都不用做 —— 下次弹出自然就是新的。
    pub fn refresh_footer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.update_frame(window, cx);
    }

    /// 设置页改了面板外观之后调（宽度 / 高度 / 字号 / 行距 / 排版 …）。
    /// 面板开着的：跟着新尺寸重排；关着的：**什么都不做**。
    ///
    /// 以前这里会在关着时 `show_preview` 把它弹出来 —— 那是「设置页改外观要看着
    /// 效果调」的年代留下的，代价是每改一个数就蹦一块面板，还挡着设置页。
    /// 现在一律不预览，下次真弹出时按最新配置排版。
    pub fn refresh_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        // 滑入动画还在跑：动画循环还按自己手上那一段在摆窗口 / 画面，这时候再
        // `set_frame` 两边会抢（看着就是抖一下）。把这一段收掉，直接一次落到位。
        if let Some(slide) = self.slide.take() {
            slide.cancel();
            self.anim.finish();
            self.rest_offset = 0.0;
            self.slide_offset = 0.0;
            // 半路收掉的要是「淡入」那一档，窗口可能停在半透明上 —— 补回满不透明。
            // （滑入那两档不能碰整窗 alpha，一碰 DWM 就补一段出现淡入。）
            if self.anim.motion() == EntranceMotion::Fade {
                crate::windows::platform::set_opacity(window, crate::ui::theme::ui_opacity());
            }
        }
        self.update_frame(window, cx);
    }

    /// 同上，`parked` = 这次落位直接落到**动画起点**（系统风格从屏幕外起步）。
    ///
    /// 顺手把这一段的驱动方式定下来（挪窗还是挪画面，见 [`Self::slide_reaches_neighbor`]）。
    /// 打开时算完目标位置、一次摆到起点 —— 中间不会有一帧「完整面板先闪一下」。
    pub fn update_frame_parked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        parked: bool,
    ) {
        // 弹在**光标所在那台**显示器上：托盘图标在哪台任务栏上点的、快捷键时鼠标
        // 停在哪台，面板就从哪台的角落出来（多屏时不用再跑去主屏找它）。
        // 这两份几何一次认全：`area` 是工作区（摆面板用），`screen` 是整块屏
        // （滑入起点用），同一次查询保证它们一定是同一台。
        let display = crate::gui::display_at_cursor(cx);
        let area = display
            .as_ref()
            .map(|display| display.visible_bounds())
            .unwrap_or_else(|| {
                gpui::Bounds::new(point(px(0.), px(0.)), size(px(1920.), px(1080.)))
            });
        let screen = display
            .as_ref()
            .map(|display| display.bounds())
            .unwrap_or(area);
        self.screen = (
            screen.origin.x.as_f32(),
            screen.origin.y.as_f32(),
            screen.size.width.as_f32(),
            screen.size.height.as_f32(),
        );
        // **开机后第一次**弹出时系统报的工作区有时还没扣掉任务栏（explorer 刚铺完
        // 桌面）。按那份工作区摆，面板底边正好压到任务栏上；第一次弹出又排在任务栏
        // 的 z 序之后，最下面一截就被吃掉。这里拿任务栏的真实矩形再收一次。
        //
        // 调试：`dist/leak_workarea.on` 里写 `1` = 按「工作区 = 整块屏」摆**且不修**
        // （复现开机早期那种局面），写 `2` = 同样泄漏但走修复 —— 两个放一起比
        // 就能确认修复有效。写 `3` = 再假装「亮度块还没挂上」（开机 DDC 还没醒），
        // 高度会少一整块；写 `4` / `5` = 模拟「动画跑到一半亮度块才挂上」，
        // 区别是 `5` 关掉 `retarget`（对照组，验证中途改目标真的有用）。
        // 用文件而不是环境变量：进程会为自己提权再起一份，环境变量在那一步就丢了。
        let leak = crate::platform::logfile::read_flag("leak_workarea.on");
        let base_area = if leak.is_some() { screen } else { area };
        if leak == Some(3) && self.brightness_room.0 > 0.0 {
            self.set_brightness_room(0.0, self.brightness_room.1);
        }
        let area = if leak == Some(1) {
            base_area
        } else {
            let (x, y, w, h) = crate::windows::platform::work_area_without_taskbar(
                (
                    base_area.origin.x.as_f32(),
                    base_area.origin.y.as_f32(),
                    base_area.size.width.as_f32(),
                    base_area.size.height.as_f32(),
                ),
                self.screen,
                window.scale_factor(),
            );
            gpui::Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
        };
        // 工作区高度得**先量再算尺寸**：列表能放几行看它（`max_app_rows`），
        // 顺序反过来的话第一帧会按上一块屏（或默认 1080）算，换屏时高度跳一下。
        self.work_height = area.size.height.as_f32();
        // 调试：`dist/leak_workarea.on` 写 `4` = 模拟「开机第一次弹出、DDC 扫描晚到」——
        // 定位这一刻把融合亮度块按「还没挂上」算（面板矮一整块），然后在入场动画
        // 开始 60ms 之后真挂上、重排一次。没有 `retarget` 的话面板会停在旧目标上，
        // 底边正好压进任务栏；有 `retarget` 就应当落在正常位置的底边。
        // 写 `5` = 同样的时序但**关掉** `retarget`（对照组，验证修复真的起作用）。
        let late_flag = crate::platform::logfile::read_flag("leak_workarea.on");
        let late_room = matches!(late_flag, Some(4) | Some(5));
        // 只在「入场那一次定位」上做手脚：后续重排必须按真实尺寸来，
        // 不然这块矮的假尺寸会一直跟着，永远长不回正常高度。
        if late_room && parked {
            self.set_brightness_room(0.0, self.brightness_room.1);
        }
        if crate::platform::hotkey::trace_enabled() {
            crate::platform::hotkey::trace(&format!(
                "flyout work area {:.0},{:.0} {:.0}x{:.0} screen={:.0},{:.0} {:.0}x{:.0}",
                area.origin.x.as_f32(),
                area.origin.y.as_f32(),
                area.size.width.as_f32(),
                area.size.height.as_f32(),
                self.screen.0,
                self.screen.1,
                self.screen.2,
                self.screen.3,
            ));
        }
        let (width, height) = self.panel_size();
        self.last_height = height;
        // 面板贴任务栏所在的边，并沿垂直/水平方向对齐到屏幕右下角，
        // 与 EarTrumpet 在各任务栏位置下的表现一致。
        self.edge = crate::windows::platform::taskbar_edge();
        let right = area.origin.x + area.size.width;
        let bottom = area.origin.y + area.size.height;
        let left = area.origin.x;
        let top = area.origin.y;
        let cfg = self.cfg();
        // 这一档位置要不要用：设了「只对快捷键生效」就只认快捷键那一路，
        // 托盘点开的仍旧贴着任务栏（那儿本来就是任务栏的口子）。
        let use_anchor = cfg.panel_anchor != crate::config::PanelAnchor::Taskbar
            && (!cfg.panel_anchor_hotkey_only || self.from_hotkey);
        let mut origin = if use_anchor {
            // 屏幕九宫格 / 光标九宫格 / 指定坐标：几何全在 `panel_origin` 里算
            // （纯函数，单测直接验）。光标位置现问一次。
            let (x, y) = cfg.panel_origin(
                (
                    area.origin.x.as_f32(),
                    area.origin.y.as_f32(),
                    area.size.width.as_f32(),
                    area.size.height.as_f32(),
                ),
                (width, height),
                crate::platform::monitors::cursor_position(),
            );
            point(px(x), px(y))
        } else {
            match self.edge {
                crate::windows::platform::TaskbarEdge::Top => {
                    point(right - px(width) - px(PANEL_MARGIN), top + px(PANEL_MARGIN))
                }
                crate::windows::platform::TaskbarEdge::Bottom => point(
                    right - px(width) - px(PANEL_MARGIN),
                    bottom - px(height) - px(PANEL_MARGIN),
                ),
                crate::windows::platform::TaskbarEdge::Left => {
                    point(left + px(PANEL_MARGIN), bottom - px(height) - px(PANEL_MARGIN))
                }
                crate::windows::platform::TaskbarEdge::Right => point(
                    right - px(width) - px(PANEL_MARGIN),
                    bottom - px(height) - px(PANEL_MARGIN),
                ),
            }
        };
        // 滑入方向也得跟着走：原来只看任务栏在哪条边，现在面板不一定贴着任务栏了
        // （弹在屏幕中间、或者跟着光标），就从**离它最近**的那条屏幕边滑进来。
        if use_anchor {
            self.edge = nearest_edge(
                (origin.x.as_f32(), origin.y.as_f32(), width, height),
                self.screen,
            );
        }
        // 亮度面板挨着面板摆的时候，音量面板得往「屏幕内侧」让出那块地方 ——
        // 但只有亮度窗要占的那一侧正好是本面板贴着的屏幕边时才需要让：
        //   任务栏在下 / 右 → 面板贴右下角，「右 / 下」外面没地方，往里让；
        //   任务栏在上     → 面板贴右上角，「上」外面没地方，往下让（亮度窗占上格）；
        //   任务栏在左     → 面板贴左下角，「左」外面没地方，往右让。
        // 反过来的情况（任务栏在上、亮度窗放下面）一格都不用挪：挪了反而会把它
        // 顶到工作区外面去（上半截被任务栏挡住）。
        // 融合模式下亮度块就长在本面板里，外面没有别的窗要占地方 —— 不用让位。
        // 只有「跟着任务栏」才让位：面板贴着屏幕边时那块地方本来就没处放；
        // 换成屏幕中间 / 光标旁边之后，亮度窗自己会贴在面板那一侧，不用挪。
        if !use_anchor
            && cfg.brightness.enabled
            && !cfg.brightness.merged_with_audio()
        {
            const GAP: f32 = 8.0;
            let displays = crate::gui::display_count(cx);
            // 亮度面板多大由它自己那套排版算，这里只负责让出这块地方。
            let (brightness_width, brightness_height) =
                crate::windows::brightness::panel_size(&cfg, displays);
            // 面板贴哪两个边：任务栏在上 / 下 / 右时贴右边（右上 / 右下角），
            // 任务栏在左时贴左边；任务栏在上时贴的是上边，其余贴下边。
            let at_right = self.edge != TaskbarEdge::Left;
            let at_bottom = self.edge != TaskbarEdge::Top;
            match cfg.brightness.placement {
                crate::config::BrightnessPlacement::Right if at_right => {
                    origin.x -= px(brightness_width + GAP);
                }
                crate::config::BrightnessPlacement::Bottom if at_bottom => {
                    origin.y -= px(brightness_height + GAP);
                }
                // 任务栏在上：亮度窗要占最上面那格，音量面板往下让同样的距离。
                crate::config::BrightnessPlacement::Top if self.edge == TaskbarEdge::Top => {
                    origin.y += px(brightness_height + GAP);
                }
                _ => {}
            }
        }
        self.base_frame = (
            origin.x.as_f32(),
            origin.y.as_f32(),
            width,
            height,
        );
        // 这一段用哪种驱动，摆完位才定得下来：起点（整块贴在屏幕外）会压到邻屏上
        // 就挪画面，压在屏幕外的空处就照老样子挪窗 —— 后者才是以前那种观感。
        let distance = self.slide_distance(cx);
        self.driver = if self.slide_reaches_neighbor(cx, distance) {
            SlideDriver::Content
        } else {
            SlideDriver::Window
        };
        // 重排的时候面板可能正在滑：动画线程手上的是**起步那一刻**的目标位置，
        // 而这里刚算出一个新的（高度变了、工作区也修正过了）。把新目标喂回去，
        // 它下一帧就改往新位置落 —— 不然会停在旧目标上，整块偏向一侧。
        // `Content` 驱动要重排就已经走 `refresh_layout`（它会把动画收掉），
        // 所以这里只管挪窗那一路。
        if !parked {
            if let Some(RunningSlide::Window(handle)) = self.slide.as_ref() {
                if !handle.is_done() && !matches!(late_flag, Some(5)) {
                    handle.retarget(
                        (origin.x.as_f32(), origin.y.as_f32()),
                        slide_vector(self.edge, 1.0),
                    );
                }
            }
        }
        // 挪窗时窗口本来就该停在起点（整块在屏幕外），一步落到位，中间不留
        // 「在目标位置停一帧」的空档；挪画面时窗口恒定停在终位。
        //
        // 重排时（`parked == false`）窗口按**终位**摆，画面偏移在紧接着的
        // `apply_slide` 里补上。挪窗那一路两者都会动窗口，所以要把「终位 + 偏移」
        // 一次摆对：中间那一刻窗口会出现在终位上，看着就是抖一下。
        // 下面算 `offset` 时已经按动画此刻的真实偏移算，这里先算出最终落点。
        // 没有滑动在跑的时候一律按「已经在终位」算：`slide_offset` 只对正在演的那一段
        // 有意义，留着旧值会把窗口挪到屏幕外（见 `start_slide` 收尾那段注释）。
        // 动画正在跑的时候取**它此刻真实的偏移**，不取 `slide_offset` —— 挪窗那一路
        // 每一帧是动画线程直接 `SetWindowPos` 的，字段里留着的是起步时那一帧的值；
        // 拿它再摆一次，等于把窗口往回拽一段（重排时看着就是「抖一下」）。
        let offset = if parked {
            distance
        } else if let Some(slide) = self.slide.as_ref() {
            slide.offset()
        } else {
            0.0
        };
        // 挪窗那一路的窗口位置就是「终位 + 位移」：把 `apply_slide` 要摆的结果
        // 直接算进 `placed`，一次 `SetWindowPos` 到位，不经过「先落终位再挪出去」。
        let placed = if self.driver == SlideDriver::Window {
            let (dx, dy) = slide_vector(self.edge, offset);
            point(
                px(origin.x.as_f32() + dx),
                px(origin.y.as_f32() + dy),
            )
        } else {
            origin
        };
        crate::windows::platform::set_frame(
            window,
            gpui::Bounds::new(placed, size(px(width), px(height))),
            window.scale_factor(),
        );
        self.apply_slide(window, offset);
        // 记一笔自己的位置：亮度面板要贴着这一侧摆。
        crate::gui::set_flyout_frame(cx, (origin.x.as_f32(), origin.y.as_f32(), width, height));
        // 原生窗口尺寸变了 gpui 的 viewport 缓存不一定跟着变：不显式通知，
        // 面板下半截会留在上一次的尺寸里不重绘（QcClip 在同一位置也是这么做的）。
        window.bounds_changed(cx);
        if crate::platform::hotkey::trace_enabled() {
            crate::platform::hotkey::trace(&format!(
                "flyout frame {width:.0}x{height:.0} at {:.0},{:.0} parked={parked} apps={}",
                origin.x.as_f32(),
                origin.y.as_f32(),
                self.visible_apps().len()
            ));
        }
    }
}

/// 面板摆好之后画面要平移多远才完全藏到窗外（正数）：贴着哪条边，就往那条边滑。
///
/// 起点是「卡片顶边正好贴住屏幕那条边」，整块卡片全在窗外。
/// 和动画状态无关 —— 收起时现算一次，关掉弹出动画也照样能把画面藏出去。
fn slide_distance_of(
    frame: (f32, f32, f32, f32),
    screen: (f32, f32, f32, f32),
    edge: TaskbarEdge,
) -> f32 {
    let (x, y, width, height) = frame;
    let (ax, ay, aw, ah) = screen;
    if width <= 0.0 || height <= 0.0 || aw <= 0.0 || ah <= 0.0 {
        return 0.0;
    }
    match edge {
        TaskbarEdge::Bottom => (ay + ah - y).max(0.0),
        TaskbarEdge::Top => (y + height - ay).max(0.0),
        TaskbarEdge::Left => (x + width - ax).max(0.0),
        TaskbarEdge::Right => (ax + aw - x).max(0.0),
    }
}

/// 离这块面板最近的那条屏幕边。
///
/// 「从哪条边滑进来」原来只看任务栏在哪 —— 面板弹在屏幕中间、或者跟着光标走
/// 之后就没有任务栏这条线索了，改成按面板中心到四条边的距离取最近的。
fn nearest_edge(frame: (f32, f32, f32, f32), screen: (f32, f32, f32, f32)) -> TaskbarEdge {
    let (x, y, w, h) = frame;
    let (sx, sy, sw, sh) = screen;
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let mut best = (TaskbarEdge::Bottom, f32::MAX);
    for (edge, distance) in [
        (TaskbarEdge::Left, cx - sx),
        (TaskbarEdge::Right, sx + sw - cx),
        (TaskbarEdge::Top, cy - sy),
        (TaskbarEdge::Bottom, sy + sh - cy),
    ] {
        if distance < best.1 {
            best = (edge, distance);
        }
    }
    best.0
}

impl Render for Flyout {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let lang = self.cfg().language;
        let vertical = self.cfg().panel_layout.is_vertical();
        let current = self.current_device().cloned();
        let device_row = match &current {
            Some(device) => self.device_row(device, cx),
            None => self.empty_device_row(lang),
        };

        let apps = self.visible_apps();
        let mut rows: Vec<AnyElement> = if vertical {
            Vec::new()
        } else {
            apps.iter()
                .map(|app| self.app_row(app, window, cx))
                .collect()
        };

        // 被折叠的应用收在列表最下面，点标题展开。
        let hidden = self.hidden_apps();
        if !vertical && !hidden.is_empty() {
            rows.push(self.hidden_toggle_row(hidden.len(), cx));
            if self.show_hidden {
                rows.extend(hidden.iter().map(|app| self.app_row(app, window, cx)));
            }
        }

        let rows: Vec<AnyElement> = if rows.is_empty() {
            vec![
                div()
                    .h(px(self.row_height()))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon("music", 15.0, theme::text_tertiary()))
                    .child(
                        div()
                            .text_size(self.fs(11.5))
                            .text_color(theme::text_tertiary())
                            .child(lang.pick("没有可调节的应用会话", "No app sessions")),
                    )
                    .into_any_element(),
            ]
        } else {
            rows
        };

        // 竖向排版：设备一列 + 各应用一列，横着排开。
        let columns: Vec<AnyElement> = if vertical {
            let mut columns: Vec<AnyElement> = Vec::new();
            match &current {
                Some(device) => {
                    columns.push(self.device_channel(device, cx));
                    // 设备和其他应用之间拉一条竖线，跟横排那条分隔线一个意思。
                    columns.push(
                        div()
                            .w(px(1.))
                            .h_full()
                            .flex_none()
                            .bg(theme::border())
                            .into_any_element(),
                    );
                }
                None => columns.push(self.empty_device_row(lang)),
            }
            columns.extend(apps.iter().map(|app| self.app_channel(app, window, cx)));
            // 竖排也得有「已折叠」的入口：横排能挂在列表底部，竖排没有列表底部，
            // 折叠之后那一列直接消失、面板跟着变窄，被折叠的应用再也点不到。
            // 现在折叠掉一列就换成这个入口列 —— 宽度不变，点它展开（展开的列走弱化样式，
            // 右键还是「取消折叠此应用」）。
            if !hidden.is_empty() {
                columns.push(self.hidden_column(hidden.len(), cx));
                if self.show_hidden {
                    columns.extend(hidden.iter().map(|app| self.app_channel(app, window, cx)));
                }
            }
            columns
        } else {
            Vec::new()
        };

        // 设备切换菜单也是浮层：挂在内容最上层，不改窗口尺寸，面板位置纹丝不动。
        let device_overlay = self
            .device_menu
            .borrow()
            .clone()
            .map(|menu| self.device_menu_view(menu, cx));

        // 应用图标 / WiFi / 蓝牙上的悬停卡片（悬停 400ms 才挂出来），压在所有浮层之上。
        //
        // 位置每帧按**当前**光标重算：鼠标一挪，卡片就跟着走（`hover_tip` 里存的
        // 只是出现那一刻的位置）。跟着走的代价是鼠标移动时要重绘，所以下面根节点
        // 那条 `on_mouse_move` 只在卡片真的挂着时才 `notify`。
        let tip_now = self.hover_tip.borrow().clone();
        let tip_overlay = tip_now.map(|tip| {
            // 无线电卡片的内容每帧现算（连接信息可能刚读回来）。
            let tip = self.resolve_hover_tip(tip, window);
            let tip = self.hover_tip_layout(tip, window.mouse_position());
            self.hover_tip_view(tip)
        });

        // 竖向排版没有一整个「名字栏」可以就地换成输入框，改名时浮一张小卡片。
        let rename_overlay = if vertical {
            self.rename
                .as_ref()
                .map(|state| self.rename_overlay(state, cx))
        } else {
            None
        };

        // 尺寸永远是「完整那一份」：三档动画都是整块平移（或者原地淡），
        // 内容一帧都不裁不缩 —— 裁切会多一层容器、还要每帧重绘整块面板。
        let full_height = self.desired_height();
        let full_width = self.panel_width();

        // 圆角由内容自己裁：关掉 DWM 非客户区渲染后系统不再做窗口圆角，
        // 这里用 rounded + overflow_hidden 顶上，四角外保持透明。
        // 字体族 / 字重挂在根节点上，靠继承往下传（和设置窗根节点一个做法）。
        // 只在用户真的选了非默认值时才写这一条，少一层逐文本覆盖。
        let panel_cfg = self.cfg();
        let spacing = self.letter_spacing();
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            // 根底色用不透明版：主题的 `surface` 留了 3% 透光，不透明度给到 100%
            // 时还会隐隐透出桌面。要透多少由 `ui_opacity` 一个人说了算。
            .bg(theme::surface_window())
            .rounded(px(theme::RADIUS_WINDOW))
            .overflow_hidden()
            .when_some(panel_font_family(&panel_cfg), |style, family| {
                style.font_family(family)
            })
            .when_some(panel_font_weight(&panel_cfg), |style, weight| {
                style.font_weight(weight)
            })
            // 字间距也是文本样式，挂根节点整棵树继承（子节点只覆盖字号，不会盖掉它）。
            .when(spacing != px(0.), |style| style.letter_spacing(spacing))
            // 悬停卡片跟着鼠标走：卡片挂着的时候，鼠标每动一下重绘一次；
            // 平时划过面板不重绘（整块面板几百个元素，白重绘没必要）。
            .on_mouse_move(cx.listener(|this, _: &gpui::MouseMoveEvent, _window, cx| {
                if this.hover_tip.borrow().is_some() {
                    cx.notify();
                }
            }));

        // 融合的亮度块：横排是整条（上 / 下），竖排是一列（左 / 右）。
        // 尺寸必须和 `desired_height` / `panel_width` 里加的那一笔对得上，
        // 差 1px 就会被圆角裁掉一截，所以这里统一从一个来源 `brightness_room` 取。
        let merge_side = self.cfg().brightness.merge_side_of(vertical);
        let mut brightness_pane: Option<AnyElement> = self.brightness.clone().map(|view| {
            if vertical {
                let width = (self.brightness_room.1 - 1.0).max(1.0);
                div()
                    .w(px(width))
                    .h_full()
                    .flex_none()
                    .child(view)
                    .into_any_element()
            } else {
                let height = (self.brightness_room.0 - 1.0).max(1.0);
                div()
                    .h(px(height))
                    .w_full()
                    .flex_none()
                    .child(view)
                    .into_any_element()
            }
        });
        let merge_rule = |vertical_rule: bool| {
            if vertical_rule {
                div()
                    .w(px(1.))
                    .h_full()
                    .flex_none()
                    .bg(theme::border())
                    .into_any_element()
            } else {
                div()
                    .h(px(1.))
                    .w_full()
                    .flex_none()
                    .bg(theme::border())
                    .into_any_element()
            }
        };
        let merge_above = brightness_pane.is_some()
            && !vertical
            && merge_side == crate::config::BrightnessMergeSide::Above;
        let merge_below = brightness_pane.is_some()
            && !vertical
            && merge_side == crate::config::BrightnessMergeSide::Below;
        let merge_left = brightness_pane.is_some()
            && vertical
            && merge_side == crate::config::BrightnessMergeSide::Left;
        let merge_right = brightness_pane.is_some()
            && vertical
            && merge_side == crate::config::BrightnessMergeSide::Right;

        let content = if vertical {
            let mut row = div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_row()
                .items_start()
                .gap(px(0.));
            if merge_left {
                row = row
                    .child(brightness_pane.take().expect("亮度块"))
                    .child(merge_rule(true));
            }
            row = row.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap(px(V_COLUMN_GAP))
                    .px(self.su(V_PAD))
                    .py(self.su(V_PAD))
                    .children(columns),
            );
            if merge_right {
                row = row
                    .child(merge_rule(true))
                    .child(brightness_pane.take().expect("亮度块"));
            }
            content
                .child(row)
                .child(self.footer(cx))
                .children(device_overlay)
                .children(tip_overlay)
                .children(rename_overlay)
        } else {
            let mut content = content;
            if merge_above {
                content = content
                    .child(brightness_pane.take().expect("亮度块"))
                    .child(merge_rule(false));
            }
            content = content
                .child(device_row)
                .child(div().h(px(1.)).flex_none().bg(theme::border()))
                .child(self.apps_header())
                .child(
                    div()
                        .id("apps-list")
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_col()
                        .overflow_y_scroll()
                        .track_scroll(&self.apps_scroll)
                        .on_scroll_wheel(cx.listener(Self::on_apps_wheel))
                        .children(rows),
                );
            // 「下方」是相对音频说的，页脚永远是面板最底那一栏 ——
            // 亮度块插在列表和页脚之间，别把它顶到页脚下面去。
            if merge_below {
                content = content
                    .child(merge_rule(false))
                    .child(brightness_pane.take().expect("亮度块"));
            }
            content = content.child(self.footer(cx));
            content
                .children(device_overlay)
                .children(tip_overlay)
        };

        // 面板本体：竖向排版就是整窗高度，横向排版就是整窗宽度。
        let panel = match self.edge {
            TaskbarEdge::Bottom | TaskbarEdge::Top => div()
                .absolute()
                .left_0()
                .right_0()
                .top_0()
                .h(px(full_height))
                .child(content),
            TaskbarEdge::Left | TaskbarEdge::Right => div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(full_width))
                .child(content),
        };

        div()
            .size_full()
            .relative()
            // 面板平时不吃键盘：焦点只挂在根节点上，改名那一段才真的用得上
            // （`start_rename` 里 `window.focus`，输入法的字走 `EntityInputHandler`，
            // 回车 / Esc / 光标走 `on_rename_key`）。
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_rename_key))
            // 「点别处就落盘」必须挂在捕获相位：子控件（滑条、菜单项、名字区）
            // 都会 `stop_propagation`，冒泡根本轮不到根节点。点在输入框自己身上
            // 不算「点别处」—— 那一格要留着继续改。
            .capture_any_mouse_down(cx.listener(
                |this: &mut Self, event: &MouseDownEvent, window: &mut Window, cx| {
                    // 右键菜单是独立窗口，点面板任何地方都先把它收起来
                    // （右键打开菜单那一下也走这里，此时它还没开，收不到东西）。
                    crate::gui::hide_app_menu(cx);
                    if this.rename.is_none() {
                        return;
                    }
                    if let Some(bounds) = this.rename_bounds.get() {
                        if bounds.contains(&event.position) {
                            return;
                        }
                    }
                    this.commit_rename(window, cx);
                },
            ))
            .child(panel)
    }
}

/// 面板上的音量读数。
///
/// 线性模式只有一个百分比；对数模式照 EarTrumpet 显示 dB，但百分比也要能看见，
/// 所以并排写在 dB 后面：`-20.0 dB · 10%`。
fn volume_readout(display: f32, logarithmic: bool, min_db: f32) -> String {
    if !logarithmic {
        return volume_label(display, false, min_db);
    }
    let percent = audio::percent_from_display(display, true, min_db);
    format!("{} · {percent}%", volume_label(display, true, min_db))
}

/// 把滚轮事件折算成「方向」：+1 / -1 / 0。
///
/// gpui 在 Windows 上把 `WM_MOUSEWHEEL` 换算成「行」时已经乘过系统的每次滚动
/// 行数（默认 3），一格滚轮拿到的是 3.0 而不是 1.0 —— 直接当格数用，一格就滚了
/// 3 个步进。所以只取方向，步进交给配置里的滚轮步进。
/// 设备名按括号拆成两行：`扬声器 (Realtek(R) Audio)` →
/// 第一行 `扬声器`，第二行 `(Realtek(R) Audio)`。
///
/// 从**第一个**左括号切：型号描述总是从那个括号开始的，里面再套括号（Realtek(R)）
/// 都属于第二行。全角括号一并认。
/// 给应用图标加角标：右上角 = 单独指定了播放设备，右下角 = 单独开了响度均衡。
///
/// EarTrumpet 没有这两个标记（它只在右键菜单里打勾），这里补上 ——
/// 面板上一眼就能看出「哪几个应用没走默认设备」「哪几个被单独接管了响度」。
/// gpui 的父盒子不裁子元素，角标正好跨在图标边线上。
///
/// 两个角标刻意在三个维度上都错开：位置（右上 / 右下）、形状（实心圆点 /
/// 三根电平柱）、颜色（强调色 / 主文字色）。同一个应用两样都开时，
/// 两个角标各站一边，不会叠在一起变成一坨。
fn with_app_badges(element: AnyElement, routed: bool, loudness: bool) -> AnyElement {
    if !routed && !loudness {
        return element;
    }
    let mut wrapper = div().relative().flex_none().child(element);
    if routed {
        wrapper = wrapper.child(
            div()
                .absolute()
                .right(px(-1.))
                .top(px(-1.))
                .size(px(ROUTE_BADGE))
                .rounded_full()
                .bg(theme::accent())
                .border_1()
                .border_color(theme::surface_elevated()),
        );
    }
    if loudness {
        wrapper = wrapper.child(
            div()
                .absolute()
                .right(px(-2.))
                .bottom(px(-2.))
                .flex()
                .items_end()
                .gap(px(1.))
                .px(px(1.))
                .py(px(1.))
                .rounded(px(2.))
                .bg(theme::surface_elevated())
                .border_1()
                .border_color(theme::border())
                .child(loudness_bar(3.0))
                .child(loudness_bar(5.0))
                .child(loudness_bar(2.0)),
        );
    }
    wrapper.into_any_element()
}

/// 响度均衡角标里的一根柱子：用主文字色，深色 / 浅色主题下都看得见，
/// 也不会跟强调色的「设备」圆点撞色。
fn loudness_bar(height: f32) -> AnyElement {
    div()
        .w(px(1.5))
        .h(px(height))
        .rounded_full()
        .bg(theme::text_primary())
        .into_any_element()
}

fn split_device_name(name: &str) -> (String, Option<String>) {
    let Some(index) = name.find(['(', '（']) else {
        return (name.trim().to_string(), None);
    };
    let head = name[..index].trim_end();
    let tail = name[index..].trim();
    if head.is_empty() || tail.len() <= 1 {
        return (name.trim().to_string(), None);
    }
    (head.to_string(), Some(tail.to_string()))
}

/// 热点卡片里「连着谁」那几行：念名字、最多三台、剩下的报个数。
///
/// 台数以 `clients` 为准 —— 有些客户端只报 MAC、名字是空的，它们进不了 `names`，
/// 但确实连着，不能因为列表短就把「3 台」说成「1 台」。
fn hotspot_device_lines(names: &[String], clients: u32, zh: bool) -> Vec<String> {
    /// 只列三台：卡片跟着鼠标走，太长挡视线（和蓝牙卡片同一个数）。
    const LISTED: usize = 3;
    let mut lines: Vec<String> = names
        .iter()
        .take(LISTED)
        .map(|name| format!("· {name}"))
        .collect();
    // `saturating_sub`：万一系统先报了名字、`ClientCount` 还是上一轮的小数字
    // （两次调用之间刚好断开一台），这里不能算出「还有 -1 台」。
    let rest = clients.saturating_sub(names.len().min(LISTED) as u32);
    if rest > 0 {
        lines.push(if zh {
            format!("还有 {rest} 台")
        } else {
            format!("and {rest} more")
        });
    }
    lines
}

/// 量一段文字在面板里的实际宽度（用窗口当前字体，字号与应用名一致）。
fn measure_text_width(text: &str, window: &mut Window) -> f32 {
    measure_text_width_sized(text, 12.5, window)
}

/// 同上，但指定字号 —— 提示卡里标题和详情是两档字号，按 12.5 一刀切量，
/// 要么把卡片撑宽、要么让详情行末尾被省略号吃掉。
fn measure_text_width_sized(text: &str, size: f32, window: &mut Window) -> f32 {
    let font = window.text_style().font();
    let run = TextRun {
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

/// 滑条取值之后要不要「顺手解除静音」。
///
/// `previous` 是**同一次手势里**上一次的位置（拖动中才有），`current` 是这次手势
/// 开始前滑条显示的读数。一次手势的第一下（鼠标按下、点一下跳到某处）还没有
/// `previous`，就拿 `current` 当基准 —— 点滑条同样是调音量，静音状态下该解除就
/// 得解除；只有真的没挪动（按在原处又原地松手）才不动静音。
///
/// 以前这里要求 `previous` **必须存在**，于是「点一下」永远算不出方向、
/// 永远不解除静音：拖动能出声、点一下不出声，正是用户报的那个不一致。
fn slider_unmute(
    cfg: &Config,
    gesture: crate::config::VolumeGesture,
    previous: Option<f32>,
    current: f32,
    value: f32,
) -> bool {
    let from = previous.unwrap_or(current);
    from != value && cfg.unmute.allows(gesture, value > from)
}

/// 面板的改名输入：中文靠输入法提交的字也走这里落进缓冲。
///
/// 面板平时完全不碰键盘（没有焦点、没有按键监听），只有「重命名」那一段会
/// `window.focus` 自己并挂上 `ElementInputHandler` —— 所以这几个回调里
/// 一律以「没在改名就返回空」兜底，别的状态下不该有任何副作用。
impl gpui::EntityInputHandler for Flyout {
    fn text_for_range(
        &mut self,
        range: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let state = self.rename.as_ref()?;
        let len = utf16_len(&state.text);
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        *adjusted_range = Some(start..end);
        Some(utf16_slice(&state.text, start..end))
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::UTF16Selection> {
        let state = self.rename.as_ref()?;
        let len = utf16_len(&state.text);
        let pos = state.cursor.min(len);
        // 没有选区，就一条竖线：输入法按这个位置摆候选窗、落提交的字。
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
        element_bounds: gpui::Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<gpui::Bounds<Pixels>> {
        Some(element_bounds)
    }

    fn character_index_for_point(
        &mut self,
        _point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        // 面板这一格不做「点哪跳哪」：点输入框本身不算落盘（见根节点的捕获相位），
        // 光标只跟着键盘走。
        None
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.rename.as_ref().map(|state| utf16_len(&state.text))
    }

    fn accepts_text_input(&self, _window: &mut Window, _cx: &mut Context<Self>) -> bool {
        // 只有真的在改名时接管文字输入，其余时候让系统关掉输入法。
        self.rename.is_some()
    }
}

impl Flyout {
    /// 把一段文字换进改名缓冲：`mark` 为真表示这是输入法还没提交的候选字。
    ///
    /// 有 `marked` 时整段替换上一次的候选（拼音字母才不会一个个堆进去）；
    /// 没有就用平台给的范围，再退到光标处插入。
    fn replace_rename_range(
        &mut self,
        range: Option<std::ops::Range<usize>>,
        text: &str,
        mark: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.rename.as_ref() else {
            return;
        };
        let current = state.text.clone();
        let len = utf16_len(&current);
        // 输入法提交时给的是它自己记的候选范围，以它为准；否则插在光标处。
        let range = range.or(self.text_marked.clone()).unwrap_or_else(|| {
            let at = state.cursor.min(len);
            at..at
        });
        let start = range.start.min(len);
        let end = range.end.min(len).max(start);
        let prefix = utf16_slice(&current, 0..start);
        let suffix = utf16_slice(&current, end..len);
        let inserted: String = text.chars().filter(|ch| !ch.is_control()).collect();
        // 限长按整串算：先拼完再截，免得前缀 + 后缀把上限吃光还算成「插进去了」。
        let next: String = format!("{prefix}{inserted}{suffix}")
            .chars()
            .take(MAX_APP_NAME_CHARS)
            .collect();
        // 光标跟在刚插进来那段字的后面（被截断时落在末尾）。
        let cursor = (start + utf16_len(&inserted)).min(utf16_len(&next));
        if let Some(state) = self.rename.as_mut() {
            state.text = next;
            state.cursor = cursor;
        }
        self.text_marked = mark.then_some(start..cursor);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FOOTER_ICON_INK, FOOTER_ICON_TARGET, FooterMetrics, HOLD_SETTLE, MUTE_OVERRIDE_FOR,
        MuteNote, ReleaseNote, V_FADER_HEIGHT, V_FADER_MIN, VOLUME_HOLD_FOR, app_row_limit,
        hotspot_device_lines, note_muted, resolve_held_volume, resolve_muted, shown_muted,
        slider_unmute, slide_distance_of, split_device_name, vertical_columns,
        vertical_fader_height, vertical_panel_height, volume_readout,
    };
    use crate::config::{Config, VolumeGesture};
    use crate::i18n::Lang;
    use crate::ui::theme;

    /// 页脚图标的尺寸换算：默认值必须和以前写死的 13 / 22 / 11 一个像素都不差，
    /// 调大之后按钮要跟着长、但不能顶穿 36 高的页脚。
    #[test]
    fn footer_metrics_keep_the_old_size_by_default() {
        let config = Config::default();
        let metrics = FooterMetrics::of(&config);
        assert_eq!(metrics.icon, 13.0);
        assert_eq!(metrics.button, 22.0, "默认按钮还是 22，别悄悄变宽");
        assert_eq!(metrics.chevron, 11.0, "默认箭头还是 11");
    }

    /// 调大：图标、按钮、箭头一起长；页脚 36 高留出上下各 3 的余量。
    #[test]
    fn footer_metrics_grow_with_the_icon_and_stay_inside_the_footer() {
        let mut small = Config::default();
        small.footer.icon_size = 11;
        let mut big = Config::default();
        big.footer.icon_size = 22;
        let (small, big) = (FooterMetrics::of(&small), FooterMetrics::of(&big));
        assert_eq!(big.icon, 22.0);
        assert!(big.button > small.button, "按钮要跟着长");
        assert!(
            big.button <= theme::FOOTER_HEIGHT - 6.0,
            "最高的按钮也得在页脚里留出上下各 3 像素（{}）",
            big.button
        );
        assert!(big.chevron > small.chevron);

        // 手改配置文件写成天文数字：钳到上限，别把页脚撑爆。
        let mut huge = Config::default();
        huge.footer.icon_size = 400;
        let huge = FooterMetrics::of(&huge);
        assert_eq!(huge.icon, 22.0);
        assert_eq!(huge.button, 30.0);
    }

    /// 视觉归一：墨迹长边补齐之后，几颗图标的「看得见的大小」应该差不多。
    #[test]
    fn footer_icons_look_the_same_size() {
        let ink = |metrics: FooterMetrics, name: &str| {
            let ratio = FOOTER_ICON_INK
                .iter()
                .find(|(icon, _)| *icon == name)
                .map(|(_, ink)| *ink)
                .unwrap();
            metrics.draw_size(name) * ratio
        };

        let config = Config::default();
        let metrics = FooterMetrics::of(&config);
        // 默认 13：蓝牙原来画到 90% 的格子，现在要缩回去，和 wifi 一样高。
        let wifi = ink(metrics, "wifi");
        let bluetooth = ink(metrics, "bluetooth");
        assert!(
            (wifi - bluetooth).abs() < 0.4,
            "wifi {wifi} vs 蓝牙 {bluetooth} 应该看着一样大"
        );
        // 所有页脚图标都在一条线上。
        for (name, _) in FOOTER_ICON_INK {
            let size = ink(metrics, name);
            assert!(
                (size - FOOTER_ICON_TARGET * 13.0).abs() < 1.0,
                "{name} 的墨迹长边 {size} 偏了"
            );
        }

        // 调到 22：放大后被按钮上限削掉一点，但差距不能变大。
        let mut big = Config::default();
        big.footer.icon_size = 22;
        let big = FooterMetrics::of(&big);
        let (wifi, bluetooth) = (ink(big, "wifi"), ink(big, "bluetooth"));
        assert!((wifi - bluetooth).abs() < 0.4, "22 时也要齐（{wifi} / {bluetooth}）");
        assert!(wifi > 13.0, "调大之后图标确实变大了");
    }

    /// 点一下滑条（同一次手势的第一下，没有「上一次」）也要按方向解除静音。
    ///
    /// 这就是用户报的「拖动能解除静音、点击不能」：以前这里要求 `previous` 存在，
    /// 单击永远算不出方向，于是静音一直留着。
    #[test]
    fn click_on_slider_unmutes_like_drag() {
        let mut cfg = Config::default();
        cfg.unmute.enabled = true;
        // 静音中、读数 30%：点在 60% 处 = 往上调，解除静音。
        assert!(slider_unmute(&cfg, VolumeGesture::Drag, None, 0.3, 0.6));
        // 点回原处：没挪动，不动静音。
        assert!(!slider_unmute(&cfg, VolumeGesture::Drag, None, 0.3, 0.3));
    }

    /// 拖动中仍按「上一次的位置」判方向，不受手势起点影响。
    #[test]
    fn drag_direction_uses_previous_step() {
        let mut cfg = Config::default();
        cfg.unmute.enabled = true;
        cfg.unmute.increase_drag = true;
        cfg.unmute.decrease_drag = false;
        // 50% → 60%：往上，解除。
        assert!(slider_unmute(
            &cfg,
            VolumeGesture::Drag,
            Some(0.5),
            0.3,
            0.6
        ));
        // 50% → 40%：往下，这条开关关着，不解。
        assert!(!slider_unmute(
            &cfg,
            VolumeGesture::Drag,
            Some(0.5),
            0.3,
            0.4
        ));
    }

    /// 应用滑条走自己那两条开关，别和设备的串了。
    #[test]
    fn app_slider_uses_its_own_switches() {
        let mut cfg = Config::default();
        cfg.unmute.enabled = true;
        cfg.unmute.increase_app_drag = false;
        assert!(!slider_unmute(&cfg, VolumeGesture::AppDrag, None, 0.2, 0.8));
        assert!(slider_unmute(&cfg, VolumeGesture::Drag, None, 0.2, 0.8));
    }

    /// 总开关关掉就一律不解除。
    #[test]
    fn disabled_unmute_never_fires() {
        let mut cfg = Config::default();
        cfg.unmute.enabled = false;
        assert!(!slider_unmute(&cfg, VolumeGesture::Drag, None, 0.3, 0.9));
        assert!(!slider_unmute(
            &cfg,
            VolumeGesture::Drag,
            Some(0.3),
            0.3,
            0.9
        ));
    }

    /// 列表行数上限跟着工作区高度和行高走：行高越小，一屏装得越多。
    ///
    /// 老版本固定 6 行 —— 用户把行高压到 25px 想多放几个应用，第 7 个照样得滚。
    #[test]
    fn app_row_limit_follows_screen_not_a_constant() {
        // 1440 屏、工作区 1392、行高 25、设备块 92、融合亮度块 126：
        // 1392 - (92 + 28 + 36 + 1 + 126 + 24) = 1085 → 43 行。
        assert_eq!(app_row_limit(1392.0, 25.0, 92.0, 126.0), 43);
        // 行高回到默认 44 就装得少了，但仍比老上限多。
        assert_eq!(app_row_limit(1392.0, 44.0, 92.0, 126.0), 24);
        // 没融合亮度块时多出来一整块空间。
        assert_eq!(app_row_limit(1392.0, 25.0, 92.0, 0.0), 48);
        // 设备块调高（92 → 200）就先吃掉八行空间。
        assert_eq!(app_row_limit(1392.0, 25.0, 200.0, 0.0), 44);
        // 还没量过工作区（第一帧）：退回老规矩 6 行，别把面板压成一条。
        assert_eq!(app_row_limit(0.0, 25.0, 92.0, 0.0), theme::MAX_VISIBLE_APPS);
        assert_eq!(
            app_row_limit(f32::NAN, 25.0, 92.0, 0.0),
            theme::MAX_VISIBLE_APPS
        );
        // 屏幕比固定段还矮：至少留一行，不能算出 0。
        assert_eq!(app_row_limit(200.0, 25.0, 92.0, 0.0), 1);
        // 行高填了 1px 这种极端值：按 8px 起算，不至于算出几百行。
        assert!(app_row_limit(1392.0, 1.0, 92.0, 0.0) < 200);
    }

    #[test]
    fn vertical_height_is_optional_and_grows_the_fader() {
        let mut config = Config::default();
        // 0 = 自动：按内容算，推子就是默认长度。
        let auto = vertical_panel_height(&config);
        assert!((vertical_fader_height(&config) - V_FADER_HEIGHT).abs() < 0.01);
        assert!(auto > V_FADER_HEIGHT);

        // 写数字：面板就是那么高，多出来的全给推子。
        config.vertical_height = 300;
        assert_eq!(vertical_panel_height(&config), 300.0);
        assert!((vertical_fader_height(&config) - (V_FADER_HEIGHT + (300.0 - auto))).abs() < 0.01);

        // 写得太小也留得住一条推子（高度被抬到下限附近）。
        config.vertical_height = 1;
        assert!(vertical_fader_height(&config) >= V_FADER_MIN);
        assert!(vertical_panel_height(&config) >= 140.0);
    }

    /// 竖排折叠掉一列之后，宽度不能跟着掉 —— 掉下去就等于把「已折叠」入口裁掉。
    ///
    /// 折叠一个应用：可见列 -1、新增入口列 +1，总列数不变；展开时入口列还在，
    /// 折叠的那些各占一列。少算入口列就是这一条在保的东西。
    #[test]
    fn vertical_fold_keeps_a_column_for_the_toggle() {
        // 3 路应用、没有折叠：设备 + 3 列。
        assert_eq!(vertical_columns(3, 0, false), 4);
        // 折叠掉一路：设备 + 2 列 + 入口列，宽度和折叠前一样。
        assert_eq!(vertical_columns(2, 1, false), 4);
        // 展开：入口列 + 被折叠的那一路都回来。
        assert_eq!(vertical_columns(2, 1, true), 5);
        assert_eq!(vertical_columns(0, 2, false), 3);
        // 全部折叠掉也还剩设备列和入口列，不会退化成 0 列。
        assert_eq!(vertical_columns(0, 0, false), 2);
    }

    #[test]
    fn device_name_splits_after_parenthesis() {
        assert_eq!(
            split_device_name("ROG XG27AQNGV (High Definition Audio Device)"),
            (
                "ROG XG27AQNGV".to_string(),
                Some("(High Definition Audio Device)".to_string())
            )
        );
        // 全角括号也认。
        assert_eq!(
            split_device_name("扬声器（Realtek(R) Audio）"),
            (
                "扬声器".to_string(),
                Some("（Realtek(R) Audio）".to_string())
            )
        );
        // 没有括号 / 括号在开头：保持一行。
        assert_eq!(
            split_device_name("Speakers"),
            ("Speakers".to_string(), None)
        );
        assert_eq!(
            split_device_name("(USB Audio)"),
            ("(USB Audio)".to_string(), None)
        );
    }

    #[test]
    fn logarithmic_readout_keeps_percent_next_to_db() {
        assert_eq!(volume_readout(0.62, false, -40.0), "62%");
        assert_eq!(volume_readout(0.5, true, -40.0), "-20.0 dB · 10%");
        assert_eq!(volume_readout(1.0, true, -40.0), "0.0 dB · 100%");
    }

    /// 造一笔「已经过了静默期」的音量记录。
    fn settled_release(want: f32) -> ReleaseNote {
        let mut note = ReleaseNote::new(want);
        note.at = crate::platform::ago(HOLD_SETTLE + std::time::Duration::from_millis(20));
        note
    }

    /// 造一笔「已经过了静默期」的静音记录。
    fn settled_mute(want: bool) -> MuteNote {
        let mut note = MuteNote::new(want);
        note.at = crate::platform::ago(HOLD_SETTLE + std::time::Duration::from_millis(20));
        note
    }

    /// 松手后快照还停在旧值时，必须继续顶着用户要的值 —— 这一条就是「横跳」本身。
    #[test]
    fn held_volume_keeps_target_while_snapshot_is_stale() {
        let mut note = settled_release(0.65);
        assert_eq!(resolve_held_volume(&mut note, 0.49), Some(0.65));
        assert_eq!(resolve_held_volume(&mut note, 0.49), Some(0.65));
    }

    /// 设备量化（只报 1% 一档）：回读 0.65、目标 0.654，也得继续顶。
    ///
    /// 拿「接近了」当交还条件，就会在迟到的旧命令落地后跳一下 ——
    /// 快照「看起来到位」在写入还没真正落地时说明不了什么。
    #[test]
    fn held_volume_keeps_target_on_quantized_snapshot() {
        let mut note = settled_release(0.654);
        assert_eq!(resolve_held_volume(&mut note, 0.65), Some(0.654));
        // 哪怕快照恰好等于目标值，记录也留到超时：那段窗口是用来兜迟到命令的。
        assert_eq!(resolve_held_volume(&mut note, 0.654), Some(0.654));
    }

    /// 快照「动了一半」（0.49 → 0.5）也不交还。
    #[test]
    fn held_volume_swallows_midway_snapshot() {
        let mut note = settled_release(0.65);
        assert_eq!(resolve_held_volume(&mut note, 0.49), Some(0.65));
        assert_eq!(resolve_held_volume(&mut note, 0.5), Some(0.65));
    }

    /// 手势刚完的那一小段，快照说什么都不认（命令还在队列里）。
    #[test]
    fn held_volume_ignores_snapshot_during_settle() {
        let mut note = ReleaseNote::new(0.65);
        assert_eq!(resolve_held_volume(&mut note, 0.65), Some(0.65));
    }

    /// 写入被设备拒绝、快照一动不动：顶到上限就让位，面板不能一直挂着假值。
    #[test]
    fn held_volume_expires_when_snapshot_never_moves() {
        let mut note = ReleaseNote::new(0.9);
        note.at = crate::platform::ago(VOLUME_HOLD_FOR + std::time::Duration::from_millis(1));
        assert_eq!(resolve_held_volume(&mut note, 0.2), None);
    }

    /// 交还判据是「快照对上了」：对不上就一直顶（快照还是旧的），
    /// 一但引擎受理、快照翻成用户要的值，立刻让位 —— 之后两边画的是同一个值。
    #[test]
    fn mute_override_releases_once_snapshot_agrees() {
        let mut note = settled_mute(false);
        assert_eq!(resolve_muted(&mut note, true), Some(false));
        assert_eq!(resolve_muted(&mut note, false), None);
    }

    /// 静音 → **立刻**解除：前一条命令晚一步才被受理，中间快照会一直停在 `true`。
    /// 整段都得顶着 —— 交还一次就是一个显示循环。
    #[test]
    fn mute_override_swallows_quick_toggle_bounce() {
        let mut note = MuteNote::new(false);
        for _ in 0..10 {
            assert_eq!(resolve_muted(&mut note, true), Some(false));
        }
        // 引擎受理之后快照才是新值。
        note.at = crate::platform::ago(HOLD_SETTLE + std::time::Duration::from_millis(20));
        assert_eq!(resolve_muted(&mut note, false), None);
    }

    /// 连按五下：快照在这期间一动不动，显示必须跟着**最后一下**的意图走，
    /// 而且 toggle 的基准也得是显示值（拿快照当基准会连发五条一样的命令）。
    #[test]
    fn rapid_burst_display_follows_last_click() {
        use std::cell::RefCell;
        use std::rc::Rc;
        let map: Rc<RefCell<std::collections::HashMap<String, MuteNote>>> =
            Rc::new(RefCell::new(std::collections::HashMap::new()));
        let real = false; // 引擎还在忙，快照停在「未静音」
        let mut shown = real;
        for _ in 0..5 {
            let want = !shown;
            note_muted(&map, "dev", want);
            shown = shown_muted(&map, "dev", real);
            assert_eq!(shown, want);
        }
    }

    /// 手势刚完的那一小段，连「快照对上了」都不认（命令可能还在队列里）。
    #[test]
    fn mute_override_ignores_agreement_during_settle() {
        let mut note = MuteNote::new(false);
        assert_eq!(resolve_muted(&mut note, false), Some(false));
    }

    #[test]
    fn mute_override_expires() {
        let mut note = MuteNote::new(false);
        note.at =
            crate::platform::ago(MUTE_OVERRIDE_FOR + std::time::Duration::from_millis(1));
        assert_eq!(resolve_muted(&mut note, true), None);
    }

    /// 收起距离按几何算：关掉弹出动画时也得挪出足够远，不能是 0。
    ///
    /// 以前这里读的是 `anim.slide()`，而关掉动画时 `begin_with` 会把它归零 ——
    /// 于是收起变成「挪 0px」：面板逻辑上关了、画面上还留着，失焦和点别处都收不掉。
    #[test]
    fn park_distance_comes_from_geometry_not_from_animation() {
        // 1920×1080，任务栏在下面，面板 380×290 贴右下角留 12px。
        let screen = (0.0, 0.0, 1920.0, 1080.0);
        let frame = (1920.0 - 380.0 - 12.0, 1080.0 - 12.0 - 290.0, 380.0, 290.0);
        let bottom = slide_distance_of(frame, screen, crate::windows::platform::TaskbarEdge::Bottom);
        assert!(
            (bottom - (290.0 + 12.0)).abs() < 0.01,
            "顶边贴住屏幕底要挪「高度 + 底边距」，实际 {bottom}"
        );
        // 任务栏在上：顶边对齐屏幕顶，整块往下滑出去。
        let top_frame = (1920.0 - 380.0 - 12.0, 12.0, 380.0, 290.0);
        let top = slide_distance_of(top_frame, screen, crate::windows::platform::TaskbarEdge::Top);
        assert!((top - (290.0 + 12.0)).abs() < 0.01, "实际 {top}");
        // 左右任务栏按宽度走。
        let left_frame = (12.0, 1080.0 - 290.0 - 12.0, 380.0, 290.0);
        let left = slide_distance_of(left_frame, screen, crate::windows::platform::TaskbarEdge::Left);
        assert!((left - (380.0 + 12.0)).abs() < 0.01, "实际 {left}");
        // 位置还没量出来（全 0）时不硬编一个距离。
        assert_eq!(
            slide_distance_of((0.0, 0.0, 0.0, 0.0), screen, crate::windows::platform::TaskbarEdge::Bottom),
            0.0
        );
    }

    /// 热点卡片念设备名：最多列三台，剩下的报个数，台数以 `clients` 为准。
    #[test]
    fn hotspot_card_lists_device_names() {
        let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();

        // 一台都不连：没有名字，也没有「还有 N 台」。
        assert!(hotspot_device_lines(&[], 0, true).is_empty());

        // 两台、名字都有。
        assert_eq!(
            hotspot_device_lines(&names(&["iPad", "Pixel 8"]), 2, true),
            ["· iPad", "· Pixel 8"]
        );

        // 五台：列三台 + 「还有 2 台」。
        assert_eq!(
            hotspot_device_lines(&names(&["A", "B", "C", "D", "E"]), 5, true),
            ["· A", "· B", "· C", "还有 2 台"]
        );

        // 只报 MAC、没名字的那几台：列表短，但数量照样按 `clients` 报。
        assert_eq!(
            hotspot_device_lines(&names(&["iPad"]), 3, true),
            ["· iPad", "还有 2 台"]
        );
        // 一台名字都没有，也得把台数说出来。
        assert_eq!(hotspot_device_lines(&[], 2, true), ["还有 2 台"]);

        // 英文版同一套。
        assert_eq!(
            hotspot_device_lines(&names(&["A", "B", "C", "D"]), 4, false),
            ["· A", "· B", "· C", "and 1 more"]
        );

        // 名字比 `clients` 还多（两次调用之间刚断开一台）时不能算出负数。
        assert_eq!(
            hotspot_device_lines(&names(&["A", "B", "C", "D"]), 3, true),
            ["· A", "· B", "· C"]
        );
    }
}
