//! Tauri 外壳层：只做窗口、菜单、协议注册与命令装配。
//! 业务逻辑一律下沉到 `gitfrost-core` / `gitfrost-git`，这里不写实现。

use std::path::PathBuf;

use gitfrost_git::open_repo;
use gitfrost_ipc::{AppInfo, IpcResult, RepoInfo};

/// 自检命令：确认前后端链路与运行时信息。
///
/// 命名暂用下划线形式（Tauri 命令名 = 函数名）。P0 建立命令分域后
/// 统一改成 `app.info` 风格的前端调用名。
#[tauri::command]
fn app_info() -> IpcResult<AppInfo> {
    Ok(AppInfo {
        name: "GitFrost".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        build_profile: if cfg!(debug_assertions) {
            "dev".to_string()
        } else {
            "release".to_string()
        },
        rust_target: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
    })
}

/// 打开仓库（P0 第一项）。
///
/// 传入目录路径，内部走 `Repository::discover`，子目录也能命中。
/// 路径来自 dialog 插件，是 UTF-8 `String`；非 UTF-8 路径的字节通道
/// 按方案 9.1 留到后续改造。
#[tauri::command]
fn repo_open(path: String) -> IpcResult<RepoInfo> {
    open_repo(&PathBuf::from(path))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![app_info, repo_open])
        .run(tauri::generate_context!())
        .expect("GitFrost 启动失败");
}
