//! 拖拽拾取的实时状态卡：按住「拖动到要禁用的窗口上」之后，跟着光标浮一张小卡，
//! 一直显示**这会儿松手会抓到谁**。
//!
//! 为什么要有它：拖动时设置窗会被目标窗口压住（用户拖到浏览器 / 游戏上就是这么
//! 用的），`block_pick_button` 只在按钮上把字换成「松开鼠标完成」—— 眼睛一旦离开
//! 设置窗就完全看不出当前指着哪个进程。抓错窗口（比如指到了覆盖层、或者指到了
//! 自己的桌面）时，只有松手之后才知道，得先删掉再拖一次。
//!
//! 三条约定：
//!
//! - **纯展示**：不接鼠标（`WS_EX_TRANSPARENT` 由 `set_click_through(true)` 给），
//!   卡片就贴在光标右下角，挡不住底下的悬停 / 命中测试；
//! - **不抢焦点**：`configure_osd`（`WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`），
//!   拖拽全程前台不能变 —— 一变拾取的目标就跟着变了；
//! - **跟着光标走**：每帧按当前光标重算位置（和面板的悬停卡片同一套），
//!   不做入场 / 退场动画 —— 它是状态指示，不是通知。

use gpui::prelude::*;
use gpui::{Context, Render, Window, div, px};

use crate::i18n::Lang;
use crate::platform::app_pick::PickedWindow;
use crate::ui::{icon, theme};

/// 卡片宽度（逻辑像素）。路径太长就截断，靠 `truncate` 收尾。
const WIDTH: f32 = 268.0;
/// 两行文字 + 内边距的大致高度。实际高度靠内容撑，这里只用来夹进屏幕。
const HEIGHT: f32 = 62.0;
/// 卡片与光标之间的留白。
const GAP: f32 = 18.0;

/// 这一次松手会抓到什么。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// 光标底下是个正经窗口，路径也取到了。
    Picked { name: String, path: String },
    /// 光标底下什么都没有（桌面、任务栏、别的显示器那块空白）。
    Nothing,
    /// 光标压在 Bolume 自己身上（设置窗 / 面板 / 提示条）。
    SelfWindow,
    /// 光标拖回设置窗里的拾取按钮一带：松手不算数，等于取消。
    BackToSource,
}

impl Target {
    /// 从拾取结果推出来。
    ///
    /// `window_under_cursor()` 会跳过自己的进程，所以「指到自己」时它返回 `None`；
    /// 这时候再问一句是不是压在设置窗上 —— 压在设置窗上就是「拖回来了，松手取消」，
    /// 压在自己别的窗口（面板 / 提示条）上则只是「这不是目标」。
    /// `on_button` = 光标回到拾取按钮那一块了（松手什么都不会发生）。
    ///
    /// **只判按钮，不判整个设置窗**：拖到全屏浏览器 / 游戏上时，设置窗就压在
    /// 它前面，整个窗口范围内都可能还压在目标上 —— 按整窗判会把正常拖拽也算成
    /// 取消（实测过）。所以这里只看按钮那一块，其余全交给 `picked`：
    /// `window_under_cursor()` 在命中自己时会往 Z 序下面穿一层，正好就是
    /// 「设置窗挡着，但用户指着的其实是后面那个程序」。
    pub fn of(picked: Option<PickedWindow>, on_button: bool) -> Self {
        if on_button {
            return Self::BackToSource;
        }
        match picked {
            Some(picked) => Self::Picked {
                name: picked.name().to_string(),
                path: picked.path,
            },
            None if crate::platform::app_pick::cursor_on_own_window() => Self::SelfWindow,
            None => Self::Nothing,
        }
    }

    /// 同一份内容就别重画：拖拽时这张卡每 30ms 问一次。
    fn same_as(&self, other: &Self) -> bool {
        self == other
    }
}

pub struct PickHint {
    lang: Lang,
    target: Target,
    visible: bool,
}

impl PickHint {
    pub fn new(lang: Lang) -> Self {
        Self {
            lang,
            target: Target::Nothing,
            visible: false,
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 更新目标并重摆位置；内容没变就只挪窗口，不重画。
    pub fn set_target(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        if target.same_as(&self.target) && self.visible {
            self.place(window, cx);
            return;
        }
        self.target = target;
        self.place(window, cx);
        if !self.visible {
            self.visible = true;
            crate::windows::platform::set_visible(window, true);
            // 只为「看得见」：不激活、不抢前台，拖拽目标才不会变。
            crate::windows::platform::bring_to_front(window);
            crate::windows::platform::set_opacity(window, 1.0);
        }
        cx.notify();
    }

    pub fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        self.visible = false;
        crate::windows::platform::set_visible(window, false);
        cx.notify();
    }

    /// 摆在光标右下方，超出屏幕就往回收（多屏、任务栏在别处都不会跑出去）。
    fn place(&self, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = crate::windows::platform::cursor_corner_bounds(
            window, WIDTH, HEIGHT, GAP, crate::windows::platform::Corner::BottomRight,
        );
        crate::windows::platform::set_frame(window, bounds, window.scale_factor());
        window.bounds_changed(cx);
    }
}

impl Render for PickHint {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let zh = !self.lang.is_en();
        let (title, detail, tone) = match &self.target {
            Target::Picked { name, path } => (
                format!("{} {name}", if zh { "将加入" } else { "Will add" }),
                path.clone(),
                theme::text_primary(),
            ),
            Target::BackToSource => (
                if zh {
                    "松手取消"
                } else {
                    "Release to cancel"
                }
                .to_string(),
                if zh {
                    "拖回原来的按钮上不会加任何东西"
                } else {
                    "Dropping back on the button adds nothing"
                }
                .to_string(),
                theme::text_secondary(),
            ),
            Target::SelfWindow => (
                if zh {
                    "这是 Bolume 自己"
                } else {
                    "This is Bolume itself"
                }
                .to_string(),
                if zh {
                    "挪到要禁用的程序窗口上再松手"
                } else {
                    "Move onto the app you want to disable"
                }
                .to_string(),
                theme::text_secondary(),
            ),
            Target::Nothing => (
                if zh {
                    "还没指到程序窗口"
                } else {
                    "Not over an app yet"
                }
                .to_string(),
                if zh {
                    "对准目标窗口再松手；卡住不动就先点一下它"
                } else {
                    "Aim at the target window, then release"
                }
                .to_string(),
                theme::text_secondary(),
            ),
        };
        let accent = matches!(self.target, Target::Picked { .. });

        div()
            .id("pick-hint")
            .relative()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(3.))
            .px(px(11.))
            .py(px(8.))
            .rounded(px(theme::RADIUS_SMALL))
            .bg(theme::surface_elevated())
            .border_1()
            .border_color(if accent {
                theme::accent()
            } else {
                theme::border_strong()
            })
            .whitespace_nowrap()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(icon(
                        if accent { "check" } else { "apps" },
                        11.0,
                        if accent {
                            theme::accent()
                        } else {
                            theme::text_tertiary()
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::fs(12.))
                            .text_color(tone)
                            .child(title),
                    ),
            )
            .child(
                div()
                    .truncate()
                    .text_size(theme::fs(10.))
                    .text_color(theme::text_tertiary())
                    .child(detail),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::Target;
    use crate::platform::app_pick::PickedWindow;

    /// 拖到目标窗口上：标题里就要带程序名，路径原样留着。
    #[test]
    fn picked_target_shows_the_name() {
        let target = Target::of(
            Some(PickedWindow {
                path: r"C:/Program Files/Turbo/turbo.exe".to_string(),
            }),
            false,
        );
        match target {
            Target::Picked { name, path } => {
                assert_eq!(name, "turbo.exe");
                assert_eq!(path, r"C:/Program Files/Turbo/turbo.exe");
            }
            other => panic!("应当是 Picked，实际 {other:?}"),
        }
    }

    /// `PickedWindow::name` 只取最后一段：有空格、有区分的目录名都不影响。
    #[test]
    fn picked_window_name_is_the_file_name() {
        let window = PickedWindow {
            path: r"C:/Program Files/Essential/Directory Opus/dopus.exe".to_string(),
        };
        assert_eq!(window.name(), "dopus.exe");
        // 正斜杠、末尾多一个分隔符都要能取到。
        assert_eq!(
            PickedWindow {
                path: "c:/some dir/app.EXE".to_string()
            }
            .name(),
            "app.EXE"
        );
    }

    /// 光标回到按钮上就是「取消」—— 这时**不看** `picked`。
    ///
    /// 实测过的坑：设置窗常被挤在全屏浏览器 / 游戏前面，光标还在设置窗范围内时
    /// `window_under_cursor` 能穿过自己报出后面的程序；按整窗判「取消」又会把
    /// 正常拖拽也算成取消。所以只有按钮那一小块算，其余交给 `picked`。
    #[test]
    fn on_button_means_cancel_even_with_a_target_under_it() {
        let under = PickedWindow {
            path: r"E:/Turbo/turbo.exe".to_string(),
        };
        assert_eq!(Target::of(Some(under.clone()), true), Target::BackToSource);
        assert_eq!(Target::of(None, true), Target::BackToSource);
        // 不在按钮上就照常报目标。
        assert!(matches!(
            Target::of(Some(under), false),
            Target::Picked { .. }
        ));
    }

    /// 同一份内容不该判成变化（拖拽时每 30ms 问一次，判错了会一直重画）。
    #[test]
    fn identical_targets_are_equal() {
        let a = Target::Picked {
            name: "turbo.exe".to_string(),
            path: r"E:/Turbo/turbo.exe".to_string(),
        };
        assert!(a.same_as(&a.clone()));
        assert!(!a.same_as(&Target::Nothing));
        assert!(!Target::Nothing.same_as(&Target::BackToSource));
    }
}
