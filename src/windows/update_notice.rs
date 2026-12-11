//! 「发现新版本」提示窗：GitHub 上有比当前更新的版本时，托盘旁边冒出这一张卡。
//!
//! 四个状态：
//!
//! - **确认**：报版本号，两个按钮（更新 / 稍后）；
//! - **下载中**：带上进度条，随时可以「后台」收起来 —— 下载照旧跑；
//! - **已就绪**：包下完了，等用户点「立即重启」（换文件必须退出程序，
//!   不替用户决定什么时候被打断）；
//! - **失败**：连不上、包不对、写不进目录 —— 原话给出来，让人知道下一步该看哪儿。
//!
//! 下载和验包都是阻塞的（WinHTTP + 解 zip），所以走真正的 `std::thread::spawn`，
//! 进度和结果经 `async_channel` 回到 UI 线程。最后仍然是 [`crate::update::hand_over`]：
//! 运行中的 exe 换不了自己，只能交给退出后的脚本，交完立刻 [`crate::gui::quit_for_update`]。
//!
//! 这张卡**不置顶、不抢焦点**（`platform::show_quietly`）：它是通知，不是模态框。
//! 用户可能正在别的窗口里打字，或者开着全屏游戏。

use std::{path::PathBuf, time::Duration};

use gpui::prelude::*;
use gpui::{ClickEvent, Context, Render, Window, div, px};

use crate::i18n::Lang;
use crate::ui::{icon, theme};
use crate::update::{self, Release};

/// 卡片尺寸（逻辑像素）。
const WIDTH: f32 = 340.0;
const HEIGHT: f32 = 176.0;
/// 进度条吃满整张卡的宽度（左右各留 18px）。
const BAR_WIDTH: f32 = WIDTH - 36.0;
/// 进度回调每跨过这么多字节才允许通知一次界面（32KB 一块，别每块都刷）。
const PROGRESS_STEP: u64 = 64 << 10;

pub struct UpdateNotice {
    lang: Lang,
    release: Option<Release>,
    status: Status,
    visible: bool,
    /// 上一次通知界面的进度百分比：没变就不重画。
    shown_percent: u32,
}

enum Status {
    /// 等用户点「更新」。
    Confirm,
    /// 正在下载。
    Working { done: u64, total: Option<u64> },
    /// 包已经落到 `Bolume.new.exe`，等用户点「立即重启」。
    Ready(PathBuf),
    /// 这次没成（原因照原样给用户看）。
    Failed(String),
}

impl UpdateNotice {
    pub fn new(lang: Lang) -> Self {
        Self {
            lang,
            release: None,
            status: Status::Confirm,
            visible: false,
            shown_percent: 0,
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// 摆到光标旁边露头（自动检测和「立即检查」两个入口都走这儿）。
    pub fn prompt(&mut self, release: Release, window: &mut Window, cx: &mut Context<Self>) {
        self.release = Some(release);
        self.status = Status::Confirm;
        self.shown_percent = 0;
        let bounds = crate::windows::platform::near_cursor_bounds(window, WIDTH, HEIGHT);
        crate::windows::platform::set_frame(window, bounds, window.scale_factor());
        window.bounds_changed(cx);

        self.visible = true;
        crate::windows::platform::set_opacity(window, 0.0);
        crate::windows::platform::show_quietly(window);
        cx.notify();
        cx.defer_in(window, |_, window, cx| {
            crate::windows::platform::set_opacity(window, 1.0);
            cx.notify();
        });
    }

    /// 已经藏起来的那张卡再露一次（下载完 / 失败时用：用户可能早点了「后台」）。
    pub fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible {
            cx.notify();
            return;
        }
        self.visible = true;
        crate::windows::platform::set_opacity(window, 1.0);
        crate::windows::platform::show_quietly(window);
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

    /// 点了「更新」：后台下载 + 验包 + 落盘，下完停在「已就绪」等用户重启。
    fn install(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.status, Status::Confirm | Status::Failed(_)) {
            return;
        }
        let Some(release) = self.release.clone() else {
            return;
        };
        self.status = Status::Working {
            done: 0,
            total: None,
        };
        self.shown_percent = 0;
        cx.notify();

        let (done_tx, done_rx) = async_channel::bounded::<Result<PathBuf, update::InstallError>>(1);
        let (step_tx, step_rx) = async_channel::bounded::<(u64, Option<u64>)>(1);
        std::thread::spawn(move || {
            let mut last_sent = 0u64;
            let result = update::install(&release, &mut |done, total| {
                // `try_send`：UI 还没来得及取就走下一块，不必排队，也不会阻塞下载。
                if done == 0 || done >= last_sent + PROGRESS_STEP {
                    last_sent = done;
                    let _ = step_tx.try_send((done, total));
                }
            });
            let _ = done_tx.send_blocking(result);
        });

        // 进度：百分比没变就只改内存、不重画。
        cx.spawn(async move |this, cx| {
            while let Ok((done, total)) = step_rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    let percent = total
                        .filter(|total| *total > 0)
                        .map(|total| (done * 100 / total) as u32)
                        .unwrap_or(0);
                    if let Status::Working { done: at, total: size } = &mut this.status {
                        *at = done;
                        *size = total;
                    }
                    if percent != this.shown_percent {
                        this.shown_percent = percent;
                        cx.notify();
                    }
                });
            }
        })
        .detach();

        // 结果：状态写回实体，再让卡片露头（用户可能早就点了「后台」）。
        cx.spawn(async move |this, cx| {
            let Ok(result) = done_rx.recv().await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let zh = !this.lang.is_en();
                match result {
                    Ok(staged) => this.status = Status::Ready(staged),
                    Err(error) => this.status = Status::Failed(error.message(zh)),
                }
                cx.notify();
            });
            cx.update(crate::gui::reveal_update_notice);
        })
        .detach();
    }

    /// 换上已经落好的新 exe：交棒脚本 + 退出。
    fn restart_now(&mut self, staged: &PathBuf, cx: &mut Context<Self>) {
        let staged = staged.clone();
        cx.spawn(async move |_, cx| {
            // 先把「正在重启」这一帧画出去，再起脚本退出。
            cx.background_executor().timer(Duration::from_millis(240)).await;
            if let Ok(exe) = std::env::current_exe() {
                update::hand_over(&exe, &staged);
            }
            cx.update(crate::gui::quit_for_update);
        })
        .detach();
    }

    /// 下载过程中点「后台」：卡片收起来，下载继续。
    fn working(&self) -> bool {
        matches!(self.status, Status::Working { .. })
    }
}

/// 字节数写成 `5.0 MB`。
fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
}

impl Render for UpdateNotice {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let zh = !self.lang.is_en();
        let version = self
            .release
            .as_ref()
            .map(|release| release.version.clone())
            .unwrap_or_default();

        let (title, detail, tone) = match &self.status {
            Status::Confirm => (
                if zh {
                    format!("发现新版本 {version}")
                } else {
                    format!("Version {version} is available")
                },
                if zh {
                    format!("当前 {}，更新会下载安装包、替换后自动重启", crate::version())
                } else {
                    format!(
                        "You have {}. It downloads the package, swaps it in, then restarts.",
                        crate::version()
                    )
                },
                theme::text_secondary(),
            ),
            Status::Working { done, total } => {
                let detail = match total.filter(|total| *total > 0) {
                    Some(total) => format!("{} / {}", megabytes(*done), megabytes(total)),
                    None => megabytes(*done),
                };
                (
                    if zh {
                        format!("正在下载 {version}")
                    } else {
                        format!("Downloading {version}")
                    },
                    detail,
                    theme::text_secondary(),
                )
            }
            Status::Ready(_) => (
                if zh {
                    format!("{version} 已下载好")
                } else {
                    format!("{version} is ready")
                },
                if zh {
                    "重启后换成新版本，正在放的声音会停一下".to_string()
                } else {
                    "Restart to switch over — audio pauses for a moment".to_string()
                },
                theme::text_secondary(),
            ),
            Status::Failed(reason) => (
                if zh {
                    "这次没更新成功".to_string()
                } else {
                    "The update did not go through".to_string()
                },
                reason.clone(),
                theme::danger(),
            ),
        };

        let working = self.working();
        let ready = matches!(self.status, Status::Ready(_));
        let confirm = matches!(self.status, Status::Confirm);
        let failed = matches!(self.status, Status::Failed(_));

        // 进度条：总长度拿不到时就退化成一条来回滚的浅色（至少说明还在动）。
        let ratio = match &self.status {
            Status::Working { done, total } => total
                .filter(|total| *total > 0)
                .map(|total| (*done as f32 / total as f32).clamp(0.0, 1.0))
                .unwrap_or(0.0),
            Status::Ready(_) => 1.0,
            _ => 0.0,
        };

        div()
            .id("update-notice")
            .relative()
            .w(px(WIDTH))
            .h(px(HEIGHT))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(7.))
            .rounded(px(theme::RADIUS_CARD))
            .border_1()
            .border_color(if failed { theme::danger() } else { theme::accent() })
            .bg(theme::surface_elevated())
            .child(icon("restore", 20.0, theme::accent()))
            .child(
                div()
                    .text_size(theme::fs(13.))
                    .text_color(theme::text_primary())
                    .child(title),
            )
            .child(
                div()
                    .px(px(18.))
                    .text_size(theme::fs(11.))
                    .text_color(tone)
                    .child(detail),
            )
            .when(working || ready, |card| {
                card.child(
                    div()
                        .w(px(BAR_WIDTH))
                        .h(px(4.))
                        .rounded(px(2.))
                        .bg(theme::track())
                        .overflow_hidden()
                        .child(
                            div()
                                .w(px(BAR_WIDTH * ratio))
                                .h_full()
                                .rounded(px(2.))
                                .bg(theme::accent()),
                        ),
                )
            })
            .when(confirm || failed, |card| {
                card.child(button_row(
                    cx,
                    // 更新：主色实心，一眼看到该点哪个。
                    (
                        if zh { "更新" } else { "Update" },
                        true,
                        Box::new(|this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                            this.install(cx)
                        }),
                    ),
                    Some((
                        if zh { "稍后" } else { "Later" },
                        Box::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                            this.hide(window, cx)
                        }),
                    )),
                ))
            })
            .when(working, |card| {
                card.child(button_row(
                    cx,
                    (
                        if zh { "后台下载" } else { "In background" },
                        false,
                        Box::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                            this.hide(window, cx)
                        }),
                    ),
                    None,
                ))
            })
            .when(ready, |card| {
                card.child(button_row(
                    cx,
                    (
                        if zh { "立即重启" } else { "Restart now" },
                        true,
                        Box::new(|this: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                            if let Status::Ready(staged) = &this.status {
                                let staged = staged.clone();
                                this.restart_now(&staged, cx);
                            }
                        }),
                    ),
                    Some((
                        if zh { "稍后" } else { "Later" },
                        Box::new(|this: &mut Self, window: &mut Window, cx: &mut Context<Self>| {
                            this.hide(window, cx)
                        }),
                    )),
                ))
            })
    }
}

/// 一行按钮：主按钮（实心）+ 可选的次按钮。
type Action = Box<dyn Fn(&mut UpdateNotice, &mut Window, &mut Context<UpdateNotice>)>;

fn button_row(
    cx: &mut Context<UpdateNotice>,
    primary: (&'static str, bool, Action),
    secondary: Option<(&'static str, Action)>,
) -> impl IntoElement {
    let (label, solid, action) = primary;
    let solid_bg = if solid {
        theme::accent()
    } else {
        theme::track()
    };
    let text_color = if solid {
        theme::text_primary()
    } else {
        theme::text_secondary()
    };
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .pt(px(2.))
        .child(
            div()
                .id("update-notice-primary")
                .flex_none()
                .px(px(16.))
                .py(px(4.))
                .rounded(px(theme::RADIUS_SMALL))
                .bg(solid_bg)
                .cursor_pointer()
                .text_size(theme::fs(11.5))
                .text_color(text_color)
                .hover(|style| style.opacity(0.85))
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    action(this, window, cx);
                }))
                .child(label),
        )
        .when_some(secondary, |row, (label, action)| {
            row.child(
                div()
                    .id("update-notice-secondary")
                    .flex_none()
                    .px(px(14.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_SMALL))
                    .bg(theme::track())
                    .cursor_pointer()
                    .text_size(theme::fs(11.5))
                    .text_color(theme::text_secondary())
                    .hover(|style| style.bg(theme::surface_hover()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        action(this, window, cx);
                    }))
                    .child(label),
            )
        })
}
