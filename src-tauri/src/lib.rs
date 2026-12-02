//! Tauri 外壳层：只做窗口、菜单、协议注册与命令装配。
//! 业务逻辑一律下沉到 `gitfrost-core` / `gitfrost-git`，这里不写实现。

use std::path::PathBuf;

use gitfrost_git::{
    create_branch, delete_branch, detect_git, list_branches, open_repo, rename_branch,
    switch_branch,
};
use gitfrost_ipc::{AppInfo, BranchList, GitEnv, IpcResult, RepoInfo};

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

/// 探测用户机器上的 git（版本 + 路径 + 是否满足写操作下限）。
#[tauri::command]
fn git_detect() -> IpcResult<GitEnv> {
    detect_git(None)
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

/// 本地分支列表（P0 第二项）。
#[tauri::command]
fn branch_list(path: String) -> IpcResult<BranchList> {
    list_branches(&PathBuf::from(path))
}

/// 新建分支；`checkout = true` 时创建后立即切换。
///
/// 返回最新分支列表，前端直接替换，省一次往返。
#[tauri::command]
fn branch_create(
    path: String,
    name: String,
    start_point: Option<String>,
    checkout: bool,
) -> IpcResult<BranchList> {
    create_branch(&PathBuf::from(path), &name, start_point.as_deref(), checkout)
}

/// 切换分支。
#[tauri::command]
fn branch_switch(path: String, name: String) -> IpcResult<BranchList> {
    switch_branch(&PathBuf::from(path), &name)
}

/// 删除分支；`force = false` 时 git 拒绝删除未合入的分支。
#[tauri::command]
fn branch_delete(path: String, name: String, force: bool) -> IpcResult<BranchList> {
    delete_branch(&PathBuf::from(path), &name, force)
}

/// 重命名分支。
#[tauri::command]
fn branch_rename(path: String, old_name: String, new_name: String) -> IpcResult<BranchList> {
    rename_branch(&PathBuf::from(path), &old_name, &new_name)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            app_info,
            git_detect,
            repo_open,
            branch_list,
            branch_create,
            branch_switch,
            branch_delete,
            branch_rename
        ])
        .run(tauri::generate_context!())
        .expect("GitFrost 启动失败");
}
