use super::{
    browser_name, detect_engine_near_executable, registry_executable,
    resolve_windows_wrapper_executable, DetectedEngine,
};
use crate::platform::windows_registry::{RegistryKey, RegistryRoot};
use std::path::PathBuf;
use windows_sys::Win32::System::Registry::{KEY_WOW64_32KEY, KEY_WOW64_64KEY};

pub(super) fn candidates() -> Vec<(String, PathBuf)> {
    let mut result = Vec::new();
    for root in [RegistryRoot::CurrentUser, RegistryRoot::LocalMachine] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            for executable in [
                "chrome.exe",
                "msedge.exe",
                "brave.exe",
                "chromium.exe",
                "vivaldi.exe",
                "opera.exe",
                "launcher.exe",
                "browser.exe",
                "whale.exe",
                "qqbrowser.exe",
                "quark.exe",
                "360chrome.exe",
                "360chromex.exe",
                "360se.exe",
                "centbrowser.exe",
                "sogouexplorer.exe",
                "slbrowser.exe",
                "twinkstar.exe",
                "thorium.exe",
                "supermium.exe",
                "cromite.exe",
                "arc.exe",
                "dia.exe",
                "comet.exe",
                "atlas.exe",
            ] {
                let key =
                    format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{executable}");
                let Some(path) = RegistryKey::open(root, &key, view)
                    .and_then(|key| key.string(""))
                    .and_then(|value| registry_executable(&value))
                else {
                    continue;
                };
                let path = resolve_windows_wrapper_executable(&path);
                // launcher.exe / browser.exe 等通用文件名必须确认确实是 Chromium 内核再纳入。
                let engine = detect_engine_near_executable(&path);
                let known = browser_name(&path);
                if matches!(
                    engine,
                    DetectedEngine::Gecko | DetectedEngine::WebKit | DetectedEngine::Electron
                ) {
                    continue;
                }
                if matches!(executable, "launcher.exe" | "browser.exe")
                    && !matches!(
                        engine,
                        DetectedEngine::Chromium | DetectedEngine::ChromiumShell
                    )
                    && known.is_none()
                {
                    continue;
                }
                let name = known.unwrap_or_else(|| {
                    path.file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
                result.push((name, path));
            }
            // StartMenuInternet 列出本机所有已注册浏览器：不靠白名单过滤，
            // 直接按可执行文件及版本子目录的 Chromium 内核指纹自动纳入全部兼容浏览器。
            let clients = r"SOFTWARE\Clients\StartMenuInternet";
            if let Some(key) = RegistryKey::open(root, clients, view) {
                for child in key.children() {
                    let command = format!(r"{clients}\{child}\shell\open\command");
                    let Some(path) = RegistryKey::open(root, &command, view)
                        .and_then(|key| key.string(""))
                        .and_then(|value| registry_executable(&value))
                    else {
                        continue;
                    };
                    let path = resolve_windows_wrapper_executable(&path);
                    let engine = detect_engine_near_executable(&path);
                    let known = browser_name(&path);
                    let is_chromium = matches!(
                        engine,
                        DetectedEngine::Chromium | DetectedEngine::ChromiumShell
                    ) || (matches!(engine, DetectedEngine::Unknown)
                        && known.is_some());
                    if !is_chromium {
                        continue;
                    }
                    let display = RegistryKey::open(root, &format!(r"{clients}\{child}"), view)
                        .and_then(|entry| entry.string(""))
                        .map(|value| value.trim().to_string())
                        .filter(|value| !value.is_empty());
                    let name = known.or(display).unwrap_or_else(|| {
                        path.file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    });
                    result.push((name, path));
                }
            }
        }
    }
    result
}
