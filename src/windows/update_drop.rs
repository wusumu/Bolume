//! 「安装剪贴板里的升级包」那张卡。
//!
//! 入口只有一个：**托盘右键菜单**。用户把 `Bolume*.zip`（或 `Bolume.exe`）复制到
//! 剪贴板，菜单顶部就多一条「安装升级包」（见 [`pending_package`]）；点它把路径
//! 交给 [`UpdateDrop::accept`] —— 读包、验 PE、落成 `Bolume.new.exe`、交棒换文件、退出。
//!
//! **不再支持拖拽**（0.100.2 删掉了）：拖到托盘图标上判断「拖的是文件还是滚动条」
//! 在技术上问不到（那块区域归 explorer），只能靠鼠标轨迹猜，Excel 拖滚动条、浏览器
//! 拖图片都会误触发。剪贴板是明确的动作，没有这些歧义。
//!
//! 换文件本身在 [`crate::update`]：运行中的 exe 改不了自己，只能交给退出后的脚本。

use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use gpui::prelude::*;
use gpui::{Context, Render, Window, div, px};

use crate::i18n::Lang;
use crate::ui::{icon, theme};
use crate::update::{self, PackageError};

/// 卡片尺寸（逻辑像素）。
const WIDTH: f32 = 300.0;
const HEIGHT: f32 = 128.0;
/// 拖了多远才算「在拖」，不是手抖。
const DRAG_DISTANCE: f32 = 24.0;
/// 光标在图标上停多久才把框露出来：扫过去（拖窗口路过任务栏）不算。
const HOVER: Duration = Duration::from_millis(160);

pub struct UpdateDrop {
    lang: Lang,
    status: Status,
    /// 正在换文件：这时候监测线程不许把窗口收走（不然用户只看到框一闪）。
    busy: Rc<Cell<bool>>,
    visible: bool,
}

enum Status {
    /// 等着接包。
    Ready,
    /// 已经落盘，正在等退出 / 重启。
    Working,
    /// 这个包用不了，原因照原样给用户看。
    Failed(String),
}

impl UpdateDrop {
    pub fn new(lang: Lang, busy: Rc<Cell<bool>>) -> Self {
        Self {
            lang,
            status: Status::Ready,
            busy,
            visible: false,
        }
    }

    /// 摆到光标上方（跟着任务栏在哪条边换方向）并露头。
    pub fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 正在换文件的当口又被叫醒：别把「正在更新」的提示冲掉。
        if matches!(self.status, Status::Working) {
            return;
        }
        self.status = Status::Ready;
        self.place(window, cx);
        self.visible = true;
        crate::windows::platform::set_opacity(window, 0.0);
        crate::windows::platform::set_visible(window, true);
        crate::windows::platform::bring_to_front(window);
        cx.notify();
        cx.defer_in(window, |_, window, cx| {
            crate::windows::platform::set_opacity(window, 1.0);
            cx.notify();
        });
    }

    pub fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible || self.busy.get() {
            return;
        }
        self.visible = false;
        crate::windows::platform::set_visible(window, false);
        cx.notify();
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 这个文件用不了：把原因摆到卡片上，`busy` 不动（还能接着拖别的）。
    fn reject(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = Status::Failed(message.into());
        cx.notify();
    }

    fn place(&self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = crate::windows::platform::near_cursor_bounds(window, WIDTH, HEIGHT);
        crate::windows::platform::set_frame(window, bounds, window.scale_factor());
        window.bounds_changed(cx);
    }

    /// 接到一个拖放：挑 zip / exe、验包、落盘，然后交棒退出。
    ///
    /// 两个入口共用：gpui 的 `on_drop`（OLE，同权限下走这条）和
    /// [`crate::platform::wm_drop`]（`WM_DROPFILES`，跨权限时的兜底）。
    pub fn accept(&mut self, paths: &[PathBuf], window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.get() {
            return;
        }
        let zh = !self.lang.is_en();
        // 两种都收：zip 发布包，或者解开后的 `Bolume.exe` 本身 —— 有人手里只有
        // 那一个 exe（自己 build 的、或者从压缩包里拖出来的），逼他先压成 zip 纯属添堵。
        let Some(source) = pick_source(paths) else {
            self.reject(
                if zh {
                    "只能拖 zip 发布包或 Bolume.exe"
                } else {
                    "Drop the zip release package or Bolume.exe"
                },
                cx,
            );
            return;
        };
        // 拖进来的正是正在跑的这一份（从程序目录里把自己的 exe 拖出来）：装完就是
        // 原地重启一遍，什么都不会变 —— 说清楚比默默重启强。
        if let Ok(running) = std::env::current_exe() {
            if same_file(&source, &running) {
                self.reject(
                    if zh {
                        "这就是当前正在跑的这一份，不用更新"
                    } else {
                        "That's the copy that's already running"
                    },
                    cx,
                );
                return;
            }
        }

        // zip 里那套校验和裸 exe 不是一回事，按扩展名分流。
        let package = match has_ext(&source, "zip") {
            true => update::read_package(&source),
            false => update::read_bare_exe(&source),
        };
        let package = match package {
            Ok(package) => package,
            Err(error) => {
                self.reject(wrap_error(error, zh), cx);
                return;
            }
        };
        // 出问题时日志里得能看出「读的是哪个文件、多大」，不然只剩一句「更新失败」。
        eprintln!(
            "更新包 {}：{} 字节（{}）",
            package.name,
            package.exe.len(),
            source.display()
        );
        // 降级 / 平级都照装（用户 11-27 明确要求）。
        //
        // 以前这里拦「比当前旧的包」，怕用户误装旧版把版本号变小。但实际用起来这个
        // 拦截只会挡自己人：回滚到上一版、装一个自己 build 的同版本包，全被它拦下，
        // 还得手动换 exe。判据也从「文件名里的版本号」降级成了不可靠的东西
        // （`Bolume (1).zip` 这种就没版本号），拦不准反而更烦。
        //
        // 装完版本号确实会变小 / 不变，卡片上照实显示就行，不用提前阻止。
        let Ok(exe) = std::env::current_exe() else {
            self.reject(wrap_error(PackageError::CannotWrite, zh), cx);
            return;
        };
        let staged = match update::stage(&package, &exe) {
            Ok(path) => path,
            Err(error) => {
                self.reject(wrap_error(error, zh), cx);
                return;
            }
        };

        self.busy.set(true);
        self.status = Status::Working;
        cx.notify();
        window.refresh();

        // 让「正在更新」这一帧先画出来，再起脚本退出 —— 反过来的话用户什么都看不到。
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(TIMER).await;
            update::hand_over(&exe, &staged);
            cx.update(crate::gui::quit_for_update);
        })
        .detach();
    }
}

/// 等一帧再动：40ms 够 DWM 合成一次，又不至于让用户干等。
const TIMER: Duration = Duration::from_millis(240);

fn wrap_error(error: PackageError, zh: bool) -> String {
    error.message(zh).to_string()
}

/// 扩展名是不是这个（不区分大小写）。
fn has_ext(path: &std::path::Path, ext: &str) -> bool {
    path.extension()
        .is_some_and(|candidate| candidate.eq_ignore_ascii_case(ext))
}

/// 从拖进来的那串路径里挑出要装的那个文件：**zip 优先**（多选时按老规矩先认发布包），
/// 没有 zip 才认 exe；两样都没有就是拖错了（返回 `None`，由调用方给提示）。
/// 从剪贴板取「刚刚拖过来的文件」（`CF_HDROP`）。
///
/// 拖动进行中问不到拖的是什么（托盘那块归 explorer，OLE 的 `IDropTarget` 不在
/// 我们手上），但**松手之后**系统会把拖放的内容留在剪贴板里 —— 这是唯一在
/// 「框还没露」的时候能拿到真实路径的口子。
///
/// 拿不到就返回空：拖动滚动条、拖网页图片元素、框选文字都不会有 `CF_HDROP`，
/// 正好是我们要挡掉的那些。
fn clipboard_paths() -> Vec<PathBuf> {
    use windows::Win32::{
        Foundation::HGLOBAL,
        System::{
            DataExchange::{
                CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            },
            Memory::{GlobalLock, GlobalUnlock},
            Ole::CF_HDROP,
        },
        UI::Shell::{DragQueryFileW, HDROP},
    };

    let mut out = Vec::new();
    // 剪贴板是全局独占的：别的进程（浏览器、输入法、剪贴板管理器）正拿着的时候
    // `OpenClipboard` 会直接失败。以前失败就返回空 —— 表现是「明明复制了包，
    // 右键菜单里却没有升级项」，而且时灵时不灵，很难查。
    // 这里退让着重试几次（每次 1ms 量级），拿不到才当「没有包」。
    let mut opened = false;
    for _ in 0..8 {
        unsafe {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    if !opened {
        return out;
    }
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
            if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
                if !handle.is_invalid() {
                    let ptr = GlobalLock(HGLOBAL(handle.0));
                    if !ptr.is_null() {
                        let drop = HDROP(ptr);
                        let count = DragQueryFileW(drop, u32::MAX, None);
                        for index in 0..count {
                            let length = DragQueryFileW(drop, index, None);
                            if length == 0 {
                                continue;
                            }
                            let mut buffer = vec![0u16; length as usize + 1];
                            let written = DragQueryFileW(drop, index, Some(&mut buffer));
                            if written > 0 {
                                let text = String::from_utf16_lossy(&buffer[..written as usize]);
                                out.push(PathBuf::from(text));
                            }
                        }
                        let _ = GlobalUnlock(HGLOBAL(handle.0));
                    }
                }
            }
        }
        let _ = CloseClipboard();
    }
    out
}

/// 剪贴板里那份「待安装的升级包」，有就返回。
///
/// 给托盘右键菜单用：用户从浏览器 / 资源管理器把包**复制**（Ctrl+C）之后，
/// 右键托盘图标就能看到「安装升级包」那一项。比拖拽省事得多 ——
/// 拖拽要在图标上精确停稳、还会和滚动条 / 图片拖动打架，复制粘贴没有这些歧义。
///
/// 判定和拖放那条路共用一套（`looks_like_ours` + `pick_source`），
/// 所以「照片、Excel、别的 exe」都不会让它冒出来。
pub fn pending_package() -> Option<PathBuf> {
    let paths = clipboard_paths();
    pick_source(&paths).filter(|path| looks_like_ours(path))
}


fn pick_source(paths: &[PathBuf]) -> Option<PathBuf> {
    paths
        .iter()
        .find(|path| has_ext(path, "zip"))
        .or_else(|| paths.iter().find(|path| has_ext(path, "exe")))
        .cloned()
}

/// 这个名字看起来是 Bolume 的发布包吗（**露框之前**用的快速筛子）。
///
/// 为什么要先看名字：框一露出来就盖在光标上方，用户正拖着别的东西（Excel 的
/// 滚动条、网页上的图片）路过托盘图标时，那一下遮挡非常烦人。文件名是唯一在
/// 「还没拿到拖放数据」时就能问到的线索，所以先用它把绝大多数误触挡掉；
/// 真正的判定仍然在后面（解包、校验和、版本）。
///
/// 不区分大小写，允许 `Bolume_v0.99.zip` / `bolume.exe` / `Bolume (1).zip` 这类。
fn looks_like_ours(path: &std::path::Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let leaf = name.to_ascii_lowercase();
    (leaf.ends_with(".zip") || leaf.ends_with(".exe")) && leaf.contains("bolume")
}

/// 两个路径是不是同一个文件。
///
/// 先 canonicalize（能解掉 `.` / 短名 / 大小写），解不出来就退回按字符串比 —— 拖的
/// 那个文件往往就在程序目录里，这一步只是用来分辨「拖的是不是正在跑的这一份」，
/// 判错最多多说一句，不会误装。
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

impl Render for UpdateDrop {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let zh = !self.lang.is_en();
        let (title, detail, tone) = match &self.status {
            Status::Ready => (
                if zh {
                    "把发布包或 Bolume.exe 拖到这里"
                } else {
                    "Drop the release package or Bolume.exe here"
                },
                if zh {
                    "松开后校验并替换当前版本，然后重启"
                } else {
                    "It gets verified, installed, and the app restarts"
                },
                theme::text_secondary(),
            ),
            Status::Working => (
                if zh { "正在更新…" } else { "Updating…" },
                if zh {
                    "替换完成后会自动重启"
                } else {
                    "The app restarts as soon as the swap is done"
                },
                theme::text_secondary(),
            ),
            Status::Failed(reason) => (
                if zh {
                    "这个包用不了"
                } else {
                    "That package can't be used"
                },
                reason.as_str(),
                theme::danger(),
            ),
        };

        div()
            .id("update-drop")
            .relative()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(theme::accent())
            .bg(theme::surface_elevated())
            .child(icon("restore", 22.0, theme::accent()))
            .child(
                div()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(title),
            )
            .child(
                div()
                    .px(px(16.))
                    .text_size(theme::fs(11.))
                    .text_color(tone)
                    .child(detail.to_string()),
            )
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// 只有「名字看起来是 Bolume 的包」才配走到露框那一步。
    ///
    /// 这是用户报的那个 bug 的核心：以前只要拖到图标上停一下就弹框，
    /// Excel 拖滚动条、浏览器拖图片都会触发。现在先看文件名，
    /// 一眼不是包的连框都不露。
    #[test]
    fn looks_like_ours_filters_the_noise() {
        let ours = [
            "Bolume_v0.99.8.zip",
            "bolume.exe",
            "BOLUME.ZIP",
            "Bolume (1).zip",
            r"C://Users//x//Downloads//Bolume_v1.0.zip",
        ];
        for name in ours {
            assert!(
                looks_like_ours(std::path::Path::new(name)),
                "应当认作我们的包：{name}"
            );
        }
        // 用户实际踩到的那些：图片、Excel 文件、别的 exe、别的 zip。
        let noise = [
            "photo.jpg",
            "photo.png",
            "报表.xlsx",
            "销量统计.xls",
            "setup.exe",
            "other-app_v1.0.zip",
            "archive.zip",
            "Bolume.txt",
            "Bolume",
        ];
        for name in noise {
            assert!(
                !looks_like_ours(std::path::Path::new(name)),
                "不该认作我们的包：{name}"
            );
        }
    }


    /// 剪贴板里那份「待安装的包」也走同一套筛子：只有真包才算。
    ///
    /// 托盘菜单那条「安装升级包」就是靠它决定出不出现在菜单里，
    /// 所以「复制了一张图 → 菜单里冒出升级项」是不允许的。
    #[test]
    fn pending_package_uses_the_same_filter() {
        // 复现 `pending_package` 的判定链（剪贴板读取在测试里拿不到，但筛子一致）。
        let pick = |names: &[&str]| -> Option<PathBuf> {
            let paths: Vec<PathBuf> = names.iter().map(PathBuf::from).collect();
            pick_source(&paths).filter(|path| looks_like_ours(path))
        };
        assert!(pick(&["Bolume_v0.99.8.zip"]).is_some());
        assert!(pick(&["Bolume.exe"]).is_some());
        // 多选时 zip 优先。
        assert_eq!(
            pick(&["Bolume.exe", "Bolume_v1.0.zip"]).unwrap(),
            PathBuf::from("Bolume_v1.0.zip")
        );
        // 全都是干扰项：一个都不认。
        assert!(pick(&["photo.png", "报表.xlsx"]).is_none());
        assert!(pick(&[]).is_none());
    }

    /// **降级 / 平级都该照装**（0.100.1 用户明确要求）。
    ///
    /// 以前 `accept` 里有一道 `older_package` 拦截，把旧包直接拒了。
    /// 这条守住「别再把它加回去」—— 判据是文件名里的版本号，本身就不准
    /// （`Bolume (1).zip` 压根没版本号），拦不准只会挡自己人回滚。
    #[test]
    fn downgrade_and_same_version_are_allowed() {
        // 这些都不该被当成「拒绝的理由」，`accept` 里已经没有拦截点了。
        // 用 `older_package` 直接表述「哪个方向是降级」，确认语义没变。
        assert_eq!(
            crate::update::older_package("Bolume_v0.90.zip", "0.100.1").as_deref(),
            Some("0.90")
        );
        // 平级：不算旧。
        assert_eq!(crate::update::older_package("Bolume_v0.100.1.zip", "0.100.1"), None);
        // 新版：更不算旧。
        assert_eq!(crate::update::older_package("Bolume_v0.200.zip", "0.100.1"), None);
    }








    /// 拖进来的文件按扩展名分流：`Bolume.EXE` 也算 exe，别的扩展名一律不认。
    #[test]
    fn extension_matching_ignores_case() {
        use std::path::Path;
        assert!(has_ext(Path::new(r"C:\x\Bolume.EXE"), "exe"));
        assert!(has_ext(Path::new(r"C:\x\Bolume_v0.99.1.zip"), "zip"));
        assert!(!has_ext(Path::new(r"C:\x\Bolume.exe.bak"), "exe"));
        assert!(!has_ext(Path::new(r"C:\x\Bolume.zip"), "exe"));
    }

    /// 多选一起拖进来时：zip 优先，只有 exe 就认 exe，什么都没有就闭嘴（不装）。
    #[test]
    fn picking_a_dropped_file_prefers_zip() {
        let exe = PathBuf::from(r"C:\x\Bolume.exe");
        let zip = PathBuf::from(r"C:\x\Bolume_v0.99.1.zip");
        let txt = PathBuf::from(r"C:\x\notes.txt");

        assert_eq!(pick_source(&[txt.clone(), exe.clone()]), Some(exe.clone()));
        assert_eq!(pick_source(&[exe.clone(), zip.clone()]), Some(zip));
        assert_eq!(pick_source(&[txt]), None);
        assert_eq!(pick_source(&[]), None);
    }
}
