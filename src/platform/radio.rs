//! WiFi / 蓝牙无线电的开关状态与切换。
//!
//! 面板左下角那两个双按钮（左半开关、右半展开）背后接的就是这里。
//! 走 WinRT `Windows.Devices.Radios`：`Radio::GetRadiosAsync()` 列出所有无线电，
//! 按 `RadioKind`（WiFi / Bluetooth）挑出目标，`State()` 读开关、`SetStateAsync()` 切换。
//!
//! 这个 API 是**异步**的（返回 `IAsyncOperation`），这边用 `.join()`（阻塞等待完成）
//! 包成同步函数；调用方自己再放后台线程，就不会卡住 UI。读写无线电有几百毫秒到
//! 一两秒的落地延迟，读实时状态才不会让按钮的「亮 / 灭」跟系统脱节。
//!
//! ## 一个必须避开的坑
//!
//! WinRT 的 `.join()` 阻塞等待时会在**当前线程**跑 COM 消息泵。如果这个线程是
//! gpui 的 `background_executor` 线程池（它们可能没按 MTA 初始化 COM，或者
//! WinRT 把调用 marshal 回主线程），消息泵就会触发 gpui 窗口的 `window_procedure`，
//! 重入借用 App 的 RefCell —— 日志刷屏 `RefCell already borrowed`，release 下
//! `panic=abort` 直接崩。所以这里**每个调用都先在本线程初始化 MTA 套间**，
//! 并且调用方要用真正的 `std::thread::spawn`（不是 gpui 线程池）来跑。

use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Networking::Connectivity::NetworkInformation;
use windows::Networking::HostNameType;
use windows::Networking::NetworkOperators::{
    NetworkOperatorTetheringManager, TetheringOperationalState,
};

/// 在当前线程初始化 MTA COM 套间（没初始化才做），返回的守卫反初始化。
/// WinRT 的 Radio 调用得在明确的套间里跑，否则 `.join()` 的消息泵会乱套。
fn init_mta() -> crate::audio::com::ComApartment {
    crate::audio::com::ComApartment::init_mta()
}

/// 找到指定种类（WiFi / 蓝牙）的无线电，没有就返回 None。
fn find_radio(kind: RadioKind) -> Option<Radio> {
    let radios = Radio::GetRadiosAsync().ok()?.join().ok()?;
    (0..radios.Size().ok()?).find_map(|i| {
        let radio = radios.GetAt(i).ok()?;
        (radio.Kind().ok()? == kind).then_some(radio)
    })
}

/// WiFi 无线电当前是不是开的。没有无线网卡按「关」处理。
pub fn wifi_enabled() -> bool {
    let _apartment = init_mta();
    matches!(
        find_radio(RadioKind::WiFi).and_then(|r| r.State().ok()),
        Some(RadioState::On)
    )
}

/// 蓝牙无线电当前是不是开的。没有无线电按「关」处理。
pub fn bluetooth_enabled() -> bool {
    let _apartment = init_mta();
    matches!(
        find_radio(RadioKind::Bluetooth).and_then(|r| r.State().ok()),
        Some(RadioState::On)
    )
}

/// 一次把 WiFi 和蓝牙的状态都读出来，返回 `(wifi, bluetooth)`。
///
/// 面板开着的时候要定期对一次系统状态，两次 `GetRadiosAsync` 不如一次枚举完 ——
/// 每次枚举都要跑一遍 COM + 异步等待，能省就省。
pub fn enabled_both() -> (bool, bool) {
    let _apartment = init_mta();
    let mut wifi = false;
    let mut bluetooth = false;

    let Some(radios) = Radio::GetRadiosAsync().ok().and_then(|op| op.join().ok()) else {
        return (false, false);
    };
    let Ok(size) = radios.Size() else {
        return (false, false);
    };
    for index in 0..size {
        let Ok(radio) = radios.GetAt(index) else {
            continue;
        };
        let (Ok(kind), Ok(state)) = (radio.Kind(), radio.State()) else {
            continue;
        };
        let on = state == RadioState::On;
        match kind {
            RadioKind::WiFi => wifi = on,
            RadioKind::Bluetooth => bluetooth = on,
            _ => {}
        }
    }
    (wifi, bluetooth)
}

/// 打开 / 关闭 WiFi 无线电（同步，阻塞）。返回最终状态是否「开着」。
pub fn set_wifi_sync(enabled: bool) -> bool {
    let _apartment = init_mta();
    let Some(radio) = find_radio(RadioKind::WiFi) else {
        return false;
    };
    let target = if enabled {
        RadioState::On
    } else {
        RadioState::Off
    };
    // SetStateAsync 返回 RadioAccessStatus；无论准没准许，都以回读的实际状态为准。
    let _ = radio.SetStateAsync(target).ok().and_then(|op| op.join().ok());
    radio.State().ok() == Some(RadioState::On)
}

/// 打开 / 关闭蓝牙无线电（同步，阻塞）。返回最终状态是否「开着」。
pub fn set_bluetooth_sync(enabled: bool) -> bool {
    let _apartment = init_mta();
    let Some(radio) = find_radio(RadioKind::Bluetooth) else {
        return false;
    };
    let target = if enabled {
        RadioState::On
    } else {
        RadioState::Off
    };
    let _ = radio.SetStateAsync(target).ok().and_then(|op| op.join().ok());
    radio.State().ok() == Some(RadioState::On)
}

/// WiFi 当前连着的那个网络。
///
/// 字段都是「读不到就没有」：没连上、或者系统一时没缓过来，界面上就空着，
/// 不拿假数据把卡片填满。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WifiLink {
    /// 连着 WLAN 时为真（有线连接不算 —— 这不是 WiFi 的连接信息）。
    pub connected: bool,
    /// SSID；`ProfileName` 也是它，两者都读不到就是 `None`。
    pub ssid: Option<String>,
    /// 信号格数 0..=5。WinRT 只给格数，拿不到 dBm。
    pub signal: Option<u8>,
    /// 这块无线网卡上的 IPv4 地址。
    pub ipv4: Option<String>,
}

/// 一段时间里不太变的那点连接信息：WiFi 连着谁、蓝牙上挂了哪些设备。
///
/// 和 `enabled_both()` 分开读：开关状态 1.2 秒对一次（很快，只有一个 WinRT 调用），
/// 而这里要枚举网络配置和蓝牙设备（几十毫秒到几百毫秒），没必要那么勤。
///
/// 开关状态也一起带回来：托盘提示那种「常驻、隔十几秒才读一次」的地方，
/// 拿这一份就够，不用再为开关单独跑一次 `GetRadiosAsync`。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkInfo {
    pub wifi: WifiLink,
    /// WiFi 无线电存在且开着。
    pub wifi_on: bool,
    /// 这台机器有没有 WiFi 无线电。
    pub wifi_present: bool,
    /// 蓝牙无线电存在且开着。
    pub bt_on: bool,
    /// 这台机器有没有蓝牙无线电（没有的话卡片上不该提「已关闭」）。
    pub bt_present: bool,
    /// 当前处于「已连接」状态的蓝牙设备名（鼠标、耳机、手柄…）。
    pub bt_devices: Vec<String>,
}

/// 读一次连接信息（同步、阻塞，调用方自己放后台线程）。
///
/// 和 `enabled_both()` 一样要 MTA 套间 + 真正的 `std::thread` —— 见文件头那段坑。
pub fn link_info() -> LinkInfo {
    let _apartment = init_mta();
    if std::env::var_os("BOLUME_RADIO_TRACE").is_some() {
        eprintln!("radio: link_info 开始");
    }
    let mut info = LinkInfo::default();
    // 一次枚举把「有没有 / 开没开」都拿齐，后面只在开着的时候才去读连接详情。
    if let Some(radios) = Radio::GetRadiosAsync().ok().and_then(|op| op.join().ok()) {
        if std::env::var_os("BOLUME_RADIO_TRACE").is_some() {
            eprintln!("radio: 枚举到 {} 个无线电", radios.Size().unwrap_or(0));
        }
        for index in 0..radios.Size().unwrap_or(0) {
            let Ok(radio) = radios.GetAt(index) else {
                continue;
            };
            let (Ok(kind), Ok(state)) = (radio.Kind(), radio.State()) else {
                continue;
            };
            let on = state == RadioState::On;
            match kind {
                RadioKind::WiFi => {
                    info.wifi_present = true;
                    info.wifi_on = on;
                }
                RadioKind::Bluetooth => {
                    info.bt_present = true;
                    info.bt_on = on;
                }
                _ => {}
            }
        }
    }
    // 关着的时候没必要去问「连着谁」：既慢，读到的也只会是上一次的残留。
    if info.wifi_on {
        if std::env::var_os("BOLUME_RADIO_TRACE").is_some() {
            eprintln!("radio: 读 wifi_link…");
        }
        info.wifi = wifi_link();
        if std::env::var_os("BOLUME_RADIO_TRACE").is_some() {
            eprintln!("radio: wifi_link 完成 {:?}", info.wifi);
        }
    }
    if info.bt_on {
        info.bt_devices = connected_bluetooth_names();
    }
    info
}

/// WiFi 侧：只认 `InternetConnectionProfile` 的 WLAN 分支。
fn wifi_link() -> WifiLink {
    let mut link = WifiLink::default();
    let Ok(profile) = NetworkInformation::GetInternetConnectionProfile() else {
        return link;
    };
    if !profile.IsWlanConnectionProfile().unwrap_or(false) {
        return link;
    }
    link.connected = true;
    // `GetConnectedSsid()` 是连接中的那个 SSID；`ProfileName()` 在个别驱动上会是
    // 配置文件名（"MyWifi 2"），所以前者优先、后者兜底。
    link.ssid = profile
        .WlanConnectionProfileDetails()
        .ok()
        .and_then(|details| details.GetConnectedSsid().ok())
        .map(|ssid| ssid.to_string())
        .filter(|ssid| !ssid.trim().is_empty())
        .or_else(|| {
            profile
                .ProfileName()
                .ok()
                .map(|name| name.to_string())
                .filter(|name| !name.trim().is_empty())
        });
    link.signal = profile
        .GetSignalBars()
        .ok()
        .and_then(|bars| bars.Value().ok());
    link.ipv4 = wifi_ipv4(&profile);
    link
}

/// 这块无线网卡的 IPv4：`GetHostNames()` 里挑「属于同一网卡」的那条。
///
/// 直接列 `GetHostNames()` 会把有线、VPN、Hyper-V 虚拟网卡的地址一起带出来；
/// 用 `IPInformation().NetworkAdapter().NetworkAdapterId()` 跟当前连接比一下才准。
fn wifi_ipv4(profile: &windows::Networking::Connectivity::ConnectionProfile) -> Option<String> {
    let adapter = profile.NetworkAdapter().ok()?;
    let target = adapter.NetworkAdapterId().ok()?;
    let names = NetworkInformation::GetHostNames().ok()?;
    for index in 0..names.Size().ok()? {
        let Ok(name) = names.GetAt(index) else {
            continue;
        };
        if name.Type().ok() != Some(HostNameType::Ipv4) {
            continue;
        }
        let same = name
            .IPInformation()
            .ok()
            .and_then(|info| info.NetworkAdapter().ok())
            .and_then(|adapter| adapter.NetworkAdapterId().ok())
            .is_some_and(|id| id == target);
        if !same {
            continue;
        }
        let Ok(text) = name.DisplayName() else {
            continue;
        };
        let text = text.to_string();
        // 169.254.x.x 是自动私有地址，等于「没拿到 IP」，显示出来只会让人以为网是通的。
        if text.starts_with("169.254.") {
            continue;
        }
        return Some(text);
    }
    None
}

/// 处于「已连接」状态的蓝牙设备名。
///
/// 走 `BluetoothDevice::GetDeviceSelectorFromConnectionStatus(Connected)` 的 AQS，
/// 比枚举全部配对设备再逐个查状态快得多（配对设备多的机器上差好几百毫秒）。
fn connected_bluetooth_names() -> Vec<String> {
    let Ok(selector) =
        BluetoothDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected)
    else {
        return Vec::new();
    };
    let Some(list) = DeviceInformation::FindAllAsyncAqsFilter(&selector)
        .ok()
        .and_then(|op| op.join().ok())
    else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for index in 0..list.Size().unwrap_or(0) {
        let Ok(device) = list.GetAt(index) else {
            continue;
        };
        let Ok(name) = device.Name() else {
            continue;
        };
        let name = name.to_string();
        let name = name.trim();
        // 有些 BLE 设备只报 MAC、或者干脆空名字，摆出来没意义。
        if name.is_empty() {
            continue;
        }
        names.push(name.to_string());
    }
    names
}

// ---------- 移动热点 ----------
//
// 走 `NetworkOperatorTetheringManager`，就是系统设置里「移动热点」那一页背后
// 的同一套 API：把当前这条互联网连接共享成一个 WiFi 热点。
//
// 两个前提，都可能导致「读得到但开不起来」：
// ① 必须有一条**正在用**的连接（`GetInternetConnectionProfile` 会有值）；
// ② 无线网卡要支持「同时连 + 发」（近十年的网卡基本都行）。
// 所以这里一律以**回读到的实际状态**为准，不看调用返回值 —— 系统只在
// `NetworkOperatorTetheringOperationResult` 里给个枚举，翻译成界面语言没意义。

/// 移动热点现场：开没开、热点名、连了几台。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hotspot {
    /// 这台电脑能不能开热点（没有可用连接 / 系统或组策略禁用了 → 假）。
    pub supported: bool,
    pub on: bool,
    /// 热点名（`Ssid`）。Windows 会自己起一个 `DESKTOP-XXXX 1234` 之类的名字。
    pub ssid: Option<String>,
    /// 当前连着几台设备。
    pub clients: u32,
    /// 连着哪几台（设备名）。
    ///
    /// 只用来「念名字」，**数量以 `clients` 为准**：有些客户端只报 MAC、
    /// 报上来的 host name 是空的，那几台在这份列表里没有条目。
    pub devices: Vec<String>,
}

/// 拿一个管理器。热点是「把某条连接共享出去」，所以先得有那条连接。
fn tethering_manager() -> Option<NetworkOperatorTetheringManager> {
    let profile = NetworkInformation::GetInternetConnectionProfile().ok()?;
    NetworkOperatorTetheringManager::CreateFromConnectionProfile(&profile).ok()
}

/// 管理器的开关状态。`InTransition`（正在起 / 正在停）读不出确定值，返回 `None`。
fn tethering_state(manager: &NetworkOperatorTetheringManager) -> Option<bool> {
    match manager.TetheringOperationalState().ok()? {
        TetheringOperationalState::On => Some(true),
        TetheringOperationalState::Off => Some(false),
        _ => None,
    }
}

/// 连着热点的设备名（`GetTetheringClients`）。
///
/// 每台设备可能报好几个 host name（IPv4、IPv6、本机名各一条），取**第一个非空**的
/// 当显示名 —— 系统给的顺序里第一条就是客户端自己报上来的名字，后面几条是地址。
/// 一条都没有的（有些安卓客户端只报 MAC）跳过：这份列表只用来念名字，
/// 台数另有 `ClientCount()`，不会因为这里少一条就把「3 台」说成「2 台」。
fn hotspot_devices(manager: &NetworkOperatorTetheringManager) -> Vec<String> {
    let Ok(clients) = manager.GetTetheringClients() else {
        return Vec::new();
    };
    let Ok(count) = clients.Size() else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for index in 0..count {
        let Ok(client) = clients.GetAt(index) else {
            continue;
        };
        let name = client.HostNames().ok().and_then(|hosts| {
            let count = hosts.Size().ok()?;
            (0..count).find_map(|index| {
                let host = hosts.GetAt(index).ok()?;
                let name = host.DisplayName().ok()?.to_string();
                let name = name.trim();
                (!name.is_empty()).then(|| name.to_string())
            })
        });
        // 同一台设备偶尔会给两条一样的名字（IPv4 / IPv6 都解析到同一个主机名）。
        if let Some(name) = name {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names
}

/// 读一次热点状态（同步、阻塞，调用方自己放后台线程）。
pub fn hotspot() -> Hotspot {
    let _apartment = init_mta();
    let mut info = Hotspot::default();
    let Some(manager) = tethering_manager() else {
        return info;
    };
    info.supported = true;
    info.on = tethering_state(&manager).unwrap_or(false);
    // 关着的时候读「叫什么、连了几台」只会拿到上一次的残留。
    if !info.on {
        return info;
    }
    info.ssid = manager
        .GetCurrentAccessPointConfiguration()
        .ok()
        .and_then(|config| config.Ssid().ok())
        .map(|ssid| ssid.to_string())
        .filter(|ssid| !ssid.trim().is_empty());
    info.clients = manager.ClientCount().unwrap_or(0);
    info.devices = hotspot_devices(&manager);
    info
}

/// 打开 / 关闭移动热点（同步，阻塞）。返回最终状态是否「开着」。
///
/// **这个动作不在本进程里做，交给一个短命子进程**（`Bolume.exe --hotspot on|off`），
/// 拿它的退出码当结果。原因见 [`set_hotspot_in_process`] 上面那段注释：本进程只要
/// 调过一次 `StartTetheringAsync` / `StopTetheringAsync`，之后再读热点状态就会
/// **段错误** —— 常驻进程里跑这个动作等于给自己埋一颗几秒后炸的雷。
///
/// 起进程的开销（~100ms）相比起 AP 本身（1~4 秒）可以忽略；子进程是 `--hotspot`
/// 模式，不建窗口、不接管托盘、不碰单实例锁。
pub fn set_hotspot_sync(enabled: bool) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    // 子进程的退出码：0 = 回读是「开」，1 = 回读是「关」，其它（含被崩掉）= 没做成。
    let status = std::process::Command::new(exe)
        .arg("--hotspot")
        .arg(if enabled { "on" } else { "off" })
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    matches!(status, Ok(status) if status.code() == Some(0))
}

/// 真正开关热点的实现 —— **只能在会被丢弃的进程里调**。
///
/// 踩过的坑：同一个进程里调过 `StartTetheringAsync` / `StopTetheringAsync` 之后，
/// `NetworkInformation::GetInternetConnectionProfile()` 必然段错误（`0xC0000005`）。
/// 实测过「切换完立刻读」「等 0.5s / 1.5s / 3s 再读」，全都崩在同一行；
/// 换个新进程读同一个（刚切换过的）系统状态则完全正常 —— 也就是说被弄坏的是
/// **进程内的 COM 状态**，不是系统状态。所以常驻进程只读、不写：
/// 写交给 [`set_hotspot_sync`] 起的子进程，它做完就 `exit`，崩也没人受影响。
///
/// 返回最终状态是否「开着」，以**回读**为准 —— 系统返回的那个枚举不直接采信。
pub fn set_hotspot_in_process(enabled: bool) -> bool {
    let _apartment = init_mta();
    let Some(manager) = tethering_manager() else {
        return false;
    };
    let action = if enabled {
        manager.StartTetheringAsync()
    } else {
        manager.StopTetheringAsync()
    };
    // 用 join() 一直等到系统落地，再回读状态 —— 返回的那个枚举不直接采信。
    let _ = action.ok().and_then(|action| action.join().ok());
    tethering_state(&manager).unwrap_or(false)
}
