//! 无界面探针：只读打印设备与应用音量，用于验证音频层。
//! 绝不修改系统音量。

use std::time::{Duration, Instant};

use crate::{
    app_paths::AppPaths,
    audio::{AudioCommand, AudioEngine, AudioEvent, Snapshot, volume_to_percent},
};

/// 把 `assets/icons` 里每张 SVG 渲染成 64×64，打印墨迹（alpha > 16）的外接框。
///
/// 页脚图标都按同一个边长画，但 SVG 的墨迹不一定填满画布 —— 蓝牙那种画满整格的
/// 看着就比 wifi 那种四周留白的大一号。量出来才知道每个该缩多少做视觉归一。
#[cfg(feature = "gui")]
pub fn run_icons() {
    use resvg::tiny_skia;
    use resvg::usvg;

    /// 量的时候用的画布边长：够大，误差不到一个像素。
    const SIDE: u32 = 64;

    let dir = std::path::Path::new("assets/icons");
    let Ok(entries) = std::fs::read_dir(dir) else {
        println!("读不到 {}", dir.display());
        return;
    };
    let mut rows: Vec<(String, f32, f32, f32, f32)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("svg") {
            continue;
        }
        let Ok(data) = std::fs::read(&path) else {
            continue;
        };
        let Ok(tree) = usvg::Tree::from_data(&data, &usvg::Options::default()) else {
            println!("解析失败：{}", path.display());
            continue;
        };
        let Some(mut pixmap) = tiny_skia::Pixmap::new(SIDE, SIDE) else {
            continue;
        };
        let tree_size = tree.size();
        let scale = SIDE as f32 / tree_size.width().max(tree_size.height()).max(1.0);
        resvg::render(
            &tree,
            tiny_skia::Transform::from_scale(scale, scale),
            &mut pixmap.as_mut(),
        );

        let (mut x0, mut y0, mut x1, mut y1) = (SIDE as i32, SIDE as i32, -1i32, -1i32);
        for y in 0..SIDE as i32 {
            for x in 0..SIDE as i32 {
                let alpha = pixmap.data()[((y as u32 * SIDE + x as u32) * 4 + 3) as usize];
                if alpha > 16 {
                    x0 = x0.min(x);
                    y0 = y0.min(y);
                    x1 = x1.max(x);
                    y1 = y1.max(y);
                }
            }
        }
        if x1 < 0 {
            continue;
        }
        let name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        let side = SIDE as f32;
        rows.push((
            name,
            (x1 - x0 + 1) as f32 / side,
            (y1 - y0 + 1) as f32 / side,
            x0 as f32 / side,
            y0 as f32 / side,
        ));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    println!(
        "{:<24} {:>7} {:>7} {:>7} {:>7}",
        "icon", "w%", "h%", "left%", "top%"
    );
    for (name, width, height, left, top) in rows {
        println!(
            "{name:<24} {:>6.1}% {:>6.1}% {:>6.1}% {:>6.1}%",
            width * 100.0,
            height * 100.0,
            left * 100.0,
            top * 100.0
        );
    }
}

pub fn run_icon(path: &str, pixels: u32) {
    let _apartment = crate::audio::com::ComApartment::init_mta();
    let paths = AppPaths::discover();
    let target = std::path::Path::new(path);
    match crate::audio::icons::ensure_icon(target, &paths.icons_dir(), pixels) {
        Some(cached) => {
            let size = std::fs::metadata(&cached)
                .map(|meta| meta.len())
                .unwrap_or(0);
            let dims = image::image_dimensions(&cached)
                .map(|(w, h)| format!("{w}x{h}"))
                .unwrap_or_else(|_| "?".into());
            println!("icon={} size={dims} bytes={size}", cached.display());
        }
        None => println!("未能提取图标：{path}"),
    }
}

/// 探针：把四种律动的帧序列渲染成一张长图，用来肉眼验收。
///
/// 托盘图标只有 16px，真机上根本看不清形状对不对；这里按 8 倍放大拼成一条胶片，
/// 顺便模拟一段「每 150ms 一记鼓点」的信号（不碰系统音量，纯计算）。
pub fn run_motion(dir: &str) {
    use image::{ImageFormat, RgbaImage};

    const SIDE: u32 = 16;
    const ZOOM: u32 = 8;
    const FRAMES: u32 = 12;

    let _ = std::fs::create_dir_all(dir);
    for effect in [
        crate::config::TrayMotion::Bars,
        crate::config::TrayMotion::Ripple,
        crate::config::TrayMotion::Orbit,
        crate::config::TrayMotion::Pulse,
    ] {
        let mut motion = crate::motion::Motion::default();
        let mut strip = RgbaImage::new(SIDE * ZOOM * FRAMES, SIDE * ZOOM);
        for frame in 0..FRAMES {
            std::thread::sleep(Duration::from_millis(40));
            // 鼓点：每三帧一记，中间是安静段。
            let peak = if frame % 3 == 0 { 0.65 } else { 0.08 };
            let coverage = motion.step(peak, 1.5, effect, SIDE);
            for y in 0..SIDE * ZOOM {
                for x in 0..SIDE * ZOOM {
                    let index = ((y / ZOOM) * SIDE + (x / ZOOM)) as usize;
                    let alpha = coverage.get(index).copied().unwrap_or(0.0);
                    // 深色任务栏底色 + 白色墨迹。
                    let value = (32.0 + (248.0 - 32.0) * alpha).round() as u8;
                    strip.put_pixel(
                        frame * SIDE * ZOOM + x,
                        y,
                        image::Rgba([value, value, value, 255]),
                    );
                }
            }
        }
        let name = match effect {
            crate::config::TrayMotion::Bars => "bars",
            crate::config::TrayMotion::Ripple => "ripple",
            crate::config::TrayMotion::Orbit => "orbit",
            crate::config::TrayMotion::Pulse => "pulse",
        };
        let path = std::path::Path::new(dir).join(format!("{name}.png"));
        match strip.save_with_format(&path, ImageFormat::Png) {
            Ok(()) => println!("{}", path.display()),
            Err(error) => println!("保存失败 {name}: {error}"),
        }
    }
}

/// 探针：打印系统媒体会话（SMTC）报的播放状态。
///
/// 播放 / 暂停共用一个键，提示条全靠它分辨这次是「开始播」还是「停下来」。
/// 屏幕上显示得不对时先跑 `--probe-media`，看系统到底报了什么。
pub fn run_media() {
    println!("playing={:?}", crate::platform::media::is_playing());
}

/// 探针：黑名单判定。没传 pid 就看当前前台窗口。
///
/// 「拖到窗口上却拾到了别的进程」「名单加了还是不生效」先跑这个：
/// 它把名单、前台进程链（自己 + 祖先）、以及最终判定一次全打出来。
pub fn run_block(pid: Option<u32>) {
    let paths = AppPaths::discover();
    let store = crate::config::ConfigStore::load(paths.config_path());
    let config = store.get().clone();
    let block = &config.app_block;
    println!("config={}", paths.config_path().display());
    println!("fullscreen_switch={}", block.fullscreen);
    for (index, entry) in block.entries.iter().enumerate() {
        println!("  entry[{index}] {:?} {}", entry.kind, entry.path);
    }
    if block.entries.is_empty() {
        println!("（名单是空的）");
    }
    for (index, entry) in block.fullscreen_exempt.iter().enumerate() {
        println!("  exempt[{index}] {:?} {}", entry.kind, entry.path);
    }

    let chain = match pid {
        Some(pid) => crate::platform::fullscreen::process_chain(pid),
        None => crate::platform::fullscreen::foreground_process_chain(),
    };
    for (index, path) in chain.iter().enumerate() {
        let hit = block.blocks_exe(path);
        println!(
            "  chain[{index}] {path}{}",
            if hit { "  <= 命中" } else { "" }
        );
    }
    let blocked = chain.iter().any(|exe| block.blocks_exe(exe));
    let exempt = block.exempts_fullscreen(&chain);
    println!("exempt={exempt}（全屏例外名单命中时，全屏那条不算让路）");
    println!("blocked={blocked}");
    if block.fullscreen {
        println!(
            "fullscreen_now={}",
            crate::platform::fullscreen::is_fullscreen()
        );
    }
}

pub fn run(watch_seconds: Option<u64>) {
    let paths = AppPaths::discover();
    let engine = AudioEngine::spawn(paths.icons_dir(), 64, app_name_capitalize());
    let events = engine.events();

    if let Some(seconds) = watch_seconds {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        let mut last_revision = u64::MAX;
        while Instant::now() < deadline {
            if let Ok(AudioEvent::Snapshot(snapshot)) = events.recv_blocking() {
                if snapshot.apps_revision != last_revision {
                    last_revision = snapshot.apps_revision;
                    println!("{}", render(&snapshot));
                } else {
                    print!("\r{}", compact(&snapshot));
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                }
            }
        }
        engine.send(AudioCommand::Shutdown);
        println!();
        return;
    }

    if let Ok(AudioEvent::Snapshot(snapshot)) = events.recv_blocking() {
        println!("{}", render(&snapshot));
    } else {
        println!("未取到音频快照");
    }
    engine.send(AudioCommand::Shutdown);
}

/// 探针：每应用的播放设备（未公开的 AudioPolicyConfig）。
///
/// 不带参数只读打印；给 pid + 设备 id 就写一次（`default` = 恢复跟随默认）。
/// 用来回答「右键菜单里选了设备却没生效」「标记不出现」这类问题。
pub fn run_appdev(pid: Option<u32>, device: Option<&str>) {
    let _apartment = crate::audio::com::ComApartment::init_mta();
    let Some(policy) = crate::audio::appdevice::AppDevicePolicy::new() else {
        println!("这台系统拿不到 AudioPolicyConfig（应用级设备切换不可用）");
        return;
    };

    if let (Some(pid), Some(device)) = (pid, device) {
        let target = (device != "default").then_some(device);
        let ok = policy.set_device(pid, target);
        match target {
            Some(id) => println!("set pid={pid} -> {id:?} applied={ok}"),
            None => println!("set pid={pid} -> 跟随默认设备 applied={ok}"),
        }
    }

    if let Some(pid) = pid {
        println!("pid={pid} 当前设备: {:?}", policy.device_of(pid));
        return;
    }

    let paths = AppPaths::discover();
    let engine = AudioEngine::spawn(paths.icons_dir(), 64, app_name_capitalize());
    let events = engine.events();
    if let Ok(AudioEvent::Snapshot(snapshot)) = events.recv_blocking() {
        println!("音频层报 app_routing={}", snapshot.app_routing);
        for app in &snapshot.apps {
            println!(
                "  {:<28} pid={:<6} device={:?}",
                app.name, app.pid, app.device_id
            );
        }
        for device in snapshot.devices.iter().filter(|d| d.enabled) {
            println!("可用设备 {} = {:?}", device.name, device.id);
        }
    }
    engine.send(AudioCommand::Shutdown);
}

/// 探针：走一遍「打开蓝牙设备面板」这条入口。
///
/// 面板是系统 UI，我们只管把 `ms-controlcenter:bluetooth` 发出去，
/// 顺带用系统自带的 UIA 看一眼它是不是真的停在蓝牙页。
pub fn run_bt() {
    crate::platform::shell::bluetooth_panel();
    std::thread::sleep(Duration::from_secs(2));
    println!("已发送 ms-controlcenter:bluetooth");
}

/// 探针：系统 AEP 里到底列了哪些蓝牙端点（名字 / 协议 / 连没连）。
///
/// 托盘提示「蓝牙鼠标不显示」这种问题只看这一份：先确认系统那边有没有这台设备、
/// 再确认它落在经典还是 LE 那条查询里。
pub fn run_bt_list() {
    print!("{}", crate::platform::radio::dump_bt_endpoints());
    let info = crate::platform::radio::link_info();
    println!("link_info().bt_devices = {:?}", info.bt_devices);
}

/// 探针：把面板悬停卡片要用的连接信息原样打出来。
///
/// 卡片上写的 SSID、信号格数、IPv4、已连接蓝牙设备，都出自
/// `platform::radio::link_info()`；这里单独跑一遍，省得为了看一眼数值去悬停。
pub fn run_radio() {
    // 只读连接信息。**不要把 `enabled_both()` 放在前面**：同一线程连着枚举两遍
    // 无线电时 WinRT 会直接段错误（实测），生产代码里两条路各起一个线程，不会撞。
    let info = crate::platform::radio::link_info();
    println!("WiFi 已连接 = {}", info.wifi.connected);
    println!("SSID = {:?}", info.wifi.ssid);
    println!("信号 = {:?}（0..=5）", info.wifi.signal);
    println!("IPv4 = {:?}", info.wifi.ipv4);
    println!("WiFi 开着 = {} / 有网卡 = {}", info.wifi_on, info.wifi_present);
    println!("蓝牙开着 = {} / 有硬件 = {}", info.bt_on, info.bt_present);
    println!("已连接蓝牙设备 = {:?}", info.bt_devices);
}

/// 探针：移动热点能不能用、现在什么状态。
///
/// `NetworkOperatorTetheringManager` 在「没有可共享的连接」和「网卡不支持同时连 + 发」
/// 两种情况下会直接构造失败，界面上表现为按钮点了没反应 —— 所以单独跑一遍，
/// 看是哪一步断的。传 `on` / `off` 就真去开关一次（会真的动网卡）。
///
/// 两次 WinRT 调用各起一个线程：同一线程连着走两遍这类枚举有段错误的前科
/// （见 `run_radio` 上面那段注释），这里照生产代码的分法来。
pub fn run_hotspot(action: Option<&str>) {
    // 每行都立刻刷出去：这个探针在某些状态下会段错误（见文件末尾那条注释），
    // 管道里的 stdout 是块缓冲，不刷就整段丢掉，最后「崩在哪一行」都看不出来。
    fn say(line: String) {
        use std::io::Write;
        println!("{line}");
        let _ = std::io::stdout().flush();
    }
    if let Some(action) = action {
        let want = action == "on";
        let landed = std::thread::spawn(move || crate::platform::radio::set_hotspot_sync(want))
            .join()
            .unwrap_or(false);
        say(format!(
            "{}热点 → 回读 {}",
            if want { "开启" } else { "关闭" },
            landed
        ));
        // 切换后隔多久去读：`BOLUME_HS_DELAY=<毫秒>`。用来量「切换完这一小段
        // 时间窗里读状态会不会段错误」（已知会，见本文件末尾那条注释）。
        let delay: u64 = std::env::var("BOLUME_HS_DELAY")
            .ok()
            .and_then(|raw| raw.trim().parse().ok())
            .unwrap_or(0);
        if delay > 0 {
            say(format!("等 {delay}ms 再读"));
            std::thread::sleep(std::time::Duration::from_millis(delay));
        }
    }
    let info = std::thread::spawn(crate::platform::radio::hotspot)
        .join()
        .unwrap_or_default();
    say(format!("能开热点 = {}", info.supported));
    say(format!("正在开 = {}", info.on));
    say(format!("热点名 = {:?}", info.ssid));
    say(format!("已连接设备 = {}", info.clients));
    for name in &info.devices {
        say(format!("  · {name}"));
    }
    let unnamed = (info.clients as usize).saturating_sub(info.devices.len());
    if info.on && unnamed > 0 {
        say(format!("  （{unnamed} 台报不出名字，只计数）"));
    }
    say("读完，进程准备退出".to_string());
}

/// 探针：当前解析出来的主题 / 自选色（跟随系统 + Windows 强调色）。
///
/// 用来确认「外观模式」「强调色第一个跟随」到底落在哪个颜色上 —— 界面里那些
/// 强调色的东西（选中的页签、滑条填充）都是从这套解析结果推出来的。
pub fn run_theme() {
    let paths = AppPaths::discover();
    let config = crate::config::ConfigStore::load(paths.config_path())
        .get()
        .clone();
    println!("跟随系统（外观模式） = {}", config.theme_follow_system);
    println!(
        "系统深色 = {} / 系统强调色 = {:?}",
        crate::platform::system_theme::is_dark(),
        crate::platform::system_theme::accent_hex()
    );
    println!(
        "打底模板 = {}（跟随系统时由系统亮暗决定，固定模式一律深色）",
        if crate::gui::base_is_dark(&config) {
            "深色"
        } else {
            "浅色"
        }
    );
    let (surface, accent) = crate::gui::theme_custom(&config);
    println!("自选底色 = {surface:?} / 自选强调色 = {accent:?}");
    println!(
        "强调色跟系统走 = {}",
        crate::gui::accent_follows_system(&config)
    );
    println!("config_rev = {}", config.config_rev);
}

/// 探针：显示器亮度（走的和亮度窗口同一条 DDC/CI 线程）。
///
/// 不带参数：连读几轮，打出每台的亮度与「不支持」；
/// 给 `名字:百分比`（例如 `XG279Q:40`）：再写一次，确认能不能写进去。
/// 用来回答「显示器显示不支持 / 拖了滑条没反应」—— 是 DDC/CI 根本读不通，
/// 还是读通过一次之后被锁在「不支持」上。
pub fn run_display(write: Option<(&str, u32)>, rounds: u32) {
    use crate::display::{DisplayCommand, DisplayEngine, DisplayEvent};
    use std::time::Duration;

    /// 工作线程偶尔会卡在一次 DDC 往返里，探针不能陪着一起挂住。
    ///
    /// 用轮询而不是「另开一条线程 recv_blocking」：那种写法超时之后线程还赖在
    /// 通道上，会把后面的事件吞掉（第一版就是这么错的，看到的全是空列表）。
    fn next(
        events: &async_channel::Receiver<DisplayEvent>,
        timeout: Duration,
    ) -> Option<DisplayEvent> {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Ok(event) = events.try_recv() {
                return Some(event);
            }
            if std::time::Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    let engine = DisplayEngine::spawn();
    let events = engine.events();

    for round in 0..rounds.max(1) {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(600));
        }
        engine.send(DisplayCommand::Refresh);
        match next(&events, Duration::from_secs(8)) {
            Some(DisplayEvent::Monitors(list)) => {
                println!("第 {} 轮枚举：{} 台", round + 1, list.len());
                for info in &list {
                    if info.hdr {
                        println!(
                            "  {:<34}  开 HDR（不可调）{:<5}  key={}",
                            info.name,
                            info.brightness.map(|p| format!("{p}%")).unwrap_or_default(),
                            info.key
                        );
                        continue;
                    }
                    match info.brightness {
                        Some(percent) => {
                            println!("  {:<34} {percent:>3}%  key={}", info.name, info.key)
                        }
                        None => println!(
                            "  {:<34} 不支持（DDC/CI 读不通）  key={}",
                            info.name, info.key
                        ),
                    }
                }
            }
            Some(DisplayEvent::Error(error)) => println!("第 {} 轮枚举失败：{error}", round + 1),
            None => println!("第 {} 轮超时（DDC/CI 卡住了）", round + 1),
        }
    }

    if let Some((needle, percent)) = write {
        engine.send(DisplayCommand::Refresh);
        let Some(DisplayEvent::Monitors(list)) = next(&events, Duration::from_secs(8)) else {
            println!("写入前枚举失败，放弃");
            engine.send(DisplayCommand::Shutdown);
            return;
        };
        // `*` = 所有调得动的台。一次给好几台写，正是「中键把预设套给所有屏」的形态。
        let targets: Vec<(String, String)> = list
            .iter()
            .filter(|info| {
                info.adjustable()
                    && (needle == "*"
                        || info.name.contains(needle)
                        || info.key.contains(needle))
            })
            .map(|info| (info.key.clone(), info.name.clone()))
            .collect();
        if targets.is_empty() {
            println!("没有匹配 {needle:?} 的可调显示器：");
            for info in &list {
                println!("  {} （{}）", info.name, info.key);
            }
            engine.send(DisplayCommand::Shutdown);
            return;
        }
        println!("写入 {} 台 -> {percent}%", targets.len());
        // 连着发，中间不留缝：工作线程会一口气收下。
        for (key, name) in &targets {
            println!("  {name}");
            engine.send(DisplayCommand::SetBrightness {
                key: key.clone(),
                value: percent,
            });
        }
        // 每台一次 DDC 写几十毫秒，个别屏要几百毫秒，留够再回读。
        std::thread::sleep(Duration::from_millis(600 + 900 * targets.len() as u64));
        engine.send(DisplayCommand::Refresh);
        if let Some(DisplayEvent::Monitors(after)) = next(&events, Duration::from_secs(8)) {
            for (key, name) in &targets {
                let value = after
                    .iter()
                    .find(|info| info.key == *key)
                    .and_then(|info| info.brightness);
                println!("  {name} 回读：{value:?}");
            }
        }
    }

    engine.send(DisplayCommand::Shutdown);
}

/// 探针：单独调一个应用的音量（走的就是面板滑块那条命令）。
///
/// 用来回答「把应用指到别的设备之后拖它的音量没反应」这类问题：
/// 会先确认这个 pid 在不在会话名单里 —— 会话是挂在设备上的，应用跑去别台设备之后
/// 如果只枚举默认设备就找不到它，命令会被直接丢掉。
/// 默认播放端点的电平表（探针专用：直接读，不经过引擎快照）。
fn open_meter() -> Option<windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation> {
    use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
    use windows::Win32::Media::Audio::{
        ERole, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};

    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, ERole(1)).ok()?;
        device.Activate::<IAudioMeterInformation>(CLSCTX_ALL, None).ok()
    }
}

/// 探针：盯一段时间的端点电平，每 100ms 打一个峰值。
///
/// 用来回答「按音量键到底响没响」：另一头按键，这头看哪一格跳起来。
/// 用法：`--probe-sound-watch <秒>`（默认 5 秒）。
pub fn run_sound_watch(seconds: f32) {
    let _apartment = crate::audio::com::ComApartment::init_mta();
    let Some(meter) = open_meter() else {
        println!("读不到默认端点的电平表");
        return;
    };
    let deadline = Instant::now() + Duration::from_secs_f32(seconds.max(1.0));
    print!("每 100ms 的峰值：");
    while Instant::now() < deadline {
        let mut peak = 0.0f32;
        let bucket = Instant::now() + Duration::from_millis(100);
        while Instant::now() < bucket {
            if let Ok(value) = unsafe { meter.GetPeakValue() } {
                peak = peak.max(value);
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        print!("{peak:.2} ");
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
    println!();
}

/// 探针：音量音效到底有没有声音。
///
/// 播指定音效，同时**直接**（不经引擎快照）每 3ms 读一次默认端点的电平表：
/// 静息 → 播放期间峰值抬起来了，就说明 `PlaySoundW` 那条路真把声音送进了端点。
/// WAV 头写错、`SND_MEMORY` 那块内存被提前释放、设备静音，都会表现成「一动不动」。
///
/// 为什么不信引擎快照：空闲时快照是慢节奏的（一秒几份），而音效只有 20~300ms，
/// 短的那几种正好落在两次采样中间 —— 拿快照判断会把「有声音」判成「没声音」。
///
/// 用法：`--probe-sound [轻点名] [音量%] [应用音量%]`，例如 `--probe-sound chime 90`。
///
/// 第三个参数专门用来看「调应用音量时音效跟着变轻」这条路：给了它就按
/// [`crate::platform::sound::step_app`] 走（应用线性音量 = 这个百分比），
/// 不给就还是设备口径的 [`crate::platform::sound::preview`]。
pub fn run_sound(style: Option<&str>, volume: Option<u32>, app_level: Option<f32>) {
    let _apartment = crate::audio::com::ComApartment::init_mta();
    let Some(meter) = open_meter() else {
        println!("读不到默认端点的电平表，这个探针在这台机器上用不了");
        return;
    };

    let mut config = crate::config::Config::default();
    config.volume_sound.enabled = true;
    config.volume_sound.volume = volume.unwrap_or(80).clamp(5, 100);
    if let Some(name) = style {
        config.volume_sound.style = crate::config::VolumeSoundStyle::ALL
            .into_iter()
            .find(|item| item.key() == name)
            .unwrap_or_default();
    }
    println!(
        "音效 {:?}（{}）音量 {}%",
        config.volume_sound.style,
        config.volume_sound.style.key(),
        config.volume_sound.volume
    );

    let read = |window: Duration| {
        let deadline = Instant::now() + window;
        let mut peak = 0.0f32;
        while Instant::now() < deadline {
            if let Ok(value) = unsafe { meter.GetPeakValue() } {
                peak = peak.max(value);
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        peak
    };

    // 先量一段静息当基线：机器上正在放歌时这个值本来就高，要跟播放期间分开看。
    let baseline = read(Duration::from_millis(300));
    let mut loudest = 0.0f32;
    if let Some(level) = app_level {
        println!("按「应用音量 {level:.0}%」那一路播放（响度乘 app_scale）");
    }
    for _ in 0..3 {
        match app_level {
            Some(level) => crate::platform::sound::step_app(
                &config,
                crate::config::VolumeGesture::AppDrag,
                (level / 100.0).clamp(0.0, 1.0),
            ),
            None => crate::platform::sound::preview(&config),
        }
        loudest = loudest.max(read(Duration::from_millis(350)));
        std::thread::sleep(Duration::from_millis(120));
    }
    println!("静息峰值 {baseline:.3} → 播放期间 {loudest:.3}");
    if loudest > baseline + 0.01 {
        println!("结论：有声音");
    } else {
        println!("结论：没听到 —— 检查设备是否静音 / 音量为 0");
    }
}

pub fn run_appvol(pid: u32, percent: f32) {
    let paths = AppPaths::discover();
    let engine = AudioEngine::spawn(paths.icons_dir(), 64, app_name_capitalize());
    let events = engine.events();
    let snapshot = match events.recv_blocking() {
        Ok(AudioEvent::Snapshot(snapshot)) => snapshot,
        _ => {
            println!("未取到音频快照");
            return;
        }
    };

    let Some(app) = snapshot.apps.iter().find(|app| app.pid == pid) else {
        println!("pid={pid} 不在会话名单里 —— 应用音量命令会被丢掉");
        for app in &snapshot.apps {
            println!("  {:<28} pid={}", app.name, app.pid);
        }
        engine.send(AudioCommand::Shutdown);
        return;
    };
    let key = app.key.clone();
    println!(
        "找到 {:<28} pid={} 当前 {:.0}% peak={:.3}",
        app.name,
        app.pid,
        app.volume * 100.0,
        app.peak
    );

    engine.send(AudioCommand::SetAppVolume {
        key: key.clone(),
        volume: percent / 100.0,
        unmute: false,
    });

    // 写入是异步的，等几张快照再回报：peak 是真实采样，掉下来才算真生效。
    let mut last = None;
    for _ in 0..24 {
        if let Ok(AudioEvent::Snapshot(snapshot)) = events.recv_blocking() {
            if let Some(app) = snapshot.apps.iter().find(|app| app.key == key) {
                last = Some((app.volume, app.peak, app.muted));
            }
        }
    }
    match last {
        Some((volume, peak, muted)) => println!(
            "  → {:.0}% peak={:.3}{}",
            volume * 100.0,
            peak,
            if muted { " (静音)" } else { "" }
        ),
        None => println!("  → 写入后应用从名单里消失了"),
    }
    engine.send(AudioCommand::Shutdown);
}

fn render(snapshot: &Snapshot) -> String {
    let mut out = String::new();
    out.push_str("=== 设备 ===\n");
    for device in &snapshot.devices {
        out.push_str(&format!(
            "{} {} [{}] {}{} peak={:.3}{}  {}\n",
            if device.is_default { "*" } else { " " },
            device.name,
            format!("{:?}", device.kind),
            format!(
                "{:.1} dB / {}%",
                super::audio::amplitude_to_db(device.volume),
                volume_to_percent(device.volume)
            ),
            if device.muted { " (静音)" } else { "" },
            device.peak,
            if device.enabled { "" } else { " (已禁用)" },
            device.description,
        ));
    }
    out.push_str("=== 应用会话 ===\n");
    if snapshot.apps.is_empty() {
        out.push_str("(当前设备没有活动会话)\n");
    }
    for app in &snapshot.apps {
        // 会话挂在哪台设备上：应用被指到别的设备后，这条会和「跟随默认」不一样。
        let on = app
            .session_devices
            .iter()
            .map(|id| {
                snapshot
                    .devices
                    .iter()
                    .find(|device| &device.id == id)
                    .map(|device| truncate(&device.name, 18))
                    .unwrap_or_else(|| "?".into())
            })
            .collect::<Vec<_>>()
            .join(" + ");
        out.push_str(&format!(
            "  {:<28} pid={:<6} {}{} peak={:.3} state={} on={} key={} icon={}\n",
            truncate(&app.name, 28),
            app.pid,
            format!(
                "{:.1} dB / {}%",
                super::audio::amplitude_to_db(app.volume),
                volume_to_percent(app.volume)
            ),
            if app.muted { " (静音)" } else { "" },
            app.peak,
            app.state,
            if on.is_empty() { "-" } else { &on },
            app.key,
            app.icon_path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "-".into()),
        ));
    }
    out
}

fn compact(snapshot: &Snapshot) -> String {
    let device = snapshot
        .devices
        .iter()
        .find(|device| device.is_default)
        .map(|device| {
            format!(
                "{} {}% peak {:.2}",
                device.name,
                format!(
                    "{:.1} dB / {}%",
                    super::audio::amplitude_to_db(device.volume),
                    volume_to_percent(device.volume)
                ),
                device.peak
            )
        })
        .unwrap_or_else(|| "无默认设备".into());
    let apps = snapshot
        .apps
        .iter()
        .map(|app| {
            format!(
                "{}={}%/{:.2}",
                truncate(&app.name, 12),
                format!(
                    "{:.1} dB / {}%",
                    super::audio::amplitude_to_db(app.volume),
                    volume_to_percent(app.volume)
                ),
                app.peak
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    format!("{device} | {apps}")
}

/// 设置里的「应用名首字母大写」：探针要显示成界面上的样子。
fn app_name_capitalize() -> bool {
    let paths = AppPaths::discover();
    crate::config::ConfigStore::load(paths.config_path())
        .get()
        .app_name_capitalize
}

fn truncate(value: &str, limit: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= limit {
        return value.to_string();
    }
    let mut text: String = chars[..limit.saturating_sub(1)].iter().collect();
    text.push('…');
    text
}

/// 诊断：把显示器 / 亮度这条链路上的原始信息写成一个 txt，并复制到剪贴板。
///
/// 用法：`Bolume.exe --diag-displays`（或者直接把本程序改名成 `BolumeDiag.exe`
/// 双击 —— 见 `main` 里的那条判断，交给不懂命令行的用户时用后者）。
/// 落点：exe 旁边 `Bolume-diag.txt`；那里不可写就落到临时目录。
pub fn run_diag() {
    use std::fmt::Write as _;

    let mut report = crate::display::diag_report();

    // 顺带记一段配置：有些问题是「亮度功能根本没开」，光看硬件层看不出来。
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if let Ok(text) = std::fs::read_to_string(dir.join("config.json")) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    let _ = writeln!(report, "\n── config.json");
                    for key in [
                        "config_rev",
                        "brightness",
                        "panel_layout",
                        "language",
                    ] {
                        if let Some(item) = value.get(key) {
                            let _ = writeln!(
                                report,
                                "   {key} = {}",
                                serde_json::to_string(item).unwrap_or_default()
                            );
                        }
                    }
                }
            }
        }
    }

    println!("{report}");

    let path = diag_path();
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend(report.as_bytes());
    let saved = std::fs::write(&path, &bytes).is_ok();
    let copied = crate::platform::clipboard::set_text(&report);

    let message = if saved {
        format!(
            "诊断信息已保存到：\n{}\n\n{}",
            path.display(),
            if copied {
                "同时也复制到剪贴板了，可以直接粘贴发送。"
            } else {
                "请把这个文件发给我。"
            }
        )
    } else {
        "诊断信息生成失败（写文件出错），请把弹出的控制台内容拍照发我。".to_string()
    };
    message_box("Bolume 诊断", &message);
}

/// 诊断文件落在 exe 旁边；不可写（装在 Program Files 之类）就落临时目录。
fn diag_path() -> std::path::PathBuf {
    let dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()))
        .unwrap_or_else(std::env::temp_dir);
    let candidate = dir.join("Bolume-diag.txt");
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&candidate)
    {
        Ok(_) => candidate,
        Err(_) => std::env::temp_dir().join("Bolume-diag.txt"),
    }
}

/// 一个只有「确定」的系统消息框（诊断跑完总得告诉用户去哪儿拿文件）。
fn message_box(caption: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND, MessageBoxW,
    };
    use windows::core::PCWSTR;

    let text: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let caption: Vec<u16> = caption.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(caption.as_ptr()),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}
