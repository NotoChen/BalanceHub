use super::{manifest, root_dir, BrowserInfo};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum BrowserSelection {
    System { path: PathBuf },
    Managed,
    Remote { endpoint: String },
}

pub fn normalize_remote_endpoint(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("请输入本机远程调试地址或端口号，例如 9222 或 http://127.0.0.1:9222".into());
    }
    let candidate = if trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        let port = trimmed
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
            .ok_or_else(|| "远程调试端口号无效，请输入 1-65535 之间的端口".to_string())?;
        format!("http://127.0.0.1:{port}")
    } else if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let url = reqwest::Url::parse(&candidate).map_err(|_| {
        "远程调试地址格式无效，请输入例如 9222 或 http://127.0.0.1:9222".to_string()
    })?;
    let scheme = url.scheme().to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "ws") {
        return Err("远程调试地址仅支持 http:// 或 ws:// 协议".into());
    }
    if !url.username().is_empty() || url.password().is_some() || url.fragment().is_some() {
        return Err("远程调试地址不能包含账号凭据或片段标识".into());
    }
    let host = url.host_str().unwrap_or_default();
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    let is_loopback = bare_host.eq_ignore_ascii_case("localhost")
        || bare_host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback());
    if !is_loopback {
        return Err(
            "出于安全限制，仅允许连接本机回环地址（127.0.0.1 / localhost / ::1）的远程调试端口"
                .into(),
        );
    }
    let Some(port) = url.port().filter(|port| *port > 0) else {
        return Err("请指定有效的本机远程调试端口号（例如 9222）".into());
    };
    if scheme == "http" {
        if url.query().is_some() || (!url.path().is_empty() && url.path() != "/") {
            return Err("HTTP 远程调试地址只需填写到端口，例如 http://127.0.0.1:9222".into());
        }
        return Ok(format!("http://{host}:{port}"));
    }
    Ok(url.into())
}

pub(super) fn remote_browser(endpoint: &str) -> Result<BrowserInfo, String> {
    let endpoint = normalize_remote_endpoint(endpoint)?;
    Ok(BrowserInfo {
        name: "远程调试浏览器".into(),
        path: PathBuf::new(),
        managed: false,
        version: None,
        experimental: false,
        cdp_endpoint: Some(endpoint),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum BrowserStamp {
    File(FileStamp),
    Remote { endpoint: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FileStamp {
    path: PathBuf,
    bytes: u64,
    modified: u128,
}

impl FileStamp {
    fn read(path: &Path) -> Option<Self> {
        let metadata = fs::metadata(path).ok()?;
        Some(Self {
            path: fs::canonicalize(path).ok()?,
            bytes: metadata.len(),
            modified: metadata
                .modified()
                .ok()?
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Validation {
    runtime_version: String,
    browser: BrowserStamp,
    node: FileStamp,
    playwright: FileStamp,
    pub browser_version: String,
}

impl Validation {
    pub fn capture(
        directory: &Path,
        browser: &BrowserInfo,
        browser_version: String,
    ) -> Option<Self> {
        let browser_stamp = match &browser.cdp_endpoint {
            Some(endpoint) => BrowserStamp::Remote {
                endpoint: endpoint.clone(),
            },
            None => BrowserStamp::File(FileStamp::read(&browser.path)?),
        };
        Some(Self {
            runtime_version: manifest::manifest().version.clone(),
            browser: browser_stamp,
            node: FileStamp::read(&directory.join(manifest::node_name()))?,
            playwright: FileStamp::read(
                &directory.join("node_modules/playwright-core/package.json"),
            )?,
            browser_version,
        })
    }

    pub fn matches(&self, directory: &Path, browser: &BrowserInfo) -> bool {
        Self::capture(directory, browser, self.browser_version.clone()).as_ref() == Some(self)
    }
}

pub(super) fn save(selected: BrowserSelection, validation: Validation) -> Result<(), String> {
    let (mut installed, _) = super::detection::installed().ok_or("浏览器辅助组件尚未安装")?;
    installed.selected = Some(selected);
    installed.validation = Some(validation);
    save_installed(&installed)
}

pub(super) fn save_installed(installed: &super::detection::Installed) -> Result<(), String> {
    let root = root_dir()?;
    fs::create_dir_all(&root).map_err(|_| "无法保存浏览器选择")?;
    let pending = root.join("active.json.tmp");
    let result = (|| {
        let mut file = fs::File::create(&pending).map_err(|_| "无法保存浏览器选择")?;
        file.write_all(&serde_json::to_vec(installed).map_err(|_| "无法编码浏览器选择")?)
            .map_err(|_| "无法保存浏览器选择")?;
        file.sync_all().map_err(|_| "无法保存浏览器选择")?;
        fs::rename(&pending, root.join("active.json")).map_err(|_| "无法更新浏览器选择")
    })();
    if result.is_err() {
        let _ = fs::remove_file(pending);
    }
    result.map_err(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_browser_validation_is_invalidated_by_browser_or_runtime_changes() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        let browser = BrowserInfo {
            name: "Fixture".into(),
            path: directory.join("browser"),
            managed: false,
            version: None,
            experimental: false,
            cdp_endpoint: None,
        };
        fs::create_dir_all(directory.join("node_modules/playwright-core")).unwrap();
        let node = directory.join(manifest::node_name());
        let package = directory.join("node_modules/playwright-core/package.json");
        fs::write(&browser.path, "browser-v1").unwrap();
        fs::write(&node, "node-v1").unwrap();
        fs::write(&package, "package-v1").unwrap();
        let validation = Validation::capture(directory, &browser, "140.0".into()).unwrap();
        let restored: Validation =
            serde_json::from_slice(&serde_json::to_vec(&validation).unwrap()).unwrap();
        assert!(restored.matches(directory, &browser));
        fs::write(&browser.path, "browser-updated-version").unwrap();
        assert!(!restored.matches(directory, &browser));
        let updated = Validation::capture(directory, &browser, "141.0".into()).unwrap();
        fs::write(&node, "node-updated-version").unwrap();
        assert!(!updated.matches(directory, &browser));
        let updated = Validation::capture(directory, &browser, "141.0".into()).unwrap();
        fs::remove_file(&package).unwrap();
        assert!(!updated.matches(directory, &browser));
    }

    #[test]
    fn remote_endpoint_normalization_allows_loopback_and_rejects_remote_hosts() {
        assert_eq!(
            normalize_remote_endpoint("9222").unwrap(),
            "http://127.0.0.1:9222"
        );
        assert_eq!(
            normalize_remote_endpoint("localhost:9222/").unwrap(),
            "http://localhost:9222"
        );
        assert_eq!(
            normalize_remote_endpoint("http://[::1]:9333/").unwrap(),
            "http://[::1]:9333"
        );
        assert_eq!(
            normalize_remote_endpoint("ws://127.0.0.1:9222/devtools/browser/abc").unwrap(),
            "ws://127.0.0.1:9222/devtools/browser/abc"
        );
        assert!(normalize_remote_endpoint("").is_err());
        assert!(normalize_remote_endpoint("0").is_err());
        assert!(normalize_remote_endpoint("http://127.0.0.1").is_err());
        assert!(normalize_remote_endpoint("http://192.168.1.2:9222").is_err());
        assert!(normalize_remote_endpoint("http://example.com:9222").is_err());
        assert!(normalize_remote_endpoint("https://127.0.0.1:9222").is_err());
        assert!(normalize_remote_endpoint("http://user:pass@127.0.0.1:9222").is_err());
    }

    #[test]
    fn remote_validation_tracks_endpoint_and_runtime_files() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path();
        fs::create_dir_all(directory.join("node_modules/playwright-core")).unwrap();
        fs::write(directory.join(manifest::node_name()), "node-v1").unwrap();
        fs::write(
            directory.join("node_modules/playwright-core/package.json"),
            "package-v1",
        )
        .unwrap();
        let browser = remote_browser("9222").unwrap();
        let validation = Validation::capture(directory, &browser, "Chrome/134.0".into()).unwrap();
        let restored: Validation =
            serde_json::from_slice(&serde_json::to_vec(&validation).unwrap()).unwrap();
        assert!(restored.matches(directory, &browser));
        let other = remote_browser("9333").unwrap();
        assert!(!restored.matches(directory, &other));
    }
}
