//! Tauri shell layer: windows, menu, protocol registration and command wiring only.
//! All business logic lives in `gitfrost-core` / `gitfrost-git`; nothing is
//! implemented here.

use std::path::PathBuf;

// Only names that do not clash with the command functions are imported; the
// write paths are called fully qualified below.
use gitfrost_git::{
    create_branch, delete_branch, detect_git, list_branches, open_repo, read_status, rename_branch,
    switch_branch,
};
use gitfrost_ipc::{
    AppInfo, BranchList, CommitPage, FileDiff, GitEnv, IpcResult, RepoInfo, WorktreeStatus,
};

/// Self-check command: confirms the frontend/backend link and runtime info.
///
/// Command names still use snake_case (the Tauri default of "command name = fn
/// name"). Once P0 introduces command domains they will be renamed to frontend
/// call names such as `app.info`.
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

/// Probes the user's git (version + path + whether the write minimum is met).
#[tauri::command]
fn git_detect() -> IpcResult<GitEnv> {
    detect_git(None)
}

/// Opens a repository (P0 item one).
///
/// Takes a directory path and internally uses `Repository::discover`, so a
/// subdirectory works too. The path comes from the dialog plugin as a UTF-8
/// `String`; the byte channel for non-UTF-8 paths is deferred per section 9.1.
#[tauri::command]
fn repo_open(path: String) -> IpcResult<RepoInfo> {
    open_repo(&PathBuf::from(path))
}

/// Local branch list (P0 item two).
#[tauri::command]
fn branch_list(path: String) -> IpcResult<BranchList> {
    list_branches(&PathBuf::from(path))
}

/// Creates a branch; with `checkout = true` it switches right away.
///
/// Returns the fresh branch list so the frontend can replace its state and skip
/// a round trip.
#[tauri::command]
fn branch_create(
    path: String,
    name: String,
    start_point: Option<String>,
    checkout: bool,
) -> IpcResult<BranchList> {
    create_branch(
        &PathBuf::from(path),
        &name,
        start_point.as_deref(),
        checkout,
    )
}

/// Switches branches.
#[tauri::command]
fn branch_switch(path: String, name: String) -> IpcResult<BranchList> {
    switch_branch(&PathBuf::from(path), &name)
}

/// Deletes a branch; with `force = false` git refuses unmerged branches.
#[tauri::command]
fn branch_delete(path: String, name: String, force: bool) -> IpcResult<BranchList> {
    delete_branch(&PathBuf::from(path), &name, force)
}

/// Renames a branch.
#[tauri::command]
fn branch_rename(path: String, old_name: String, new_name: String) -> IpcResult<BranchList> {
    rename_branch(&PathBuf::from(path), &old_name, &new_name)
}

/// One page of commit history, newest first (P0 item three: commit graph).
///
/// Every row arrives with its lane, colour and edges already computed by the
/// backend, so the frontend only draws. Paging is offset based: the caller
/// appends `commits` and asks again with `nextOffset` while `hasMore` is true.
#[tauri::command]
fn history_page(path: String, offset: usize, limit: usize) -> IpcResult<CommitPage> {
    gitfrost_git::history_page(&PathBuf::from(path), offset, limit)
}

/// File-level working tree status driving the changes panel (P0 item five).
///
/// Returns the branch / upstream snapshot together with every changed file, so
/// the panel needs one round trip instead of two.
#[tauri::command]
fn status_read(path: String) -> IpcResult<WorktreeStatus> {
    read_status(&PathBuf::from(path))
}

/// Structured diff of one file.
///
/// `staged = true` compares HEAD with the index, `staged = false` compares the
/// index with the working tree. The backend decides what can be rendered and
/// whether hunk-level staging is allowed.
#[tauri::command]
fn diff_file(path: String, file: String, staged: bool) -> IpcResult<FileDiff> {
    gitfrost_git::file_diff(&PathBuf::from(path), &file, staged)
}

/// Stages whole files (additions, modifications and deletions).
///
/// Every write path returns the fresh status so the frontend replaces its state
/// instead of patching it.
#[tauri::command]
fn stage_paths(path: String, files: Vec<String>) -> IpcResult<WorktreeStatus> {
    gitfrost_git::stage_paths(&PathBuf::from(path), &files)
}

/// Unstages whole files.
#[tauri::command]
fn unstage_paths(path: String, files: Vec<String>) -> IpcResult<WorktreeStatus> {
    gitfrost_git::unstage_paths(&PathBuf::from(path), &files)
}

/// Stages one hunk of the working tree diff.
#[tauri::command]
fn stage_hunk(path: String, file: String, hunk_index: u32) -> IpcResult<WorktreeStatus> {
    gitfrost_git::stage_hunk(&PathBuf::from(path), &file, hunk_index)
}

/// Unstages one hunk of the staged diff.
#[tauri::command]
fn unstage_hunk(path: String, file: String, hunk_index: u32) -> IpcResult<WorktreeStatus> {
    gitfrost_git::unstage_hunk(&PathBuf::from(path), &file, hunk_index)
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
            branch_rename,
            history_page,
            status_read,
            diff_file,
            stage_paths,
            unstage_paths,
            stage_hunk,
            unstage_hunk
        ])
        .run(tauri::generate_context!())
        .expect("GitFrost failed to start");
}
