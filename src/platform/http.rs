//! 最小 HTTPS GET（WinHTTP）。
//!
//! 整个程序只有「检查更新」会联网。为一个 GET 把 reqwest + TLS 拖进来要多几 MB
//! 和一棵新的依赖树；WinHTTP 是系统自带的（Win10/11 都有），还自动沿用 IE/系统
//! 代理设置 —— 公司网、校园网那种要代理的环境不用自己再配一遍。
//!
//! 只要两件事：拿到一段字节（GitHub API 的 JSON），或者把一段字节落成文件
//! （发布包 zip）。所以这里没有请求头、没有 POST、没有公共 API 之外的野心。
//!
//! 注意：调用方要用**真正的 `std::thread::spawn`**（或 gpui 的线程池之外），
//! 这里是同步阻塞调用，放在 UI 线程上会把界面卡住。

use std::{ffi::c_void, path::Path};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY, WINHTTP_ACCESS_TYPE_NAMED_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_REDIRECT_POLICY,
    WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS, WINHTTP_QUERY_CONTENT_LENGTH,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::PCWSTR;

/// 用户自己填的代理（`host:port`）。空 = 跟随系统 / IE 设置。
///
/// 放成全局而不是层层传参：这程序只有更新会联网，而设置页、托盘、提示卡三处
/// 都可能发起请求 —— 每个调用点带一份代理参数只会多出三条改错的机会。
static PROXY: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// 更新设置页里改完代理后调这个（启动时也要按配置设一次）。
pub fn set_proxy(host_port: &str) {
    let trimmed = host_port.trim();
    let value = (!trimmed.is_empty()).then(|| trimmed.to_string());
    if let Ok(mut slot) = PROXY.lock() {
        *slot = value;
    }
}

fn proxy() -> Option<String> {
    PROXY.lock().ok().and_then(|slot| slot.clone())
}

/// 把一个 Win32 / HRESULT 错误翻成一句能看的字。
///
/// `Error::message()` 在部分 WinHTTP 失败上返回空串（系统没给文案），
/// 那就至少把错误码给出来 —— 界面上留一句「连不上服务器：」比空着更让人困惑。
fn describe(error: &windows::core::Error) -> String {
    let code = error.code().0 as u32;
    let message = error.message();
    // WinHTTP 自己那组错误码是 12000 段，系统消息表里不一定有中文条目。
    let hint = match code {
        12007 => Some("域名解析失败"),
        12002 => Some("请求超时"),
        12029 => Some("无法连接"),
        12030 | 12031 | 12057 => Some("连接被断开"),
        12175 => Some("TLS 握手失败"),
        _ => None,
    };
    match (hint, message.is_empty()) {
        (Some(hint), true) => format!("{hint}（0x{code:08x}）"),
        (Some(hint), false) => format!("{hint}：{message}（0x{code:08x}）"),
        (None, true) => format!("0x{code:08x}"),
        (None, false) => message,
    }
}

/// 一次 GET 可能出的错（都是给人看的一句话，见 [`HttpError::message`]）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpError {
    /// 地址解析不了（只认 http / https）。
    BadUrl,
    /// 服务器答了，但不是 200。
    Status(u16),
    /// 应答太大：更新包有上限，别让一个坏地址把磁盘写满。
    TooLarge,
    /// 连不上 / 超时 / DNS 失败（里面是系统的原话）。
    Network(String),
    /// 写不进目标文件。
    Write,
}

impl HttpError {
    /// 给界面用的一句话（中 / 英）。
    pub fn message(&self, chinese: bool) -> String {
        match (self, chinese) {
            (HttpError::BadUrl, true) => "更新地址不合法".to_string(),
            (HttpError::BadUrl, false) => "Malformed update URL".to_string(),
            (HttpError::Status(code), true) => match code {
                404 => "服务器返回 404：这条地址上没有发布版本".to_string(),
                403 => "服务器不让查（403，多半是接口超过免费额度），过一阵再试或换个更新源"
                    .to_string(),
                429 => "查得太频繁（429），过一阵再试".to_string(),
                _ => format!("服务器返回 {code}"),
            },
            (HttpError::Status(code), false) => match code {
                404 => "Server replied 404: no release at that address".to_string(),
                403 => {
                    "Server refused (403, likely out of quota) — try again later or switch the update source"
                        .to_string()
                }
                429 => "Too many requests (429), try again later".to_string(),
                _ => format!("Server replied {code}"),
            },
            (HttpError::TooLarge, true) => "安装包太大了，已放弃".to_string(),
            (HttpError::TooLarge, false) => "The package is too large, giving up".to_string(),
            (HttpError::Network(reason), true) => format!("连不上服务器：{reason}"),
            (HttpError::Network(reason), false) => format!("Cannot reach the server: {reason}"),
            (HttpError::Write, true) => "写不进临时目录".to_string(),
            (HttpError::Write, false) => "Cannot write to the temp folder".to_string(),
        }
    }
}

/// 拆出来的 URL 片段。手写而不是用 `WinHttpCrackUrl`：我们只处理两种固定形式，
/// 而那个 API 要填一整个 `URL_COMPONENTS` 才给指针，出错时还分不清哪一段。
#[derive(Debug, Clone, PartialEq, Eq)]
struct Url {
    secure: bool,
    host: String,
    port: u16,
    /// 开头必带 `/`，查询串一起带上。
    path: String,
}

fn parse_url(url: &str) -> Option<Url> {
    let (scheme, rest) = url.split_once("://")?;
    let secure = match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => false,
        _ => return None,
    };
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
        None => (authority, if secure { 443 } else { 80 }),
    };
    if host.is_empty() {
        return None;
    }
    Some(Url {
        secure,
        host: host.to_string(),
        port,
        path: path.to_string(),
    })
}

/// 三个句柄的生命周期全交给它：任何一步失败都能顺着作用域关干净。
struct Handles {
    session: *mut c_void,
    connect: *mut c_void,
    request: *mut c_void,
}

impl Drop for Handles {
    fn drop(&mut self) {
        unsafe {
            if !self.request.is_null() {
                let _ = WinHttpCloseHandle(self.request);
            }
            if !self.connect.is_null() {
                let _ = WinHttpCloseHandle(self.connect);
            }
            if !self.session.is_null() {
                let _ = WinHttpCloseHandle(self.session);
            }
        }
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 发一次 GET 并把状态码带回来。句柄在返回的 `Handles` 里，调用方读完了才放。
fn open(url: &str) -> Result<(Handles, u16), HttpError> {
    let url = parse_url(url).ok_or(HttpError::BadUrl)?;
    let agent = wide(&format!("Bolume/{}", crate::version()));
    let host = wide(&url.host);
    let path = wide(&url.path);
    let verb = wide("GET");

    let mut handles = Handles {
        session: std::ptr::null_mut(),
        connect: std::ptr::null_mut(),
        request: std::ptr::null_mut(),
    };

    // 代理必须在 `WinHttpOpen` 这一步就定下来。
    //
    // 以前的写法是先用 `WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY` 开会话，再
    // `WinHttpSetOption(WINHTTP_OPTION_PROXY)` 补一个代理 —— 这条**不生效**：
    // 自动代理那条路会自己做 WPAD 探测，并且盖掉后面设的配置。结果就是
    // 用户明明在设置里开了代理，请求还是直连出去（实测：把代理指到
    // `127.0.0.1:9999` 这个没人监听的端口，下载照样成功），GitHub 的附件
    // 于是永远下不动，界面一直停「正在下载」。
    //
    // 现在分两种：填了代理就用 `NAMED_PROXY` 直接把它交给 `WinHttpOpen`；
    // 没填就用 `DEFAULT_PROXY` 跟随 IE 设置（不用自动探测 —— 开了「自动检测
    // 设置」又找不到 WPAD 服务器时，那一步会白等十几秒）。
    let proxy = proxy();
    let proxy_wide = proxy.as_deref().map(wide);
    let access_type = if proxy_wide.is_some() {
        WINHTTP_ACCESS_TYPE_NAMED_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_DEFAULT_PROXY
    };

    unsafe {
        let session = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            access_type,
            proxy_wide
                .as_ref()
                .map_or(PCWSTR::null(), |text| PCWSTR(text.as_ptr())),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err(HttpError::Network(
                "无法创建 HTTP 会话（WinHttpOpen）".to_string(),
            ));
        }
        handles.session = session;
        let _ = WinHttpSetTimeouts(session, 8_000, 8_000, 8_000, 20_000);

        let connect = WinHttpConnect(session, PCWSTR(host.as_ptr()), url.port, 0);
        if connect.is_null() {
            return Err(HttpError::Network(
                "无法连接（WinHttpConnect）".to_string(),
            ));
        }
        handles.connect = connect;

        let flags = if url.secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHttpOpenRequest(
            connect,
            PCWSTR(verb.as_ptr()),
            PCWSTR(path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err(HttpError::Network(
                "无法创建请求（WinHttpOpenRequest）".to_string(),
            ));
        }
        handles.request = request;

        // GitHub 的 release 资产会 302 到 objects.githubusercontent.com：
        // WinHTTP 默认不跟跨主机跳转，得显式开。
        let _ = WinHttpSetOption(
            Some(request),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS.to_le_bytes()),
        );

        WinHttpSendRequest(request, None, None, 0, 0, 0)
            .map_err(|error| HttpError::Network(describe(&error)))?;
        WinHttpReceiveResponse(request, std::ptr::null_mut())
            .map_err(|error| HttpError::Network(describe(&error)))?;

        let mut code = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let mut index = 0u32;
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as *mut c_void),
            &mut len,
            &mut index,
        )
        .map_err(|error| HttpError::Network(describe(&error)))?;

        Ok((handles, code as u16))
    }
}

/// 把应答体一块块读出来（读到 0 字节为止）。`sink` 返回 `false` 就提前收手。
fn pump(
    request: *mut c_void,
    mut sink: impl FnMut(&[u8]) -> Result<(), HttpError>,
) -> Result<(), HttpError> {
    let mut buffer = vec![0u8; 32 * 1024];
    loop {
        let mut read = 0u32;
        unsafe {
            WinHttpReadData(
                request,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                &mut read,
            )
            .map_err(|error| HttpError::Network(describe(&error)))?;
        }
        if read == 0 {
            return Ok(());
        }
        sink(&buffer[..read as usize])?;
    }
}

/// GET 一段文本（字节）。只给 GitHub API 这种小应答用。
pub fn get(url: &str, limit: usize) -> Result<Vec<u8>, HttpError> {
    let (handles, code) = open(url)?;
    if code != 200 {
        return Err(HttpError::Status(code));
    }
    let mut out = Vec::new();
    pump(handles.request, |chunk| {
        if out.len() + chunk.len() > limit {
            return Err(HttpError::TooLarge);
        }
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

/// GET 到文件，带进度。更新包走这条（5 MB 上下，不该在内存里攥着）。
///
/// `on_progress(已下载, 总长度)`，总长度取不到时是 `None`。
/// 每一块（32 KB）回调一次 —— 5 MB 的包也就一百六十来次，调用方自己按时间节流。
pub fn download_with(
    url: &str,
    dest: &Path,
    limit: u64,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<u64, HttpError> {
    let started = std::time::Instant::now();
    if crate::platform::hotkey::trace_enabled() {
        let route = proxy().unwrap_or_else(|| "直连".to_string());
        crate::platform::hotkey::trace(&format!("更新包：GET {url}（{route}）"));
    }
    let result = download_inner(url, dest, limit, &mut on_progress);
    if crate::platform::hotkey::trace_enabled() {
        let ms = started.elapsed().as_millis();
        match &result {
            Ok(size) => crate::platform::hotkey::trace(&format!(
                "更新包：{size} 字节，用时 {ms} ms"
            )),
            Err(error) => crate::platform::hotkey::trace(&format!(
                "更新包失败（{ms} ms）：{error:?}"
            )),
        }
    }
    result
}

fn download_inner(
    url: &str,
    dest: &Path,
    limit: u64,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<u64, HttpError> {
    let (handles, code) = open(url)?;
    if code != 200 {
        return Err(HttpError::Status(code));
    }
    let total = body_length(handles.request);
    let mut file = std::fs::File::create(dest).map_err(|_| HttpError::Write)?;
    let mut done = 0u64;
    on_progress(0, total);
    pump(handles.request, |chunk| {
        done += chunk.len() as u64;
        if done > limit {
            return Err(HttpError::TooLarge);
        }
        std::io::Write::write_all(&mut file, chunk).map_err(|_| HttpError::Write)?;
        on_progress(done, total);
        Ok(())
    })?;
    Ok(done)
}

/// 应答头里声明的正文长度。取不到（分块传输、被网关剥掉）就当没有。
fn body_length(request: *mut std::ffi::c_void) -> Option<u64> {
    let mut length = 0u64;
    let mut size = std::mem::size_of::<u64>() as u32;
    let mut index = 0u32;
    unsafe {
        WinHttpQueryHeaders(
            request,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut length as *mut u64 as *mut std::ffi::c_void),
            &mut size,
            &mut index,
        )
        .ok()?;
    }
    (length > 0).then_some(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_an_https_api_url() {
        let url = parse_url("https://api.github.com/repos/wusumu/Bolume/releases/latest").unwrap();
        assert!(url.secure);
        assert_eq!(url.host, "api.github.com");
        assert_eq!(url.port, 443);
        assert_eq!(url.path, "/repos/wusumu/Bolume/releases/latest");
    }

    #[test]
    fn keeps_an_explicit_port_and_query() {
        let url = parse_url("http://example.com:8080/a/b?c=1&d=2").unwrap();
        assert!(!url.secure);
        assert_eq!(url.port, 8080);
        assert_eq!(url.path, "/a/b?c=1&d=2");
    }

    #[test]
    fn accepts_a_bare_host() {
        let url = parse_url("https://example.com").unwrap();
        assert_eq!(url.path, "/");
        assert_eq!(url.port, 443);
    }

    #[test]
    fn rejects_anything_that_is_not_http() {
        assert_eq!(parse_url("ftp://example.com/x"), None);
        assert_eq!(parse_url("example.com/x"), None);
        assert_eq!(parse_url("https://"), None);
        assert_eq!(parse_url("https://example.com:notaport/x"), None);
    }

    /// 空白 = 没填（跟随系统代理），不是「代理地址叫空格」。
    #[test]
    fn trims_the_proxy_and_treats_blank_as_none() {
        set_proxy("  127.0.0.1:7890 ");
        assert_eq!(proxy().as_deref(), Some("127.0.0.1:7890"));
        set_proxy("   ");
        assert_eq!(proxy(), None);
    }
}
