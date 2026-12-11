//! 常驻进程的调度档位：别让 Windows 把「后台小程序」按到底。
//!
//! 报障原话是「快捷键反应有时候不够迅速，好像软件休眠了似的」。实测能复现：
//! 机器空闲时从按下到卡片可见 60~85ms，把 28 个核全部占满之后是 200ms、1.7s
//! 甚至有一发「完全没出现」（`target/hk_latency_load.txt`）。同一份代码、同一台
//! 机器，差的只是能不能抢到 CPU —— 所以这不是算法慢，是**调度档位**的问题。
//!
//! 两件事叠在一起把常驻小工具按到队尾：
//!
//! - **EcoQoS（效率模式）**：Windows 11 会把不出前台、不发声的进程标成「可节流」，
//!   CPU 频率压到最低档、调度权重也降。它正是「放着不动一阵子，按一下像没醒」
//!   的直接来源。
//! - **普通优先级类**：整机满载（游戏 + 录屏 + 编译）时 NORMAL 的线程排在队尾。
//!   低级键盘钩子的回调一旦超过系统的 `LowLevelHooksTimeout`（默认 300ms），
//!   系统会把钩子**悄悄摘掉** —— 快捷键彻底失灵，直到看门狗几秒后重装。
//!
//! 只上调一档（`ABOVE_NORMAL`）而不是 `HIGH`：这是常驻音量工具，不该和用户的
//! 游戏 / 渲染任务抢 CPU。这一档的作用只是「和前台的差距不要那么大」，
//! 前台程序仍然稳拿最高档。

use windows::Win32::System::Threading::{
    ABOVE_NORMAL_PRIORITY_CLASS, GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
    PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
    ProcessPowerThrottling, SetPriorityClass, SetProcessInformation,
};

/// 把本进程抬到「比普通高一点」，并关掉执行速度节流。启动时调一次。
///
/// 两个调用都允许失败：Win7 / Win8 根本没有 `ProcessPowerThrottling` 这个类别，
/// 那些系统也不做 EcoQoS 节流，失败了不影响任何功能。
pub fn boost() {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), ABOVE_NORMAL_PRIORITY_CLASS);
        // `ControlMask` 点住「执行速度」这一位、`StateMask` 留空 = 明确要求**不要**
        // 节流。反过来说，StateMask 也置 1 就是主动开效率模式 —— 那是省电工具的写法。
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            StateMask: 0,
        };
        let _ = SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        );
    }
}
