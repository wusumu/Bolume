//! 发布包（zip）的读取与替换：把 release 压缩包拖到托盘上就能更新。
//!
//! 只认 zip 里那个 `Bolume*.exe`：解出来先验 PE（`MZ` + `PE\0\0` + x64 机器码），
//! 再落到程序目录的 `Bolume.new.exe`。真正换文件交给一个 PowerShell 小脚本 ——
//! 运行中的 exe 改不了自己，这是 Windows 的硬限制：
//!
//! 1. 等我们退出（脚本自己 sleep 一下再重试）；
//! 2. `Bolume.exe` → `Bolume.exe.bak`，`Bolume.new.exe` → `Bolume.exe`；
//! 3. 换失败就把 `.bak` 改回去 —— 宁可还是旧版，也不能留下一个没有 exe 的目录；
//! 4. 拉起 `Bolume.exe`（常驻实例自己会回托盘）。
//!
//! zip 解析是自己写的（中央目录 + 局部头，只支持 stored / deflate）：为这一件事
//! 引一个 zip crate 不值，而且 flate2 本来就在树里。

use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// 解出来的发布包。
pub struct Package {
    /// zip 里那一项的路径名（界面显示用）。
    pub name: String,
    /// exe 的原始字节。
    pub exe: Vec<u8>,
}

/// 手写而不是 `derive`：这结构里躺着十几 MB 的 exe，`derive` 出的 Debug 一旦被
/// 打印出来能把日志撑爆。测试里 `unwrap_err()` 只要求 `T: Debug`，给到这个粒度正好。
impl std::fmt::Debug for Package {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Package")
            .field("name", &self.name)
            .field("exe", &format_args!("{} bytes", self.exe.len()))
            .finish()
    }
}

/// 读包时可能出的错（都是给人看的一句话，见 [`PackageError::message`]）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageError {
    /// 不是 zip，或者坏得读不出来。
    NotZip,
    /// 里面没有 exe。
    NoExe,
    /// 不像本程序的 exe（MZ / PE 头不对，或者不是 x64）。
    NotExe,
    /// 拖进来的 exe 名字不是本程序的（不叫 `Bolume*.exe`）。
    NotOurs,
    /// 小得离谱，肯定不是本程序。
    TooSmall,
    /// 是 zip，但里面的压缩方式不是 stored / deflate（deflate64、bzip2、lzma、zstd…）。
    Unsupported,
    /// 写不进程序目录（只读 / 没权限 / 被占着）。
    CannotWrite,
}

impl PackageError {
    /// 给界面用的一句话（中 / 英）。
    pub fn message(self, chinese: bool) -> &'static str {
        match (self, chinese) {
            (PackageError::NotZip, true) => "这个文件不是 zip 发布包",
            (PackageError::NotZip, false) => "That file is not a zip release package",
            (PackageError::NoExe, true) => "压缩包里没有 Bolume.exe",
            (PackageError::NoExe, false) => "No Bolume.exe inside the archive",
            (PackageError::NotExe, true) => "这个 exe 不是 64 位的 Bolume 程序",
            (PackageError::NotExe, false) => "That exe is not a 64-bit Bolume build",
            (PackageError::NotOurs, true) => "这个 exe 不是 Bolume（拖 Bolume.exe 过来）",
            (PackageError::NotOurs, false) => "That exe isn't Bolume — drop Bolume.exe",
            (PackageError::TooSmall, true) => "这个 exe 太小了，不像完整程序",
            (PackageError::TooSmall, false) => "That exe is too small to be the real app",
            (PackageError::Unsupported, true) => "这个 zip 的压缩方式不认识，请用标准 zip（deflate）",
            (PackageError::Unsupported, false) => {
                "Unsupported compression inside the zip, please use a plain zip"
            }
            (PackageError::CannotWrite, true) => "写不进程序目录，检查一下权限",
            (PackageError::CannotWrite, false) => "Cannot write next to the app, check permissions",
        }
    }
}

/// 一个 exe 至少要这么大（本程序 11 MB 上下）。
const MIN_EXE: usize = 1 << 20;
/// 解出来超过这个就当坏包，别把内存吃光。
const MAX_EXE: usize = 128 << 20;
/// 换文件时新 exe 的临时名字。
pub const STAGED_NAME: &str = "Bolume.new.exe";

/// 读一个发布包：挑出里面那个 exe 并验一遍。
pub fn read_package(path: &Path) -> Result<Package, PackageError> {
    let bytes = std::fs::read(path).map_err(|_| PackageError::NotZip)?;
    if eocd(&bytes).is_none() {
        return Err(PackageError::NotZip);
    }
    let list = entries(&bytes);
    let entry = pick_exe(&list).ok_or(PackageError::NoExe)?;
    if entry.method != 0 && entry.method != 8 {
        return Err(PackageError::Unsupported);
    }
    let exe = extract(&bytes, &entry).ok_or(PackageError::NotZip)?;
    if exe.len() < MIN_EXE {
        return Err(PackageError::TooSmall);
    }
    if !is_windows_exe(&exe) {
        return Err(PackageError::NotExe);
    }
    Ok(Package {
        name: entry.name.clone(),
        exe,
    })
}

/// 把包里的 exe 落到程序目录（和旧 exe 并排，不动旧的那个）。
pub fn stage(package: &Package, exe: &Path) -> Result<PathBuf, PackageError> {
    let dir = exe.parent().ok_or(PackageError::CannotWrite)?;
    let staged = dir.join(STAGED_NAME);
    std::fs::write(&staged, &package.exe).map_err(|_| PackageError::CannotWrite)?;
    Ok(staged)
}

/// 读一个**裸 exe** —— 不走 zip，直接把 `Bolume.exe` 拖到托盘上更新。
///
/// 有人手里只有解压出来的那一个 exe，或者自己 build 了一个，逼他先压成 zip 纯属添堵。
/// 校验和 zip 那条完全一致（大小 + PE + x64），另外多一道**名字**：
/// 拖错文件（别的软件的 exe）在这里就挡下来 —— 放过去就是把本程序整个换成
/// 一个不相干的程序，装完还看不出来，这比「更新失败」糟得多。
pub fn read_bare_exe(path: &Path) -> Result<Package, PackageError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_string();
    let leaf = name.to_ascii_lowercase();
    if !leaf.ends_with(".exe") || !leaf.contains("bolume") {
        return Err(PackageError::NotOurs);
    }
    let size = std::fs::metadata(path)
        .map_err(|_| PackageError::NotOurs)?
        .len();
    if size < MIN_EXE as u64 {
        return Err(PackageError::TooSmall);
    }
    if size > MAX_EXE as u64 {
        return Err(PackageError::NotExe);
    }
    let exe = std::fs::read(path).map_err(|_| PackageError::NotOurs)?;
    if !is_windows_exe(&exe) {
        return Err(PackageError::NotExe);
    }
    Ok(Package { name, exe })
}

/// GitHub 的 release 订阅源（Atom）。
///
/// 不用 `api.github.com`：那个接口匿名只给 60 次/小时，而且按**出口 IP** 算。
/// 挂代理时这个 IP 是共享的 —— 实测直接撞上
/// `API rate limit exceeded for 212.107.29.67`（`x-ratelimit-remaining: 0`），
/// 界面上只剩干巴巴一句「服务器返回 403」。atom 是网页那一部分，不限额，
/// 而且里面就带着每个 release 的 tag。
pub const GITHUB_ATOM: &str = "https://github.com/wusumu/Bolume/releases.atom";
/// GitHub 的「最新正式版」接口 —— 只当 atom 的兜底。
///
/// 主路不用它，就是上面那条限流：匿名 60 次/小时按出口 IP 算，挂着代理的人
/// 几乎必然是 0。留着是因为有人分流规则只放行 `api.github.com`、不放
/// `github.com`，那时候 atom 连不上，这条反而能通。
pub const GITHUB_API: &str = "https://api.github.com/repos/wusumu/Bolume/releases/latest";
/// Gitee 的 release **列表**（`{}` 换成 [`GITEE_MIRROR`]）。
///
/// 也不用 `/releases/latest`：那个接口按「最后一次修改」排，不是按版本号。
/// 补发布说明是回头做的，于是 0.94 一直压在 0.95 上 —— 0.94 的客户端到处
/// 收到「已是最新版」。自己把所有 tag 拉下来比版本号才靠谱。
pub const GITEE_LIST: &str = "https://gitee.com/api/v5/repos/{}/releases?page=1&per_page=50";
/// Gitee 上的镜像仓库（`owner/repo`）。
///
/// 写死而不是让用户填：这东西对普通用户没有意义，填错了只会让更新坏掉。
/// 国内直连 GitHub 的发布包基本下不动（附件在 `objects.githubusercontent.com`），
/// 同一份 release 在 Gitee 上挂一份，更新包就从国内下。
pub const GITEE_MIRROR: &str = "ousumu/bolume";
/// 下载回来的包最大能有多大 —— 正常的 5 MB 上下，留够余量又不至于被坏地址写满盘。
const MAX_DOWNLOAD: u64 = 64 << 20;
/// API 应答最多读这么多（正常几 KB，带一整段 release notes 也就几十 KB）。
const MAX_API: usize = 512 << 10;

/// 从哪儿查更新。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    GitHub,
    Gitee,
}

impl Source {
    /// 界面上的名字（两个平台都叫原名，不用翻）。
    pub fn name(self) -> &'static str {
        match self {
            Source::GitHub => "GitHub",
            Source::Gitee => "Gitee",
        }
    }
}

/// 网上查到的一个新版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// 去掉前导 `v` 的版本号，比如 `0.94`。
    pub version: String,
    /// 原始 tag（`v0.94`），只是留着给日志看。
    pub tag: String,
    /// 发布包 zip 的下载地址（`assets` 里挑出来的）。
    pub zip: Option<String>,
    /// 这份信息是从哪儿查来的（下载也会走同一家，不然又绕回国外的附件服务器）。
    pub source: Source,
}

/// 一次检查的进展。设置页的「关于」和提示卡都读这一份 —— 检查是后台线程跑的，
/// 不找个共用落脚点的话，两边会各记一份、各显示各的。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckState {
    /// 没查过。
    Idle,
    /// 正在查。
    Checking,
    /// 查过了，已经是最新（带上是从哪家查的）。
    Latest(Source),
    /// 有新版。
    Available(Release),
    /// 这次没查成（只有用户手动点的那次会落到这里）。
    Failed(CheckError),
}

static CHECK_STATE: std::sync::Mutex<CheckState> = std::sync::Mutex::new(CheckState::Idle);

/// 读当前的检查状态（拿不到锁就当作没查过，不阻塞 UI）。
pub fn state() -> CheckState {
    CHECK_STATE
        .lock()
        .map(|state| state.clone())
        .unwrap_or(CheckState::Idle)
}

pub fn set_state(next: CheckState) {
    if let Ok(mut state) = CHECK_STATE.lock() {
        *state = next;
    }
}
/// 查更新时可能出的错。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// 网络层（连不上、超时、状态码不对）。
    Network(crate::platform::http::HttpError),
    /// 应答读不懂：不是 JSON，或者缺 `tag_name` / `assets`。
    BadResponse,
}

impl CheckError {
    /// 给界面用的一句话（中 / 英）。
    pub fn message(&self, chinese: bool) -> String {
        match self {
            CheckError::Network(error) => error.message(chinese),
            CheckError::BadResponse => {
                if chinese {
                    "更新信息读不出来（可能被网络拦了）".to_string()
                } else {
                    "Could not read the release info (maybe blocked)".to_string()
                }
            }
        }
    }
}

/// 下载并准备新版本时可能出的错。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallError {
    /// 这个 release 里没有 zip 资产。
    NoAsset,
    /// 下载失败。
    Download(crate::platform::http::HttpError),
    /// 包能用不能用（和拖包更新共用同一套判断）。
    Package(PackageError),
}

impl InstallError {
    /// 给界面用的一句话（中 / 英）。
    pub fn message(&self, chinese: bool) -> String {
        match self {
            InstallError::NoAsset => {
                if chinese {
                    "这个版本没有提供 zip 发布包".to_string()
                } else {
                    "This release has no zip package".to_string()
                }
            }
            InstallError::Download(error) => error.message(chinese),
            InstallError::Package(error) => error.message(chinese).to_string(),
        }
    }
}

/// 一次检查的答案：从哪家查的、有没有新版。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub source: Source,
    /// `Some` = 有比当前更新的版本。
    pub release: Option<Release>,
}

/// 问指定的一家：有没有比当前更新的版本。
///
/// 阻塞调用，得放在后台线程里跑（见 `gui::check_updates`）。
pub fn check(source: Source) -> Result<Checked, CheckError> {
    let picked = match source {
        Source::GitHub => github_latest(),
        Source::Gitee => gitee_latest(),
    };
    // 记一行：排障时「服务端到底给了哪个版本」是最要紧的一件事 ——
    // 界面上的「已是最新」既可能是真没有，也可能是查到了个旧版本。
    match &picked {
        Ok(release) => crate::platform::hotkey::trace(&format!(
            "查更新：{} 查到 {}（当前 {}）",
            source.name(),
            release.version,
            crate::version()
        )),
        Err(error) => crate::platform::hotkey::trace(&format!(
            "查更新：{} 失败 → {}",
            source.name(),
            error.message(true)
        )),
    }
    let release = picked?;
    Ok(Checked {
        source,
        release: is_newer(&release.version, crate::version()).then_some(release),
    })
}

/// GitHub 上版本号最大的那个 release（tag 从 atom 里读）。
///
/// atom 不给 `assets`，但下载地址是固定格式（`…/releases/download/<tag>/Bolume_<tag>.zip`），
/// [`mirrors`] 本来就拼得出来 —— 而且它对 GitHub 源会**先试 Gitee 镜像**。
fn github_latest() -> Result<Release, CheckError> {
    let atom_error = match github_from_atom() {
        Ok(release) => return Ok(release),
        Err(error) => error,
    };
    // atom 不通时再问一次 API：有人的分流规则只放行 `api.github.com`，
    // 那种环境下这个顺序正好反过来。API 大概率撞限流，所以只当兜底。
    if let Ok(release) = github_from_api() {
        return Ok(release);
    }
    // 两条 GitHub 的路都被挡（挂着代理时最常见：出口 IP 是共用的，API 匿名额度
    // 早被用光，atom 也可能被分流规则拦下）。同一份 release 在 Gitee 上挂着镜像，
    // 版本号完全一样 —— 问它比干巴巴丢一句「服务器返回 403」有用。
    // 下载仍然先走 Gitee（`mirrors` 对 GitHub 源本来就是这个顺序）。
    match gitee_latest() {
        Ok(mut release) => {
            crate::platform::hotkey::trace("查更新：GitHub 主路与 API 都不通，改问 Gitee 镜像");
            release.source = Source::GitHub;
            Ok(release)
        }
        // 三家全不通才报错，报主路那条：它才是「GitHub 为什么不灵」的答案。
        Err(_) => Err(atom_error),
    }
}

/// 主路：GitHub 的 release 订阅源（不限额）。
fn github_from_atom() -> Result<Release, CheckError> {
    let body = crate::platform::http::get(GITHUB_ATOM, MAX_API).map_err(CheckError::Network)?;
    let text = String::from_utf8_lossy(&body);
    let tag = newest_tag(&text).ok_or(CheckError::BadResponse)?;
    let version = version_of(&tag).ok_or(CheckError::BadResponse)?;
    Ok(Release {
        version,
        tag,
        zip: None,
        source: Source::GitHub,
    })
}

/// 兜底：GitHub 的 JSON 接口（匿名 60 次/小时，很可能是 0）。
fn github_from_api() -> Result<Release, CheckError> {
    let body = crate::platform::http::get(GITHUB_API, MAX_API).map_err(CheckError::Network)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| CheckError::BadResponse)?;
    parse_release(&value, Source::GitHub).ok_or(CheckError::BadResponse)
}

/// Gitee 上版本号最大的那个 release。
///
/// 列表接口的字段和 `latest` 一模一样（`tag_name` / `assets`），区别只是
/// **排序按最后修改时间**，所以这里不能取第一条，得自己比。
fn gitee_latest() -> Result<Release, CheckError> {
    let link = GITEE_LIST.replace("{}", GITEE_MIRROR);
    let body = crate::platform::http::get(&link, MAX_API).map_err(CheckError::Network)?;
    let value: serde_json::Value =
        serde_json::from_slice(&body).map_err(|_| CheckError::BadResponse)?;
    let list = value.as_array().ok_or(CheckError::BadResponse)?;
    list.iter()
        .filter_map(|item| parse_release(item, Source::Gitee))
        .reduce(newer_of)
        .ok_or(CheckError::BadResponse)
}

/// 两个版本里更新的那个（版本号一样就留前面的，省得来回换）。
fn newer_of(best: Release, item: Release) -> Release {
    if is_newer(&item.version, &best.version) {
        item
    } else {
        best
    }
}

/// atom 里版本号最大的 tag。
///
/// 页面本身是倒序的，但排序权在 GitHub 手上（改一次发布说明就会往上跑），
/// 所以不认顺序、只认版本号 —— 和 Gitee 那边一个口径。
fn newest_tag(text: &str) -> Option<String> {
    let mut newest: Option<String> = None;
    for tag in tags_in_atom(text) {
        newest = match newest {
            Some(best) if !is_newer(&tag, &best) => Some(best),
            _ => Some(tag),
        };
    }
    newest
}

/// 把 atom 里所有 `…/releases/tag/<tag>` 的 tag 揪出来。
///
/// 不引 XML 解析：这里要的只是 link 里那一段，扫字符串足够，
/// 也不用为一次 GET 多背一棵依赖树。
fn tags_in_atom(text: &str) -> Vec<String> {
    const MARK: &str = "releases/tag/";
    let is_tag_char =
        |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_';
    let mut tags = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(MARK) {
        rest = &rest[at + MARK.len()..];
        if rest.is_empty() {
            break;
        }
        let end = rest.find(|c: char| !is_tag_char(c)).unwrap_or(rest.len());
        if end == 0 {
            // 标记后面紧跟分隔符（理论上不会有）：跳过这个字符，别原地打转。
            rest = match rest.char_indices().nth(1) {
                Some((at, _)) => &rest[at..],
                None => break,
            };
            continue;
        }
        tags.push(rest[..end].to_string());
        rest = &rest[end..];
    }
    tags
}

/// 自动检查：优先 Gitee，不行再试 GitHub。
///
/// 顺序有意义：国内 Gitee 通、GitHub 的附件基本不通，先问能用的那家。
/// 但「Gitee 上没有更新的版本」不等于「没有新版」—— 镜像可能还没同步，
/// 所以还是要再问一次 GitHub；只有 Gitee 明确说「有新版」才直接用它。
pub fn auto() -> Result<Checked, CheckError> {
    let mut gitee_ok = None;
    let mut gitee_error = None;
    match check(Source::Gitee) {
        Ok(checked) if checked.release.is_some() => return Ok(checked),
        // 没新版：记下来当兜底答案，继续问 GitHub。
        Ok(checked) => gitee_ok = Some(checked),
        Err(error) => gitee_error = Some(error),
    }
    match check(Source::GitHub) {
        Ok(checked) => Ok(checked),
        // GitHub 也挂了：Gitee 那边哪怕只是「已是最新」也比报错有用。
        Err(error) => match gitee_ok {
            Some(checked) => Ok(checked),
            None => Err(gitee_error.unwrap_or(error)),
        },
    }
}

/// 从 Gitee 的 release JSON 里挑出版本号与 zip 地址。
///
/// GitHub 那边走 atom，没有 JSON 可解析（tag 从 link 里读，包地址按固定格式拼）。
fn parse_release(value: &serde_json::Value, source: Source) -> Option<Release> {
    let tag = value.get("tag_name")?.as_str()?.trim().to_string();
    let version = version_of(&tag)?;
    let assets = value.get("assets").and_then(|assets| assets.as_array());
    let zip = assets.and_then(|assets| {
        let packages: Vec<(&str, &str)> = assets
            .iter()
            .filter_map(|asset| {
                let name = asset.get("name")?.as_str()?;
                let url = asset.get("browser_download_url")?.as_str()?;
                Some((name, url))
            })
            .collect();
        pick_zip(&packages).map(|url| url.to_string())
    });
    Some(Release {
        version,
        tag,
        zip,
        source,
    })
}

/// 从资产列表里挑发布包：优先名字里带 `Bolume` 的 zip，否则第一个 zip。
///
/// `.sha256` 那种附件不是 zip，先按后缀筛掉了；`__MACOSX` 里的是苹果的垃圾。
/// Gitee 还会把 tag 的源码包塞进同一个 `assets` 数组（`v0.93.zip` /
/// `v0.93.tar.gz`），那是仓库快照、不是安装包，按 URL 剔掉。
fn pick_zip<'a>(assets: &[(&'a str, &'a str)]) -> Option<&'a str> {
    let zips: Vec<&(&str, &str)> = assets
        .iter()
        .filter(|(name, _)| name.to_ascii_lowercase().ends_with(".zip"))
        .filter(|(name, _)| !name.starts_with("__MACOSX/"))
        .filter(|(_, url)| !url.contains("/archive/refs/tags/"))
        .collect();
    zips.iter()
        .find(|(name, _)| name.to_ascii_lowercase().contains("bolume"))
        .or_else(|| zips.first())
        .map(|(_, url)| *url)
}

/// `v0.94` / `0.94.1` / `release-1.2` / `Bolume_v0.95.zip` → 只留数字和点。
///
/// 最后那种用法是拖包更新：文件名里带着版本号，能认出「拖进来的是个旧包」。
pub fn version_of(tag: &str) -> Option<String> {
    let start = tag.find(|c: char| c.is_ascii_digit())?;
    let digits: String = tag[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let trimmed = digits.trim_end_matches('.');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// 文件名里写着的版本比 `current` 旧时，返回那个版本号。
///
/// **已经不用它拦安装流程了**：0.100.1 起降级 / 平级都照装（用户明确要求），
/// 这里留着是因为「这个包比现在旧」仍然是个有用的事实（设置页 / 卡片上想提示
/// 「装完会回退」时可以用），而且 `is_newer` 的用例都挂在它上面。
#[allow(dead_code)]
pub fn older_package(name: &str, current: &str) -> Option<String> {
    let version = version_of(name)?;
    is_newer(current, &version).then_some(version)
}

/// 版本号按段比大小：`0.100` > `0.94`（不是字符串比），缺的段按 0 算。
pub fn is_newer(latest: &str, current: &str) -> bool {
    fn parts(tag: &str) -> Option<Vec<u32>> {
        let text = version_of(tag)?;
        let numbers: Vec<u32> = text
            .split('.')
            .map(|part| part.parse::<u32>().unwrap_or(0))
            .collect();
        (!numbers.is_empty()).then_some(numbers)
    }
    let (Some(latest), Some(current)) = (parts(latest), parts(current)) else {
        return false;
    };
    for index in 0..latest.len().max(current.len()) {
        let new = latest.get(index).copied().unwrap_or(0);
        let old = current.get(index).copied().unwrap_or(0);
        if new != old {
            return new > old;
        }
    }
    false
}

/// GitHub 上这个仓库（`owner/repo`），拼镜像地址用。
const GITHUB_REPO: &str = "wusumu/Bolume";

/// 下载 + 落盘，返回已经写好的 `Bolume.new.exe`（还没换文件）。
///
/// `on_progress(已下载, 总长度)` 由下载线程直接调，用来喂进度条；总长度取不到
/// （分块传输）时是 `None`，界面就只显示「已下载多少」。
///
/// 和拖包更新走同一条尾巴：`read_package` 验 PE、`stage` 写到旧 exe 旁边。
/// 真正的替换仍然是退出后的 [`hand_over`]。
pub fn install(
    release: &Release,
    on_progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<PathBuf, InstallError> {
    let exe =
        std::env::current_exe().map_err(|_| InstallError::Package(PackageError::CannotWrite))?;
    // 下到临时目录：程序目录可能是只读的（Program Files），那儿只放最终的新 exe。
    let temp = std::env::temp_dir().join(format!("Bolume_update_{}.zip", std::process::id()));
    let mut last = InstallError::NoAsset;
    for url in mirrors(release) {
        // 换源重来：进度条得从头走，不能接着上一个源的字节数往上加。
        on_progress(0, None);
        let result = crate::platform::http::download_with(&url, &temp, MAX_DOWNLOAD, |done, total| {
            on_progress(done, total)
        })
        .map_err(InstallError::Download)
        .and_then(|_| read_package(&temp).map_err(InstallError::Package))
        .and_then(|package| stage(&package, &exe).map_err(InstallError::Package));
        match result {
            Ok(staged) => {
                let _ = std::fs::remove_file(&temp);
                return Ok(staged);
            }
            Err(error) => {
                crate::platform::hotkey::trace(&format!("更新包换源：{url} → {error:?}"));
                last = error;
            }
        }
    }
    let _ = std::fs::remove_file(&temp);
    Err(last)
}

/// 这次可以依次试的下载地址。
///
/// 同一版在两个平台各挂一份包，名字固定是 `Bolume_<tag>.zip`。哪家先试取决于
/// 发布信息是从哪家查到的 —— 查它的那家就在本地能连上，另一家当兜底。
/// 唯一的例外是 GitHub：它的附件在 `objects.githubusercontent.com` 上，国内
/// 基本连不上（302 过去就挂），所以 GitHub 查到的版本**先试 Gitee 镜像**，
/// 那才是大概率能下完的那条。
fn mirrors(release: &Release) -> Vec<String> {
    let tag = release.tag.as_str();
    let gitee = format!(
        "https://gitee.com/{GITEE_MIRROR}/releases/download/{tag}/Bolume_{tag}.zip"
    );
    let github =
        format!("https://github.com/{GITHUB_REPO}/releases/download/{tag}/Bolume_{tag}.zip");
    let mut list: Vec<String> = Vec::new();
    match release.source {
        Source::GitHub => {
            push_mirror(&mut list, gitee);
            push_mirror(&mut list, release.zip.clone().unwrap_or_default());
            push_mirror(&mut list, github);
        }
        Source::Gitee => {
            push_mirror(&mut list, release.zip.clone().unwrap_or_default());
            push_mirror(&mut list, gitee);
            push_mirror(&mut list, github);
        }
    }
    list
}

/// 加一条候选地址（空的和重复的跳过）。
fn push_mirror(list: &mut Vec<String>, url: String) {
    if !url.is_empty() && !list.contains(&url) {
        list.push(url);
    }
}


/// 交棒：起一个 PowerShell 小脚本，等我们退出后换文件并重启。
///
/// 调用方要紧接着退出（`gui::quit_for_update()`）；脚本会先等 800ms 再动手，
/// 之后每 250ms 重试一次，最多十秒 —— 我们的进程收尾（释放音频会话）有时比退出慢。
///
/// 脚本本体在 `src/hand_over.ps1`（`include_str!` 编进去，运行时不必带额外文件）：
/// 这段代码一旦写错就是把用户的 exe 弄丢，所以让它单独成文件，好照着原文跑测试。
pub fn hand_over(exe: &Path, staged: &Path) {
    let _ = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &hand_over_script(exe, staged),
        ])
        .spawn();
}

/// 把 `hand_over.ps1` 里的占位符换成实际路径。
fn hand_over_script(exe: &Path, staged: &Path) -> String {
    let leaf = exe
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Bolume.exe".to_string());
    let dir = exe.parent().unwrap_or(Path::new("."));
    include_str!("hand_over.ps1")
        .replace("@@OLD@@", &quote(exe))
        .replace("@@NEW@@", &quote(staged))
        .replace("@@BAK@@", &quote(&with_suffix(exe, ".bak")))
        .replace("@@BAKNAME@@", &quote(&PathBuf::from(format!("{leaf}.bak"))))
        .replace("@@LEAF@@", &quote(&PathBuf::from(&leaf)))
        .replace("@@DIR@@", &quote(dir))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut text = path.as_os_str().to_os_string();
    text.push(suffix);
    PathBuf::from(text)
}

/// PowerShell 单引号字面量：里面的 `'` 要写两遍。
fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

/// zip 中央目录里的一项。
struct Entry {
    name: String,
    /// 0 = 原样存，8 = deflate。
    method: u16,
    compressed: usize,
    size: usize,
    /// 局部文件头的位置。
    local: usize,
}

/// 找「目录结尾记录」（EOCD = `PK\x05\x06`）。注释最长 64KB，从尾巴往回扫。
fn eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let floor = bytes.len().saturating_sub(22 + 0xFFFF);
    (floor..=bytes.len() - 22)
        .rev()
        .find(|&at| bytes[at..at + 4] == *b"PK\x05\x06")
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// 把中央目录里所有条目读出来（不碰数据，只记位置）。
fn entries(bytes: &[u8]) -> Vec<Entry> {
    let Some(end) = eocd(bytes) else {
        return Vec::new();
    };
    let count = u16_at(bytes, end + 10).unwrap_or(0) as usize;
    let start = u32_at(bytes, end + 16).unwrap_or(0) as usize;
    let mut list = Vec::new();
    let mut at = start;
    for _ in 0..count {
        if bytes.get(at..at + 4) != Some(b"PK\x01\x02") {
            break;
        }
        let Some(method) = u16_at(bytes, at + 10) else {
            break;
        };
        let (Some(compressed), Some(size)) = (u32_at(bytes, at + 20), u32_at(bytes, at + 24)) else {
            break;
        };
        let (Some(name_len), Some(extra_len), Some(comment_len)) = (
            u16_at(bytes, at + 28),
            u16_at(bytes, at + 30),
            u16_at(bytes, at + 32),
        ) else {
            break;
        };
        let Some(local) = u32_at(bytes, at + 42) else {
            break;
        };
        let name_at = at + 46;
        let Some(raw) = bytes.get(name_at..name_at + name_len as usize) else {
            break;
        };
        list.push(Entry {
            name: String::from_utf8_lossy(raw).into_owned(),
            method,
            compressed: compressed as usize,
            size: size as usize,
            local: local as usize,
        });
        at = name_at + name_len as usize + extra_len as usize + comment_len as usize;
    }
    list
}

/// 从一堆条目里挑那个 exe：优先 `Bolume.exe`，否则唯一的 exe。
fn pick_exe(list: &[Entry]) -> Option<&Entry> {
    let is_exe = |entry: &&Entry| {
        let name = entry.name.to_ascii_lowercase();
        name.ends_with(".exe") && !name.starts_with("__macosx/") && entry.size <= MAX_EXE
    };
    list.iter()
        .filter(is_exe)
        .find(|entry| {
            entry
                .name
                .rsplit(['/', '\\'])
                .next()
                .is_some_and(|leaf| leaf.eq_ignore_ascii_case("Bolume.exe"))
        })
        .or_else(|| {
            let mut exes = list.iter().filter(is_exe);
            let first = exes.next()?;
            exes.next().is_none().then_some(first)
        })
}

/// 按局部文件头取出一项的数据（stored / deflate 两种）。
fn extract(bytes: &[u8], entry: &Entry) -> Option<Vec<u8>> {
    let at = entry.local;
    if bytes.get(at..at + 4) != Some(b"PK\x03\x04") {
        return None;
    }
    let name_len = u16_at(bytes, at + 26)? as usize;
    let extra_len = u16_at(bytes, at + 28)? as usize;
    let start = at + 30 + name_len + extra_len;
    let data = bytes.get(start..start + entry.compressed)?;
    let mut out = Vec::with_capacity(entry.size.min(MAX_EXE));
    match entry.method {
        0 => out.extend_from_slice(data),
        8 => {
            flate2::read::DeflateDecoder::new(data)
                .take(MAX_EXE as u64 + 1)
                .read_to_end(&mut out)
                .ok()?;
        }
        _ => return None,
    }
    if out.len() > MAX_EXE {
        return None;
    }
    // 目录里记了大小就核对一遍：解出来对不上，说明包坏了。
    if entry.size != 0 && out.len() != entry.size {
        return None;
    }
    Some(out)
}

/// 是不是一个 64 位 Windows 可执行文件。
fn is_windows_exe(bytes: &[u8]) -> bool {
    if bytes.len() < 0x40 || bytes.get(0..2) != Some(b"MZ") {
        return false;
    }
    let Some(pe) = u32_at(bytes, 0x3C).map(|at| at as usize) else {
        return false;
    };
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return false;
    }
    // 0x8664 = x64。发布包只可能是 64 位，别的都是拿错了文件。
    u16_at(bytes, pe + 4) == Some(0x8664)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 拼一个最小 zip，只用得到的那几段：局部头 + 数据 + 中央目录 + EOCD。
    fn stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
        zip_with_method(name, data, 0)
    }

    fn zip_with_method(name: &str, data: &[u8], method: u16) -> Vec<u8> {
        zip_entry(name, data, data.len(), method)
    }

    /// `data` 是压缩后的字节，`size` 是解压后应有的大小。
    fn zip_entry(name: &str, data: &[u8], size: usize, method: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let mut body = Vec::new();
        body.write_all(b"PK\x03\x04").unwrap();
        body.extend_from_slice(&20u16.to_le_bytes()); // version
        body.extend_from_slice(&0u16.to_le_bytes()); // flags
        body.extend_from_slice(&method.to_le_bytes());
        body.extend_from_slice(&[0u8; 8]); // time + date + crc（我们不校验 crc）
        body.extend_from_slice(&(data.len() as u32).to_le_bytes()); // 压缩后
        body.extend_from_slice(&(size as u32).to_le_bytes()); // 解压后
        body.extend_from_slice(&(name.len() as u16).to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes()); // extra
        body.extend_from_slice(name.as_bytes());
        body.extend_from_slice(data);
        out.extend_from_slice(&body);

        let cd_start = out.len();
        let mut cd = Vec::new();
        cd.write_all(b"PK\x01\x02").unwrap();
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&method.to_le_bytes());
        cd.extend_from_slice(&[0u8; 8]); // time + date + crc
        cd.extend_from_slice(&(data.len() as u32).to_le_bytes()); // 压缩后
        cd.extend_from_slice(&(size as u32).to_le_bytes()); // 解压后
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes()); // 外部属性
        cd.extend_from_slice(&0u32.to_le_bytes()); // 局部文件头偏移 = 0
        cd.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&cd);

        let cd_len = out.len() - cd_start;
        out.write_all(b"PK\x05\x06").unwrap();
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&(cd_len as u32).to_le_bytes());
        out.extend_from_slice(&(cd_start as u32).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    /// 一个够大、头也对得上的假 exe。
    fn fake_exe() -> Vec<u8> {
        let mut exe = vec![0u8; MIN_EXE + 16];
        exe[0] = b'M';
        exe[1] = b'Z';
        exe[0x3C..0x40].copy_from_slice(&(0x80u32).to_le_bytes());
        exe[0x80..0x84].copy_from_slice(b"PE\0\0");
        exe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        exe
    }

    fn write_temp(name: &str, bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// 只给 `pick_exe` 用的假条目（不碰数据）。
    fn entry(name: &str) -> Entry {
        Entry {
            name: name.to_string(),
            method: 0,
            compressed: 0,
            size: MIN_EXE,
            local: 0,
        }
    }

    #[test]
    fn reads_the_exe_out_of_a_package() {
        let exe = fake_exe();
        let zip = stored_zip("Bolume.exe", &exe);
        let path = write_temp("bolume_update_ok.zip", &zip);
        let package = read_package(&path).unwrap();
        assert_eq!(package.name, "Bolume.exe");
        assert_eq!(package.exe.len(), exe.len());
        assert_eq!(&package.exe[..2], b"MZ");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn reads_a_bare_exe_dropped_without_a_zip() {
        let exe = fake_exe();
        let path = write_temp("Bolume_bare.exe", &exe);
        let package = read_bare_exe(&path).unwrap();
        assert_eq!(package.name, "Bolume_bare.exe");
        assert_eq!(package.exe.len(), exe.len());
        assert_eq!(&package.exe[..2], b"MZ");
        let _ = std::fs::remove_file(path);
    }

    /// 拖错文件（别的软件的 exe）必须当场拒掉：放过去就是把本程序换成别人。
    #[test]
    fn rejects_an_exe_that_is_not_ours() {
        let path = write_temp("notepad.exe", &fake_exe());
        assert_eq!(read_bare_exe(&path).unwrap_err(), PackageError::NotOurs);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_a_bare_file_with_a_broken_header() {
        let mut payload = fake_exe();
        payload[0] = b'X';
        let path = write_temp("Bolume_broken.exe", &payload);
        assert_eq!(read_bare_exe(&path).unwrap_err(), PackageError::NotExe);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_a_bare_exe_that_is_far_too_small() {
        let path = write_temp("Bolume_small.exe", b"MZ");
        assert_eq!(read_bare_exe(&path).unwrap_err(), PackageError::TooSmall);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_archives_without_an_exe() {
        let zip = stored_zip("readme.txt", b"hello");
        let path = write_temp("bolume_update_noexe.zip", &zip);
        assert_eq!(read_package(&path).unwrap_err(), PackageError::NoExe);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_a_tiny_exe() {
        let zip = stored_zip("Bolume.exe", b"MZ but far too small");
        let path = write_temp("bolume_update_small.zip", &zip);
        assert_eq!(read_package(&path).unwrap_err(), PackageError::TooSmall);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_a_non_exe_payload() {
        let mut payload = fake_exe();
        payload[0] = b'X';
        let zip = stored_zip("Bolume.exe", &payload);
        let path = write_temp("bolume_update_badexe.zip", &zip);
        assert_eq!(read_package(&path).unwrap_err(), PackageError::NotExe);
        let _ = std::fs::remove_file(path);
    }

    /// 换文件的脚本会把用户的 exe 挪走再放回来，占位符漏一个就变成
    /// 「`Test-Path @@OLD@@` 永远为假 → 什么都不做」，或者更糟：把 exe 改名之后
    /// 再也找不回来。这条把每处替换都钉住。
    #[test]
    fn hand_over_script_has_every_path_filled_in() {
        let exe = Path::new(r"C:\Program Files\Bolume\Bolume.exe");
        let staged = Path::new(r"C:\Program Files\Bolume\Bolume.new.exe");
        let script = hand_over_script(exe, staged);

        assert!(!script.contains("@@"), "还有没填上的占位符");
        assert!(script.contains(r"-LiteralPath 'C:\Program Files\Bolume\Bolume.exe'"));
        // 新 exe 是被「移动」到旧名字上去的，方向和 -Destination 不能搞反。
        assert!(script.contains(
            r"Move-Item -LiteralPath 'C:\Program Files\Bolume\Bolume.new.exe' -Destination 'C:\Program Files\Bolume\Bolume.exe'"
        ));
        assert!(script.contains(r"-NewName 'Bolume.exe.bak'"));
        assert!(script.contains(r"-NewName 'Bolume.exe'"));
        assert!(script.contains(r"-WorkingDirectory 'C:\Program Files\Bolume'"));
    }

    /// 路径里有单引号时，PowerShell 字面量要写两遍，否则脚本从这里断掉。
    #[test]
    fn hand_over_script_escapes_quotes_in_paths() {
        let exe = Path::new(r"C:\it's here\Bolume.exe");
        let script = hand_over_script(exe, Path::new(r"C:\it's here\Bolume.new.exe"));
        assert!(script.contains(r"'C:\it''s here\Bolume.exe'"));
    }

    /// 拿一个真包（deflate、11 MB、就是 `make_release` 打出来的形状）走一遍完整读取。
    ///
    /// 上面那条用的还是自己拼的假 exe；这条才回答「我们自己发的包自己吃得下吗」。
    /// 包不在就跳过 —— 它属于发布产物，不该绑着 CI。
    #[test]
    fn reads_a_real_release_package() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/test/Bolume_v0.93_test.zip");
        if !path.exists() {
            eprintln!("跳过：{} 不在", path.display());
            return;
        }
        let package = read_package(&path).unwrap();
        assert_eq!(package.name, "Bolume.exe");
        assert!(package.exe.len() > MIN_EXE);
        assert!(is_windows_exe(&package.exe));
    }

    /// 真正的发布包是 deflate 的（`make_release` 打出来的就是 method 8），
    /// 上面几条走的都是 stored —— 这条专门压一下 deflate 这条路。
    #[test]
    fn reads_a_deflated_package() {
        let exe = fake_exe();
        let mut encoder = flate2::write::DeflateEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        );
        encoder.write_all(&exe).unwrap();
        let deflated = encoder.finish().unwrap();
        assert!(deflated.len() < exe.len(), "deflate 没起作用，测了个寂寞");

        let zip = zip_entry("Bolume.exe", &deflated, exe.len(), 8);
        let path = write_temp("bolume_update_deflate.zip", &zip);
        let package = read_package(&path).unwrap();
        assert_eq!(package.exe.len(), exe.len());
        assert_eq!(&package.exe[..2], b"MZ");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn rejects_a_file_that_is_not_a_zip() {
        let path = write_temp("bolume_update_notzip.zip", b"definitely not a zip");
        assert_eq!(read_package(&path).unwrap_err(), PackageError::NotZip);
        let _ = std::fs::remove_file(path);
    }

    /// 7-Zip / WinRAR 把 zip 换成 deflate64、zstd 之类时，报「不认识」比报
    /// 「不是 zip」有用 —— 后者会让用户以为文件拿错了。
    #[test]
    fn tells_unsupported_compression_apart_from_a_broken_file() {
        let zip = zip_with_method("Bolume.exe", b"", 9); // 9 = deflate64
        let path = write_temp("bolume_update_deflate64.zip", &zip);
        assert_eq!(read_package(&path).unwrap_err(), PackageError::Unsupported);
        let _ = std::fs::remove_file(path);
    }

    /// 挑包的口径：认名字优先，认不出来就只在「恰好一个 exe」时才敢用。
    ///
    /// 两个来路不明的 exe 是没法猜的 —— 猜错了就是把别人的程序装成 Bolume，
    /// 所以宁可报错让用户自己看一眼包里是什么。
    #[test]
    fn prefers_bolume_exe_over_other_executables() {
        let list = vec![entry("setup.exe"), entry("Bolume.exe")];
        assert_eq!(pick_exe(&list).unwrap().name, "Bolume.exe");

        // 只有一个 exe：就是它，哪怕叫别的名字。
        let list = vec![entry("readme.txt"), entry("Bolume_x64.exe")];
        assert_eq!(pick_exe(&list).unwrap().name, "Bolume_x64.exe");

        // 两个都不叫 Bolume.exe：不猜。
        let list = vec![entry("a.exe"), entry("b.exe")];
        assert!(pick_exe(&list).is_none());

        let list = vec![entry("__MACOSX/a.exe"), entry("readme.txt")];
        assert!(pick_exe(&list).is_none());
    }

    /// 下载地址的候选顺序：查它的那家先试，另一家兜底。
    ///
    /// GitHub 那条要特殊对待 —— 它的附件在 `objects.githubusercontent.com` 上，
    /// 国内直连基本不动，所以 GitHub 查到的版本先试 Gitee 的同一版。
    #[test]
    fn tries_the_other_host_when_the_first_cannot_be_reached() {
        let github_zip = "https://github.com/wusumu/Bolume/releases/download/v0.96/Bolume_v0.96.zip";
        let gitee_zip = "https://gitee.com/ousumu/bolume/releases/download/v0.96/Bolume_v0.96.zip";

        let release = Release {
            version: "0.96".to_string(),
            tag: "v0.96".to_string(),
            zip: Some(github_zip.to_string()),
            source: Source::GitHub,
        };
        let list = mirrors(&release);
        assert_eq!(list[0], gitee_zip, "GitHub 的包国内下不动，先走 Gitee 镜像");
        assert!(list.contains(&github_zip.to_string()), "原地址也要留着当兜底");
        let unique: std::collections::HashSet<&String> = list.iter().collect();
        assert_eq!(unique.len(), list.len(), "候选里有重复地址");

        // 从 Gitee 查到的：先试自己那条，再试 GitHub。
        let release = Release {
            source: Source::Gitee,
            zip: Some(gitee_zip.to_string()),
            ..release
        };
        let list = mirrors(&release);
        assert_eq!(list[0], gitee_zip);
        assert_eq!(list.last().unwrap(), github_zip);

        // 应答里没有 zip 资产时，两家的地址还是猜得出来（名字是固定格式）。
        let release = Release {
            zip: None,
            ..release
        };
        let list = mirrors(&release);
        assert_eq!(list.len(), 2, "两个镜像都要试，别直接报「没有 zip 包」");
        assert_eq!(list[0], gitee_zip);
    }

    /// 版本号是数字比，不是字符串比：`0.100` 比 `0.94` 新。
    #[test]
    fn compares_versions_as_numbers() {
        assert!(is_newer("0.94", "0.93"));
        assert!(is_newer("v0.94", "0.93"));
        assert!(is_newer("0.100", "0.94"));
        assert!(is_newer("1.0", "0.99"));
        assert!(is_newer("0.93.1", "0.93"));
        assert!(!is_newer("0.93", "0.93"));
        assert!(!is_newer("0.92", "0.93"));
        // 读不出数字就不动 —— 宁可「没更新」，也不能把用户按在更新循环里。
        assert!(!is_newer("nightly", "0.93"));
    }

    /// GitHub 那条路走 atom 订阅源（API 匿名 60 次/小时，挂着代理时出口 IP 是
    /// 共享的，基本一定被吃光）。这里钉住两件事：tag 认得出来、**乱序也取版本号最大的**。
    #[test]
    fn picks_the_newest_tag_out_of_an_atom_feed() {
        let atom = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <entry>
    <id>tag:github.com,2008:Repository/1/v0.94</id>
    <link rel="alternate" type="text/html" href="https://github.com/wusumu/Bolume/releases/tag/v0.94"/>
    <title>Bolume 0.94</title>
  </entry>
  <entry>
    <id>tag:github.com,2008:Repository/1/v0.95</id>
    <link rel="alternate" type="text/html" href="https://github.com/wusumu/Bolume/releases/tag/v0.95"/>
    <title>Bolume 0.95</title>
  </entry>
  <entry>
    <link rel="alternate" type="text/html" href="https://github.com/wusumu/Bolume/releases/tag/v0.9"/>
    <title>Bolume 0.9</title>
  </entry>
</feed>"#;
        assert_eq!(
            tags_in_atom(atom),
            vec!["v0.94".to_string(), "v0.95".to_string(), "v0.9".to_string()]
        );
        // 0.94 排在前面也照样挑 0.95（排序权在 GitHub 手上，不能认顺序）。
        assert_eq!(newest_tag(atom).as_deref(), Some("v0.95"));
    }

    /// 没有 tag、标记后面空着、标记紧跟分隔符：都不能死循环，老实返回空 / `None`。
    #[test]
    fn survives_an_atom_without_usable_tags() {
        assert!(tags_in_atom("").is_empty());
        assert!(newest_tag("<feed></feed>").is_none());
        assert!(tags_in_atom("releases/tag/\"").is_empty());
        assert!(tags_in_atom("releases/tag/").is_empty());
        // 结尾正好截在标记上：不能越界。
        assert_eq!(tags_in_atom("…releases/tag/v0.96"), vec!["v0.96".to_string()]);
    }

    /// Gitee 的列表是按**最后修改**排的：发布说明是回头补的，0.94 就一直压在
    /// 0.95 上面 —— 这正是「0.94 的客户端说 Gitee 已是最新」的原因。
    /// 所以不能取第一条，得比版本号。
    #[test]
    fn gitee_list_takes_the_highest_version_not_the_last_touched() {
        let list = serde_json::json!([
            { "tag_name": "v0.94", "assets": [
                { "name": "Bolume_v0.94.zip", "browser_download_url": "https://g/094.zip" }] },
            { "tag_name": "v0.95", "assets": [
                { "name": "Bolume_v0.95.zip", "browser_download_url": "https://g/095.zip" }] },
            { "tag_name": "v0.93", "assets": [] }
        ]);
        let picked = list
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| parse_release(item, Source::Gitee))
            .reduce(newer_of)
            .unwrap();
        assert_eq!(picked.version, "0.95");
        assert_eq!(picked.zip.as_deref(), Some("https://g/095.zip"));

        // 反过来排也一样：0.95 在前时它还是它。
        let list = serde_json::json!([
            { "tag_name": "v0.95" },
            { "tag_name": "v0.94" }
        ]);
        let picked = list
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| parse_release(item, Source::Gitee))
            .reduce(newer_of)
            .unwrap();
        assert_eq!(picked.version, "0.95");
    }

    #[test]
    fn strips_the_tag_prefix() {
        assert_eq!(version_of("v0.94").unwrap(), "0.94");
        assert_eq!(version_of(" 0.94.1 ").unwrap(), "0.94.1");
        assert_eq!(version_of("release-1.2").unwrap(), "1.2");
        assert_eq!(version_of("v0.94.").unwrap(), "0.94");
        assert!(version_of("latest").is_none());
        // 拖包更新走的就是这条：包名里带着版本号。
        assert_eq!(version_of("Bolume_v0.95.zip").unwrap(), "0.95");
    }

    /// 拖旧包进来要拦：装上去是**降级**，界面上的版本号会变小。
    #[test]
    fn refuses_dropping_an_older_package() {
        assert_eq!(
            older_package("Bolume_v0.95.zip", "0.96").as_deref(),
            Some("0.95")
        );
        // 同名版本 / 更新的包：照装。
        assert!(older_package("Bolume_v0.96.zip", "0.96").is_none());
        assert!(older_package("Bolume_v0.97.zip", "0.96").is_none());
        // 认不出文件名就不拦（不能因为猜不出来就把人家的包扔了）。
        assert!(older_package("bolume.zip", "0.96").is_none());
        // 段数不同也要算对：0.100 比 0.96 新。
        assert!(older_package("Bolume_v0.100.zip", "0.96").is_none());
        assert_eq!(
            older_package("Bolume_v0.9.zip", "0.10").as_deref(),
            Some("0.9")
        );
    }

    /// 资产挑法：先找带 Bolume 的 zip，别把 `.sha256` 当包。
    #[test]
    fn picks_the_zip_asset() {
        let assets = [
            ("Bolume_v0.94.zip.sha256", "https://x/sha"),
            ("Bolume_v0.94.zip", "https://x/zip"),
        ];
        assert_eq!(pick_zip(&assets), Some("https://x/zip"));

        // 只有一个 zip、名字里没 Bolume：也是它。
        let assets = [("release.zip", "https://x/other")];
        assert_eq!(pick_zip(&assets), Some("https://x/other"));

        // 一个 zip 都没有：没得装。
        let assets = [("notes.txt", "https://x/notes")];
        assert_eq!(pick_zip(&assets), None);

        // Gitee 的真实排列：安装包在前，后面跟着 tag 的源码快照。
        let assets = [
            (
                "Bolume_v0.93.zip",
                "https://gitee.com/o/b/releases/download/v0.93/Bolume_v0.93.zip",
            ),
            ("v0.93.zip", "https://gitee.com/o/b/archive/refs/tags/v0.93.zip"),
            (
                "v0.93.tar.gz",
                "https://gitee.com/o/b/archive/refs/tags/v0.93.tar.gz",
            ),
        ];
        assert_eq!(
            pick_zip(&assets),
            Some("https://gitee.com/o/b/releases/download/v0.93/Bolume_v0.93.zip")
        );

        // 就算安装包名字里没有 bolume，也不能挑到源码快照上去。
        let assets = [
            ("v0.93.zip", "https://gitee.com/o/b/archive/refs/tags/v0.93.zip"),
            ("setup.zip", "https://gitee.com/o/b/attach_files/1/download/setup.zip"),
        ];
        assert_eq!(
            pick_zip(&assets),
            Some("https://gitee.com/o/b/attach_files/1/download/setup.zip")
        );
    }

    #[test]
    fn reads_a_github_release_payload() {
        let json = serde_json::json!({
            "tag_name": "v0.94",
            "body": "fix stuff",
            "assets": [
                { "name": "Bolume_v0.94.zip", "browser_download_url": "https://h/x.zip" }
            ]
        });
        let release = parse_release(&json, Source::GitHub).unwrap();
        assert_eq!(release.version, "0.94");
        assert_eq!(release.tag, "v0.94");
        assert_eq!(release.zip.as_deref(), Some("https://h/x.zip"));
        assert_eq!(release.source, Source::GitHub);

        // 缺 tag_name 的应答不能当真。
        assert!(parse_release(&serde_json::json!({ "body": "x" }), Source::Gitee).is_none());
    }

    /// 手动跑的联网自检（平时 `#[ignore]`，不进 CI）：
    ///
    /// ```text
    /// cargo test --release live_github_round_trip -- --ignored --nocapture
    /// ```
    ///
    /// 打的是真正的 GitHub：查一次最新版、再把它的 zip 下到临时目录。改
    /// `platform::http` 或 `install` 之后拿它确认「网络这条腿」没断。
    ///
    /// 想连代理验证，设环境变量 `BOLUME_TEST_PROXY=127.0.0.1:7890` 再跑。
    #[test]
    #[ignore]
    fn live_github_round_trip() {
        if let Ok(proxy) = std::env::var("BOLUME_TEST_PROXY") {
            crate::platform::http::set_proxy(&proxy);
            println!("走代理 {proxy}");
        }
        // 两家都问一遍：国内常常 GitHub 通、附件不通，Gitee 反过来。
        // 「查到的是哪个版本」要打出来 —— 只看「已是最新」根本分不出是
        // 真没有新版，还是服务端给了个旧版本（Gitee 的 latest 就干过这事）。
        for source in [Source::GitHub, Source::Gitee] {
            let picked = match source {
                Source::GitHub => github_latest(),
                Source::Gitee => gitee_latest(),
            };
            match &picked {
                Ok(release) => println!(
                    "{} 查到最新 {}（tag {}，zip {:?}）",
                    source.name(),
                    release.version,
                    release.tag,
                    release.zip
                ),
                Err(error) => println!(
                    "{} 查最新版失败: {error:?} / {}",
                    source.name(),
                    error.message(true)
                ),
            }
            match check(source) {
                Ok(checked) => match checked.release {
                    Some(release) => println!(
                        "    判定：有新版 {}（当前 {}）",
                        release.version,
                        crate::version()
                    ),
                    None => println!("    判定：已是最新（当前 {}）", crate::version()),
                },
                Err(error) => println!("    判定失败: {}", error.message(true)),
            }
        }
        // 两家各下一遍：GitHub 的附件 302 到 objects.githubusercontent.com，
        // Gitee 的 302 到 attach_files/…/download/…，都是跨路径跳转。
        // 地址按「查到的 tag」拼，和 `install` 里那两条一模一样 —— 顺手验证
        // atom 拿到的 tag 真的能直接拿去下载。
        let tag = github_latest()
            .map(|release| release.tag)
            .unwrap_or_else(|_| "v0.95".to_string());
        for (host, url) in [
            (
                "GitHub",
                format!("https://github.com/wusumu/Bolume/releases/download/{tag}/Bolume_{tag}.zip"),
            ),
            (
                "Gitee",
                format!("https://gitee.com/{GITEE_MIRROR}/releases/download/{tag}/Bolume_{tag}.zip"),
            ),
        ] {
            let target = std::env::temp_dir().join(format!("bolume_live_{host}.zip"));
            // 进度回调是进度条的唯一数据源：`total` 要来自 Content-Length，
            // `done` 要一路涨到包大小。这里顺手把两头都打出来对一遍。
            let mut last = 0u64;
            let mut told = 0u64;
            match crate::platform::http::download_with(
                &url,
                &target,
                MAX_DOWNLOAD,
                |done, total| {
                    if done == 0 {
                        println!("{host} 开始下载，总长 {total:?}");
                    } else if done >= told + (1 << 20) {
                        told = done;
                        println!("{host} 进度 {done} / {total:?}");
                    }
                    last = done;
                },
            ) {
                Ok(size) => println!("{host} 下载成功: {size} 字节（回调口径 {last}）"),
                Err(error) => println!("{host} 下载失败: {error:?} / {}", error.message(true)),
            }
            let _ = std::fs::remove_file(&target);
        }
    }
}
