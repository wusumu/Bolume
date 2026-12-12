//! 显示器亮度：DDC/CI 读写，独立线程持有物理显示器句柄。
//!
//! 协议细节照 `E:\Project\AGENT\CODE\ddc-control-main`（ddc 0.2.2 + ddc-winapi 0.2.2）：
//! 亮度就是 MCCS 的 VCP 码 **0x10**，读用 `get_vcp_feature`、写用 `set_vcp_feature`。
//! 对比度是 0x12，这里先把常量留好（设置里将来要加，只需多一条命令）。
//!
//! 为什么不放在 UI 线程：一次 DDC/CI 往返通常 10~40ms，个别显示器要几百毫秒，
//! 直接调会把面板卡住。所以句柄归工作线程所有，界面只收发纯数据 ——
//! 和音频线程（`audio::AudioEngine`）是同一套做法。

use std::{
    rc::Rc,
    sync::{
        Mutex,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

use crate::platform::backlight::Backlight;

use ddc::Ddc;
use ddc_winapi::Monitor;
use windows::Win32::Foundation::{LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_OUTPUT_DESC1, IDXGIFactory1, IDXGIOutput, IDXGIOutput6,
};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
use windows::core::{BOOL, Interface as _};

/// 上一次扫出来的每条亮度通道属于哪块屏（`HMONITOR`），下标就是 `displays` 的序号。
///
/// 光标在哪台、提示条拖的是哪条通道都靠它对号。不能用 `EnumDisplayMonitors` 的
/// 下标：一块屏给不出物理显示器时（笔记本合盖后的内置屏）两边台数会错开。
static ENTRY_SCREENS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

/// 上一次扫描时系统报的全部屏幕句柄。插拔、开合盖子后按它触发整轮重扫。
static KNOWN_SCREENS: Mutex<Vec<isize>> = Mutex::new(Vec::new());

unsafe extern "system" fn collect_handles(
    monitor: HMONITOR,
    _dc: HDC,
    _rect: *mut RECT,
    data: LPARAM,
) -> BOOL {
    let list = unsafe { &mut *(data.0 as *mut Vec<HMONITOR>) };
    list.push(monitor);
    BOOL(1)
}

/// 按 `EnumDisplayMonitors` 的顺序列出所有屏幕句柄。
fn screen_handles() -> Vec<HMONITOR> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect_handles),
            LPARAM(&mut handles as *mut Vec<HMONITOR> as isize),
        )
    };
    handles
}

/// 鼠标所在屏幕的亮度通道序号（0 起）。
///
/// 序号以 `scan()` 那次扫出来的 `ENTRY_SCREENS` 为准（**不**是
/// `EnumDisplayMonitors` 的下标）：一块屏给不出物理显示器时（笔记本合盖后的
/// 内置屏就这样）两边台数会错开，按系统下标数就会落到隔壁屏的通道上。
pub fn monitor_index_at_cursor() -> usize {
    let mut point = POINT::default();
    let target = unsafe {
        if GetCursorPos(&mut point).is_err() {
            return 0;
        }
        MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST)
    };
    index_for_handle(target.0 as isize)
}

/// 这块屏（`HMONITOR` 句柄）的亮度通道序号（0 起）。
///
/// 句柄来自 `platform::monitors`，和 `scan()` 收的那套是同一批。认不出来就落到
/// 第一台：拖了总得调点什么，整条没反应更糟。还没扫过（面板一次都没开）时退回
/// 按枚举顺序数一遍，好歹给个号。
pub fn index_for_handle(handle: isize) -> usize {
    let known = ENTRY_SCREENS
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    if known.is_empty() {
        return screen_handles()
            .iter()
            .position(|candidate| candidate.0 as isize == handle)
            .unwrap_or(0);
    }
    known.iter().position(|known| *known == handle).unwrap_or(0)
}

/// MCCS 的亮度 VCP 码（参考实现用的就是它）。
pub const VCP_BRIGHTNESS: u8 = 0x10;
/// MCCS 的对比度 VCP 码：现在就留好，将来加对比度只需多一条命令。
pub const VCP_CONTRAST: u8 = 0x12;

/// 这块屏（`HMONITOR`）的 GDI 设备名，形如 `\\.\DISPLAY1`。
fn gdi_device_name(handle: HMONITOR) -> Option<String> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    // `MONITORINFOEXW` 的头一段就是 `MONITORINFO`，所以这里能直接转过去。
    let ok = unsafe { GetMonitorInfoW(handle, &mut info as *mut MONITORINFOEXW as *mut MONITORINFO) };
    if !ok.as_bool() {
        return None;
    }
    let len = info
        .szDevice
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(info.szDevice.len());
    Some(String::from_utf16_lossy(&info.szDevice[..len]))
}

/// 正在输出 HDR 信号的屏，返回它们的 GDI 设备名（形如 `\\\\.\\DISPLAY1`）。
///
/// HDR 打开之后系统的色调映射会把背光那点变化吃掉，DDC/CI 的亮度照写不误，
/// 画面上却看不出变化。与其让人拖着条怀疑坏没坏，不如照实标一句「开不了」。
///
/// 判定看 DXGI 报的**当前色彩空间**：HDR 那几档都是 PQ（`G2084`）/ HLG / 线性
/// （`G10`）传输曲线。这里不用 `DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO` ——
/// 实测那一位在 Win11 上常年是「开」：系统给普通 SDR 屏也开着高级色彩（自动色彩
/// 管理），开 / 关 HDR 它都不变，拿它判断会一直标成「开着 HDR」。
fn hdr_screens() -> Vec<String> {
    let mut names = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return names;
    };
    let mut adapter_index = 0;
    loop {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
            break;
        };
        adapter_index += 1;
        let mut output_index = 0;
        loop {
            let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                // 枚举到头（`DXGI_ERROR_NOT_FOUND`）或者这块适配器不肯给，都往下一位。
                break;
            };
            output_index += 1;
            if let Some(name) = hdr_output_name(&output) {
                names.push(name);
            }
        }
    }
    names
}

/// 这台输出开着 HDR 就返回它的 GDI 设备名。
fn hdr_output_name(output: &IDXGIOutput) -> Option<String> {
    let six: IDXGIOutput6 = output.cast().ok()?;
    let desc: DXGI_OUTPUT_DESC1 = unsafe { six.GetDesc1() }.ok()?;
    if !desc.AttachedToDesktop.as_bool() || !is_hdr_color_space(desc.ColorSpace) {
        return None;
    }
    let len = desc
        .DeviceName
        .iter()
        .position(|unit| *unit == 0)
        .unwrap_or(desc.DeviceName.len());
    Some(String::from_utf16_lossy(&desc.DeviceName[..len]))
}

/// 这个色彩空间是不是在走 HDR 那条曲线（PQ / HLG / 线性 scRGB）。
fn is_hdr_color_space(space: windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_TYPE) -> bool {
    use windows::Win32::Graphics::Dxgi::Common::DXGI_COLOR_SPACE_TYPE;
    // HDR 只有这几档：PQ（2084）的四种封装、HLG 的两种、以及 scRGB 线性。
    // 广色域的 SDR（P2020 + gamma 2.2 / 2.4）不算 —— 那种画面亮度照旧跟着背光走。
    matches!(
        space,
        DXGI_COLOR_SPACE_TYPE(1)
            | DXGI_COLOR_SPACE_TYPE(12)
            | DXGI_COLOR_SPACE_TYPE(13)
            | DXGI_COLOR_SPACE_TYPE(14)
            | DXGI_COLOR_SPACE_TYPE(16)
            | DXGI_COLOR_SPACE_TYPE(18)
            | DXGI_COLOR_SPACE_TYPE(19)
    )
}

/// 这块屏开没开 HDR（`screens` 是 `hdr_screens()` 那批 GDI 设备名）。
///
/// 按**设备名**对号，不按下标：内置屏合盖后仍可能留在枚举里但拿不到物理显示器，
/// 按下标对会张冠李戴。
fn screen_is_hdr(handle: isize, screens: &[String]) -> bool {
    gdi_device_name(hmonitor(handle))
        .is_some_and(|name| screens.iter().any(|screen| screen.eq_ignore_ascii_case(&name)))
}

/// `isize` 形式的句柄转回 `HMONITOR`（两边存的是同一个值）。
fn hmonitor(handle: isize) -> HMONITOR {
    HMONITOR(handle as *mut std::ffi::c_void)
}

/// HDR 开关或者屏幕台数变了没有：变了就得整轮重扫。
///
/// 空列表（还没扫过、或者亮度面板压根没开）直接算没变 —— 不能因为「没扫过」
/// 就替人扫一轮，那会白白摸一遍 DDC/CI。
fn hdr_changed(entries: &[Entry]) -> bool {
    if entries.is_empty() {
        return false;
    }
    let current: Vec<isize> = screen_handles()
        .iter()
        .map(|handle| handle.0 as isize)
        .collect();
    let known = KNOWN_SCREENS
        .lock()
        .map(|list| list.clone())
        .unwrap_or_default();
    // 插了一台、拔了一台、合上盖子：都算变了。比的是**集合**，
    // 合盖后拿不到物理显示器的那块屏一直在两边，不会每两秒白扫一轮。
    if current.len() != known.len() || current.iter().any(|handle| !known.contains(handle)) {
        return true;
    }
    let screens = hdr_screens();
    entries
        .iter()
        .any(|entry| entry.hdr != screen_is_hdr(entry.handle, &screens))
}

/// 界面发往工作线程的命令。
#[derive(Clone, Debug)]
pub enum DisplayCommand {
    /// 重新枚举显示器并读一遍亮度（面板弹出时调一次：显示器自己的按钮也可能改过）。
    Refresh,
    /// 只把每台的亮度**重读一遍**，不重新枚举（面板开着期间定时对一次）。
    ///
    /// 显示器硬件按键、别的软件（游戏、显卡面板、笔记本厂商工具）改亮度都
    /// **不会通知任何窗口**，我们只能自己去问。`Refresh` 那个太重 —— 它要重新
    /// `EnumDisplayMonitors` + `GetPhysicalMonitorsFromHMONITOR`（十毫秒级，还会
    /// 把所有句柄换掉），开着面板每两秒来一次不值当。这里只在已有句柄上重读。
    Reread,
    /// 把某台显示器的亮度设成百分比（0..=100）。
    SetBrightness {
        key: String,
        value: u32,
    },
    Shutdown,
}

/// 一台显示器此刻的状态。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayInfo {
    /// 稳定标识：`序号:描述`。序号来自枚举顺序，描述是 dxva2 给的物理显示器名。
    pub key: String,
    pub name: String,
    /// 亮度百分比（0..=100）。`None` = 这台显示器的 DDC/CI 不通（笔记本内屏、
    /// 便宜转接线、或者显示器关着 DDC/CI）。
    pub brightness: Option<u32>,
    /// 这台开着 HDR。开着的时候 DDC/CI 的亮度照写不误，可画面被系统的色调映射
    /// 吃掉了 —— 界面上一律标出来，并且不给调。
    pub hdr: bool,
    /// 这条通道属于哪块屏（`HMONITOR`）。
    ///
    /// 「光标底下那块屏」只能按它认：`key` 里那个序号来自枚举顺序，和设置页 /
    /// 亮度面板里排过的顺序不是一回事，拿序号去猜会调错屏。
    pub handle: isize,
}

impl DisplayInfo {
    /// 能不能调亮度：DDC/CI 读得通、并且没开 HDR。
    ///
    /// 界面上凡是「拖得动 / 点得动 / 套得到」的地方都按它判，别再单独看
    /// `brightness`，否则 HDR 那台会照旧给出一个拖了没反应的条。
    pub fn adjustable(&self) -> bool {
        self.brightness.is_some() && !self.hdr
    }
}

/// 工作线程发回界面的事件。
#[derive(Clone, Debug)]
pub enum DisplayEvent {
    Monitors(Vec<DisplayInfo>),
    /// 枚举都失败了（没有物理显示器句柄），把原因带给界面显示。
    Error(String),
}

pub struct DisplayEngine {
    commands: Sender<DisplayCommand>,
    events: async_channel::Receiver<DisplayEvent>,
}

impl DisplayEngine {
    pub fn spawn() -> Self {
        let (command_tx, command_rx) = channel();
        let (event_tx, event_rx) = async_channel::unbounded();
        std::thread::Builder::new()
            .name("bolume-display".into())
            .spawn(move || run_worker(command_rx, event_tx))
            .expect("无法启动显示器线程");

        Self {
            commands: command_tx,
            events: event_rx,
        }
    }

    pub fn send(&self, command: DisplayCommand) {
        let _ = self.commands.send(command);
    }

    pub fn events(&self) -> async_channel::Receiver<DisplayEvent> {
        self.events.clone()
    }
}

impl Drop for DisplayEngine {
    fn drop(&mut self) {
        let _ = self.commands.send(DisplayCommand::Shutdown);
    }
}

/// 亮度通道：外接屏走 DDC/CI，笔记本内置屏走 `\\.\LCD`。
enum Channel {
    /// 外接屏：DDC/CI（MCCS 的 VCP 0x10）。
    Ddc(Monitor),
    /// 笔记本内置屏：显卡的背光接口，和系统亮度滑块是同一条路。
    Backlight(Rc<Backlight>),
}

/// 工作线程里的一台显示器：通道 + 它的亮度上限。
struct Entry {
    channel: Channel,
    key: String,
    name: String,
    /// 这台显示器自己报的上限（dxva2 的 `maximum`）。取不到时按 100。
    max: u32,
    /// 这台显示器**实测**出来的下限（原始值）。
    ///
    /// VCP 0x10 只报上限，下限得自己量：把亮度写到 0 时显示器会把自己钳到最暗
    /// 那一档，落定后读回来的就是这个值。实测 ROG STRIX XG27AQNGV 报 `max=500`，
    /// 可最暗的一档是 100 —— 按 `0..max` 换算的话「拖到 0%」写 0 被钳成 100、
    /// 读回 20%，滑条就自己弹回去。按 `min..max` 换算，0% 才真的落在这台屏的
    /// 最暗一档。量出来之前是 0。
    min: u32,
    /// 最近一次读到的原始值（不是百分比）。
    raw: u32,
    /// 这一轮到底读没读到。**只代表「刚才那几次读」，不是终身判决**：
    /// DDC/CI 是会闪断的（I2C 上一条命令撞车就报 0xC0262582/83/89，
    /// 显示器打着盹、或者刚开机显卡还没准备好也一样），读不到要接着重试，
    /// 不能把「这一次没读到」当成「这台显示器不支持」。
    readable: bool,
    /// 连续读空了几轮：决定下一次补读隔多久（指数退避）。
    misses: u32,
    /// 这块屏开着 HDR（枚举时问一次；窗口重新枚举会再问）。
    hdr: bool,
    /// 这条通道属于哪块屏（`HMONITOR`）。名字、HDR、光标在哪台屏上都按它认，
    /// 不按序号 —— 序号会因为某块屏给不出物理显示器而错位。
    handle: isize,
}

impl Entry {
    fn info(&self) -> DisplayInfo {
        DisplayInfo {
            key: self.key.clone(),
            name: self.name.clone(),
            brightness: self.readable.then(|| percent_of(self.raw, self.min, self.max)),
            hdr: self.hdr,
            handle: self.handle,
        }
    }

    /// 读一次，把结果落回自己身上。
    fn reread(&mut self) -> bool {
        let read = match &mut self.channel {
            Channel::Ddc(monitor) => read_stable(monitor),
            Channel::Backlight(backlight) => backlight
                .read()
                .map(|index| (index, backlight.max_index())),
        };
        match read {
            Some((value, maximum)) => {
                // `maximum` 没报（0）或者报成 1 时按 0..100 处理。
                self.max = scale_max(u32::from(maximum));
                // 上限换了（换线、驱动重报）的话，以前量到的下限可能就不成立了。
                if self.min >= self.max {
                    self.min = 0;
                }
                self.raw = u32::from(value);
                self.readable = true;
                self.misses = 0;
                true
            }
            None => {
                self.readable = false;
                self.misses = self.misses.saturating_add(1);
                false
            }
        }
    }
}

/// 原始值换百分比。
///
/// 参考实现直接把亮度当 0..100 用（`num.min(100)`）；绝大多数显示器报的
/// `maximum` 也正好是 100，所以两种算法在这些机器上完全一致。
/// 少数显示器上限不是 100（有的按 0..255 报），按比例换算才不会写越界。
///
/// **下限是量出来的，不是报的**（见 `Entry::min`）。显示器最暗那一档常常不是 0：
/// ROG STRIX XG27AQNGV 的量程是 100..500。按 `0..max` 换算的话「拖到 0%」
/// 写下去的 0 会被屏钳成 100、读回 20%、滑条自己弹回去；按 `min..max` 换算，
/// 0% 才真的落在这台屏的最暗一档。
fn percent_of(raw: u32, min: u32, max: u32) -> u32 {
    let (min, max) = scale_range(min, max);
    let raw = raw.clamp(min, max);
    (((raw - min) as f32 / (max - min) as f32) * 100.0).round() as u32
}

/// 百分比换原始值，写回显示器用。
fn raw_of(percent: u32, min: u32, max: u32) -> u32 {
    let (min, max) = scale_range(min, max);
    let span = (max - min) as f32;
    min + ((percent.min(100) as f32 / 100.0) * span).round() as u32
}

/// 显示器报的上限：`0` / `1` 这种明显不是量程的值按 100 处理 ——
/// 拿 1 当上限的话任何读数都会算成 100%，等于把亮度钉死在最大。
fn scale_max(max: u32) -> u32 {
    if max <= 1 { 100 } else { max }
}

/// 把量程规整成能除的形状：上限走 `scale_max`，下限必须**严格小于**上限。
/// 下限顶到上限（量错了、或者上限被重新报成很小的数）时退回 `0..max`，
/// 不能让它把整个量程压成 0。
fn scale_range(min: u32, max: u32) -> (u32, u32) {
    let max = scale_max(max);
    let min = if min >= max { 0 } else { min };
    (min, max)
}

/// 读空之后隔多久补读：0.7s 起、每次翻倍、最多 20s 一次。
const RETRY_FIRST: Duration = Duration::from_millis(700);
const RETRY_CAP: Duration = Duration::from_millis(20_000);

/// **一台都没枚举到**时隔多久重扫一遍：2s 起、每次翻倍、最多 30s。
///
/// 和上面那档分开是因为代价不一样：补读只碰已经拿到的句柄，重扫要重新走一遍
/// `EnumDisplayMonitors` + `GetPhysicalMonitorsFromHMONITOR`。
const RESCAN_FIRST: Duration = Duration::from_secs(2);
const RESCAN_CAP: Duration = Duration::from_secs(30);

/// 两次 DDC/CI 往返之间要喘口气。
///
/// 实测（ROG XG279Q，DisplayPort）：连着发的读里有四分之一左右会报
/// `0xC0262582 / 0xC0262583 / 0xC0262589`（I2C 收发出错），隔几十毫秒再发就基本不再出错。
/// 上一条刚失败时立刻再发，几乎必然再失败 —— 所以重试之间必须留间隔，
/// 光靠「多试几次」是不够的。
const DDC_GAP: Duration = Duration::from_millis(40);

/// 一笔写下去之后隔多久才回读：DDC 的写入要六十毫秒上下才在显示器那边生效，
/// 回读太早读到的是旧值（会被当成「这台屏的下限」记错）。
const DDC_SETTLE: Duration = Duration::from_millis(120);

/// 第 `misses` 次读空之后，下一次补读等多久。
fn retry_delay(misses: u32) -> Duration {
    let mut delay = RETRY_FIRST;
    for _ in 1..misses {
        delay = (delay * 2).min(RETRY_CAP);
    }
    delay.min(RETRY_CAP)
}

/// 下一次补读的时间点。全都读得到就不用补，返回 `None`。
fn next_retry(entries: &[Entry]) -> Option<Instant> {
    entries
        .iter()
        .filter(|entry| !entry.readable)
        .map(|entry| entry.misses)
        .max()
        .map(|misses| Instant::now() + retry_delay(misses))
}

/// 一台都调不动：列表是空的，**或者**扫到了却一条亮度都读不出来。
///
/// 后一种是开机那阵子的常见形态 —— 枚举时显示器还没醒，拿到手的 DDC 句柄等于
/// 死的，之后对着这批句柄补读到天荒地老也读不出东西（显示器醒了也不会自己把
/// 句柄救活）。这种时候只能重新枚举：`scan` 会重新拿句柄、重新对号。
fn all_blind(entries: &[Entry]) -> bool {
    entries.iter().all(|entry| !entry.readable)
}

/// 第 `misses` 次**一台都没扫到**之后，隔多久重扫。
fn rescan_delay(misses: u32) -> Duration {
    let mut delay = RESCAN_FIRST;
    for _ in 1..misses {
        delay = (delay * 2).min(RESCAN_CAP);
    }
    delay.min(RESCAN_CAP)
}

/// 补读那几台读不到的。
fn retry_unreadable(entries: &mut [Entry]) {
    let mut first = true;
    for entry in entries.iter_mut().filter(|entry| !entry.readable) {
        if !first {
            std::thread::sleep(DDC_GAP);
        }
        first = false;
        entry.reread();
    }
}

/// 把**读得通**的那几台亮度重读一遍（定时对表用，不碰读不通的那些）。
///
/// 读不通的留给 `retry_unreadable` 按自己的节奏补，别混在一起 —— 一台不通的屏
/// 每次重读都要白等一整套超时，面板开着时两秒一轮会把别的屏也拖慢。
fn reread_readable(entries: &mut [Entry]) {
    let mut first = true;
    for entry in entries.iter_mut().filter(|entry| entry.readable) {
        if !first {
            std::thread::sleep(DDC_GAP);
        }
        first = false;
        entry.reread();
    }
}

/// HDR 开关多久对一次。
///
/// 系统设置里那个「使用 HDR」不会给任何窗口发消息，只能自己定时看一眼；
/// 只查色彩空间不碰 DDC/CI，一次一毫秒以内，两秒一轮不算负担。
const HDR_POLL: Duration = Duration::from_millis(2_000);

/// 把队列里攒着的亮度命令并进 `pending` —— **按 key 分开攒**。
///
/// 同一个 key 只留最后一档：拖动滑条、长按快捷键时队列里会压着好几档，一次
/// DDC 写要几十毫秒，中间那些落下去就已经过时了。不同的 key 各留一条：中键把
/// 预设套给所有屏时，那是**同时要写的好几台**，谁也不能顶掉谁 —— 一个槽位全
/// 装成「最后一条」，就会出现「界面都变了、屏幕只动了一台」。
///
/// 返回 `None` = 收到 `Shutdown`，调用方直接退出；`Some(true)` = 后面还压着
/// 一次 `Refresh`。
fn merge_pending(
    commands: &Receiver<DisplayCommand>,
    pending: &mut Vec<(String, u32)>,
) -> Option<bool> {
    let mut refresh = false;
    while let Ok(command) = commands.try_recv() {
        match command {
            DisplayCommand::SetBrightness { key, value } => {
                match pending.iter_mut().find(|(queued, _)| *queued == key) {
                    Some(slot) => slot.1 = value,
                    None => pending.push((key, value)),
                }
            }
            DisplayCommand::Refresh => refresh = true,
            // 攒在队列里的重读没有意义：这一轮写完本来就会把真实值 emit 一遍。
            DisplayCommand::Reread => {}
            DisplayCommand::Shutdown => return None,
        }
    }
    Some(refresh)
}

fn run_worker(commands: Receiver<DisplayCommand>, events: async_channel::Sender<DisplayEvent>) {
    let mut entries: Vec<Entry> = Vec::new();
    // 排着一次补读；`None` = 所有显示器都读得通，不用补。
    let mut retry_at: Option<Instant> = None;
    // 连着几次**一台都没扫到**：开机那阵子 `scan` 可能什么都给不出来（显卡刚上电、
    // 显示器还在打盹、DDC/CI 那条 I2C 还没醒），这时候没有 entry 就没有补读，
    // 之后会一直空着 —— 用户看到的就是「刚开机的面板里没有亮度条，重启程序才有」。
    let mut empty_misses: u32 = 0;
    let mut hdr_at = Instant::now() + HDR_POLL;

    loop {
        // 有显示器读不到就先排个补读、HDR 状态要定时对：到点了就算没有命令也醒一次。
        let wait = {
            let now = Instant::now();
            let mut next = hdr_at;
            if let Some(at) = retry_at {
                if at < next {
                    next = at;
                }
            }
            next.saturating_duration_since(now)
        };
        let command = match commands.recv_timeout(wait) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };

        match command {
            // 定时醒：补读到点就补读，HDR 状态变了就整轮重扫。
            None => {
                let now = Instant::now();
                if retry_at.is_some_and(|at| at <= now) {
                    if all_blind(&entries) {
                        // 一台都读不出来：重扫（空列表没有句柄可补；有句柄但全读
                        // 不出，那批句柄多半已经死了，见 `all_blind`）。
                        entries = rescan(&entries, &events);
                        empty_misses = if all_blind(&entries) {
                            empty_misses.saturating_add(1)
                        } else {
                            0
                        };
                        if crate::platform::hotkey::trace_enabled() {
                            let readable = entries.iter().filter(|e| e.readable).count();
                            crate::platform::hotkey::trace(&format!(
                                "亮度重扫：{} 通道 / {} 条读得出（第 {empty_misses} 次空扫）",
                                entries.len(),
                                readable
                            ));
                        }
                    } else {
                        retry_unreadable(&mut entries);
                        emit(&events, &entries);
                    }
                }
                if now >= hdr_at {
                    hdr_at = now + HDR_POLL;
                    if hdr_changed(&entries) {
                        entries = rescan(&entries, &events);
                        empty_misses = 0;
                    }
                }
            }
            Some(DisplayCommand::Shutdown) => return,
            Some(DisplayCommand::Refresh) => {
                entries = rescan(&entries, &events);
                empty_misses = 0;
            }
            // 面板开着期间的定时对表：外部（显示器按键 / 别的软件）改过亮度，
            // 这里重读一遍，变了就 `emit` 出去。
            Some(DisplayCommand::Reread) => {
                if all_blind(&entries) {
                    // 一条都读不通：说明句柄已经废了（换线 / 显示器刚醒），
                    // 重读没意义，老老实实重扫一次。
                    entries = rescan(&entries, &events);
                    empty_misses = 0;
                } else {
                    reread_readable(&mut entries);
                    if crate::platform::hotkey::trace_enabled() {
                        let line = entries
                            .iter()
                            .map(|entry| {
                                format!(
                                    "{}={}/{}={}%",
                                    entry.key,
                                    entry.raw,
                                    entry.max,
                                    percent_of(entry.raw, entry.min, entry.max)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" ");
                        crate::platform::hotkey::trace(&format!("Reread -> {line}"));
                    }
                    emit(&events, &entries);
                }
            }
            Some(DisplayCommand::SetBrightness { key, value }) => {
                // 写之前先并一次：连按快捷键时队列里会压着好几档，一次 DDC 写要
                // 六十毫秒，中间那些值落下去就已经过时了 —— 白写，而且亮度会
                // 一格一格地追、越落越远（长按时那种「拖不动」的手感就是这么来的）。
                let mut pending = vec![(key, value)];
                let mut refresh_after = false;
                let Some(refresh) = merge_pending(&commands, &mut pending) else {
                    return;
                };
                refresh_after |= refresh;
                // 这一轮真正写下去的档位（key / 百分比 / 实际写下去的原始值）：
                // 写完要拿来回读、比对这台屏的下限。
                let mut written: Vec<(String, u32, u32)> = Vec::new();
                loop {
                    // 攒下的每一台都写掉，一台都不能少。
                    for (key, value) in pending.iter() {
                        if let Some(raw) = apply(&mut entries, key, *value) {
                            // 同一个 key 只留最后一档：前面几档早就被顶掉了。
                            written.retain(|(known, _, _)| known != key);
                            written.push((key.clone(), *value, raw));
                        }
                        // 先把新值回给界面：DDC 写入有延迟，等下一次读回再刷新会明显滞后。
                        emit(&events, &entries);
                    }

                    // 拖动滑条 / 长按时队列里会继续压着一串值，同一个 key 只写最后一个
                    // —— 一次 DDC 写就要几十毫秒，逐条写等于让亮度追着鼠标跑却越落越远。
                    pending.clear();
                    let Some(refresh) = merge_pending(&commands, &mut pending) else {
                        return;
                    };
                    refresh_after |= refresh;
                    if pending.is_empty() {
                        break;
                    }
                }
                // 落定后回读一次：显示器可能把写不下去的低值抬到了自己的下限，
                // 量到了就按新量程重写，否则滑条停在 0% 而画面没动。
                if !written.is_empty() && settle_floors(&mut entries, &written) {
                    emit(&events, &entries);
                }
                if refresh_after {
                    entries = rescan(&entries, &events);
                    empty_misses = 0;
                }
            }
        }

        retry_at = if all_blind(&entries) {
            // 空着也排一次：开机早期扫不到东西非常常见，不能就这么收手。
            Some(Instant::now() + rescan_delay(empty_misses))
        } else {
            next_retry(&entries)
        };
    }
}

/// 界面上这台屏叫什么：驱动报的能用就用，只报通用名时换成 EDID 里的型号。
///
/// `model` 是**这块屏自己**的真型号（`platform::monitors::screens()` 按句柄给的），
/// 不是「按序号猜的隔壁屏」的。
fn display_name(index: usize, reported: &str, model: Option<&str>) -> String {
    if reported.trim().is_empty() {
        return model
            .filter(|model| !model.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("显示器 {}", index + 1));
    }
    match model {
        Some(model)
            if crate::platform::monitors::is_generic_name(reported.trim())
                && !model.trim().is_empty() =>
        {
            model.to_string()
        }
        _ => reported.to_string(),
    }
}

/// 枚举显示器并读出各自亮度。句柄留在 `Entry` 里，下次写就不用重新枚举。
///
/// 一条通道对应一块屏的一台物理显示器，**按 `HMONITOR` 对号**：
/// `EnumDisplayMonitors` 里的屏和 `GetPhysicalMonitorsFromHMONITOR` 给的物理
/// 显示器不保证一一对应（笔记本合盖后内置屏还在枚举里，却拿不到物理显示器），
/// 按下标配对会把外接屏的名字和 HDR 标成内置屏的。
/// 这块屏能不能当内置屏、走 `\\.\LCD` 的背光通道。
///
/// 认它是内置屏有两条路，都得先过「这块屏一条亮度都读不出来」这道坎：
///
/// 1. 活动路径报成内嵌接口（eDP / LVDS / INTERNAL），并且这个源推的就是它
///    自己挂的那块面板（`own_target`）；
/// 2. 连一台物理显示器都拿不到（面板根本没接 I2C 那条线）。**技术无关**：
///    有的驱动把 eDP 也报成 `DISPLAYPORT_EXTERNAL`，只看接口技术会漏掉。
///
/// 反过来最常见的误判是：内置屏被关掉之后，那个源还挂着笔记本面板的节点
/// （名字、EDID 都是笔记本屏的），画面却送到了外接屏上。这时 `own_target`
/// 是 `false`，DDC/CI 读写的是外接屏 —— 绝不能因为「节点看着像笔记本屏」
/// 就去拧笔记本的背光。
fn is_internal_panel(
    own_target: bool,
    ddc_seen: usize,
    ddc_readable: bool,
    embedded: &[String],
    device: &str,
    taken: bool,
) -> bool {
    if taken || ddc_readable || !own_target {
        return false;
    }
    embedded.iter().any(|known| known.eq_ignore_ascii_case(device)) || ddc_seen == 0
}

/// 重新枚举一遍，但把已经量到的下限带过去。
///
/// 下限是实测出来的硬件事实（见 `Entry::min`），重扫一次不该忘 —— 忘了下次拖到
/// 0 又要写一次会被钳的值，那一笔会让「0%」短暂落空。
fn rescan(old: &[Entry], events: &async_channel::Sender<DisplayEvent>) -> Vec<Entry> {
    let mut fresh = scan(events);
    for entry in fresh.iter_mut() {
        if let Some(known) = old.iter().find(|known| known.key == entry.key) {
            // 上限可能已经变了，量到的下限不成立就别带。
            if known.min < entry.max {
                entry.min = known.min;
            }
        }
    }
    fresh
}

fn scan(events: &async_channel::Sender<DisplayEvent>) -> Vec<Entry> {
    let screens = crate::platform::monitors::screens();
    // DDC 那边的句柄类型是 `winapi` 的，和 `windows` 的不是一个东西 —— 拿它的
    // 枚举结果按值（`isize`）和上面那份对号，不必在两种句柄之间转换。
    let hmons: Vec<(isize, _)> = match ddc_winapi::enumerate_monitors() {
        Ok(list) => list.into_iter().map(|hmon| (hmon as isize, hmon)).collect(),
        Err(error) => {
            let _ = events.send_blocking(DisplayEvent::Error(format!("无法枚举显示器：{error}")));
            return Vec::new();
        }
    };
    let hdr_screens = hdr_screens();
    // 内嵌接口的源：内置屏的**候选**，不是结论。厂商驱动会把外接 DisplayPort
    // 也报成 `DISPLAYPORT_EMBEDDED`（实测一台 RTX 5090 笔记本就这样），所以
    // 还要过两道才认：这块屏的 DDC/CI 读不出亮度，并且它推的就是自己挂的那台
    // 显示器（不是内置屏关掉之后留下的空壳节点）。
    let embedded = crate::platform::backlight::embedded_sources();
    let mut backlight: Option<Rc<Backlight>> = None;
    // `\\.\LCD` 全系统只有一条，只给一台屏用。
    let mut backlight_taken = false;
    let mut entries = Vec::with_capacity(screens.len());
    let mut handles = Vec::with_capacity(screens.len());
    for (index, screen) in screens.iter().enumerate() {
        let handle = screen.handle;
        let hdr = screen_is_hdr(handle, &hdr_screens);
        let start = entries.len();
        let mut ddc_seen = 0usize;
        // 先走 DDC/CI：外接屏都在这条路上。
        if let Some(hmon) = hmons
            .iter()
            .find(|(known, _)| *known == handle)
            .map(|(_, hmon)| *hmon)
        {
            match ddc_winapi::get_physical_monitors_from_hmonitor(hmon) {
                Ok(physical) => {
                    ddc_seen = physical.len();
                    for physical in physical {
                        let monitor = unsafe { Monitor::new(physical) };
                        let reported = monitor.description();
                        let name = display_name(index, &reported, screen.model.as_deref());
                        // key 一直用驱动报的原文：名字换成型号之后，以前存的别名还认得出来。
                        let key = if reported.trim().is_empty() {
                            format!("{index}:{name}")
                        } else {
                            format!("{index}:{reported}")
                        };
                        let mut entry = Entry {
                            channel: Channel::Ddc(monitor),
                            key,
                            name,
                            max: 100,
                            min: 0,
                            raw: 0,
                            readable: false,
                            misses: 0,
                            hdr,
                            handle,
                        };
                        entry.reread();
                        entries.push(entry);
                        handles.push(handle);
                    }
                }
                Err(error) => {
                    if log::log_enabled!(log::Level::Debug) {
                        log::debug!("拿不到这块屏的物理显示器（{}）：{error}", screen.device);
                    }
                }
            }
        }
        // 内置屏（笔记本面板）不接 MCCS，DDC/CI 一条都读不出来 —— 这是它和
        // 「一块 DDC 恰好闪断的外接屏」的区别所在。
        let readable = entries[start..].iter().any(|entry| entry.readable);
        if !is_internal_panel(
            screen.own_target,
            ddc_seen,
            readable,
            &embedded,
            &screen.device,
            backlight_taken,
        ) {
            continue;
        }
        if backlight.is_none() {
            backlight = Backlight::open().map(Rc::new);
        }
        let Some(shared) = backlight.clone() else {
            continue;
        };
        let name = display_name(index, &screen.name, screen.model.as_deref());
        let mut entry = Entry {
            channel: Channel::Backlight(shared),
            key: format!("{index}:{name}"),
            name,
            max: 100,
            // 背光走的是 `\\.\LCD` 的索引，0 就是真正的最暗，没有下限可量。
            min: 0,
            raw: 0,
            readable: false,
            misses: 0,
            // 背光调的是真背光，开着 HDR 也照样有效 —— 「HDR 不给调」那条限制
            // 是给 DDC 的色调映射留的，别把笔记本屏一起锁死。
            hdr: false,
            handle,
        };
        if !entry.reread() {
            continue;
        }
        // 这块屏那几条读不出的 DDC 通道换成背光这一条，别同屏挂两条。
        entries.truncate(start);
        handles.truncate(start);
        entries.push(entry);
        handles.push(handle);
        backlight_taken = true;
    }
    remember_screens(&handles, &screens);
    emit(events, &entries);
    entries
}

/// 诊断用：把亮度这条链路上的三层信息摊开写出来。
///
/// 用户报「笔记本外接屏顶着内置屏的名字」「内置屏调不了亮度」时，我们看不到他的
/// 机器，只能靠这份报告判断是哪一层对不上：系统枚举到几块屏、DDC 给了几台物理
/// 显示器、最后界面上拿到的是哪条。只在 `--diag-displays` 里用。
pub fn diag_report() -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    let _ = writeln!(
        out,
        "Bolume {} / {} build {} / {}",
        crate::version(),
        if crate::platform::winver::is_windows_11() {
            "Windows 11"
        } else {
            "Windows 10"
        },
        crate::platform::winver::build_number(),
        std::env::consts::ARCH
    );
    if let Ok(exe) = std::env::current_exe() {
        let _ = writeln!(out, "exe: {}", exe.display());
        // 用户手里是哪一版：版本号一样时靠修改时间和大小分辨（诊断包里最常问的一句）。
        if let Ok(meta) = std::fs::metadata(&exe) {
            let when = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|since| {
                    // 不加时间库：按 UTC 秒数报，能对上文件时间就够。
                    format!("{} 秒（Unix 时间，UTC）", since.as_secs())
                })
                .unwrap_or_else(|| "?".into());
            let _ = writeln!(out, "exe 大小={} 字节，修改时间={when}", meta.len());
        }
    }
    let (width, height) = unsafe {
        (
            windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                windows::Win32::UI::WindowsAndMessaging::SM_CXVIRTUALSCREEN,
            ),
            windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(
                windows::Win32::UI::WindowsAndMessaging::SM_CYVIRTUALSCREEN,
            ),
        )
    };
    let _ = writeln!(out, "虚拟桌面: {width}×{height}");

    let _ = writeln!(out, "\n{}", crate::platform::monitors::diag_report());

    let _ = writeln!(out, "── DXGI 输出（HDR 判定用）");
    match unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
        Ok(factory) => {
            let mut adapter_index = 0;
            loop {
                let Ok(adapter) = (unsafe { factory.EnumAdapters1(adapter_index) }) else {
                    break;
                };
                adapter_index += 1;
                let description = unsafe { adapter.GetDesc1() }
                    .map(|desc| {
                        let len = desc
                            .Description
                            .iter()
                            .position(|unit| *unit == 0)
                            .unwrap_or(desc.Description.len());
                        String::from_utf16_lossy(&desc.Description[..len])
                    })
                    .unwrap_or_default();
                let _ = writeln!(out, "  适配器[{adapter_index}] {description:?}");
                let mut output_index = 0;
                loop {
                    let Ok(output) = (unsafe { adapter.EnumOutputs(output_index) }) else {
                        break;
                    };
                    output_index += 1;
                    let Ok(six) = output.cast::<IDXGIOutput6>() else {
                        let _ = writeln!(out, "    输出[{output_index}] 拿不到 IDXGIOutput6");
                        continue;
                    };
                    let Ok(desc) = (unsafe { six.GetDesc1() }) else {
                        let _ = writeln!(out, "    输出[{output_index}] GetDesc1 失败");
                        continue;
                    };
                    let len = desc
                        .DeviceName
                        .iter()
                        .position(|unit| *unit == 0)
                        .unwrap_or(desc.DeviceName.len());
                    let name = String::from_utf16_lossy(&desc.DeviceName[..len]);
                    let _ = writeln!(
                        out,
                        "    输出[{output_index}] {name:?} 桌面={} 色彩空间={} HDR={}",
                        desc.AttachedToDesktop.as_bool(),
                        desc.ColorSpace.0,
                        is_hdr_color_space(desc.ColorSpace)
                    );
                }
            }
        }
        Err(error) => {
            let _ = writeln!(out, "  建工厂失败：{error}");
        }
    }

    let _ = writeln!(out, "\n── DDC/CI 物理显示器（按 HMONITOR 对号）");
    match ddc_winapi::enumerate_monitors() {
        Ok(list) => {
            let _ = writeln!(out, "   ddc 枚举到 {} 个 HMONITOR", list.len());
            for hmon in list {
                let handle = hmon as isize;
                let device = gdi_device_name(hmonitor(handle)).unwrap_or_default();
                let _ = writeln!(out, "   [0x{handle:X}] {device}");
                match ddc_winapi::get_physical_monitors_from_hmonitor(hmon) {
                    Ok(physical) => {
                        let _ = writeln!(out, "      物理显示器 {} 台", physical.len());
                        for physical in physical {
                            let mut monitor = unsafe { Monitor::new(physical) };
                            let description = monitor.description();
                            let read = monitor.get_vcp_feature(VCP_BRIGHTNESS);
                            let _ = writeln!(
                                out,
                                "      描述={description:?} 亮度={:?}",
                                read.map(|value| (value.value(), value.maximum()))
                                    .map_err(|error| error.to_string())
                            );
                        }
                    }
                    Err(error) => {
                        let _ = writeln!(out, "      GetPhysicalMonitors 失败：{error}");
                    }
                }
            }
        }
        Err(error) => {
            let _ = writeln!(out, "   ddc 枚举失败：{error}");
        }
    }

    let _ = writeln!(out, "\n── 背光与显示路径\n{}", crate::platform::backlight::diag_report());

    // 真的跑一遍生产用的 `scan`：界面拿到的就是这一份。
    let (events, receiver) = async_channel::bounded(8);
    let entries = scan(&events);
    drop(events);
    while let Ok(event) = receiver.try_recv() {
        if let DisplayEvent::Error(message) = event {
            let _ = writeln!(out, "\n[scan 报错] {message}");
        }
    }
    let _ = writeln!(out, "── 最终条目（亮度面板与设置页看到的就是这些）");
    for entry in &entries {
        let _ = writeln!(
            out,
            "  name={:?} key={:?} 通道={} 可读={} 值={}/{}（量程 {}..{}） HDR={} handle=0x{:X}",
            entry.name,
            entry.key,
            match entry.channel {
                Channel::Ddc(_) => "DDC/CI",
                Channel::Backlight(_) => "背光(\\\\.\\LCD)",
            },
            entry.readable,
            entry.raw,
            percent_of(entry.raw, entry.min, entry.max),
            entry.min,
            entry.max,
            entry.hdr,
            entry.handle
        );
    }
    if entries.is_empty() {
        let _ = writeln!(out, "  （一条都没有）");
    }
    out
}

/// 记下这次扫出来的通道次序和系统报的屏，供「光标在哪台」和插拔检测用。
fn remember_screens(handles: &[isize], screens: &[crate::platform::monitors::MonitorInfo]) {    if let Ok(mut entry_screens) = ENTRY_SCREENS.lock() {
        *entry_screens = handles.to_vec();
    }
    if let Ok(mut known) = KNOWN_SCREENS.lock() {
        *known = screens.iter().map(|screen| screen.handle).collect();
    }
}

/// 读一次亮度，读到「两次一致」才算数。
///
/// 真机上直接读并不可靠：ASUS ROG XG279Q 上限明明是 100，偶尔会读回 250，
/// 换算出来就是 40% 这种假值；ROG STRIX 那边也偶尔报 I2C 错误。
/// 所以连读两次互相对上才采信，最坏多花几十毫秒 —— 只在 `Refresh` 时发生，不拖界面。
fn read_stable(monitor: &mut Monitor) -> Option<(u16, u16)> {
    let mut last: Option<(u16, u16)> = None;
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(DDC_GAP);
        }
        match monitor.get_vcp_feature(VCP_BRIGHTNESS) {
            Ok(value) => {
                let now = (value.value(), value.maximum());
                if last == Some(now) {
                    return Some(now);
                }
                last = Some(now);
            }
            Err(error) => {
                if log::log_enabled!(log::Level::Debug) {
                    log::debug!("DDC 读亮度失败（第 {} 次）：{error}", attempt + 1);
                }
            }
        }
    }
    // 四次都没对上一次：退一步用最后一次读到的，总比显示「不支持」强。
    if last.is_none() && log::log_enabled!(log::Level::Debug) {
        log::debug!("DDC 读亮度：这台显示器 4 次都没应答");
    }
    last
}

/// 把某个 key 的亮度写下去；写成功返回**实际写下去的原始值**。
fn apply(entries: &mut [Entry], key: &str, percent: u32) -> Option<u32> {
    let entry = entries.iter_mut().find(|entry| entry.key == key)?;
    // 开着 HDR 的屏不让写：写下去画面不变，界面却显示「已调到 40%」，等于骗人。
    // （界面那边本来就按 `adjustable()` 禁掉了，这里是第二道闸。）
    if entry.hdr {
        return None;
    }
    // 上一次扫描没读到，不代表这台不能写：写之前先补读一次。
    // （显示器刚醒、显卡刚初始化完的那一下读不到很正常，直接放弃就是「拖不动」。）
    if !entry.readable && !entry.reread() {
        return None;
    }
    write_percent(entry, percent)
}

/// 按这台屏当前的量程写一个百分比；写成功返回实际写下去的原始值。
fn write_percent(entry: &mut Entry, percent: u32) -> Option<u32> {
    let raw = raw_of(percent, entry.min, entry.max);
    let written = match &mut entry.channel {
        Channel::Ddc(monitor) => monitor
            .set_vcp_feature(VCP_BRIGHTNESS, raw as u16)
            .is_ok(),
        Channel::Backlight(backlight) => backlight.write(raw as u16),
    };
    if written {
        entry.raw = raw;
        Some(raw)
    } else {
        None
    }
}

/// 写完之后等一等，回读看显示器有没有把值抬上来；量到下限就按新量程重写一次。
///
/// 显示器的最暗一档常常不是 0：把 0 写进 VCP 0x10 会被它钳到下限，落定后读回来
/// 是个大于 0 的值 —— 那就是这台屏的实测下限。**量到了必须重写**，否则滑条停在
/// 0% 而画面一点没动，「亮度调到 0 但实际没变化」就是这么来的。
///
/// 返回有没有重写过（重写过要再 `emit` 一次给界面）。
fn settle_floors(entries: &mut [Entry], written: &[(String, u32, u32)]) -> bool {
    // 一条都不值得等就别等 —— 这一步要两百毫秒上下，拖滑条时白白拖慢手感。
    let mut todo: Vec<(&String, u32, u32)> = Vec::new();
    for (key, percent, raw) in written {
        if let Some(entry) = entries.iter().find(|entry| entry.key == *key) {
            if needs_settle(entry, *raw) {
                todo.push((key, *percent, *raw));
            }
        }
    }
    if todo.is_empty() {
        return false;
    }
    // DDC 写要六十毫秒上下才在显示器那边生效，回读太早会读到旧值。
    std::thread::sleep(DDC_SETTLE);
    let mut rewritten = false;
    for (key, percent, raw) in todo {
        let Some(entry) = entries.iter_mut().find(|entry| entry.key == *key) else {
            continue;
        };
        if !entry.reread() {
            continue;
        }
        let first = entry.raw;
        // 两次读到同一个值才算落定：一次可能正好卡在渐变中间。
        std::thread::sleep(DDC_GAP);
        if !entry.reread() || entry.raw != first {
            continue;
        }
        let Some(floor) = floor_from_readback(entry.raw, raw, entry.max) else {
            continue;
        };
        if crate::platform::hotkey::trace_enabled() {
            crate::platform::hotkey::trace(&format!(
                "亮度疑似下限：{} 写 {raw} 读回 {floor}（量程 {}..{}），再往下试一档确认",
                entry.key, entry.min, entry.max
            ));
        }
        // 再往下写一档确认：真是下限的话写 `floor - 1` 读回来还得是 floor；
        // 读回来更低说明刚才那笔只是回读滞后，不能把它当下限（否则 0% 会停在
        // 一个根本不是最暗的档位上）。
        if !confirm_floor(entry, floor) {
            continue;
        }
        entry.min = floor;
        if crate::platform::hotkey::trace_enabled() {
            crate::platform::hotkey::trace(&format!(
                "亮度下限：{} = {}（量程 {}..{}）",
                entry.key, entry.min, entry.min, entry.max
            ));
        }
        if write_percent(entry, percent).is_some() {
            rewritten = true;
        }
    }
    rewritten
}

/// 往「疑似下限」再下一档写一次，看显示器是不是真钳在那儿。
fn confirm_floor(entry: &mut Entry, floor: u32) -> bool {
    let probe = floor.saturating_sub(1);
    if probe == floor {
        return false;
    }
    let wrote = match &mut entry.channel {
        Channel::Ddc(monitor) => monitor
            .set_vcp_feature(VCP_BRIGHTNESS, probe as u16)
            .is_ok(),
        Channel::Backlight(backlight) => backlight.write(probe as u16),
    };
    if !wrote {
        return false;
    }
    std::thread::sleep(DDC_SETTLE);
    entry.reread() && entry.raw == floor
}

/// 这一笔写下去有没有可能被显示器钳到下限，值得等一趟回读。
///
/// 只有写到量程下四分之一才可能被钳；已经量到过下限、而这一笔又写在下限之上，
/// 就不可能被钳。
fn needs_settle(entry: &Entry, written_raw: u32) -> bool {
    if written_raw.saturating_mul(4) > entry.max {
        return false;
    }
    if entry.min > 0 && written_raw >= entry.min {
        return false;
    }
    true
}

/// 纯换算：这次回读有没有给出下限。
///
/// VCP 0x10 只报上限，下限只能这么量：写下去的比读回来的小，说明显示器把值
/// 抬到了自己最暗那一档。两道理性闸 —— 下限不该高过半个量程（多半是回读还没
/// 落定），也不该顶到上限（那说明这屏压根不接收写入）。
fn floor_from_readback(seen: u32, asked: u32, max: u32) -> Option<u32> {
    let max = scale_max(max);
    if seen <= asked || seen >= max || seen > max / 2 {
        return None;
    }
    Some(seen)
}

fn emit(events: &async_channel::Sender<DisplayEvent>, entries: &[Entry]) {
    let list: Vec<DisplayInfo> = entries.iter().map(Entry::info).collect();
    let _ = events.send_blocking(DisplayEvent::Monitors(list));
}

#[cfg(test)]
mod tests {
    use super::{
        DisplayCommand, RESCAN_CAP, RESCAN_FIRST, RETRY_CAP, RETRY_FIRST, display_name,
        floor_from_readback, is_internal_panel, merge_pending, percent_of, raw_of, rescan_delay,
        retry_delay,
    };
    use std::sync::mpsc::channel;

    /// 中键把预设套给所有屏：队列里会连着压好几台，**每台都得留下**，
    /// 只有同一个 key 的后续档位才可以互相顶掉。
    #[test]
    fn merging_brightness_commands_keeps_one_value_per_display() {
        let (tx, rx) = channel();
        for (key, value) in [("0:a", 30), ("0:a", 40), ("1:b", 60)] {
            tx.send(DisplayCommand::SetBrightness {
                key: key.to_string(),
                value,
            })
            .unwrap();
        }
        // 第一条已经出队了（就是触发 worker 的那条），从这里开始并。
        let mut pending = vec![("0:a".to_string(), 20)];
        assert_eq!(merge_pending(&rx, &mut pending), Some(false));
        assert_eq!(
            pending,
            vec![("0:a".to_string(), 40), ("1:b".to_string(), 60)]
        );
    }

    /// 只按一台的快捷键时，仍然只留最后一档（长按不回弹靠的就是这个）。
    #[test]
    fn merging_collapses_rapid_steps_on_the_same_display() {
        let (tx, rx) = channel();
        for value in [12, 14, 16, 18] {
            tx.send(DisplayCommand::SetBrightness {
                key: "0:a".to_string(),
                value,
            })
            .unwrap();
        }
        let mut pending = vec![("0:a".to_string(), 10)];
        assert_eq!(merge_pending(&rx, &mut pending), Some(false));
        assert_eq!(pending, vec![("0:a".to_string(), 18)]);
    }

    /// 笔记本合盖后的实况（用户诊断报告）：唯一一块屏是外接 4K，DDC/CI 读得出，
    /// 但那个源下面挂的还是笔记本面板的节点 —— 这条以前会被认成内置屏。
    #[test]
    fn external_screen_carrying_the_laptop_node_is_not_the_internal_panel() {
        let embedded = vec![r"\\.\DISPLAY1".to_string()];
        assert!(!is_internal_panel(
            false, // 活动路径推的不是它挂的那个节点
            1,     // 一台物理显示器
            true,  // 亮度读得出
            &embedded,
            r"\\.\DISPLAY1",
            false
        ));
    }

    /// eDP 报 `DISPLAYPORT_EMBEDDED`：DDC/CI 一台物理显示器都给不出。
    #[test]
    fn edp_panel_takes_the_backlight_channel() {
        let embedded = vec![r"\\.\DISPLAY5".to_string()];
        assert!(is_internal_panel(
            true,
            0,
            false,
            &embedded,
            r"\\.\DISPLAY5",
            false
        ));
    }

    /// 有的驱动把 eDP 也报成 `DISPLAYPORT_EXTERNAL`（不在候选里）：
    /// 只要连物理显示器都拿不到，仍然认作内置屏。
    #[test]
    fn panel_without_any_physical_monitor_counts_as_internal() {
        assert!(is_internal_panel(true, 0, false, &[], r"\\.\DISPLAY1", false));
    }

    /// 外接屏关了 DDC/CI（有物理显示器、但读不出亮度）：不能抢背光通道，
    /// 否则拖它的滑条会去改笔记本的背光。
    #[test]
    fn external_screen_without_ddc_is_not_given_the_backlight() {
        assert!(!is_internal_panel(
            true,
            1,
            false,
            &[],
            r"\\.\DISPLAY1",
            false
        ));
    }

    /// 背光接口全局只有一条，已经给出去就不再给第二块屏。
    #[test]
    fn backlight_is_handed_out_once() {
        assert!(!is_internal_panel(
            true,
            0,
            false,
            &[r"\\.\DISPLAY1".to_string()],
            r"\\.\DISPLAY1",
            true
        ));
    }

    #[test]
    fn generic_driver_names_take_the_edid_model() {
        assert_eq!(display_name(0, "Generic Monitor", Some("XG279Q")), "XG279Q");
        assert_eq!(
            display_name(1, "Generic PnP Monitor", Some("DELL U2412M")),
            "DELL U2412M"
        );
        // EDID 也读不出来就照驱动给的写，别显示成空白。
        assert_eq!(
            display_name(0, "Generic Monitor", Some("")),
            "Generic Monitor"
        );
        assert_eq!(display_name(0, "Generic Monitor", None), "Generic Monitor");
    }

    #[test]
    fn real_model_names_are_left_alone() {
        assert_eq!(
            display_name(0, "ASUS ROG XG279Q(DisplayPort)", Some("ROG XG279Q")),
            "ASUS ROG XG279Q(DisplayPort)"
        );
        // 驱动连名字都没报：有真型号就用真型号，比「显示器 1」有用。
        assert_eq!(display_name(0, "  ", Some("XG279Q")), "XG279Q");
        assert_eq!(display_name(2, "", None), "显示器 3");
    }

    #[test]
    fn percent_and_raw_round_trip_on_hundred() {
        for percent in [0u32, 1, 17, 50, 99, 100] {
            assert_eq!(percent_of(raw_of(percent, 0, 100), 0, 100), percent);
        }
        assert_eq!(raw_of(0, 0, 100), 0);
        assert_eq!(raw_of(100, 0, 100), 100);
    }

    #[test]
    fn non_hundred_maximum_is_scaled() {
        // 按 0..255 报上限的显示器：写 50% 就是 128，读回来还是 50%。
        assert_eq!(raw_of(50, 0, 255), 128);
        assert_eq!(percent_of(128, 0, 255), 50);
        assert_eq!(percent_of(255, 0, 255), 100);
        // 上限是 0（显示器没报）时按 0..100 处理，不会除零。
        assert_eq!(percent_of(37, 0, 0), 37);
        assert_eq!(raw_of(37, 0, 0), 37);
        // 上限报成 1 也不能当量程，否则任何读数都会被算成 100%。
        assert_eq!(percent_of(37, 0, 1), 37);
        // 超出上限的百分比按上限截断，绝不写越界。
        assert_eq!(raw_of(140, 0, 80), 80);
        assert_eq!(percent_of(140, 0, 80), 100);
    }

    /// 量到下限之后，0% 落在下限而不是 0 —— 这正是「拖到 0 弹回 20%」那条 bug。
    /// 实测 ROG STRIX XG27AQNGV：量程 100..500。
    #[test]
    fn floor_is_where_zero_percent_lands() {
        assert_eq!(raw_of(0, 100, 500), 100);
        assert_eq!(raw_of(20, 100, 500), 180);
        assert_eq!(raw_of(100, 100, 500), 500);
        // 显示器把 0 钳到 100，读回来必须是 0%，不是 20%。
        assert_eq!(percent_of(100, 100, 500), 0);
        assert_eq!(percent_of(180, 100, 500), 20);
        assert_eq!(percent_of(500, 100, 500), 100);
        // 低于下限的读数（钳之前那一瞬间）也按 0% 算，不出负数。
        assert_eq!(percent_of(0, 100, 500), 0);
        // 每一档来回都对得上，滑条不会跳。
        for percent in [0u32, 1, 25, 50, 75, 99, 100] {
            assert_eq!(percent_of(raw_of(percent, 100, 500), 100, 500), percent);
        }
    }

    /// 下限量歪了不能把量程压死：顶到上限就退回 0..max。
    #[test]
    fn broken_floor_falls_back_to_zero() {
        assert_eq!(raw_of(0, 500, 500), 0);
        assert_eq!(percent_of(0, 500, 500), 0);
        assert_eq!(raw_of(50, 900, 500), 250);
    }

    /// 只有「写下去被抬上来」才认下限：照写了、顶到上限、或者高过半个量程都不认。
    #[test]
    fn floor_is_only_learned_from_a_clamped_write() {
        // 写 0 读回 100：显示器把它钳到了最暗那一档 —— 这就是下限。
        assert_eq!(floor_from_readback(100, 0, 500), Some(100));
        assert_eq!(floor_from_readback(110, 50, 500), Some(110));
        // 照写了（读回不大于写入）不是下限。
        assert_eq!(floor_from_readback(250, 300, 500), None);
        assert_eq!(floor_from_readback(250, 250, 500), None);
        // 顶到上限、或者高过半个量程：都不认，宁可当没量到。
        assert_eq!(floor_from_readback(500, 0, 500), None);
        assert_eq!(floor_from_readback(400, 0, 500), None);
        // 上限没报（按 100 算）时，半个量程就是 50。
        assert_eq!(floor_from_readback(40, 0, 0), Some(40));
        assert_eq!(floor_from_readback(60, 0, 0), None);
    }

    /// 读不到时的补读间隔：第一档要快（用户正盯着「不支持」），之后指数退避，封顶。
    #[test]
    fn retry_waits_grow_then_cap() {
        assert_eq!(retry_delay(0), RETRY_FIRST);
        assert_eq!(retry_delay(1), RETRY_FIRST);
        assert_eq!(retry_delay(2), RETRY_FIRST * 2);
        assert_eq!(retry_delay(3), RETRY_FIRST * 4);
        // 一直读不到也不会越等越离谱。
        for misses in 4..64 {
            let delay = retry_delay(misses);
            assert!(delay >= RETRY_FIRST * 4, "第 {misses} 次退避太小了：{delay:?}");
            assert!(delay <= RETRY_CAP, "第 {misses} 次退避超上限了：{delay:?}");
        }
        assert_eq!(retry_delay(u32::MAX), RETRY_CAP);
    }

    /// 一台都扫不到时的重扫间隔：2s 起、翻倍、封顶 —— 开机那阵子扫不到东西
    /// 不能就此收手，那正是「刚开机面板里没有亮度条」的来源。
    #[test]
    fn empty_scan_waits_grow_then_cap() {
        assert_eq!(rescan_delay(0), RESCAN_FIRST);
        assert_eq!(rescan_delay(1), RESCAN_FIRST);
        assert_eq!(rescan_delay(2), RESCAN_FIRST * 2);
        assert_eq!(rescan_delay(3), RESCAN_FIRST * 4);
        for misses in 4..64 {
            let delay = rescan_delay(misses);
            assert!(delay >= RESCAN_FIRST * 4, "第 {misses} 次重扫太密：{delay:?}");
            assert!(delay <= RESCAN_CAP, "第 {misses} 次重扫超上限：{delay:?}");
        }
        assert_eq!(rescan_delay(u32::MAX), RESCAN_CAP);
    }
}
