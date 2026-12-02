//! git CLI 执行器：**所有写路径的唯一出口**。
//!
//! 为什么写操作不走 libgit2（红线 R2）：libgit2 不执行 Git hooks，且 LFS filter
//! 与 `commit.gpgsign` 都要自己实现。写操作交给用户机器上的 git，这些行为天然正确。
//!
//! 三条例行约束：
//! - 强制 `-c core.quotepath=false`：否则中文路径会被转义成 `\344\275\240`
//! - 强制 `LC_ALL=C`：git 的报错文案要做关键字匹配，不能被本地化
//! - 强制 `GIT_TERMINAL_PROMPT=0`：GUI 里没有终端，等待输入就是永久挂起

use std::path::{Path, PathBuf};
use std::process::Command;

use gitfrost_ipc::{ErrCode, GitEnv, IpcError, IpcResult};

use crate::{GitVersion, MINIMUM_GIT};

/// Windows：不弹控制台窗口（GUI 进程 spawn 子进程的默认行为是弹黑框）。
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 定位 git 可执行文件。
///
/// 优先用显式路径（设置页里手动指定的），否则在 PATH 里找。
/// 找不到时返回 `git` 字面量，让 spawn 自己报 NotFound —— 由调用方映射成 GitMissing。
pub fn resolve_git(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        if !path.as_os_str().is_empty() {
            return path.to_path_buf();
        }
    }
    find_in_path("git").unwrap_or_else(|| PathBuf::from("git"))
}

fn find_in_path(program: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    #[cfg(windows)]
    let extensions: &[&str] = &[".exe", ".cmd", ".bat", ""];
    #[cfg(not(windows))]
    let extensions: &[&str] = &[""];

    for dir in std::env::split_paths(&path_var) {
        for ext in extensions {
            let candidate = dir.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn base_command(git: &Path) -> Command {
    let mut cmd = Command::new(git);
    cmd.env("LC_ALL", "C")
        .env("LANG", "C")
        .env("GIT_TERMINAL_PROMPT", "0");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// 探测 git 环境（版本、路径、是否满足写操作下限）。
///
/// 只读功能不依赖它；写操作前必须调用。
pub fn detect_git(explicit: Option<&Path>) -> IpcResult<GitEnv> {
    let git = resolve_git(explicit);

    let output = base_command(&git).arg("--version").output().map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            IpcError::new(
                ErrCode::GitMissing,
                format!("未找到 git 可执行文件（{}）", git.display()),
            )
            .with_hint("安装 Git 后重启 GitFrost；或在本机已安装的情况下手动指定 git 路径")
        } else {
            IpcError::new(ErrCode::Internal, format!("执行 git 失败：{err}"))
        }
    })?;

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let version = GitVersion::parse(&stdout).ok_or_else(|| {
        IpcError::new(
            ErrCode::GitMissing,
            format!("无法从输出解析 git 版本：{}", stdout.trim()),
        )
    })?;

    Ok(GitEnv {
        path: git.display().to_string(),
        version: version.to_string(),
        meets_minimum: version.meets_minimum(),
    })
}

/// 写操作前置检查：git 存在且版本达标（风险 R9 的落地）。
pub fn ensure_write_ready() -> IpcResult<GitEnv> {
    let env = detect_git(None)?;
    if !env.meets_minimum {
        return Err(IpcError::new(
            ErrCode::GitMissing,
            format!("git {} 低于写操作要求的最低版本 {MINIMUM_GIT}", env.version),
        )
        .with_hint("升级 git 到 2.30 或更高；升级前只读功能仍可用"));
    }
    Ok(env)
}

/// 在 `cwd` 下执行一条 git 命令，成功返回 stdout。
///
/// 失败时把 stderr 映射成带 `code` 的 `IpcError` —— 前端只按 code 分支。
pub fn run_git(cwd: &Path, args: &[&str]) -> IpcResult<String> {
    let git = resolve_git(None);

    let output = base_command(&git)
        .current_dir(cwd)
        .arg("-c")
        .arg("core.quotepath=false")
        .args(args)
        .output()
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::NotFound {
                IpcError::new(
                    ErrCode::GitMissing,
                    format!("未找到 git 可执行文件（{}）", git.display()),
                )
                .with_hint("安装 Git 后重启 GitFrost")
            } else {
                IpcError::new(ErrCode::Internal, format!("执行 git 失败：{err}"))
            }
        })?;

    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }

    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    Err(map_stderr(&stderr))
}

/// 把 git 的 stderr 映射成错误码。
///
/// 这是整套写路径里唯一「依赖文案」的地方 —— 所以 `base_command` 强制 `LC_ALL=C`。
/// 匹配顺序有讲究：`already exists` 必须排在 `does not exist` 之前，
/// 否则删除不存在分支时会被误判。
pub fn map_stderr(stderr: &str) -> IpcError {
    let text = stderr.trim();
    let first_line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("git 命令执行失败")
        .trim()
        .to_string();

    let lower = text.to_ascii_lowercase();

    let (code, hint) = if lower.contains("not a git repository") {
        (ErrCode::NotARepo, Some("请选择包含 .git 的目录"))
    } else if lower.contains("already exists") {
        (ErrCode::AlreadyExists, Some("换一个名称再试"))
    } else if lower.contains("not fully merged") {
        (
            ErrCode::NotMerged,
            Some("该分支有未合入的提交；确认丢弃这些提交时用强制删除"),
        )
    } else if lower.contains("checked out at") || lower.contains("used by worktree") {
        (
            ErrCode::CurrentBranch,
            Some("该分支正在被当前工作区使用，先切换到其它分支"),
        )
    } else if lower.contains("would be overwritten")
        || lower.contains("commit your changes or stash")
        || lower.contains("please move or remove them")
    {
        (
            ErrCode::DirtyWorktree,
            Some("先提交或 stash 本地改动，再切换分支"),
        )
    } else if lower.contains("not a valid object name")
        || lower.contains("invalid reference")
        || lower.contains("unknown revision")
        || lower.contains("no such branch")
        || lower.contains("does not exist")
    {
        (ErrCode::BranchNotFound, Some("确认分支名拼写是否正确"))
    } else if lower.contains("not a valid branch name") || lower.contains("is not a valid branch name") {
        (
            ErrCode::InvalidName,
            Some("分支名不能含空格、`..`、`~`、`^`、`:`、`?`、`*`、`[`、`\\` 等字符"),
        )
    } else {
        (ErrCode::Internal, None)
    };

    let err = IpcError::new(code, first_line);
    match hint {
        Some(hint) => err.with_hint(hint),
        None => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_duplicate_branch() {
        let err = map_stderr("fatal: a branch named 'dev' already exists");
        assert!(matches!(err.code, ErrCode::AlreadyExists));
        assert_eq!(err.message, "fatal: a branch named 'dev' already exists");
    }

    #[test]
    fn maps_unmerged_delete() {
        let err = map_stderr("error: the branch 'dev' is not fully merged");
        assert!(matches!(err.code, ErrCode::NotMerged));
        assert!(err.hint.is_some());
    }

    #[test]
    fn maps_current_branch_delete() {
        let err = map_stderr(
            "error: cannot delete branch 'main' checked out at 'D:/repo'",
        );
        assert!(matches!(err.code, ErrCode::CurrentBranch));
    }

    #[test]
    fn maps_dirty_worktree_switch() {
        let err = map_stderr(
            "error: Your local changes to the following files would be overwritten by checkout:\n\ta.txt\nPlease commit your changes or stash them before you switch branches.",
        );
        assert!(matches!(err.code, ErrCode::DirtyWorktree));
        assert_eq!(
            err.message, "error: Your local changes to the following files would be overwritten by checkout:",
            "多行 stderr 只取第一行作为 message"
        );
    }

    #[test]
    fn maps_missing_branch() {
        let err = map_stderr("fatal: invalid reference: nope");
        assert!(matches!(err.code, ErrCode::BranchNotFound));
    }

    #[test]
    fn falls_back_to_internal() {
        let err = map_stderr("something entirely unexpected");
        assert!(matches!(err.code, ErrCode::Internal));
        assert!(err.hint.is_none());
    }
}
