use super::{
    manifest::{manifest, node_name, target},
    root_dir, BrowserInfo,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Component, Path, PathBuf},
};
#[cfg(windows)]
mod windows;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Installed {
    pub version: String,
    pub directory: String,
    pub selected: Option<super::selection::BrowserSelection>,
    pub validation: Option<super::selection::Validation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DetectedEngine {
    /// 标准 Chromium 浏览器（Chrome / Edge / Brave / Vivaldi / Opera / Chromium / Thorium 等）。
    Chromium,
    /// 深度定制原生外壳的 Chromium 浏览器（Dia / Arc / Comet），需要实测启动验证。
    ChromiumShell,
    /// Firefox / Zen / LibreWolf / Waterfox 等 Gecko 内核浏览器。
    Gecko,
    /// Safari 等 WebKit 内核浏览器。
    WebKit,
    /// VS Code / Slack / Discord 等 Electron 桌面应用。
    Electron,
    Unknown,
}

pub(super) fn installed() -> Option<(Installed, PathBuf)> {
    let root = root_dir().ok()?;
    let state: Installed =
        serde_json::from_slice(&fs::read(root.join("active.json")).ok()?).ok()?;
    if !safe_directory(&state.directory) {
        return None;
    }
    let directory = root.join(&state.directory);
    Some((state, directory))
}

fn safe_directory(value: &str) -> bool {
    !value.is_empty()
        && Path::new(value)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
        && Path::new(value).components().count() == 1
}

pub(super) fn core_ready(directory: &Path) -> bool {
    executable(&directory.join(node_name()))
        && directory
            .join("node_modules/playwright-core/package.json")
            .is_file()
}

pub(super) fn managed_browser(directory: &Path) -> Option<BrowserInfo> {
    let path = directory
        .join("chromium")
        .join(&target().ok()?.browser_executable);
    executable(&path).then(|| BrowserInfo {
        name: "独立 Chromium".to_string(),
        path,
        managed: true,
        version: Some(manifest().browser_version.clone()),
        experimental: false,
        cdp_endpoint: None,
    })
}

pub(super) fn system_browsers() -> Vec<BrowserInfo> {
    let mut seen = std::collections::HashSet::new();
    let mut browsers: Vec<BrowserInfo> = candidates()
        .into_iter()
        .filter_map(|(name, path)| {
            if !executable(&path) {
                return None;
            }
            let engine = detect_engine(&path);
            if matches!(
                engine,
                DetectedEngine::Gecko | DetectedEngine::WebKit | DetectedEngine::Electron
            ) {
                return None;
            }
            let canonical = fs::canonicalize(&path)
                .unwrap_or_else(|_| path.clone())
                .to_string_lossy()
                .into_owned();
            let key = if cfg!(windows) {
                canonical.to_lowercase()
            } else {
                canonical
            };
            let experimental = matches!(engine, DetectedEngine::ChromiumShell)
                || is_custom_shell_browser(&path, &name);
            seen.insert(key).then_some(BrowserInfo {
                name,
                path,
                managed: false,
                version: None,
                experimental,
                cdp_endpoint: None,
            })
        })
        .collect();
    browsers.sort_by(|left, right| {
        browser_priority(&left.name, left.experimental)
            .cmp(&browser_priority(&right.name, right.experimental))
            .then_with(|| left.name.to_lowercase().cmp(&right.name.to_lowercase()))
    });
    browsers
}

pub fn inspect(path: &Path) -> Result<BrowserInfo, String> {
    #[cfg(target_os = "macos")]
    let path = if path.extension().is_some_and(|ext| ext == "app") {
        bundle_executable(path)?
    } else {
        path.to_path_buf()
    };
    #[cfg(windows)]
    let path = resolve_windows_wrapper_executable(path);
    #[cfg(not(any(target_os = "macos", windows)))]
    let path = path.to_path_buf();
    let path = crate::platform::paths::compatible_path(&path).into_owned();
    if !path.is_absolute() || !executable(&path) {
        return Err("未找到可执行的浏览器程序，请选择浏览器应用或其可执行文件".into());
    }
    let name = browser_name(&path).unwrap_or_else(|| {
        #[cfg(target_os = "macos")]
        if let Some(bundle) = app_bundle_ancestor(&path) {
            if let Some(display) = bundle_display_name(&bundle) {
                return display;
            }
        }
        path.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let engine = detect_engine(&path);
    match engine {
        DetectedEngine::Gecko => {
            return Err(format!(
                "{name} 使用 Firefox/Gecko 内核，当前自动化组件无法直接驱动系统安装的 Gecko 浏览器；请选用 Chromium 内核浏览器（Chrome / Edge / Brave / Vivaldi / Opera / Dia / Arc 等）或安装独立 Chromium"
            ));
        }
        DetectedEngine::WebKit => {
            return Err(format!(
                "{name} 使用 WebKit 内核，暂不支持作为自动化登录浏览器；请选用 Chromium 内核浏览器或安装独立 Chromium"
            ));
        }
        DetectedEngine::Electron => {
            return Err(format!(
                "{name} 是 Electron 桌面应用而非浏览器，请选择 Chromium 内核浏览器或安装独立 Chromium"
            ));
        }
        DetectedEngine::Chromium | DetectedEngine::ChromiumShell | DetectedEngine::Unknown => {}
    }
    let experimental =
        matches!(engine, DetectedEngine::ChromiumShell) || is_custom_shell_browser(&path, &name);
    Ok(BrowserInfo {
        name,
        path,
        managed: false,
        version: None,
        experimental,
        cdp_endpoint: None,
    })
}

fn is_custom_shell_browser(path: &Path, name: &str) -> bool {
    let lower_name = name.to_lowercase();
    let lower_path = path.to_string_lossy().to_lowercase();
    matches!(
        lower_name.as_str(),
        "arc" | "dia" | "comet" | "perplexity comet" | "chatgpt atlas" | "atlas"
    ) || lower_path.contains("/arc.app/")
        || lower_path.contains("/dia.app/")
        || lower_path.contains("/comet.app/")
        || lower_path.contains("/perplexity comet.app/")
        || lower_path.contains("/chatgpt atlas.app/")
        || lower_path.ends_with("\\arc.exe")
        || lower_path.ends_with("\\dia.exe")
        || lower_path.ends_with("\\comet.exe")
        || lower_path.ends_with("\\atlas.exe")
}

fn browser_priority(name: &str, experimental: bool) -> u8 {
    if experimental {
        return 80;
    }
    let lower = name.to_lowercase();
    if lower == "google chrome" {
        0
    } else if lower == "microsoft edge" {
        1
    } else if lower == "brave" || lower == "brave browser" {
        2
    } else if lower == "chromium" || lower.contains("ungoogled") {
        3
    } else if lower == "vivaldi" {
        4
    } else if lower == "opera" || lower == "opera gx" || lower == "opera air" {
        5
    } else if lower.contains("chrome") || lower.contains("edge") || lower.contains("brave") {
        6
    } else if matches!(
        lower.as_str(),
        "thorium" | "helium" | "cromite" | "supermium"
    ) {
        8
    } else {
        // Yandex / Naver Whale / Cent Browser / QQ 浏览器 / 夸克 / 360 极速 / 其他内核扫描发现的 Chromium
        12
    }
}

fn detect_engine(path: &Path) -> DetectedEngine {
    if let Some(bundle) = app_bundle_ancestor(path) {
        let bundle_engine = detect_macos_bundle_engine(&bundle);
        if bundle_engine != DetectedEngine::Unknown {
            return bundle_engine;
        }
    }
    let near = detect_engine_near_executable(path);
    if near != DetectedEngine::Unknown {
        return near;
    }
    detect_engine_from_name(path)
}

fn app_bundle_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .find(|ancestor| ancestor.extension().is_some_and(|ext| ext == "app"))
        .map(Path::to_path_buf)
}

fn detect_engine_from_name(path: &Path) -> DetectedEngine {
    let lower = path.to_string_lossy().to_lowercase();
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if matches!(
        stem.as_str(),
        "zen" | "zen-bin" | "zen-browser" | "firefox" | "firefox-bin" | "librewolf" | "waterfox"
    ) || lower.contains("/zen.app/")
        || lower.contains("/zen browser.app/")
        || lower.contains("/firefox.app/")
        || lower.contains("/librewolf.app/")
        || lower.contains("/waterfox.app/")
    {
        return DetectedEngine::Gecko;
    }
    if stem == "safari" || lower.contains("/safari.app/") {
        return DetectedEngine::WebKit;
    }
    if is_custom_shell_browser(path, &stem) {
        return DetectedEngine::ChromiumShell;
    }
    DetectedEngine::Unknown
}

fn detect_macos_bundle_engine(bundle: &Path) -> DetectedEngine {
    let bundle_name = bundle
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if bundle_name == "safari.app" || bundle_name.starts_with("safari ") {
        return DetectedEngine::WebKit;
    }
    let contents = bundle.join("Contents");
    if contents.join("Resources/omni.ja").is_file()
        || contents.join("MacOS/XUL").is_file()
        || contents.join("MacOS/libxul.dylib").is_file()
        || contents.join("Frameworks/XUL.framework").exists()
    {
        return DetectedEngine::Gecko;
    }
    let frameworks = contents.join("Frameworks");
    let Ok(entries) = fs::read_dir(&frameworks) else {
        return detect_engine_from_name(bundle);
    };
    let mut found_arc_core = false;
    let mut found_chromium_framework = dir_has_chromium_marker(&contents.join("Resources"));
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let lower = name.to_lowercase();
        if lower == "electron framework.framework" {
            return DetectedEngine::Electron;
        }
        if lower == "arccore.framework" {
            found_arc_core = true;
            continue;
        }
        if !lower.ends_with(".framework") {
            continue;
        }
        if lower.contains("chromium")
            || lower.contains("chrome")
            || lower.contains("edge")
            || lower.contains("brave")
            || lower.contains("vivaldi")
            || lower.contains("opera")
            || lower.contains("thorium")
            || lower.contains("helium")
            || lower.contains("yandex")
            || lower.contains("whale")
            || lower.contains("qqbrowser")
            || lower.contains("quark")
            || lower.contains("supermium")
            || lower.contains("cromite")
            || framework_has_chromium_resources(&entry.path())
        {
            found_chromium_framework = true;
        }
    }
    if found_arc_core {
        return DetectedEngine::ChromiumShell;
    }
    if found_chromium_framework {
        return if is_custom_shell_browser(bundle, bundle_name.trim_end_matches(".app")) {
            DetectedEngine::ChromiumShell
        } else {
            DetectedEngine::Chromium
        };
    }
    detect_engine_from_name(bundle)
}

fn framework_has_chromium_resources(framework: &Path) -> bool {
    if dir_has_chromium_marker(&framework.join("Resources"))
        || dir_has_chromium_marker(&framework.join("Versions/Current/Resources"))
        || dir_has_chromium_marker(&framework.join("Versions/A/Resources"))
    {
        return true;
    }
    let Ok(versions) = fs::read_dir(framework.join("Versions")) else {
        return false;
    };
    for version in versions
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .take(16)
    {
        if dir_has_chromium_marker(&version.path().join("Resources"))
            || dir_has_chromium_marker(&version.path())
        {
            return true;
        }
    }
    false
}

pub(super) fn detect_engine_near_executable(path: &Path) -> DetectedEngine {
    let resolved = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let Some(dir) = resolved.parent() else {
        return DetectedEngine::Unknown;
    };
    if dir.join("omni.ja").is_file()
        || dir.join("xul.dll").is_file()
        || dir.join("libxul.so").is_file()
        || dir.join("libxul.dylib").is_file()
    {
        return DetectedEngine::Gecko;
    }
    if dir.join("resources/electron.asar").is_file() || dir.join("electron.asar").is_file() {
        return DetectedEngine::Electron;
    }
    if dir_has_chromium_marker(dir) {
        return if is_custom_shell_browser(&resolved, "") {
            DetectedEngine::ChromiumShell
        } else {
            DetectedEngine::Chromium
        };
    }
    // Windows Chrome / Edge / Brave / Vivaldi / Opera / QQ / 360 极速等把 pak 和 dll
    // 放在同级版本号目录（如 132.0.xxxx.xx/ 或 Core/）。先只筛选子目录，避免同级大量
    // DLL 文件截断版本目录扫描。
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .take(24)
        {
            let child = entry.path();
            if dir_has_chromium_marker(&child) {
                return if is_custom_shell_browser(&resolved, "") {
                    DetectedEngine::ChromiumShell
                } else {
                    DetectedEngine::Chromium
                };
            }
            // 部分双核/套壳浏览器（如 360 极速 X / QQ 浏览器）把 Chromium 放在二级版本子目录中。
            if let Ok(sub_entries) = fs::read_dir(&child) {
                for sub in sub_entries
                    .flatten()
                    .filter(|entry| entry.path().is_dir())
                    .take(8)
                {
                    if dir_has_chromium_marker(&sub.path()) {
                        return if is_custom_shell_browser(&resolved, "") {
                            DetectedEngine::ChromiumShell
                        } else {
                            DetectedEngine::Chromium
                        };
                    }
                }
            }
        }
    }
    DetectedEngine::Unknown
}

fn dir_has_chromium_marker(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    if dir.join("chrome_100_percent.pak").is_file()
        || dir.join("chrome_200_percent.pak").is_file()
        || dir.join("chrome_elf.dll").is_file()
        || dir.join("v8_context_snapshot.bin").is_file()
        || dir.join("v8_context_snapshot.arm64.bin").is_file()
        || dir.join("v8_context_snapshot.x86_64.bin").is_file()
    {
        return true;
    }
    dir.join("resources.pak").is_file() && dir.join("icudtl.dat").is_file()
}

#[cfg(target_os = "macos")]
fn bundle_executable(bundle: &Path) -> Result<PathBuf, String> {
    let name = read_plist_string(bundle, "CFBundleExecutable")
        .ok_or_else(|| "浏览器应用信息无效，请选择其可执行文件".to_string())?;
    if !safe_directory(&name) {
        return Err("浏览器应用信息无效，请选择其可执行文件".into());
    }
    Ok(bundle.join("Contents/MacOS").join(name))
}

#[cfg(target_os = "macos")]
fn bundle_display_name(bundle: &Path) -> Option<String> {
    read_plist_string(bundle, "CFBundleDisplayName")
        .or_else(|| read_plist_string(bundle, "CFBundleName"))
        .or_else(|| {
            bundle
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .filter(|value| !value.trim().is_empty())
}

#[cfg(target_os = "macos")]
fn read_plist_string(bundle: &Path, key: &str) -> Option<String> {
    use crate::platform::process::run_command_with_output_timeout;
    let plist = bundle.join("Contents/Info.plist");
    if !plist.is_file() {
        return None;
    }
    let mut command = std::process::Command::new("/usr/bin/plutil");
    command
        .args(["-extract", key, "raw", "-o", "-"])
        .arg(&plist);
    let output =
        run_command_with_output_timeout(&mut command, std::time::Duration::from_secs(2), 1024)
            .ok()?;
    if output.timed_out || !output.status.is_some_and(|status| status.success()) {
        return None;
    }
    let value = output.stdout.trim();
    (!value.is_empty()).then(|| value.to_string())
}

/// 确认 macOS `.app` 确实声明了 `http`/`https` 协议，避免把内嵌 Chromium/CEF 的普通桌面软件误判为浏览器。
#[cfg(target_os = "macos")]
fn bundle_handles_http(bundle: &Path) -> bool {
    use crate::platform::process::run_command_with_output_timeout;
    let plist = bundle.join("Contents/Info.plist");
    if let Ok(bytes) = fs::read(&plist) {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            let lower = text.to_lowercase();
            return lower.contains("<string>http</string>")
                || lower.contains("<string>https</string>");
        }
    }
    let mut command = std::process::Command::new("/usr/bin/plutil");
    command
        .args(["-extract", "CFBundleURLTypes", "xml1", "-o", "-"])
        .arg(&plist);
    let Ok(output) =
        run_command_with_output_timeout(&mut command, std::time::Duration::from_secs(2), 64 * 1024)
    else {
        return false;
    };
    if output.timed_out || !output.status.is_some_and(|status| status.success()) {
        return false;
    }
    let lower = output.stdout.to_lowercase();
    lower.contains("<string>http</string>") || lower.contains("<string>https</string>")
}

#[cfg(target_os = "macos")]
fn scan_macos_bundles(roots: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut result = Vec::new();
    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        for entry in entries.flatten() {
            let bundle = entry.path();
            if bundle.extension().is_none_or(|ext| ext != "app") || !bundle.is_dir() {
                continue;
            }
            let engine = detect_macos_bundle_engine(&bundle);
            if !matches!(
                engine,
                DetectedEngine::Chromium | DetectedEngine::ChromiumShell
            ) {
                continue;
            }
            if !bundle_handles_http(&bundle) {
                continue;
            }
            let Ok(exec) = bundle_executable(&bundle) else {
                continue;
            };
            let name = browser_name(&exec)
                .or_else(|| bundle_display_name(&bundle))
                .unwrap_or_else(|| {
                    bundle
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
            result.push((name, exec));
        }
    }
    result
}

pub(super) fn browser_name(path: &Path) -> Option<String> {
    let value = path.to_string_lossy().to_lowercase();
    let name = if value.contains("brave") {
        if value.contains("nightly") {
            "Brave Nightly"
        } else if value.contains("beta") {
            "Brave Beta"
        } else {
            "Brave"
        }
    } else if value.contains("msedge")
        || value.contains("microsoft edge")
        || value.contains("microsoft-edge")
    {
        if value.contains("canary") {
            "Microsoft Edge Canary"
        } else if value.contains("beta") {
            "Microsoft Edge Beta"
        } else if value.contains("dev") {
            "Microsoft Edge Dev"
        } else {
            "Microsoft Edge"
        }
    } else if value.contains("360chromex") {
        "360 极速浏览器 X"
    } else if value.contains("360chrome") {
        "360 极速浏览器"
    } else if value.contains("360se") {
        "360 安全浏览器"
    } else if value.contains("centbrowser") {
        "Cent Browser"
    } else if value.contains("qqbrowser") {
        "QQ 浏览器"
    } else if value.contains("quark") {
        "夸克浏览器"
    } else if value.contains("sogouexplorer") {
        "搜狗高速浏览器"
    } else if value.contains("slbrowser") {
        "联想浏览器"
    } else if value.contains("twinkstar") {
        "星愿浏览器"
    } else if value.contains("yandex") {
        "Yandex Browser"
    } else if value.contains("whale") {
        "Naver Whale"
    } else if value.contains("ungoogled") {
        "Ungoogled Chromium"
    } else if value.contains("cromite") {
        "Cromite"
    } else if value.contains("supermium") {
        "Supermium"
    } else if value.contains("chromium") {
        "Chromium"
    } else if value.contains("chrome") {
        if value.contains("canary") || value.contains("sxs") {
            "Google Chrome Canary"
        } else if value.contains("beta") {
            "Google Chrome Beta"
        } else if value.contains("dev") || value.contains("unstable") {
            "Google Chrome Dev"
        } else {
            "Google Chrome"
        }
    } else if value.contains("vivaldi") {
        if value.contains("snapshot") {
            "Vivaldi Snapshot"
        } else {
            "Vivaldi"
        }
    } else if value.contains("opera air") || value.contains("opera-air") {
        "Opera Air"
    } else if value.contains("opera gx") || value.contains("opera-gx") {
        "Opera GX"
    } else if value.contains("opera") {
        "Opera"
    } else if value.contains("thorium") {
        "Thorium"
    } else if value.contains("helium") {
        "Helium"
    } else if value.contains("chatgpt atlas") || value.ends_with("\\atlas.exe") {
        "ChatGPT Atlas"
    } else if value.contains("/arc.app/") || value.ends_with("\\arc.exe") {
        "Arc"
    } else if value.contains("/dia.app/") || value.ends_with("\\dia.exe") {
        "Dia"
    } else if value.contains("/comet.app/")
        || value.contains("/perplexity comet.app/")
        || value.ends_with("\\comet.exe")
    {
        "Comet"
    } else {
        return None;
    };
    Some(name.to_string())
}

pub(super) fn executable(path: &Path) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.is_file() && (metadata.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    {
        metadata.is_file()
    }
}

fn candidates() -> Vec<(String, PathBuf)> {
    let mut result = Vec::new();
    #[cfg(windows)]
    {
        result.extend(windows::candidates());
        for root in ["PROGRAMFILES", "PROGRAMFILES(X86)", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(std::env::var_os)
        {
            for (name, relative) in [
                ("Google Chrome", "Google/Chrome/Application/chrome.exe"),
                (
                    "Google Chrome Canary",
                    "Google/Chrome SxS/Application/chrome.exe",
                ),
                (
                    "Google Chrome Beta",
                    "Google/Chrome Beta/Application/chrome.exe",
                ),
                ("Microsoft Edge", "Microsoft/Edge/Application/msedge.exe"),
                (
                    "Microsoft Edge Beta",
                    "Microsoft/Edge Beta/Application/msedge.exe",
                ),
                (
                    "Microsoft Edge Dev",
                    "Microsoft/Edge Dev/Application/msedge.exe",
                ),
                ("Brave", "BraveSoftware/Brave-Browser/Application/brave.exe"),
                (
                    "Brave Beta",
                    "BraveSoftware/Brave-Browser-Beta/Application/brave.exe",
                ),
                (
                    "Brave Nightly",
                    "BraveSoftware/Brave-Browser-Nightly/Application/brave.exe",
                ),
                ("Chromium", "Chromium/Application/chrome.exe"),
                ("Vivaldi", "Vivaldi/Application/vivaldi.exe"),
                ("Opera", "Programs/Opera/opera.exe"),
                ("Opera", "Programs/Opera/launcher.exe"),
                ("Opera", "Opera/opera.exe"),
                ("Opera", "Opera/launcher.exe"),
                ("Opera GX", "Programs/Opera GX/opera.exe"),
                ("Opera GX", "Programs/Opera GX/launcher.exe"),
                ("Opera GX", "Opera GX/opera.exe"),
                ("Opera Air", "Programs/Opera Air/opera.exe"),
                ("Opera Air", "Programs/Opera Air/launcher.exe"),
                (
                    "Yandex Browser",
                    "Yandex/YandexBrowser/Application/browser.exe",
                ),
                ("Naver Whale", "Naver/Naver Whale/Application/whale.exe"),
                ("Cent Browser", "CentBrowser/Application/chrome.exe"),
                (
                    "360 极速浏览器 X",
                    "360ChromeX/Chrome/Application/360ChromeX.exe",
                ),
                (
                    "360 极速浏览器",
                    "360Chrome/Chrome/Application/360chrome.exe",
                ),
                ("QQ 浏览器", "Tencent/QQBrowser/QQBrowser.exe"),
                ("夸克浏览器", "Quark/quark.exe"),
                ("Thorium", "Thorium/Application/thorium.exe"),
                ("Supermium", "Supermium/Application/chrome.exe"),
            ] {
                let candidate =
                    resolve_windows_wrapper_executable(&PathBuf::from(&root).join(relative));
                result.push((name.to_string(), candidate));
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        // 自动扫描应用目录下所有声明 http/https 且携带 Chromium 内核指纹的浏览器
        //（覆盖 Chrome / Edge / Brave / Vivaldi / Opera / Dia / Arc / Thorium / Helium 等）。
        result.extend(scan_macos_bundles(&roots));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let path_roots: Vec<PathBuf> = std::env::var_os("PATH")
            .map(|value| std::env::split_paths(&value).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .chain(["/usr/bin", "/usr/local/bin", "/snap/bin"].map(PathBuf::from))
            .filter(|root| root.is_absolute())
            .collect();
        for (name, bin) in [
            ("Google Chrome", "google-chrome"),
            ("Google Chrome", "google-chrome-stable"),
            ("Google Chrome Beta", "google-chrome-beta"),
            ("Google Chrome Dev", "google-chrome-unstable"),
            ("Microsoft Edge", "microsoft-edge"),
            ("Microsoft Edge", "microsoft-edge-stable"),
            ("Microsoft Edge Beta", "microsoft-edge-beta"),
            ("Microsoft Edge Dev", "microsoft-edge-dev"),
            ("Chromium", "chromium"),
            ("Chromium", "chromium-browser"),
            ("Ungoogled Chromium", "ungoogled-chromium"),
            ("Brave", "brave-browser"),
            ("Brave", "brave-browser-stable"),
            ("Brave Beta", "brave-browser-beta"),
            ("Brave Nightly", "brave-browser-nightly"),
            ("Vivaldi", "vivaldi"),
            ("Vivaldi", "vivaldi-stable"),
            ("Vivaldi Snapshot", "vivaldi-snapshot"),
            ("Opera", "opera"),
            ("Opera GX", "opera-gx"),
            ("Yandex Browser", "yandex-browser"),
            ("Yandex Browser", "yandex-browser-stable"),
            ("Naver Whale", "naver-whale"),
            ("Naver Whale", "naver-whale-stable"),
            ("Thorium", "thorium-browser"),
            ("Helium", "helium-browser"),
            ("Cromite", "cromite"),
            ("Supermium", "supermium"),
        ] {
            for root in &path_roots {
                result.push((name.to_string(), root.join(bin)));
            }
        }
        result.extend(scan_linux_desktop_browsers(&path_roots));
    }
    result
}

#[cfg(all(unix, not(target_os = "macos")))]
fn scan_linux_desktop_browsers(path_roots: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut dirs = vec![
        PathBuf::from("/usr/share/applications"),
        PathBuf::from("/usr/local/share/applications"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join(".local/share/applications"));
    }
    let mut result = Vec::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "desktop") {
                continue;
            }
            let Ok(content) = fs::read_to_string(&path) else {
                continue;
            };
            let Some((desktop_name, exec_raw)) = parse_desktop_browser_entry(&content) else {
                continue;
            };
            let exec_path = if exec_raw.is_absolute() {
                exec_raw
            } else {
                let Some(found) = path_roots
                    .iter()
                    .map(|root| root.join(&exec_raw))
                    .find(|candidate| executable(candidate))
                else {
                    continue;
                };
                found
            };
            if !executable(&exec_path) {
                continue;
            }
            let engine = detect_engine(&exec_path);
            let known = browser_name(&exec_path);
            let is_chromium = matches!(
                engine,
                DetectedEngine::Chromium | DetectedEngine::ChromiumShell
            ) || (matches!(engine, DetectedEngine::Unknown) && known.is_some());
            if !is_chromium {
                continue;
            }
            let name = known.or(desktop_name).unwrap_or_else(|| {
                exec_path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned()
            });
            result.push((name, exec_path));
        }
    }
    result
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_desktop_browser_entry(content: &str) -> Option<(Option<String>, PathBuf)> {
    let mut in_entry = false;
    let mut name: Option<String> = None;
    let mut exec_line: Option<&str> = None;
    let mut is_browser = false;

    for raw in content.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key.trim() {
            "Name" if name.is_none() && !value.is_empty() => name = Some(value.to_string()),
            "Exec" if exec_line.is_none() && !value.is_empty() => exec_line = Some(value),
            "MimeType"
                if value.contains("x-scheme-handler/http")
                    || value.contains("x-scheme-handler/https") =>
            {
                is_browser = true;
            }
            "Categories" if value.contains("WebBrowser") => is_browser = true,
            _ => {}
        }
    }
    if !is_browser {
        return None;
    }
    let exec = exec_line?;
    let binary = if let Some(rest) = exec.strip_prefix('"') {
        rest.split_once('"')?.0
    } else {
        exec.split_whitespace().next()?
    };
    if binary.is_empty() || binary == "env" || binary == "flatpak" {
        return None;
    }
    Some((name, PathBuf::from(binary)))
}

#[cfg(any(windows, test))]
fn registry_executable(value: &str) -> Option<PathBuf> {
    let value = value.trim();
    let path = if let Some(quoted) = value.strip_prefix('"') {
        quoted.split_once('"')?.0
    } else {
        let end = value
            .as_bytes()
            .windows(4)
            .enumerate()
            .find(|(offset, part)| {
                part.eq_ignore_ascii_case(b".exe")
                    && value
                        .as_bytes()
                        .get(offset + 4)
                        .is_none_or(|next| next.is_ascii_whitespace() || *next == b'"')
            })?
            .0
            + 4;
        &value[..end]
    };
    if !path.to_lowercase().ends_with(".exe") {
        return None;
    }
    let mut expanded = String::new();
    let mut remaining = path;
    while let Some(start) = remaining.find('%') {
        expanded.push_str(&remaining[..start]);
        let suffix = &remaining[start + 1..];
        let end = suffix.find('%')?;
        let variable = &suffix[..end];
        if variable.is_empty() {
            return None;
        }
        let resolved = std::env::var(variable).ok()?;
        expanded.push_str(&resolved);
        remaining = &suffix[end + 1..];
    }
    expanded.push_str(remaining);
    Some(PathBuf::from(expanded))
}

const DEFAULT_REMOTE_CDP_PORTS: [u16; 4] = [9222, 9223, 9333, 9224];

/// 并行探测本机回环常见 CDP 调试端口（127.0.0.1），未监听端口在毫秒内返回拒绝，
/// 不会经过系统代理，也不会影响本机未开启远程调试的浏览器。
pub(super) fn remote_browsers(extra_endpoint: Option<&str>) -> Vec<BrowserInfo> {
    let mut ports: Vec<u16> = DEFAULT_REMOTE_CDP_PORTS.to_vec();
    if let Some(extra) = extra_endpoint
        .and_then(|raw| reqwest::Url::parse(raw).ok())
        .and_then(|url| url.port())
        .filter(|port| *port > 0 && !ports.contains(port))
    {
        ports.push(extra);
    }
    std::thread::scope(|scope| {
        let handles: Vec<_> = ports
            .into_iter()
            .map(|port| scope.spawn(move || probe_local_cdp_port(port)))
            .collect();
        handles
            .into_iter()
            .filter_map(|handle| handle.join().ok().flatten())
            .collect()
    })
}

fn probe_local_cdp_port(port: u16) -> Option<BrowserInfo> {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, SocketAddr, TcpStream},
        time::Duration,
    };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_millis(80)).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_millis(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(120)));
    let request = format!(
        "GET /json/version HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    let mut buffer = [0u8; 16 * 1024];
    let mut total = 0usize;
    while total < buffer.len() {
        match stream.read(&mut buffer[total..]) {
            Ok(0) => break,
            Ok(n) => total += n,
            Err(_) => break,
        }
    }
    parse_cdp_version_response(&buffer[..total], port)
}

fn parse_cdp_version_response(raw: &[u8], port: u16) -> Option<BrowserInfo> {
    let text = std::str::from_utf8(raw).ok()?;
    let (headers, body) = text.split_once("\r\n\r\n")?;
    let status_line = headers.lines().next()?;
    if !status_line.contains(" 200") {
        return None;
    }
    let json: serde_json::Value = serde_json::from_str(body.trim()).ok()?;
    let ws = json.get("webSocketDebuggerUrl").and_then(|v| v.as_str())?;
    if !ws.starts_with("ws://") {
        return None;
    }
    let product = json
        .get("Browser")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("Chromium");
    let display = cdp_browser_display_name(product, port);
    Some(BrowserInfo {
        name: display,
        path: PathBuf::new(),
        managed: false,
        version: Some(product.to_string()),
        experimental: false,
        cdp_endpoint: Some(format!("http://127.0.0.1:{port}")),
    })
}

fn cdp_browser_display_name(product: &str, port: u16) -> String {
    let family = product.split('/').next().unwrap_or(product).trim();
    let lower = family.to_ascii_lowercase();
    let label = if lower.contains("edg") {
        "Microsoft Edge"
    } else if lower.contains("headlesschrome") {
        "Chromium 无头实例"
    } else if lower.contains("chrome") {
        "Chrome / Chromium"
    } else if lower.contains("opera") {
        "Opera"
    } else if lower.contains("vivaldi") {
        "Vivaldi"
    } else if lower.contains("brave") {
        "Brave"
    } else if family.is_empty() {
        "远程调试浏览器"
    } else {
        family
    };
    format!("{label}（远程调试 :{port}）")
}

/// Windows 上 Opera / Opera GX / Opera Air 根目录的 `launcher.exe` 是转发外壳，
/// 启动子目录 `<version>\opera.exe` 后自身立即退出，容易导致 Playwright 调试管道
/// 误判进程退出。若同级存在版本号子目录内的真实 `opera.exe`，直接解包返回真实程序。
#[cfg(any(windows, test))]
pub(super) fn resolve_windows_wrapper_executable(path: &Path) -> PathBuf {
    let is_launcher = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("launcher.exe"));
    if !is_launcher {
        return path.to_path_buf();
    }
    let Some(parent) = path.parent() else {
        return path.to_path_buf();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return path.to_path_buf();
    };
    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let parts: Option<Vec<u64>> = name
            .split('.')
            .map(|segment| segment.parse::<u64>().ok())
            .collect();
        let Some(version_key) = parts.filter(|parts| parts.len() >= 2) else {
            continue;
        };
        let real = ["opera.exe", "opera_gx.exe"]
            .into_iter()
            .map(|exe| dir.join(exe))
            .find(|candidate| candidate.is_file());
        if let Some(real_path) = real {
            let replace = best
                .as_ref()
                .is_none_or(|(current, _)| version_key > *current);
            if replace {
                best = Some((version_key, real_path));
            }
        }
    }
    best.map(|(_, path)| path)
        .unwrap_or_else(|| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn make_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn installed_pointer_cannot_escape_the_component_directory() {
        assert!(safe_directory("runtime-123"));
        for invalid in ["", "../runtime", "/tmp/runtime", "a/b", ".", ".."] {
            assert!(!safe_directory(invalid));
        }
    }

    #[test]
    fn registry_paths_preserve_spaces_unicode_and_strip_launch_arguments() {
        for command in [
            r#""D:\软件\Google Chrome\chrome.exe" --single-argument %1"#,
            r"D:\软件\Google Chrome\chrome.exe --profile-directory=Default",
        ] {
            assert_eq!(
                registry_executable(command),
                Some(PathBuf::from(r"D:\软件\Google Chrome\chrome.exe"))
            );
        }
        assert_eq!(
            registry_executable(r"D:\İ用户\Chrome\chrome.EXE --new-window"),
            Some(PathBuf::from(r"D:\İ用户\Chrome\chrome.EXE"))
        );
        assert_eq!(
            registry_executable(r"D:\Browser.exe\Google Chrome\chrome.exe --new-window"),
            Some(PathBuf::from(r"D:\Browser.exe\Google Chrome\chrome.exe"))
        );
        for invalid in [
            "",
            "not a browser",
            r#""D:\Chrome\chrome.exe"#,
            r"%BALANCEHUB_MISSING_BROWSER_ROOT%\chrome.exe",
        ] {
            assert!(registry_executable(invalid).is_none());
        }
    }

    #[test]
    fn custom_browser_paths_are_checked_and_not_silently_replaced() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("custom-chromium");
        fs::write(&path, "fixture").unwrap();
        #[cfg(unix)]
        make_executable(&path);
        let browser = inspect(&path).unwrap();
        assert_eq!(browser.path, path);
        assert_eq!(browser.name, "Chromium");
        assert!(!browser.experimental);
    }

    #[test]
    fn engine_detection_distinguishes_chromium_custom_shells_gecko_and_electron() {
        let root = tempfile::tempdir().unwrap();

        // 1. Standard Chromium bundle (e.g. Vivaldi / Helium)
        let chromium_app = root.path().join("Helium.app");
        let chromium_res =
            chromium_app.join("Contents/Frameworks/Helium Framework.framework/Resources");
        fs::create_dir_all(&chromium_res).unwrap();
        fs::write(chromium_res.join("chrome_100_percent.pak"), b"pak").unwrap();
        assert_eq!(
            detect_macos_bundle_engine(&chromium_app),
            DetectedEngine::Chromium
        );

        // 2. Dia / Arc style ArcCore.framework bundle -> ChromiumShell (experimental)
        let dia_app = root.path().join("Dia.app");
        let dia_exec = dia_app.join("Contents/MacOS/Dia");
        fs::create_dir_all(dia_app.join("Contents/Frameworks/ArcCore.framework")).unwrap();
        fs::create_dir_all(dia_exec.parent().unwrap()).unwrap();
        fs::write(&dia_exec, b"bin").unwrap();
        #[cfg(unix)]
        make_executable(&dia_exec);
        assert_eq!(
            detect_macos_bundle_engine(&dia_app),
            DetectedEngine::ChromiumShell
        );
        let dia_info = inspect(&dia_exec).unwrap();
        assert_eq!(dia_info.name, "Dia");
        assert!(dia_info.experimental);

        // 3. Zen / Firefox style Gecko bundle -> rejected early with clear reason
        let zen_app = root.path().join("Zen.app");
        let zen_exec = zen_app.join("Contents/MacOS/zen");
        fs::create_dir_all(zen_app.join("Contents/Resources")).unwrap();
        fs::create_dir_all(zen_exec.parent().unwrap()).unwrap();
        fs::write(zen_app.join("Contents/Resources/omni.ja"), b"gecko").unwrap();
        fs::write(&zen_exec, b"bin").unwrap();
        #[cfg(unix)]
        make_executable(&zen_exec);
        assert_eq!(detect_macos_bundle_engine(&zen_app), DetectedEngine::Gecko);
        let zen_err = inspect(&zen_exec).unwrap_err();
        assert!(zen_err.contains("Firefox/Gecko"));

        // 4. Electron desktop app -> rejected early
        let vscode_app = root.path().join("Cursor.app");
        let vscode_exec = vscode_app.join("Contents/MacOS/Cursor");
        fs::create_dir_all(vscode_app.join("Contents/Frameworks/Electron Framework.framework"))
            .unwrap();
        fs::create_dir_all(vscode_exec.parent().unwrap()).unwrap();
        fs::write(&vscode_exec, b"bin").unwrap();
        #[cfg(unix)]
        make_executable(&vscode_exec);
        assert_eq!(
            detect_macos_bundle_engine(&vscode_app),
            DetectedEngine::Electron
        );
        let electron_err = inspect(&vscode_exec).unwrap_err();
        assert!(electron_err.contains("Electron"));
    }

    #[test]
    fn desktop_entry_parser_extracts_web_browsers_and_skips_non_browsers() {
        let browser_entry = r#"
[Desktop Entry]
Name=Vivaldi
Exec="/opt/vivaldi/vivaldi" %U
Categories=Network;WebBrowser;
MimeType=text/html;x-scheme-handler/http;x-scheme-handler/https;
"#;
        let parsed = parse_desktop_browser_entry(browser_entry).unwrap();
        assert_eq!(parsed.0.as_deref(), Some("Vivaldi"));
        assert_eq!(parsed.1, PathBuf::from("/opt/vivaldi/vivaldi"));

        let editor_entry = r#"
[Desktop Entry]
Name=VS Code
Exec=/usr/bin/code %F
Categories=Development;IDE;
"#;
        assert!(parse_desktop_browser_entry(editor_entry).is_none());
    }

    #[test]
    fn browser_priority_prefers_standard_chromium_ahead_of_custom_shells() {
        assert!(
            browser_priority("Google Chrome", false) < browser_priority("Microsoft Edge", false)
        );
        assert!(browser_priority("Microsoft Edge", false) < browser_priority("Brave", false));
        assert!(browser_priority("Vivaldi", false) < browser_priority("Dia", true));
        assert!(browser_priority("Thorium", false) < browser_priority("Arc", true));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn renamed_app_bundles_use_their_declared_executable() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("My Browser.app");
        let executable = bundle.join("Contents/MacOS/ActualBinary");
        fs::create_dir_all(executable.parent().unwrap()).unwrap();
        fs::write(&executable, "fixture").unwrap();
        make_executable(&executable);
        fs::write(
            bundle.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>ActualBinary</string></dict></plist>"#,
        )
        .unwrap();
        let browser = inspect(&bundle).unwrap();
        assert_eq!(browser.path, executable);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_scanner_finds_chromium_and_dia_while_skipping_electron_and_gecko() {
        let root = tempfile::tempdir().unwrap();

        // Dia-like ChromiumShell browser with http URL scheme
        let dia = root.path().join("Dia.app");
        let dia_bin = dia.join("Contents/MacOS/Dia");
        fs::create_dir_all(dia_bin.parent().unwrap()).unwrap();
        fs::create_dir_all(dia.join("Contents/Frameworks/ArcCore.framework")).unwrap();
        fs::write(&dia_bin, b"bin").unwrap();
        make_executable(&dia_bin);
        fs::write(
            dia.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>Dia</string>
  <key>CFBundleName</key><string>Dia</string>
  <key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>http</string><string>https</string></array></dict></array>
</dict></plist>"#,
        )
        .unwrap();

        // Standard Chromium browser without hardcoded name (e.g. "CustomBrowser.app")
        let custom = root.path().join("CustomBrowser.app");
        let custom_bin = custom.join("Contents/MacOS/CustomBrowser");
        let custom_res = custom.join("Contents/Frameworks/Engine.framework/Versions/A/Resources");
        fs::create_dir_all(custom_bin.parent().unwrap()).unwrap();
        fs::create_dir_all(&custom_res).unwrap();
        fs::write(custom_res.join("chrome_100_percent.pak"), b"pak").unwrap();
        fs::write(&custom_bin, b"bin").unwrap();
        make_executable(&custom_bin);
        fs::write(
            custom.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>CustomBrowser</string>
  <key>CFBundleDisplayName</key><string>Custom Browser</string>
  <key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>https</string></array></dict></array>
</dict></plist>"#,
        )
        .unwrap();

        // Non-browser CEF app (has Chromium pak, NO http/https scheme) -> must be ignored
        let cef = root.path().join("DesktopPlayer.app");
        let cef_bin = cef.join("Contents/MacOS/DesktopPlayer");
        let cef_res = cef.join("Contents/Frameworks/CEF.framework/Resources");
        fs::create_dir_all(cef_bin.parent().unwrap()).unwrap();
        fs::create_dir_all(&cef_res).unwrap();
        fs::write(cef_res.join("chrome_100_percent.pak"), b"pak").unwrap();
        fs::write(&cef_bin, b"bin").unwrap();
        make_executable(&cef_bin);
        fs::write(
            cef.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>CFBundleExecutable</key><string>DesktopPlayer</string></dict></plist>"#,
        )
        .unwrap();

        let found = scan_macos_bundles(&[root.path().to_path_buf()]);
        let names: Vec<&str> = found.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"Dia"));
        assert!(names.contains(&"Custom Browser"));
        assert!(!names.contains(&"DesktopPlayer"));
    }

    #[test]
    fn nested_version_and_many_sibling_files_still_detect_chromium_engine() {
        let root = tempfile::tempdir().unwrap();
        let app_dir = root.path().join("360ChromeX/Chrome/Application");
        fs::create_dir_all(&app_dir).unwrap();
        let exe = app_dir.join("360ChromeX.exe");
        fs::write(&exe, b"bin").unwrap();
        // 模拟大量同级 DLL 文件，确保子目录扫描不会被文件数截断。
        for i in 0..20 {
            fs::write(app_dir.join(format!("a_{i:02}.dll")), b"dll").unwrap();
        }
        let nested = app_dir.join("Core/22.3.1000.0");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("chrome_100_percent.pak"), b"pak").unwrap();
        assert_eq!(
            detect_engine_near_executable(&exe),
            DetectedEngine::Chromium
        );
        assert_eq!(browser_name(&exe).as_deref(), Some("360 极速浏览器 X"));
    }

    #[test]
    fn broad_chromium_browser_names_and_custom_shells_classify_accurately() {
        assert_eq!(
            browser_name(Path::new(
                "/Applications/Opera Air.app/Contents/MacOS/Opera Air"
            ))
            .as_deref(),
            Some("Opera Air")
        );
        assert_eq!(
            browser_name(Path::new(
                "/Applications/ChatGPT Atlas.app/Contents/MacOS/ChatGPT Atlas"
            ))
            .as_deref(),
            Some("ChatGPT Atlas")
        );
        assert_eq!(
            browser_name(Path::new(
                "/Applications/QQBrowser.app/Contents/MacOS/QQBrowser"
            ))
            .as_deref(),
            Some("QQ 浏览器")
        );
        assert_eq!(
            browser_name(Path::new("/Applications/Quark.app/Contents/MacOS/Quark")).as_deref(),
            Some("夸克浏览器")
        );
        assert_eq!(
            browser_name(Path::new("/Applications/Yandex.app/Contents/MacOS/Yandex")).as_deref(),
            Some("Yandex Browser")
        );
        assert_eq!(
            browser_name(Path::new("/Applications/Whale.app/Contents/MacOS/Whale")).as_deref(),
            Some("Naver Whale")
        );
        assert!(is_custom_shell_browser(
            Path::new("/Applications/ChatGPT Atlas.app/Contents/MacOS/ChatGPT Atlas"),
            "ChatGPT Atlas"
        ));
        assert!(!is_custom_shell_browser(
            Path::new("/Applications/Opera Air.app/Contents/MacOS/Opera Air"),
            "Opera Air"
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_bundle_scanner_handles_uppercase_http_scheme_and_contents_resources_pak() {
        let root = tempfile::tempdir().unwrap();
        let app = root.path().join("Quark.app");
        let bin = app.join("Contents/MacOS/Quark");
        let res = app.join("Contents/Resources");
        fs::create_dir_all(bin.parent().unwrap()).unwrap();
        fs::create_dir_all(&res).unwrap();
        fs::create_dir_all(app.join("Contents/Frameworks")).unwrap();
        fs::write(res.join("chrome_100_percent.pak"), b"pak").unwrap();
        fs::write(&bin, b"bin").unwrap();
        make_executable(&bin);
        fs::write(
            app.join("Contents/Info.plist"),
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>Quark</string>
  <key>CFBundleURLTypes</key><array><dict><key>CFBundleURLSchemes</key><array><string>HTTPS</string></array></dict></array>
</dict></plist>"#,
        )
        .unwrap();
        let found = scan_macos_bundles(&[root.path().to_path_buf()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].0, "夸克浏览器");
    }

    #[test]
    fn windows_opera_launcher_unwraps_to_highest_version_opera_exe() {
        let root = tempfile::tempdir().unwrap();
        let launcher = root.path().join("launcher.exe");
        fs::write(&launcher, b"wrapper").unwrap();
        let old_dir = root.path().join("115.0.5322.10");
        let new_dir = root.path().join("117.0.5408.53");
        fs::create_dir_all(&old_dir).unwrap();
        fs::create_dir_all(&new_dir).unwrap();
        fs::write(old_dir.join("opera.exe"), b"old").unwrap();
        fs::write(new_dir.join("opera.exe"), b"new").unwrap();
        assert_eq!(
            resolve_windows_wrapper_executable(&launcher),
            new_dir.join("opera.exe")
        );
        let chrome = root.path().join("chrome.exe");
        fs::write(&chrome, b"chrome").unwrap();
        assert_eq!(resolve_windows_wrapper_executable(&chrome), chrome);
    }

    #[test]
    fn local_cdp_port_probe_discovers_loopback_debugger_endpoint() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 512];
                let _ = stream.read(&mut req);
                let body = format!(
                    r#"{{"Browser":"Chrome/134.0.6998.165","webSocketDebuggerUrl":"ws://127.0.0.1:{port}/devtools/browser/test"}}"#
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });
        let found = probe_local_cdp_port(port).expect("expected live local CDP browser");
        server.join().unwrap();
        assert_eq!(
            found.cdp_endpoint.as_deref(),
            Some(format!("http://127.0.0.1:{port}").as_str())
        );
        assert_eq!(found.version.as_deref(), Some("Chrome/134.0.6998.165"));
        assert!(found.name.contains(&format!(":{port}")));
    }
}
