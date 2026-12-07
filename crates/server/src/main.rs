//! BalanceHub 无界面后端。
//!
//! 与桌面版共用 `balancehub-core`，不编译任何 Agent、终端或 Tauri 代码。
//! 数据目录通过环境变量指定，默认落在用户目录下的 `.balancehub`。

mod api;
mod clients;
mod host;
mod logging;

use balancehub_core::{host as core_host, state::CoreState, storage};
use std::{net::SocketAddr, path::PathBuf, sync::Arc};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // macOS 在部分机器上会为系统信任设置递归解析较大的 plist；HTTPS 客户端的
        // 初始化与首次连接都跑在运行时线程上，默认 2 MiB 栈会直接 abort。
        // 16 MiB 只保留虚拟地址空间，按需提交，不影响常驻内存。
        .thread_stack_size(16 * 1024 * 1024)
        .build()?;
    runtime.block_on(run())
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    logging::init();
    let data_dir = env_dir("BALANCEHUB_DATA_DIR", |root| root.clone());
    let config_dir = env_dir("BALANCEHUB_CONFIG_DIR", |root| root.join("config"));
    let cache_dir = env_dir("BALANCEHUB_CACHE_DIR", |root| root.join("cache"));
    std::fs::create_dir_all(&config_dir)?;
    std::fs::create_dir_all(&cache_dir)?;

    let server_host = Arc::new(host::ServerHost::new(
        data_dir,
        config_dir,
        cache_dir.clone(),
    ));
    core_host::install(server_host.clone())?;
    balancehub_core::runtime::install(tokio::runtime::Handle::current())?;

    let data = storage::load_app_data()?;
    let core = Arc::new(CoreState::new(data));
    server_host.attach_core(core.clone());
    let gateway = Arc::new(balancehub_gateway::GatewayManager::new(core.clone()));
    balancehub_gateway::api::install(gateway.clone());
    balancehub_core::services::config_watch::start(core);
    // 若已启用内置智能路由网关，服务端随常驻进程自动拉起。
    let startup_gateway = gateway.clone();
    tokio::spawn(async move {
        if let Err(err) = startup_gateway.sync_with_config().await {
            log::warn!("服务端内置网关自动启动失败: {err}");
        }
    });
    // Agent 域与内置网关命令由同一个 RPC 提供；能力清单同时登记给前端。
    balancehub_core::api::register_commands(balancehub_agent::api::COMMANDS);
    balancehub_core::api::register_commands(balancehub_gateway::api::COMMANDS);
    // 常驻进程的核心价值：没有界面也会按设置自动刷新、签到和测活。
    balancehub_core::services::scheduler::start();
    // Agent CLI、会话检索与自动升级：依赖本机工具，工具存在时即可用。
    balancehub_agent::start_background();
    // WebDAV 同步与桌面共用同一套实现；服务端只有配置文档，没有 Agent 资产库。
    if let Ok(sync) = balancehub_core::services::cloud_sync::service() {
        sync.start_worker();
    }

    let addr: SocketAddr = std::env::var("BALANCEHUB_SERVER_ADDR")
        .unwrap_or_else(|_| "127.0.0.1:8787".to_owned())
        .parse()
        .map_err(|_| "BALANCEHUB_SERVER_ADDR 不是有效的监听地址")?;
    // 服务端没有内置登录；一旦监听公网地址，任何能连上的人都能调用 RPC。
    // 这里不擅自拒绝，但必须把风险写到启动日志里。
    if !addr.ip().is_loopback() {
        log::warn!(
            "监听地址 {addr} 不是回环地址，而服务端没有内置登录鉴权；请只在受信任网络中使用，\
             或由带认证的反向代理转发，并通过 BALANCEHUB_ALLOWED_ORIGINS / \
             BALANCEHUB_ALLOWED_HOSTS 限制访问来源"
        );
    }
    let web_dir = std::env::var_os("BALANCEHUB_WEB_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            // 发布包把前端放在可执行文件旁边；开发时退回仓库的 dist。
            let beside = std::env::current_exe().ok()?.parent()?.join("web");
            if beside.is_dir() {
                return Some(beside);
            }
            let repository = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../dist");
            repository.is_dir().then_some(repository)
        });
    let serve_result = api::serve(addr, server_host.clone(), web_dir).await;
    gateway.stop().await;
    serve_result?;
    Ok(())
}

fn env_dir(variable: &str, fallback: impl FnOnce(&PathBuf) -> PathBuf) -> PathBuf {
    let root = std::env::var("BALANCEHUB_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let home = std::env::var("HOME")
                .or_else(|_| std::env::var("USERPROFILE"))
                .unwrap_or_default();
            PathBuf::from(home).join(".balancehub")
        });
    std::env::var(variable)
        .map(PathBuf::from)
        .unwrap_or_else(|_| fallback(&root))
}
