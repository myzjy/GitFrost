//! Tauri shell layer: windows, menu, protocol registration and command wiring only.
//! All business logic lives in `gitfrost-core` / `gitfrost-git`; nothing is
//! implemented here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tauri::Emitter;

// Only names that do not clash with the command functions are imported; the
// write paths are called fully qualified below.
use gitfrost_git::{
    create_branch, delete_branch, detect_git, list_branches, open_repo, read_status, rename_branch,
    set_configured_git, switch_branch,
};
use gitfrost_ipc::{
    AppInfo, BlameReport, BranchList, CloneReport, CommitPage, CommitResult, ConflictResolution,
    ConflictSides, ErrCode, FileDiff, GitCandidate, GitEnv, IpcError, IpcResult, OperationOutcome,
    CommitGraphStatus, OperationState, ProgressEvent, RebasePlan, RebaseStep, RepoInfo, Settings,
    StashList, StashPushOutcome, SyncReport, TagList, WorktreeStatus,
};

mod settings;

/// Event name carrying one streamed line of sync progress.
const SYNC_PROGRESS_EVENT: &str = "sync:progress";

/// Minimum gap between two progress emissions.
///
/// git prints a progress line dozens of times per second; forwarding every one of
/// them would make React re-render faster than the screen refreshes.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(120);

/// Cancel flags of the sync tasks currently running.
///
/// Keyed by the `taskId` the frontend generates, so a cancel command can reach the
/// child process of a command that is already in flight.
#[derive(Default)]
struct SyncRegistry {
    tasks: Mutex<HashMap<String, Arc<AtomicBool>>>,
}

impl SyncRegistry {
    fn register(&self, task_id: &str) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.insert(task_id.to_string(), flag.clone());
        }
        flag
    }

    fn release(&self, task_id: &str) {
        if let Ok(mut tasks) = self.tasks.lock() {
            tasks.remove(task_id);
        }
    }

    fn cancel(&self, task_id: &str) -> bool {
        let Ok(tasks) = self.tasks.lock() else {
            return false;
        };
        match tasks.get(task_id) {
            Some(flag) => {
                flag.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }
}

/// Forwards git progress to the window, throttled.
struct ProgressSink {
    app: tauri::AppHandle,
    task_id: String,
    last_emit: Option<Instant>,
    last_line: Option<String>,
}

impl ProgressSink {
    fn new(app: tauri::AppHandle, task_id: String) -> Self {
        Self {
            app,
            task_id,
            last_emit: None,
            last_line: None,
        }
    }

    fn emit(&mut self, line: &str) {
        if self.last_line.as_deref() == Some(line) {
            return;
        }

        // Percentage lines are the noisy ones; everything else (a ref update, a
        // hook message) is rare and worth showing immediately.
        if line.contains('%') {
            if let Some(last) = self.last_emit {
                if last.elapsed() < PROGRESS_INTERVAL {
                    return;
                }
            }
        }

        self.last_emit = Some(Instant::now());
        self.last_line = Some(line.to_string());

        let _ = self.app.emit(
            SYNC_PROGRESS_EVENT,
            ProgressEvent {
                task_id: self.task_id.clone(),
                line: line.to_string(),
            },
        );
    }
}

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
///
/// Honours the configured path from the settings file.
#[tauri::command]
fn git_detect() -> IpcResult<GitEnv> {
    detect_git(None)
}

/// Every git executable found on this machine, for the settings page.
#[tauri::command]
fn git_candidates() -> IpcResult<Vec<GitCandidate>> {
    Ok(gitfrost_git::git_candidates())
}

/// Reads the persisted settings (defaults when the file does not exist yet).
#[tauri::command]
fn settings_read(app: tauri::AppHandle) -> IpcResult<Settings> {
    Ok(settings::load(&app))
}

/// Validates and persists the settings, then applies them to the running process.
///
/// The git path is probed before it is stored: a typo must fail here, with the
/// old working configuration still in place, instead of bricking every write path
/// on the next launch.
#[tauri::command]
fn settings_write(app: tauri::AppHandle, settings: Settings) -> IpcResult<Settings> {
    let configured = settings
        .git_path
        .as_deref()
        .map(str::trim)
        .filter(|path| !path.is_empty());

    if let Some(path) = configured {
        detect_git(Some(&PathBuf::from(path)))?;
    }

    let normalized = Settings {
        git_path: configured.map(str::to_string),
    };

    settings::save(&app, &normalized)
        .map_err(|err| IpcError::new(ErrCode::Internal, err))?;
    set_configured_git(normalized.git_path.as_ref().map(PathBuf::from));

    Ok(normalized)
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

/// Records the staged changes (P0 item five: commit).
///
/// Runs `git commit`, so hooks and signing behave exactly as configured in the
/// repository. The message travels on stdin to keep multi-line text intact.
#[tauri::command]
fn commit_create(path: String, message: String, amend: bool) -> IpcResult<CommitResult> {
    gitfrost_git::commit(&PathBuf::from(path), &message, amend)
}

/// Full message of HEAD, used to prefill an amend.
#[tauri::command]
fn commit_last_message(path: String) -> IpcResult<Option<String>> {
    gitfrost_git::last_commit_message(&PathBuf::from(path))
}

/// Downloads new objects and prunes deleted remote branches (P0 item six).
#[tauri::command]
async fn remote_fetch(
    app: tauri::AppHandle,
    registry: tauri::State<'_, SyncRegistry>,
    path: String,
    remote: Option<String>,
    task_id: String,
) -> IpcResult<SyncReport> {
    let cancel = registry.register(&task_id);
    let worker_flag = cancel.clone();
    let worker_app = app.clone();
    let worker_task = task_id.clone();

    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut sink = ProgressSink::new(worker_app, worker_task);
        gitfrost_git::fetch(
            Path::new(&path),
            remote.as_deref(),
            Some(&worker_flag),
            |line| sink.emit(line),
        )
    })
    .await
    .map_err(join_error)?;

    registry.release(&task_id);
    result
}

/// Fast-forward pull from the configured upstream.
#[tauri::command]
async fn remote_pull(
    app: tauri::AppHandle,
    registry: tauri::State<'_, SyncRegistry>,
    path: String,
    remote: Option<String>,
    branch: Option<String>,
    task_id: String,
) -> IpcResult<SyncReport> {
    let cancel = registry.register(&task_id);
    let worker_flag = cancel.clone();
    let worker_app = app.clone();
    let worker_task = task_id.clone();

    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut sink = ProgressSink::new(worker_app, worker_task);
        gitfrost_git::pull(
            Path::new(&path),
            remote.as_deref(),
            branch.as_deref(),
            Some(&worker_flag),
            |line| sink.emit(line),
        )
    })
    .await
    .map_err(join_error)?;

    registry.release(&task_id);
    result
}

/// Pushes the current branch, wiring its upstream on first push.
#[tauri::command]
async fn remote_push(
    app: tauri::AppHandle,
    registry: tauri::State<'_, SyncRegistry>,
    path: String,
    remote: String,
    branch: String,
    set_upstream: bool,
    force_with_lease: bool,
    task_id: String,
) -> IpcResult<SyncReport> {
    let cancel = registry.register(&task_id);
    let worker_flag = cancel.clone();
    let worker_app = app.clone();
    let worker_task = task_id.clone();

    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut sink = ProgressSink::new(worker_app, worker_task);
        gitfrost_git::push(
            Path::new(&path),
            &remote,
            &branch,
            set_upstream,
            force_with_lease,
            Some(&worker_flag),
            |line| sink.emit(line),
        )
    })
    .await
    .map_err(join_error)?;

    registry.release(&task_id);
    result
}

/// Asks a running sync task to stop; it kills the child process on the next tick.
#[tauri::command]
fn sync_cancel(registry: tauri::State<'_, SyncRegistry>, task_id: String) -> IpcResult<bool> {
    Ok(registry.cancel(&task_id))
}

/// Clones a remote repository into `dest` (P1 item one).
///
/// Shares the sync task registry with fetch / pull / push: a clone of a large
/// repository takes minutes, so it needs the same streamed progress and the same
/// "cancel actually kills the child" behaviour.
#[tauri::command]
async fn repo_clone(
    app: tauri::AppHandle,
    registry: tauri::State<'_, SyncRegistry>,
    url: String,
    dest: String,
    branch: Option<String>,
    depth: Option<u32>,
    task_id: String,
) -> IpcResult<CloneReport> {
    let cancel = registry.register(&task_id);
    let worker_flag = cancel.clone();
    let worker_app = app.clone();
    let worker_task = task_id.clone();

    let result = tauri::async_runtime::spawn_blocking(move || {
        let mut sink = ProgressSink::new(worker_app, worker_task);
        gitfrost_git::clone_repo(
            &url,
            Path::new(&dest),
            branch.as_deref(),
            depth,
            Some(&worker_flag),
            |line| sink.emit(line),
        )
    })
    .await
    .map_err(join_error)?;

    registry.release(&task_id);
    result
}

/// Stash list (P1 item two).
#[tauri::command]
fn stash_list(path: String) -> IpcResult<StashList> {
    gitfrost_git::stash_list(&PathBuf::from(path))
}

/// Saves the working tree into a new stash entry.
#[tauri::command]
fn stash_push(
    path: String,
    message: Option<String>,
    include_untracked: bool,
) -> IpcResult<StashPushOutcome> {
    gitfrost_git::stash_push(
        &PathBuf::from(path),
        message.as_deref(),
        include_untracked,
    )
}

/// Applies `stash@{index}`; `drop = true` pops instead of keeping the entry.
#[tauri::command]
fn stash_apply(path: String, index: usize, drop: bool) -> IpcResult<StashList> {
    gitfrost_git::stash_apply(&PathBuf::from(path), index, drop)
}

/// Drops `stash@{index}` without touching the working tree.
#[tauri::command]
fn stash_drop(path: String, index: usize) -> IpcResult<StashList> {
    gitfrost_git::stash_drop(&PathBuf::from(path), index)
}

/// Tag list (P1 item two).
#[tauri::command]
fn tag_list(path: String) -> IpcResult<TagList> {
    gitfrost_git::tag_list(&PathBuf::from(path))
}

/// Creates a tag; a message makes it annotated, no message makes it lightweight.
#[tauri::command]
fn tag_create(
    path: String,
    name: String,
    message: Option<String>,
    target: Option<String>,
) -> IpcResult<TagList> {
    gitfrost_git::tag_create(
        &PathBuf::from(path),
        &name,
        message.as_deref(),
        target.as_deref(),
    )
}

/// Deletes a tag locally.
#[tauri::command]
fn tag_delete(path: String, name: String) -> IpcResult<TagList> {
    gitfrost_git::tag_delete(&PathBuf::from(path), &name)
}

/// Pushes one tag to a remote.
#[tauri::command]
fn tag_push(path: String, remote: String, name: String) -> IpcResult<TagList> {
    gitfrost_git::tag_push(&PathBuf::from(path), &remote, &name)
}

/// Reads what the repository is currently in the middle of (P1 batch two).
#[tauri::command]
fn operation_read(path: String) -> IpcResult<OperationState> {
    gitfrost_git::read_operation(&PathBuf::from(path))
}

/// Merges `target` into the current branch.
#[tauri::command]
fn merge_start(path: String, target: String) -> IpcResult<OperationOutcome> {
    gitfrost_git::merge_start(&PathBuf::from(path), &target)
}

/// Replays the current branch onto `upstream`.
#[tauri::command]
fn rebase_start(path: String, upstream: String) -> IpcResult<OperationOutcome> {
    gitfrost_git::rebase_start(&PathBuf::from(path), &upstream)
}

/// Lists the commits an interactive rebase onto `upstream` would replay, oldest
/// first, together with the full messages the reword editor needs.
#[tauri::command]
fn rebase_plan(path: String, upstream: String) -> IpcResult<RebasePlan> {
    gitfrost_git::rebase_plan(&PathBuf::from(path), &upstream)
}

/// Replays the current branch following an arranged list of commits.
#[tauri::command]
fn rebase_interactive(
    path: String,
    upstream: String,
    steps: Vec<RebaseStep>,
) -> IpcResult<OperationOutcome> {
    gitfrost_git::rebase_interactive(&PathBuf::from(path), &upstream, &steps)
}

/// Cherry-picks commits onto the current branch, oldest first.
#[tauri::command]
fn cherry_pick(path: String, commits: Vec<String>) -> IpcResult<OperationOutcome> {
    gitfrost_git::cherry_pick(&PathBuf::from(path), &commits)
}

/// Continues the operation in progress, whatever it is.
#[tauri::command]
fn operation_continue(path: String) -> IpcResult<OperationOutcome> {
    gitfrost_git::operation_continue(&PathBuf::from(path))
}

/// Skips the commit the operation is stuck on.
#[tauri::command]
fn operation_skip(path: String) -> IpcResult<OperationOutcome> {
    gitfrost_git::operation_skip(&PathBuf::from(path))
}

/// Abandons the operation in progress.
#[tauri::command]
fn operation_abort(path: String) -> IpcResult<OperationOutcome> {
    gitfrost_git::operation_abort(&PathBuf::from(path))
}

/// Blames one file line by line (P1 item three: blame).
///
/// `rev` defaults to HEAD. The blamed copy is read from that commit's tree, so the
/// numbers line up with the attribution even when the working tree has edits.
#[tauri::command]
fn file_blame(path: String, file: String, rev: Option<String>) -> IpcResult<BlameReport> {
    gitfrost_git::blame_file(&PathBuf::from(path), &file, rev.as_deref())
}

/// What is on disk for the commit-graph that accelerates history walks.
#[tauri::command]
fn commit_graph_status(path: String) -> IpcResult<CommitGraphStatus> {
    gitfrost_git::commit_graph_status(&PathBuf::from(path))
}

/// Writes a single-file commit-graph covering every ref.
#[tauri::command]
fn commit_graph_write(path: String) -> IpcResult<CommitGraphStatus> {
    gitfrost_git::write_commit_graph(&PathBuf::from(path))
}

/// The three versions of one conflicted file.
#[tauri::command]
fn conflict_sides(path: String, file: String) -> IpcResult<ConflictSides> {
    gitfrost_git::conflict_sides(&PathBuf::from(path), &file)
}

/// Applies a resolution to one conflicted file.
#[tauri::command]
fn conflict_resolve(
    path: String,
    file: String,
    resolution: ConflictResolution,
) -> IpcResult<OperationState> {
    gitfrost_git::resolve_conflict(&PathBuf::from(path), &file, resolution)
}

fn join_error(err: tauri::Error) -> IpcError {
    IpcError::new(ErrCode::Internal, format!("sync task failed: {err}"))
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(SyncRegistry::default())
        .setup(|app| {
            // Apply the configured git path before the first command runs: every
            // write path resolves it through a process-global slot.
            let stored = settings::load(app.handle());
            set_configured_git(stored.git_path.as_ref().map(PathBuf::from));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            app_info,
            git_detect,
            git_candidates,
            settings_read,
            settings_write,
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
            unstage_hunk,
            commit_create,
            commit_last_message,
            remote_fetch,
            remote_pull,
            remote_push,
            sync_cancel,
            repo_clone,
            stash_list,
            stash_push,
            stash_apply,
            stash_drop,
            tag_list,
            tag_create,
            tag_delete,
            tag_push,
            operation_read,
            merge_start,
            rebase_start,
            rebase_plan,
            rebase_interactive,
            cherry_pick,
            operation_continue,
            operation_skip,
            operation_abort,
            file_blame,
            commit_graph_status,
            commit_graph_write,
            conflict_sides,
            conflict_resolve
        ])
        .run(tauri::generate_context!())
        .expect("GitFrost failed to start");
}
