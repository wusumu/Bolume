//! 黑名单的「拾取」入口：拖到窗口上取进程、文件 / 目录选择框。
//!
//! 三件事都只为设置页的「禁用 Bolume 的应用程序」服务：
//! - `left_button_down` / `window_under_cursor`：用户按住「拖动到要禁用的窗口上」
//!   按钮、移到目标窗口松手时，把那个窗口的 exe 取出来；
//! - `pick_path_async`：弹出的「添加…」/「添加目录」选择框。
//!
//! 拖拽不依赖 gpui 的鼠标事件：按钮按下后自己轮询左键，松手时用**屏幕坐标**找窗口。
//!
//! 找窗口分两步，顺序不能反（见 `window_under_cursor`）：
//! 1. `WindowFromPoint` 的正规命中测试 —— 它就是「用户眼里鼠标指着的那个窗口」，
//!    会跳过看不见的、被禁用的、以及**鼠标穿透**（`WS_EX_TRANSPARENT`）的窗口。
//! 2. 只有命中落在自己身上（设置窗还压着目标窗口）才退回 Z 序扫描，
//!    并用同一套「点得中」的规则过滤。
//!
//! 为什么不能只按矩形 + Z 序：游戏画面常常是**另一个进程**替你画的，那层覆盖窗口
//! 盖满整块屏、可见、矩形也命中，但带 `WS_EX_TRANSPARENT`（鼠标直接穿过去）。
//! DNF 就是现成的例子：`CrossRenderWindow` 属于子进程 `CrossProxy.exe`，
//! 按 Z 序取最上面那个，用户拖到游戏上拾到的就是 `CrossProxy.exe`，不是 `DNF.exe`。

use windows::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
    UI::{
        Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON},
        WindowsAndMessaging::{
            GA_ROOT, GW_HWNDNEXT, GWL_EXSTYLE, GetAncestor, GetCursorPos, GetTopWindow, GetWindow,
            GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
            WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WindowFromPoint,
        },
    },
};

/// 拾取到的窗口：进程的完整 exe 路径。
#[derive(Clone, Debug)]
pub struct PickedWindow {
    pub path: String,
}

impl PickedWindow {
    /// 界面上显示的程序名（`chrome.exe`）。
    ///
    /// 只取路径最后一段；取不到就原样给路径 —— 宁可显示得笨一点，
    /// 也别让浮层在这一格上是空的（用户还得知道抓的是谁）。
    pub fn name(&self) -> &str {
        self.path
            .rsplit(['\\', '/'])
            .find(|part| !part.is_empty())
            .unwrap_or(self.path.as_str())
    }
}

/// 左键现在按着没有。
///
/// 拖拽拾取靠轮询这个而不是 `on_mouse_up`：指针移出设置窗口后就收不到 release 了。
pub fn left_button_down() -> bool {
    // 高位 = 当前按下状态（低位是「自上次查询以来有没有按过」）。
    (unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000) != 0
}

/// 光标底下那个窗口的进程（跳过 Bolume 自己、桌面 / 任务栏和鼠标穿透的覆盖层）。
pub fn window_under_cursor() -> Option<PickedWindow> {
    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return None;
    }
    let own_pid = std::process::id();
    if let Some(path) = hit_test_path(point, own_pid) {
        return Some(PickedWindow { path });
    }
    // 命中的是自己（设置窗还没让开目标窗口）才退回 Z 序扫描。
    z_order_path(point, own_pid).map(|path| PickedWindow { path })
}

/// 光标底下是不是**直接**指着 Bolume 自己的窗口（不做 Z 序回退）。
///
/// 和 [`window_under_cursor`] 的差别只在这一条：那个在命中的是自己时会往
/// 下穿（Z 序扫描），因为它服务的是「设置窗压着目标窗口时也能拖」；
/// 但拖拽拾取的**实时状态卡**恰恰相反 —— 光标一回到设置窗上，就该立刻
/// 提示「松手取消」，而不是继续报出窗底下压着的那个程序。
pub fn cursor_on_own_window() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WindowFromPoint};

    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return false;
    }
    let hit = unsafe { WindowFromPoint(point) };
    if hit.is_invalid() {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hit, Some(&mut pid)) };
    pid == std::process::id()
}

/// 正规命中测试：光标真正点中的那个窗口，抬到它的顶层窗口，取进程。
///
/// `WindowFromPoint` 走的是 Windows 自己的命中规则 —— 看不见的、被禁用的、
/// 鼠标穿透的窗口全部跳过，正好是「用户眼里指的那个窗口」。命中到的往往是
/// 子窗口（渲染区、输入区），进程跟顶层一致，统一抬到顶层再判定。
fn hit_test_path(point: POINT, own_pid: u32) -> Option<String> {
    let hit = unsafe { WindowFromPoint(point) };
    if hit.is_invalid() {
        return None;
    }
    let root = match unsafe { GetAncestor(hit, GA_ROOT) } {
        root if !root.is_invalid() => root,
        _ => hit,
    };
    window_path(root, point, own_pid)
}

/// 沿 Z 序从上往下取第一个「点得中」的窗口。
///
/// 只在命中测试落到自己身上时才走：设置窗压着目标窗口时，`WindowFromPoint`
/// 只能返回设置窗，看不出底下是谁。分三档一档比一档宽 —— 先只认正经应用窗口，
/// 找不到再放行工具层，最后才是「什么都算」（旧行为）。宁可退回旧行为，
/// 也别让拖拽在怪窗口上失灵。
fn z_order_path(point: POINT, own_pid: u32) -> Option<String> {
    for filter in [WindowFilter::Real, WindowFilter::Clickable, WindowFilter::Any] {
        let mut hwnd = match unsafe { GetTopWindow(None) } {
            Ok(hwnd) => hwnd,
            Err(_) => return None,
        };
        while !hwnd.is_invalid() {
            if filter.accepts(hwnd)
                && let Some(path) = window_path(hwnd, point, own_pid)
            {
                return Some(path);
            }
            match unsafe { GetWindow(hwnd, GW_HWNDNEXT) } {
                Ok(next) if !next.is_invalid() => hwnd = next,
                _ => break,
            }
        }
    }
    None
}

/// 挑窗口的松紧程度（见 `z_order_path`）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WindowFilter {
    /// 正经应用窗口：不穿透，也不是「工具层」。
    Real,
    /// 只要不穿透就行。
    Clickable,
    /// 什么都算。
    Any,
}

impl WindowFilter {
    fn accepts(self, hwnd: HWND) -> bool {
        if self == WindowFilter::Any {
            return true;
        }
        self.accepts_style(unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32)
    }

    /// 同样的判断，只看扩展样式（测试用）。
    fn accepts_style(self, ex: u32) -> bool {
        if self == WindowFilter::Any {
            return true;
        }
        // `WS_EX_TRANSPARENT` = 鼠标穿透：点不中，就不算用户指着的窗口。
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            return false;
        }
        if self == WindowFilter::Clickable {
            return true;
        }
        // `WS_EX_TOOLWINDOW` + `WS_EX_NOACTIVATE` 是覆盖层 / 辅助窗口的标配
        // （准星、轨迹、输入法画布），它们永远不会是用户想禁用的那个程序。
        ex & WS_EX_NOACTIVATE.0 == 0 || ex & WS_EX_TOOLWINDOW.0 == 0
    }
}

/// 这个窗口能不能当成「用户拖上来的目标」；能就给出它的 exe 路径。
fn window_path(hwnd: HWND, point: POINT, own_pid: u32) -> Option<String> {
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || unsafe { IsIconic(hwnd) }.as_bool() {
        return None;
    }
    if crate::platform::fullscreen::is_shell_window(hwnd) || is_cloaked(hwnd) {
        return None;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if pid == 0 || pid == own_pid {
        return None;
    }
    let mut rect = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
        return None;
    }
    if point.x < rect.left || point.x >= rect.right || point.y < rect.top || point.y >= rect.bottom {
        return None;
    }
    let path = crate::platform::fullscreen::process_path(pid);
    (!path.is_empty()).then_some(path)
}

/// UWP 的隐藏宿主窗口会盖满整块屏，不能算数。
fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let ok = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
    };
    ok.is_ok() && cloaked != 0
}

/// 弹一个选择框：`folder = true` 选目录，否则选 `.exe`。
///
/// 结果走 channel 回来，**不阻塞界面**：对话框在自起的 STA 线程里显示
/// （系统对话框要求单线程套间，主线程的 COM 是别处初始化的，不能保证）。
pub fn pick_path_async(folder: bool) -> async_channel::Receiver<Option<String>> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let kind = if folder { PickKind::Folder } else { PickKind::App };
        let path = unsafe { show_dialog_owned(kind, 0) };
        let _ = sender.send_blocking(path);
    });
    receiver
}

/// 选一个 `.ico`：托盘图标「自定义」用的。
///
/// 和 `pick_path_async` 是同一套（独立 STA 线程 + channel）。**不能**在 UI 线程里
/// 直接调 `GetOpenFileName` 那类模态框：它会在本线程跑消息循环，期间 Windows 把
/// 消息灌进 gpui 的 WndProc，而这时鼠标事件那一层的状态还借在手上 —— 一借就是
/// `BorrowMutError`，release 是 `panic = "abort"`，表现是「点一下程序直接没了」。
pub fn pick_icon_async(owner: isize) -> async_channel::Receiver<Option<String>> {
    pick_async(PickKind::Icon, owner)
}

/// 选一个音效文件（`.wav`）：音量音效「自定义」用的。
pub fn pick_sound_async(owner: isize) -> async_channel::Receiver<Option<String>> {
    pick_async(PickKind::Sound, owner)
}

/// 选一个 `.json`：配置页的「导入」用的。
pub fn pick_json_async(owner: isize) -> async_channel::Receiver<Option<String>> {
    pick_async(PickKind::Json, owner)
}

/// 「另存为」：把一份配置导出到用户挑的位置（配置页的「导出」用的）。
///
/// 和打开框同一套：自起 STA 线程 + channel，主线程一步都不阻塞。
pub fn save_json_async(
    owner: isize,
    default_name: &str,
) -> async_channel::Receiver<Option<String>> {
    let (sender, receiver) = async_channel::bounded(1);
    let name = default_name.to_string();
    std::thread::spawn(move || {
        let path = unsafe { show_save_dialog(owner, &name) };
        let _ = sender.send_blocking(path);
    });
    receiver
}

fn pick_async(kind: PickKind, owner: isize) -> async_channel::Receiver<Option<String>> {
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let path = unsafe { show_dialog_owned(kind, owner) };
        let _ = sender.send_blocking(path);
    });
    receiver
}

/// 选择框要挑什么（标题与过滤器都跟着它走）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum PickKind {
    /// 一个可执行文件（黑名单）。
    App,
    /// 一个目录（黑名单）。
    Folder,
    /// 一个 `.ico`（托盘图标）。
    Icon,
    /// 一个 `.wav`（音量音效）。
    Sound,
    /// 一个 `.json`（导入配置档）。
    Json,
}

/// `owner` 是设置窗的 HWND（0 = 不认主）。给了主，对话框就是**模态**：
/// 一直是设置窗的前面那一层，也不会被再点一下「选择…」叠出第二个。
unsafe fn show_dialog_owned(kind: PickKind, owner: isize) -> Option<String> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, FileOpenDialog,
        IFileOpenDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::w;

    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let dialog: IFileOpenDialog =
        match unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) } {
            Ok(dialog) => dialog,
            Err(_) => {
                if initialized.is_ok() {
                    unsafe { CoUninitialize() };
                }
                return None;
            }
        };

    let mut options = match unsafe { dialog.GetOptions() } {
        Ok(options) => options,
        Err(_) => {
            if initialized.is_ok() {
                unsafe { CoUninitialize() };
            }
            return None;
        }
    };
    options |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST;
    options = if kind == PickKind::Folder {
        options | FOS_PICKFOLDERS
    } else {
        options | FOS_FILEMUSTEXIST
    };
    let _ = unsafe { dialog.SetOptions(options) };
    // 手打路径或者挑错格式，最后都读不出一张图 / 一段音效，不如一开始就只让选对的。
    let filter = match kind {
        PickKind::Icon => Some(windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC {
            pszName: w!("图标文件 (*.ico)"),
            pszSpec: w!("*.ico"),
        }),
        PickKind::Sound => Some(windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC {
            pszName: w!("音效文件 (*.wav)"),
            pszSpec: w!("*.wav"),
        }),
        PickKind::Json => Some(windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC {
            pszName: w!("配置文件 (*.json)"),
            pszSpec: w!("*.json"),
        }),
        _ => None,
    };
    if let Some(filter) = filter {
        let spec = [filter];
        let _ = unsafe { dialog.SetFileTypes(&spec) };
    }
    let title = match kind {
        PickKind::Icon => w!("选择托盘图标"),
        PickKind::Sound => w!("选择音效文件"),
        PickKind::Json => w!("选择配置文件"),
        PickKind::Folder => w!("Select the folder to disable Bolume in"),
        PickKind::App => w!("Select the app to disable Bolume in"),
    };
    let _ = unsafe { dialog.SetTitle(title) };

    // 用户取消会返回 HRESULT(0x800704C7)，这里一律当「没选」。
    let parent = (owner != 0).then(|| unsafe { HWND(owner as *mut _) });
    if unsafe { dialog.Show(parent) }.is_err() {
        if initialized.is_ok() {
            unsafe { CoUninitialize() };
        }
        return None;
    }
    let path = unsafe { dialog.GetResult() }
        .ok()
        .and_then(|item| unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok())
        .and_then(|name| {
            let path = unsafe { name.to_string() }.ok();
            unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
            path
        });
    if initialized.is_ok() {
        unsafe { CoUninitialize() };
    }
    path.filter(|path| !path.is_empty())
}

/// 「另存为」对话框：给配置页的「导出」用。
///
/// 和打开框一样在自起的 STA 线程里跑（见 `pick_icon_async` 上面那段说明）：
/// 这里一旦在主线程开模态框，gpui 的状态还借在手上，一借就是 `BorrowMutError`。
unsafe fn show_save_dialog(owner: isize, default_name: &str) -> Option<String> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FileSaveDialog,
        IFileSaveDialog, SIGDN_FILESYSPATH,
    };
    use windows::core::w;

    let initialized = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // 后面几条提前返回的路都要顺手收尾，写成闭包省得每处抄一遍。
    let release = || {
        if initialized.is_ok() {
            unsafe { CoUninitialize() };
        }
    };

    let dialog: IFileSaveDialog =
        match unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) } {
            Ok(dialog) => dialog,
            Err(_) => {
                release();
                return None;
            }
        };

    let mut options = match unsafe { dialog.GetOptions() } {
        Ok(options) => options,
        Err(_) => {
            release();
            return None;
        }
    };
    options |= FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_OVERWRITEPROMPT;
    let _ = unsafe { dialog.SetOptions(options) };
    let _ = unsafe {
        dialog.SetFileTypes(&[windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC {
            pszName: w!("配置文件 (*.json)"),
            pszSpec: w!("*.json"),
        }])
    };
    let _ = unsafe { dialog.SetDefaultExtension(w!("json")) };
    let _ = unsafe { dialog.SetTitle(w!("导出配置")) };
    // 预填文件名：用最原始的宽字符串指针，`HSTRING` 那条路在某些系统上会被
    // 对话框悄悄忽略（实测框是空的）。
    let wide: Vec<u16> = default_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let _ = unsafe { dialog.SetFileName(windows::core::PCWSTR(wide.as_ptr())) };
    // 有的系统会把这条悄悄无视（框里还是空的），用户看到的是「导出」没名字。
    // 读回来对不上就记一笔，别让人以为是自己没填。
    let readback = unsafe { dialog.GetFileName() }
        .ok()
        .and_then(|name| {
            let text = unsafe { name.to_string() }.ok();
            unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
            text
        })
        .unwrap_or_default();
    if readback != default_name {
        crate::platform::logfile::append(
            "pick.log",
            &format!("save dialog ignored the name: wanted {default_name:?}, got {readback:?}"),
        );
    }

    let parent = (owner != 0).then(|| unsafe { HWND(owner as *mut _) });
    if unsafe { dialog.Show(parent) }.is_err() {
        release();
        return None;
    }
    let path = unsafe { dialog.GetResult() }
        .ok()
        .and_then(|item| unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }.ok())
        .and_then(|name| {
            let path = unsafe { name.to_string() }.ok();
            unsafe { CoTaskMemFree(Some(name.0 as *const _)) };
            path
        });
    release();
    path.filter(|path| !path.is_empty())
}

#[cfg(test)]
mod tests {
    use super::WindowFilter;

    /// 实测样式，别改：这几条是照着本机窗口 `GetWindowLongPtrW(GWL_EXSTYLE)` 抄的。
    ///
    /// - DNF 的游戏窗口（`地下城与勇士`）：干干净净的普通顶层窗口；
    /// - `CrossProxy.exe` 的 `CrossRenderWindow`：NOACTIVATE | LAYERED |
    ///   TOOLWINDOW | TRANSPARENT，盖满整块屏、可见、矩形完美命中，唯独鼠标穿透；
    /// - 准星 / 轨迹这类覆盖层：在上面那串上再多一个 WINDOWEDGE。
    const DNF_WINDOW: u32 = 0x0000_0000;
    const CROSS_RENDER: u32 = 0x0808_00a0;
    const CROSSHAIR_OVERLAY: u32 = 0x0828_00a8;
    /// 不穿透、但也不吃焦点的工具窗口（某些程序的悬浮小窗）：
    /// NOACTIVATE | NOREDIRECTIONBITMAP | LAYERED | TOOLWINDOW | WINDOWEDGE，
    /// 就是轨迹覆盖层去掉 TRANSPARENT 那一位。
    const TOOL_OVERLAY: u32 = 0x0828_0088;

    #[test]
    fn click_through_overlay_is_never_the_target() {
        // 就是 DNF 那个坑：按矩形 + Z 序会先撞上它。
        assert!(!WindowFilter::Real.accepts_style(CROSS_RENDER));
        assert!(!WindowFilter::Clickable.accepts_style(CROSS_RENDER));
        // 放宽到最后一档才轮到它 —— 宁可退回旧行为，也不让拖拽彻底失灵。
        assert!(WindowFilter::Any.accepts_style(CROSS_RENDER));

        assert!(!WindowFilter::Real.accepts_style(CROSSHAIR_OVERLAY));
        assert!(!WindowFilter::Clickable.accepts_style(CROSSHAIR_OVERLAY));
    }

    #[test]
    fn plain_game_window_is_the_target() {
        assert!(WindowFilter::Real.accepts_style(DNF_WINDOW));
    }

    #[test]
    fn focusless_tool_window_only_passes_the_looser_tier() {
        assert!(!WindowFilter::Real.accepts_style(TOOL_OVERLAY));
        assert!(WindowFilter::Clickable.accepts_style(TOOL_OVERLAY));
    }

    #[test]
    fn tool_window_that_can_take_focus_is_still_a_target() {
        // 只带 TOOLWINDOW（不进任务栏但能激活）的窗口是正经窗口，不能一律当覆盖层。
        let ex = windows::Win32::UI::WindowsAndMessaging::WS_EX_TOOLWINDOW.0;
        assert!(WindowFilter::Real.accepts_style(ex));
    }
}
