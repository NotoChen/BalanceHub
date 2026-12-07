use super::{browser_name, detect_engine_near_executable, registry_executable, DetectedEngine};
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
                "arc.exe",
                "dia.exe",
                "comet.exe",
                "thorium.exe",
            ] {
                let key =
                    format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{executable}");
                if let Some(path) = RegistryKey::open(root, &key, view)
                    .and_then(|key| key.string(""))
                    .and_then(|value| registry_executable(&value))
                {
                    let name = browser_name(&path).unwrap_or_else(|| {
                        path.file_stem()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .into_owned()
                    });
                    result.push((name, path));
                }
            }
            // StartMenuInternet 列出本机所有已注册浏览器：不再按少数白名单过滤，
            // 改为依据可执行文件目录的 Chromium 内核指纹自动纳入兼容浏览器。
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
